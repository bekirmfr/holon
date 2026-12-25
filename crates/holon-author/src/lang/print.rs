//! The printer: a flow document as canonical TypeScript (`NAME.holon.ts`, docs/LANGUAGE.md). The
//! other direction of ts.rs: what `holon fmt` writes, and how a canvas is exported as text.
//!
//! The imports first (`"holon"`'s words and leaves, the state, secrets, stores, hosts, the clock,
//! other flows' actions), then `flow("name", { … })`, then every function the flow places (inner
//! before outer, each once) and each `js(…)`, then the handlers (routes, clocks, file handlers,
//! actions) in the order of their nodes. Within a handler, nodes come in topological order; a
//! node whose one output has exactly one consumer prints inline, as a nested expression, at its
//! consumer; a node with several consumers, or several outputs, gets a `const`; an effect nobody
//! consumes prints as a statement, in the assignment form where there is one (`state.k = v`,
//! `notes[k] = v`, `delete notes[k]`); a write or a call tied to a value (`after`) goes in
//! `if (x !== undefined) { … }`; the answer is the handler's `return`, last. Each leaf prints in
//! its natural form when it has one (`a + b`, `xs.map(f)`, `JSON.parse(s)`, `notes[k]`), else as a
//! call by its catalog name, imported from "holon". The text is laid out by [`format`], each `js()`
//! body as the document has it.
//!
//! What TypeScript can't write is refused, with what to change: nodes under no handler, a group
//! whose request isn't a route's, a bound `state.set` outside a function, a match the reader
//! can't take back. The printer never changes the graph: `ts::compile(print(doc))` carries the
//! same unit hashes as `doc` (it reads its text back and refuses one that doesn't, [`same_flow`]),
//! and printing is idempotent through compiling.
//!
//! [`format`]: crate::lang::format

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};

use holon_core::{family_values, function_takes, interface_of, MapResolver, Resolver, UnitBody, BOUNDARY, CALLS, DID, PASSES_EXTRA, TRIGGER, VARIADIC};
use oxc_allocator::Allocator;
use oxc_ast::ast as js;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use crate::builder::{call_outputs, call_port, FlowDocument};
use crate::canvas::{Node, PlacedBody};
use crate::composites::{inner_canvas, resolve, Names};
use crate::lang::lower::{alias, call_noun, is_optional, RESERVED, UNUSED};
use crate::lang::ts::{DATE_GETTERS, DATE_SETTERS};
use crate::routes::{find_actions_in, find_clocks_in, find_feeds_in, find_files_in, find_mails_in, find_queues_in, find_routes_in, find_websockets_in, groups_of};
use crate::templates;
use crate::text::restore;
use crate::wire::{WParam, WPort, WType};

/// JavaScript's words a name can't be, and the ones a flow's text keeps for what it isn't: a
/// binding, a function or an import never takes one.
const JS_RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "enum", "export", "extends", "false", "finally", "for", "function", "if", "import", "in",
    "instanceof", "new", "null", "return", "super", "switch", "this", "throw", "true", "try", "typeof", "var", "void", "while", "with", "implements", "interface", "let", "package", "private",
    "protected", "public", "static", "yield", "await", "async", "undefined", "arguments", "eval", "NaN", "Infinity", "JSON", "Object",
];

/// JavaScript's globals a flow doesn't have (ts.rs names them in a mistake), and the number ones
/// it reads as leaves (`Math.round`, `parseInt`): never a name here.
const GLOBALS: &[&str] = &[
    "fetch", "Date", "Math", "setTimeout", "setInterval", "process", "globalThis", "window", "console", "Promise", "require", "Number", "parseInt", "parseFloat", "isNaN", "isFinite",
    "String", "encodeURIComponent", "encodeURI", "decodeURIComponent", "decodeURI", "btoa", "atob",
];

/// `"holon"`'s own words: the top level's, the answers', and the waits'.
const VOCAB: &[&str] = &["flow", "route", "every", "on", "action", "js", "respond", "status", "stripe", "event", "approval"];

/// Precedence of a printed expression, for parentheses: higher binds tighter (to_ts.rs's).
const COND: u8 = 1;
const COALESCE: u8 = 2;
const OR: u8 = 3;
const AND: u8 = 4;
const BITOR: u8 = 5;
const BITXOR: u8 = 6;
const BITAND: u8 = 7;
const EQ: u8 = 8;
const REL: u8 = 9;
const SHIFT: u8 = 10;
const ADD: u8 = 11;
const MUL: u8 = 12;
const POW: u8 = 13;
const UNARY: u8 = 14;
const MEMBER: u8 = 15;
const ATOM: u8 = 16;

/// The frozen param that picks a text leaf's JavaScript method, where one does.
fn family_param(leaf: &str) -> &'static str {
    match leaf {
        "code_at" => "mode",
        "text_contains" => "at",
        "trim" | "pad" => "side",
        "replace" => "count",
        _ => "",
    }
}

/// An approval's options for its steps, as the language writes them, one form for each (D32):
/// nothing for one person, `people: N` for more; otherwise `steps`, flat where every stage is one
/// step, flat with `order: "any"` for one stage, and nested, a stage of one step unwrapped, for the
/// rest. A step writes its role, `kind: "agent"` for an agent's, `people` from 2, and `starter:
/// true` when whoever started the run may take it.
fn approval_options(steps: &holon_core::approval::Steps) -> Vec<String> {
    use holon_core::approval::{Slot, SlotKind};
    match steps.short() {
        Some(1) => return vec![],
        Some(n) => return vec![format!("people: {n}")],
        None => {}
    }
    let slot = |s: &Slot| {
        let mut fields = Vec::new();
        fields.extend(s.role.as_deref().map(|role| format!("role: {}", quote(role))));
        if s.kind == SlotKind::Agent {
            fields.push("kind: \"agent\"".to_string());
        }
        if s.people > 1 {
            fields.push(format!("people: {}", s.people));
        }
        if s.starter {
            fields.push("starter: true".to_string());
        }
        if fields.is_empty() { "{}".to_string() } else { format!("{{ {} }}", fields.join(", ")) }
    };
    let list = |slots: &[Slot]| slots.iter().map(slot).collect::<Vec<_>>().join(", ");
    match steps.stages.as_slice() {
        [stage] if stage.len() > 1 => vec![format!("steps: [{}]", list(stage)), "order: \"any\"".to_string()],
        stages if stages.iter().all(|s| s.len() == 1) => vec![format!("steps: [{}]", list(&stages.concat()))],
        stages => {
            let stages: Vec<String> = stages.iter().map(|s| if let [one] = s.as_slice() { slot(one) } else { format!("[{}]", list(s)) }).collect();
            vec![format!("steps: [{}]", stages.join(", "))]
        }
    }
}

/// `text` in parentheses when it binds less tightly than `min`.
fn wrap((text, power): (String, u8), min: u8) -> String {
    if power < min { format!("({text})") } else { text }
}

/// How a read (`field`, `lookup`, `get`) is joined to what it reads from: `?.` where its
/// `missing` setting is `nothing`, as the text wrote it (stage 3, step 3), else `.` ([`chain`]
/// for a bracket: `?.` or nothing). A read of a record a handler is given (`sure`,
/// `templates::always_there`) is placed with `nothing` whichever the text wrote, as it can't
/// fail: written with a plain `.`.
fn dot(node: &Node, sure: bool) -> &'static str {
    if node.param("missing") == "nothing" && !sure { "?." } else { "." }
}

/// Whether a `called_on` step named `name` reads method `method` as the text writes it: by that name,
/// or by another the text reads as the same leaf (`toLocaleUpperCase`, the in-place `sort` and
/// `reverse` of a list of the handler's own), written back as it was.
fn names_the_method(method: &str, name: &str) -> bool {
    name == method || matches!((method, name), ("toUpperCase", "toLocaleUpperCase") | ("toLowerCase", "toLocaleLowerCase") | ("toSorted", "sort") | ("toReversed", "reverse"))
}

/// The `?.` before a bracket read (`r?.[k]`, `xs?.[i]`) set to `nothing`; nothing before a plain
/// one, or one of a record a handler is given ([`dot`]).
fn chain(node: &Node, sure: bool) -> &'static str {
    if node.param("missing") == "nothing" && !sure { "?." } else { "" }
}

/// `try { block } finally { finally }` ([`Block::chain_in_order`]), with the names either binds
/// declared before it, each `let`: they are read below it too.
fn try_finally(block: Vec<Stmt>, finally: Vec<Stmt>) -> (Vec<Stmt>, Stmt) {
    let mut lets = Vec::new();
    let mut hoist = |mut s: Stmt| -> Option<Stmt> {
        while let Some(rest) = s.text.strip_prefix("let ") {
            let (name, after) = rest.split_once('\n').unwrap_or((rest, ""));
            if !is_identifier(name) {
                break;
            }
            lets.push(Stmt { text: format!("let {name}"), ..Default::default() });
            s.text = after.to_string();
        }
        if s.text.is_empty() && s.nodes.is_empty() && s.kids.is_empty() {
            return None;
        }
        if let Some(rest) = s.text.strip_prefix("const ")
            && let Some((name, _)) = rest.split_once(" = ")
            && is_identifier(name)
        {
            lets.push(Stmt { text: format!("let {name}"), ..Default::default() });
            s.text = rest.to_string();
        }
        Some(s)
    };
    let block: Vec<Stmt> = block.into_iter().filter_map(&mut hoist).collect();
    let finally: Vec<Stmt> = finally.into_iter().filter_map(&mut hoist).collect();
    let text = |ss: &[Stmt]| ss.iter().map(|s| s.text.clone()).collect::<Vec<_>>().join("\n");
    let wrapped = format!("try {{\n{}\n}} finally {{\n{}\n}}", text(&block), text(&finally));
    (lets, Stmt { text: wrapped, kids: block.into_iter().chain(finally).collect(), ..Default::default() })
}

/// Whether `b` declares a name `s` assigns (`let rec_result` for `rec_result = rec("a")`): a
/// `let` of no value, which the layout writes apart from the line that gives it one.
fn declared_for(b: &Stmt, s: &Stmt) -> bool {
    fn assigns(s: &Stmt, name: &str) -> bool {
        s.text.match_indices(&format!("{name} = ")).any(|(at, _)| !s.text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '.')) || s.kids.iter().any(|k| assigns(k, name))
    }
    b.nodes.is_empty() && b.kids.is_empty() && b.text.strip_prefix("let ").is_some_and(|name| is_identifier(name) && assigns(s, name))
}

/// Whether `s` is a JavaScript identifier, as the printer writes them (ASCII).
fn is_identifier(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// `s` made an identifier: `postman-echo` is `postman_echo`.
fn identifier(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) { format!("_{out}") } else { out }
}

/// Whether the lowering keeps `name` for itself, a leaf's or a keyword, so a TypeScript name for
/// it is known there with an underscore after it (ts.rs `local_name`).
fn taken(name: &str) -> bool {
    RESERVED.contains(&name) || interface_of(alias(name)).is_some() || templates::is_template(name)
}

/// The name the lowering knows a TypeScript binding `ts` by.
fn local_name(ts: &str) -> String {
    if taken(ts) { format!("{ts}_") } else { ts.to_string() }
}

/// The TypeScript name for a lowering's name: `json_`, the lowering's for `json`, is `json`.
fn ts_name(name: &str) -> String {
    match name.strip_suffix('_') {
        Some(word) if taken(word) => word.to_string(),
        _ => name.to_string(),
    }
}

/// The name a function's parameter goes by for its port: the port's, but `x` for a keyword's
/// `x_` (ts.rs `port_name` adds the underscore back).
fn param_name(port: &str) -> String {
    match port.strip_suffix('_') {
        Some(word) if RESERVED.contains(&word) && word != "in" && word != "out" => word.to_string(),
        _ => port.to_string(),
    }
}

/// How many inputs a higher-order leaf takes before the values its function uses from around
/// it: `fold` its start and the list, the others the list.
fn leaf_inputs(leaf: &str) -> usize {
    interface_of(leaf).map_or(1, |u| u.inputs.len())
}

/// The port ts.rs gives a parameter named `ts`.
fn port_of(ts: &str) -> String {
    if RESERVED.contains(&ts) && ts != "in" && ts != "out" { format!("{ts}_") } else { ts.to_string() }
}

/// A text in double quotes.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A text part of a template literal.
fn template_text(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => out.push_str("\\`"),
            '\\' => out.push_str("\\\\"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// A record's key as written: bare when a word, else quoted (`"$set"` too, as the samples write
/// a document's operators).
fn key(k: &str) -> String {
    if is_identifier(k) && !k.contains('$') { k.to_string() } else { quote(k) }
}

/// `key: value`, or `key` alone when the value is the name the key says.
fn field(k: &str, v: &str) -> String {
    if is_identifier(k) && v == k { v.to_string() } else { format!("{}: {v}", key(k)) }
}

/// Whether `text` is a finite number as JavaScript spells it (`holon_core::number_text`), the
/// one spelling ts.rs reads a number literal back to: `0.5`, `1000`, `-2.5`, `1e+21`; not `.5`,
/// `0.10` or `1e3`, which it reads as `0.5`, `0.1` and `1000`, so a value spelled so stays a
/// call that keeps it as it is.
fn is_number(text: &str) -> bool {
    text.parse::<f64>().is_ok_and(|n| n.is_finite() && holon_core::number_text(n) == text)
}

/// A number literal with its precedence: a negative one is a unary minus.
fn number(text: &str) -> (String, u8) {
    (text.to_string(), if text.starts_with('-') { UNARY } else { ATOM })
}

/// A param's value as a call gives it: a number or a boolean bare, as the lowering reads either
/// back to the same text, else quoted.
fn param_value(v: &str) -> String {
    if is_number(v) || v == "true" || v == "false" { v.to_string() } else { quote(v) }
}

/// A JSON text as a TypeScript literal, when the lowering writes it back to the same text (keys
/// sorted, compact, numbers as they are); `None` otherwise, or for a `null`, which TypeScript has
/// no value for here.
fn json_literal(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if serde_json::to_string(&v).ok()? != text {
        return None;
    }
    fn render(v: &serde_json::Value) -> Option<String> {
        Some(match v {
            serde_json::Value::Null => return None,
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Number(n) => {
                let t = n.to_string();
                if !is_number(&t) || n.as_f64().is_none_or(|f| f.abs() >= 1e15) {
                    return None;
                }
                t
            }
            serde_json::Value::String(s) => quote(s),
            serde_json::Value::Array(items) => format!("[{}]", items.iter().map(render).collect::<Option<Vec<_>>>()?.join(", ")),
            serde_json::Value::Object(fields) if fields.is_empty() => "{}".into(),
            serde_json::Value::Object(fields) => {
                let parts = fields.iter().map(|(k, v)| Some(format!("{}: {}", key(k), render(v)?))).collect::<Option<Vec<_>>>()?;
                format!("{{ {} }}", parts.join(", "))
            }
        })
    }
    render(&v)
}

/// A `const` or `default` literal from its frozen type and value, or `None` when it has no
/// literal TypeScript reads back the same.
fn literal(ty: &str, value: &str) -> Option<(String, u8)> {
    match ty {
        "Number" => is_number(value).then(|| number(value)),
        "Text" => Some((quote(value), ATOM)),
        "Boolean" => (value == "true" || value == "false").then(|| (value.to_string(), ATOM)),
        "Json" => json_literal(value).map(|l| (l, ATOM)),
        _ => None,
    }
}

/// A number of seconds as a duration: `90` is `90s`, `3600` is `1h`.
fn duration(seconds: u64) -> String {
    [(86400, 'd'), (3600, 'h'), (60, 'm')].iter().find(|(unit, _)| seconds.is_multiple_of(*unit)).map(|(unit, c)| format!("{}{c}", seconds / unit)).unwrap_or_else(|| format!("{seconds}s"))
}

/// A handler's options as its call's last argument: `, { resumes: "paid", log: "lazy" }`, the
/// log level only when it isn't strict, the default.
fn options(options: &[(&str, &str)]) -> String {
    let set: Vec<String> = options.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}: {}", quote(v))).collect();
    if set.is_empty() { String::new() } else { format!(", {{ {} }}", set.join(", ")) }
}

/// A log level as a handler's option: nothing for strict.
fn log_option(log: &str) -> &'static str {
    match holon_core::LogLevel::parse(log) {
        Some(holon_core::LogLevel::Strict) | None => "",
        Some(level) => level.word(),
    }
}

/// The secret an optional consent names (`SecretRead("receipt_key")`), when the text can import
/// it optional; any other consent has no TypeScript form.
fn optional_secret(o: &str) -> Option<&str> {
    o.strip_prefix("SecretRead(\"").and_then(|rest| rest.strip_suffix("\")")).filter(|name| is_identifier(name))
}

/// Whether a match's pattern value prints as a literal TypeScript reads back to the same pattern.
fn pattern_literal(ty: &str, value: &str) -> Option<String> {
    match ty {
        "Number" | "Text" | "Boolean" => literal(ty, value).map(|(t, _)| t),
        _ => None,
    }
}

/// A value's source within a block.
#[derive(Clone, Debug, PartialEq)]
enum Src {
    Node { id: String, output: String },
    /// A function's input, by its port.
    In(String),
}

/// A wire within a block: its source, and the node and input it feeds.
type BlockWire = (Src, String, String);

/// A block's wires looked up by the steps they join, indexed once per list instead of scanned
/// once per step: a scan per step made a block's printing grow with its steps times its wires.
/// Each lookup gives exactly what the scan it stands for gave, in the list's order.
struct Wired<'w> {
    wires: &'w [BlockWire],
    /// Each step's wires out (a step's output their source), by index, in the list's order.
    from: HashMap<&'w str, Vec<usize>>,
    /// Each step's wires in, by index, in the list's order.
    to: HashMap<&'w str, Vec<usize>>,
}

impl<'w> Wired<'w> {
    fn new(wires: &'w [BlockWire]) -> Wired<'w> {
        let mut from: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut to: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (src, t, _)) in wires.iter().enumerate() {
            if let Src::Node { id, .. } = src {
                from.entry(id.as_str()).or_default().push(i);
            }
            to.entry(t.as_str()).or_default().push(i);
        }
        #[cfg(test)]
        WIRE_LOOKUPS.with(|c| c.set(c.get() + wires.len()));
        Wired { wires, from, to }
    }

    /// The wires out of step `id`, in the list's order: `wires.iter().filter(|(s, _, _)|
    /// matches!(s, Src::Node { id: f, .. } if f == id))`.
    fn from<'s>(&'s self, id: &str) -> impl Iterator<Item = &'w BlockWire> + use<'s, 'w> {
        let wires = self.wires;
        self.from.get(id).map_or(&[][..], Vec::as_slice).iter().map(move |&i| &wires[i])
    }

    /// The wires into step `id`, in the list's order: `wires.iter().filter(|(_, t, _)| t == id)`.
    fn to<'s>(&'s self, id: &str) -> impl Iterator<Item = &'w BlockWire> + use<'s, 'w> {
        let wires = self.wires;
        self.to.get(id).map_or(&[][..], Vec::as_slice).iter().map(move |&i| &wires[i])
    }

    /// What feeds `to`'s `input`: the LAST such wire, as `wires.iter().rev().find(..)` found it (a
    /// holon's boundary is listed as its node first, then as the port, and the last one counts).
    fn last_into(&self, to: &str, input: &str) -> Option<&'w Src> {
        let wires = self.wires;
        self.to.get(to)?.iter().rev().map(|&i| &wires[i]).find(|(_, _, i)| i == input).map(|(s, _, _)| s)
    }
}

/// The flow's nodes by id, and its wires by the steps they join: made once per writing of the
/// handlers (`items`), not once per handler, which looked through the whole flow each.
struct FlowIndex<'d> {
    by_id: HashMap<&'d str, &'d Node>,
    /// Each step's wires, in or out, by their place in the flow's list.
    touching: HashMap<&'d str, Vec<usize>>,
}

impl<'d> FlowIndex<'d> {
    fn new(doc: &'d FlowDocument) -> FlowIndex<'d> {
        let by_id = doc.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut touching: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, w) in doc.edges.iter().enumerate() {
            touching.entry(w.source.as_str()).or_default().push(i);
            if w.target != w.source {
                touching.entry(w.target.as_str()).or_default().push(i);
            }
        }
        FlowIndex { by_id, touching }
    }

    /// The wires of the block made of `node_ids`, in the flow's order: those with an end at one
    /// of its steps. A wire with neither end there joins no step of the block: what the block's
    /// writing looks up, it looks up by its own steps (each wire into or out of one is here, in
    /// the same order), so leaving the others out changes nothing it finds.
    fn wires(&self, doc: &FlowDocument, node_ids: &[String]) -> Vec<BlockWire> {
        let mut at: Vec<usize> = node_ids.iter().filter_map(|id| self.touching.get(id.as_str())).flatten().copied().collect();
        at.sort_unstable();
        at.dedup();
        at.into_iter()
            .map(|i| {
                let w = &doc.edges[i];
                (Src::Node { id: w.source.clone(), output: w.output().to_string() }, w.target.clone(), w.input().to_string())
            })
            .collect()
    }
}

#[cfg(test)]
thread_local! {
    /// How many wires the printer's blocks indexed ([`Wired::new`]), summed: the measure of the
    /// work a print does per wire, for `a_print_looks_at_each_wire_a_few_times`.
    static WIRE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `src` is a block's reach, through the guards that hold it: its handler's trigger (a
/// request, a tick, a file, a message, an event, an action's input) or a function's. What a link
/// of the chain holds (lower.rs `link`, `guard(!has_value(failed), reach)`) is one; a value held
/// to a read not failing in a `try` (ts.rs `go_on_if_arrived`, S2 step 4) is a value, not one.
/// Followed through every guard, however many: a route links each line past every step above it
/// that can fail, one guard each, so the guards a step is held by grow with the handler. (Until
/// stage 3 step 6 they were followed 256 deep, and a handler past 256 such steps, 86 lines of
/// `a * 2 + req.json.k` once a calculation could fail, was written as another flow.) A guard met
/// twice is a loop a rewired canvas can make, which reaches nothing.
fn reaches(src: &Src, by_id: &HashMap<&str, &Node>, wires: &Wired) -> bool {
    reaches_kept(src, by_id, wires, &mut HashMap::new())
}

/// [`reaches`], each guard's answer kept in `kept` for the next ask over the same wires. A
/// route's links each hold the one above (`guard(!has_value(failed), link)`), so asked of every
/// link alone the walk went back up the chain each time: the chain's length squared in all,
/// 200 lines of `a * 2 + req.json.k` asking it over 2 million times (stage 3's printer speed
/// step). A guard on a walk that met a guard twice reaches nothing, as that guard's own walk would
/// meet it again.
fn reaches_kept(src: &Src, by_id: &HashMap<&str, &Node>, wires: &Wired, kept: &mut HashMap<String, bool>) -> bool {
    let into = |to: &str, input: &str| wires.last_into(to, input);
    let mut at = src;
    let mut seen: HashSet<&str> = HashSet::new();
    let mut walked: Vec<&str> = Vec::new();
    let answer = loop {
        match at {
            Src::In(p) => break p == TRIGGER,
            Src::Node { id, output } => {
                if id == crate::composites::BOUNDARY_IN {
                    break output == TRIGGER;
                }
                let Some(n) = by_id.get(id.as_str()) else { break false };
                if n.data.body == PlacedBody::Primitive && n.data.name == "guard" {
                    if let Some(&known) = kept.get(id.as_str()) {
                        break known;
                    }
                    if !seen.insert(id.as_str()) {
                        break false;
                    }
                    walked.push(id.as_str());
                    let Some(v) = into(id, "value") else { break false };
                    at = v;
                    continue;
                }
                break match output.as_str() {
                    "request" => n.is_template("request") || n.is_template("websocket"),
                    "now" => n.is_template("every"),
                    "file" => n.is_template("on_file"),
                    "message" => n.is_template("on_mail") || n.is_template("on_queue"),
                    "event" => n.is_template("on_feed"),
                    "input" => n.is_template("action"),
                    _ => false,
                };
            }
        }
    };
    kept.extend(walked.into_iter().map(|g| (g.to_string(), answer)));
    answer
}

/// Steps the text leaves out, each with the step whose line it is on, if any (`place_beside`).
type Beside = Vec<(String, Option<String>)>;

/// A connected set of nodes printed as one block: a handler's, or a function's.
struct Group<'g> {
    nodes: Vec<&'g Node>,
    /// Each node's place in `nodes`, for [`Self::node`]: looked up by id in every question.
    at: HashMap<String, usize>,
    incoming: HashMap<(String, String), Src>,
    /// Who reads each step, from `incoming`: `(to, input, output)` in the order of `to` and
    /// `input` ([`Self::uses`]), gathered once rather than looked for in every wire per question.
    read_by: HashMap<String, Vec<(String, String, String)>>,
    consumers: HashMap<(String, String), usize>,
    /// Boundary outputs: `(node, output, port)`.
    outs: Vec<(String, String, String)>,
    order: Vec<String>,
    /// The nodes tied to their block's trigger, which the text doesn't write.
    block_tied: HashSet<String>,
    /// The nodes left out that the text writes with another: each, with the node whose line it
    /// is on (`place_beside`).
    beside: Beside,
    /// The calls placed in a branch of a choice whose tie went with the branch's (`taken_chain`):
    /// written in the branch, inline, though what they make leaves by an output too.
    in_arm: HashSet<String>,
    /// Of those, what the tests of the branches each is placed in test (`tested`): the tests
    /// themselves and what they are made of, for the block to write each in no branch it isn't
    /// placed in ([`Block::lift_out_of_branches`]). Not a `?.`'s test: its chain says it.
    arm_tests: HashMap<String, Vec<Src>>,
    /// S2: the steps that can fail whose failure nothing answers (`failed` read by nothing): in a
    /// handler or a function, where one outside a `try` ends its lines (lower.rs `chain_past`),
    /// each is written in a `try` of its own, `let p` and `try { p = JSON.parse(t) } catch {}`,
    /// where it must be: every handler and function reads each failure outside a `try` (a route's
    /// answer, a function's `failed` output, another handler's `uncaught` step, 2f), so one read
    /// by nothing was caught.
    caught: HashSet<String>,
    chain: Chain,
    /// S2 2e: the steps that can fail whose failure is read (what `catch (e)` binds, lower.rs
    /// `caught`): each written in a `try` of its own, its failure given a name in the catch,
    /// `try { p = JSON.parse(t) } catch (e) { failure = e }`.
    read_failure: HashSet<String>,
    /// The reads reached only where what a `?.` before them in their chain reads is there
    /// (lower.rs `taken_there`, `a?.b.c`'s `.c`): written after that chain as it is. Any other read
    /// of such a chain is written after it in parentheses, `(o?.size).n`, which JavaScript reads
    /// wherever the line is.
    shorted: HashSet<String>,
}

/// The reads in `nodes` whose trigger is held where a value is there, `guard(x === x, …)` among
/// the branches it is taken in (lower.rs `taken_there`): what follows a `?.` in a chain.
fn shorted(nodes: &[&Node], wires: &[BlockWire]) -> HashSet<String> {
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), *n)).collect();
    let wired = Wired::new(wires);
    let leaf = |id: &str, name: &str| by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    let there = |id: &str| leaf(id, "equals") && wired.last_into(id, "a").is_some() && wired.last_into(id, "a") == wired.last_into(id, "b");
    nodes
        .iter()
        .filter(|n| n.data.body == PlacedBody::Primitive && holon_core::is_part_read(&n.data.name) && n.param("missing") != "nothing")
        .filter(|n| {
            let (mut todo, mut seen) = (vec![wired.last_into(&n.id, TRIGGER).cloned()], 0);
            while let Some(at) = todo.pop() {
                let Some(Src::Node { id, .. }) = at else { continue };
                seen += 1;
                if seen > 16 || !leaf(&id, "guard") {
                    continue;
                }
                let cond = wired.last_into(&id, "cond").cloned();
                if matches!(&cond, Some(Src::Node { id: c, .. }) if there(c)) {
                    return true;
                }
                todo.extend([cond, wired.last_into(&id, "value").cloned()]);
            }
            false
        })
        .map(|n| n.id.clone())
        .collect()
}

/// Whether `text` is a chain with a `?.` in it, outside brackets and quotes (`a?.b`, `a?.[k].c`,
/// not `f(a?.b)` or `(a?.b)`): a read written after it is read only where the `?.` read
/// something.
fn optional_chain(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let (mut depth, mut quote, mut i) = (0i32, None, 0);
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(_) if c == '\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                '?' if depth == 0 && chars.get(i + 1) == Some(&'.') && !chars.get(i + 2).is_some_and(|c| c.is_ascii_digit()) => return true,
                _ => {}
            },
        }
        i += 1;
    }
    false
}

impl<'g> Group<'g> {
    /// `keep`: steps placed in a branch that keep their tie, written in an `if` of their own
    /// (`without_block_ties`): those a first writing of the block put on a line of their own.
    fn new(nodes: Vec<&'g Node>, wires: Vec<BlockWire>, outs: Vec<(String, String, String)>, keep: &HashSet<String>) -> Group<'g> {
        // The steps whose failure a wire reads, gathered once rather than looked for per step.
        let failure_read: HashSet<&str> = wires
            .iter()
            .filter_map(|(s, _, _)| match s {
                Src::Node { id, output } if output == holon_core::FAILED => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let caught: HashSet<String> = nodes
            .iter()
            .filter(|n| fails_on_reach(n))
            .filter(|n| !failure_read.contains(n.id.as_str()))
            .filter(|n| !outs.iter().any(|(id, output, _)| *id == n.id && output == holon_core::FAILED))
            .map(|n| n.id.clone())
            .collect();
        let shorted = shorted(&nodes, &wires);
        let (nodes, wires, block_tied, beside, (in_arm, arm_tests), chain) = without_block_ties(nodes, wires, &outs, keep);
        // What reads a failure once the chain, the respond's and the function's are gone: what
        // `catch (e)` binds (2e).
        // (The function's `failed` output is read past the block, not in it.)
        // (As sets: whether any of the nodes has the id, and whether any with the id fails when
        // reached, as the scans of the nodes asked it.)
        let ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let failing: HashSet<&str> = nodes.iter().filter(|n| fails_on_reach(n)).map(|n| n.id.as_str()).collect();
        let read_failure: HashSet<String> = wires
            .iter()
            .filter(|(_, to, _)| ids.contains(to.as_str()))
            .filter_map(|(s, _, _)| match s {
                Src::Node { id, output } if output == holon_core::FAILED && failing.contains(id.as_str()) => Some(id.clone()),
                _ => None,
            })
            .collect();
        let mut caught = caught;
        caught.extend(read_failure.iter().cloned());
        let mut incoming = HashMap::new();
        let mut consumers: HashMap<(String, String), usize> = HashMap::new();
        let mut edges: Vec<(String, String)> = Vec::new();
        for (src, to, input) in wires {
            if !ids.contains(to.as_str()) {
                continue;
            }
            if let Src::Node { id, output } = &src {
                if !ids.contains(id.as_str()) {
                    continue;
                }
                *consumers.entry((id.clone(), output.clone())).or_default() += 1;
                edges.push((id.clone(), to.clone()));
            }
            incoming.insert((to, input), src);
        }
        // A function's failure handed out by `failed` is read past the block, not in it (2b): a
        // step whose failure leaves so is used once, by what reads its value.
        for (id, output, _) in outs.iter().filter(|(_, output, port)| !(output == holon_core::FAILED && port == holon_core::FAILED)) {
            *consumers.entry((id.clone(), output.clone())).or_default() += 1;
        }
        // Kahn's order, ties by the nodes' own order: of the nodes ready, the first in the nodes'
        // order (a heap, as the ready list sorted again for each node taken gave it).
        //
        // With `chained`, a step tied past the k-th step that can fail comes after the first k
        // (`Chain`): the links that said so are gone with the chain, and the nodes' own order
        // needn't say it (a list method in an `if` is placed after the `if`'s tie, below the lines
        // after the `if`, S2 3). Where that would close a loop (a rewired canvas), the wires' order
        // alone. A node tied at k waits until every step on the chain at k or above is taken,
        // counted depth by depth: as an edge from each such step to each such node, 200 lines of
        // `a * 2 + req.json.k` made a million edges (the printer speed step). The nodes ready are
        // the same at each turn, so the order is. A step tied at or past its own place waits for
        // the others by edges of its own, as it can't wait for itself.
        let index: HashMap<&str, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
        let kahn = |edges: &[(String, String)], chained: bool| {
            let n = nodes.len();
            let mut indeg = vec![0usize; n];
            let mut succ: Vec<Vec<usize>> = vec![vec![]; n];
            let mut pairs: Vec<(usize, usize)> = edges.iter().map(|(from, to)| (index[from.as_str()], index[to.as_str()])).collect();
            // Each step on the chain's depth, the steps left at each depth, and each node waiting
            // for the depths at or above its tie, by its tie.
            let mut depth_of: Vec<Option<usize>> = vec![None; n];
            let mut left: BTreeMap<usize, usize> = BTreeMap::new();
            let mut tied: Vec<(usize, usize)> = Vec::new();
            let mut waits = vec![false; n];
            if chained {
                for (step, &s) in &chain.step_at {
                    if let Some(&i) = index.get(step.as_str()) {
                        depth_of[i] = Some(s);
                        *left.entry(s).or_default() += 1;
                    }
                }
                for (id, &t) in &chain.tie_at {
                    let Some(&v) = index.get(id.as_str()) else { continue };
                    if depth_of[v].is_some_and(|s| s <= t) {
                        pairs.extend(chain.step_at.iter().filter(|(step, s)| **s <= t && *step != id).filter_map(|(step, _)| index.get(step.as_str())).map(|&u| (u, v)));
                    } else if left.range(..=t).next().is_some() {
                        waits[v] = true;
                        tied.push((t, v));
                    }
                }
                tied.sort_unstable();
            }
            for (f, t) in pairs {
                indeg[t] += 1;
                succ[f].push(t);
            }
            let mut ready: BinaryHeap<Reverse<usize>> = (0..n).filter(|&i| indeg[i] == 0 && !waits[i]).map(Reverse).collect();
            let (mut order, mut released) = (Vec::with_capacity(n), 0);
            loop {
                let first_left = left.keys().next().copied();
                while released < tied.len() && first_left.is_none_or(|d| tied[released].0 < d) {
                    let v = tied[released].1;
                    waits[v] = false;
                    if indeg[v] == 0 {
                        ready.push(Reverse(v));
                    }
                    released += 1;
                }
                let Some(Reverse(i)) = ready.pop() else { break };
                order.push(nodes[i].id.clone());
                if let Some(s) = depth_of[i]
                    && let Some(c) = left.get_mut(&s)
                {
                    *c -= 1;
                    if *c == 0 {
                        left.remove(&s);
                    }
                }
                for &s in &succ[i] {
                    indeg[s] -= 1;
                    if indeg[s] == 0 && !waits[s] {
                        ready.push(Reverse(s));
                    }
                }
            }
            order
        };
        let order = match kahn(&edges, true) {
            order if order.len() == nodes.len() => order,
            _ => kahn(&edges, false),
        };
        let mut read_by: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
        for ((to, input), src) in &incoming {
            if let Src::Node { id, output } = src {
                read_by.entry(id.clone()).or_default().push((to.clone(), input.clone(), output.clone()));
            }
        }
        for readers in read_by.values_mut() {
            readers.sort();
        }
        let at = nodes.iter().enumerate().map(|(i, n)| (n.id.clone(), i)).collect();
        Group { nodes, at, incoming, read_by, consumers, outs, order, block_tied, beside, in_arm, arm_tests, caught, chain, read_failure, shorted }
    }

    fn node(&self, id: &str) -> &'g Node {
        self.node_at(id).expect("a node of the group")
    }

    fn node_at(&self, id: &str) -> Option<&'g Node> {
        self.at.get(id).map(|&i| self.nodes[i])
    }

    fn consumed(&self, id: &str, output: &str) -> usize {
        self.consumers.get(&(id.to_string(), output.to_string())).copied().unwrap_or(0)
    }

    fn consumed_total(&self, node: &Node) -> usize {
        node.data.outputs.iter().map(|o| self.consumed(&node.id, &o.name)).sum()
    }

    /// Who reads `id`'s outputs: each consumer's node and input, in the order of their names
    /// (`incoming` is a map, walked in no order of its own: a print that took the first of these
    /// as it came gave another text or a refusal from one print to the next, S2 2h).
    fn uses(&self, id: &str) -> Vec<(&String, &String)> {
        self.reads(id, |_| true)
    }

    /// Who reads `id`'s value: [`Self::uses`] but for its failure, which only a `catch`, the
    /// chain or what answers it reads (S2), never where the value is written.
    fn value_uses(&self, id: &str) -> Vec<(&String, &String)> {
        self.reads(id, |output| output != holon_core::FAILED)
    }

    fn reads(&self, id: &str, of: impl Fn(&str) -> bool) -> Vec<(&String, &String)> {
        // Sorted by `to` then `input`, each pair once (`incoming`'s keys), so in the order a sort
        // of the pairs gives.
        self.read_by.get(id).map(|readers| readers.iter().filter(|(_, _, output)| of(output)).map(|(to, input, _)| (to, input)).collect()).unwrap_or_default()
    }
}

/// What [`without_block_ties`] gives: the nodes and wires left, the nodes whose ties went, where
/// each node that went stands (`Beside`), the calls tied in a branch, and the chain.
type Untied<'n> = (Vec<&'n Node>, Vec<BlockWire>, HashSet<String>, Beside, (HashSet<String>, HashMap<String, Vec<Src>>), Chain);

/// `nodes` and `wires` without the ties the text doesn't write: a trigger fed by its block's
/// trigger (a route's request, a clock's tick, a file handler's file, an action's input, a
/// function's own `trigger`, or the pass-through the lowering places when that feeds several,
/// which goes too, with its `true`). What's left on a trigger is written in an
/// `if (x !== undefined)`. Also the nodes whose ties went, and the ties of calls made in a branch
/// of a choice: lower.rs ties those where the branch is taken (`taken_chain`), and names their
/// answers among the function's outputs (`outs`), as it names those of the calls its statements
/// make.
fn without_block_ties<'n>(nodes: Vec<&'n Node>, wires: Vec<BlockWire>, outs: &[(String, String, String)], keep: &HashSet<String>) -> Untied<'n> {
    let (nodes, wires) = without_entered_holds(nodes, wires);
    let (nodes, wires, chain_held, left) = without_chain_holds(nodes, wires);
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), *n)).collect();
    // Up to the remap of the lists of waits below, these wires, looked up by step.
    let wired = Wired::new(&wires);
    // The last wire into an input is the one that counts, as `Group` keeps it: a holon's
    // boundary is listed as its node first, then as the port.
    let into = |to: &str, input: &str| wired.last_into(to, input);
    let own_trigger = |src: &Src| match src {
        Src::In(p) => p == TRIGGER,
        Src::Node { id, output } => id == crate::composites::BOUNDARY_IN && output == TRIGGER,
    };
    let passes_trigger = |id: &str| {
        let Some(n) = by_id.get(id) else { return false };
        let always = matches!(into(id, "cond"), Some(Src::Node { id: c, .. }) if by_id.get(c.as_str()).is_some_and(|c| c.data.name == "const" && c.param("type") == "Boolean" && c.param("value") == "true"));
        n.data.name == "guard" && always && into(id, "value").is_some_and(own_trigger)
    };
    let tie = |src: &Src, input: &str| {
        input == TRIGGER
            && (own_trigger(src)
                || matches!(src, Src::Node { id, output } if (output == "request" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("request") || n.is_template("websocket"))) || (output == "now" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("every"))) || (output == "file" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("on_file"))) || (output == "message" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("on_mail") || n.is_template("on_queue"))) || (output == "event" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("on_feed"))) || (output == "input" && by_id.get(id.as_str()).is_some_and(|n| n.is_template("action"))) || passes_trigger(id)))
    };
    // A pass-through that feeds only ties goes, with the `true` it holds; so does one that feeds
    // the chain's links too, `guard(!has_value(failed), t)` past a step that can fail in a
    // function, whose reach is its trigger (lower.rs `link`): the text says the chain by order,
    // and the links go with it.
    let chain_link = |id: &str| {
        by_id.get(id).is_some_and(|n| n.data.name == "guard")
            && matches!(into(id, "cond"), Some(Src::Node { id: not, .. }) if by_id.get(not.as_str()).is_some_and(|n| n.data.name == "not")
                && matches!(into(not, "v"), Some(Src::Node { id: has, .. }) if by_id.get(has.as_str()).is_some_and(|n| n.data.name == "has_value")
                    && matches!(into(has, "value"), Some(Src::Node { output, .. }) if output == holon_core::FAILED)))
    };
    let mut gone: HashSet<String> = HashSet::new();
    for n in &nodes {
        let feeds: Vec<&BlockWire> = wired.from(&n.id).collect();
        if passes_trigger(&n.id) && !feeds.is_empty() && feeds.iter().all(|(_, to, input)| input == TRIGGER || (input == "value" && chain_link(to))) {
            gone.insert(n.id.clone());
            if let Some(Src::Node { id: c, .. }) = into(&n.id, "cond")
                && wired.from(c).count() == 1
            {
                gone.insert(c.clone());
            }
        }
    }
    // The hold ts.rs `waited_on` binds after the waits in an action's body, which nothing reads:
    // `when(t, has_value(w))`, `t` the block's trigger and `w` what the wait gave, or past several
    // the list of what each gave. It keeps what follows each wait in the action; the text writes
    // that by order alone, so it goes, with its test.
    let feeds = |id: &str| wired.from(id).count();
    let leaf = |id: &str, name: &str| by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    let waits = |src: &Src| matches!(src, Src::Node { id, .. } if leaf(id, "await") || leaf(id, "approval"));
    // A list of what several waits gave, read by the hold's test alone: its id and its items in
    // the order of its inputs.
    let list_of_waits = |src: &Src| -> Option<(String, Vec<Src>)> {
        let Src::Node { id, .. } = src else { return None };
        let mut items: Vec<(&String, &Src)> = wired.to(id).map(|(s, _, input)| (input, s)).collect();
        items.sort_by(|x, y| x.0.cmp(y.0));
        (leaf(id, "list") && feeds(id) == 1 && items.len() >= 2 && items.iter().all(|(_, s)| waits(s))).then(|| (id.clone(), items.into_iter().map(|(_, s)| s.clone()).collect()))
    };
    for n in nodes.iter().filter(|n| leaf(&n.id, "guard") && feeds(&n.id) == 0) {
        let hold = || -> Option<Vec<String>> {
            let base = into(&n.id, "value")?;
            let Some(Src::Node { id: test, .. }) = into(&n.id, "cond") else { return None };
            let x = into(test, "value")?;
            let parts = leaf(test, "has_value") && feeds(test) == 1;
            let list = list_of_waits(x).map(|(l, _)| l);
            let tests = waits(x) || list.is_some();
            (tie(base, TRIGGER) && parts && tests).then(|| std::iter::once(test.clone()).chain(list).collect())
        };
        if let Some(parts) = hold() {
            gone.insert(n.id.clone());
            gone.extend(parts);
        }
    }
    // A function (or a list method whose function does something) placed in a branch of a choice
    // is tied where the branch is taken (lower.rs `taken_when`): `guard(taken, t)`, `t` the block's
    // trigger and `taken` the branches' tests, innermost first, `guard(c, c)` or `guard(c2,
    // guard(c1, c1))`. The text writes it by its place in the branch, so the tie goes; written
    // in the wrong place, the round trip refuses it.
    let taken_chain = |id: &str| -> Option<Vec<String>> {
        let mut ids = Vec::new();
        let mut at = id.to_string();
        loop {
            if !leaf(&at, "guard") || feeds(&at) != 1 {
                return None;
            }
            ids.push(at.clone());
            let (c, v) = (into(&at, "cond")?, into(&at, "value")?);
            if c == v {
                return Some(ids);
            }
            let Src::Node { id: next, .. } = v else { return None };
            at = next.clone();
        }
    };
    let mut in_arm: HashSet<String> = HashSet::new();
    // Each tie that goes, with the call it held: it is on that call's line (`place_beside`).
    let mut arm_gone: HashMap<String, String> = HashMap::new();
    // (A step in a branch below a step that can fail is tied where the branch is taken over the
    // block's reach, held to the chain, `when(has_value(link), guard(taken, reach))`, lower.rs
    // `tie`: the hold goes in `without_chain_holds`, and the tie is the one below.)
    // Each step placed in a branch whose tie may go (`taken_chain`), with that tie and the
    // branch's tests.
    let mut placed: Vec<(String, String, Vec<String>)> = Vec::new();
    for n in &nodes {
        if !n.data.inputs.iter().any(|p| p.name == TRIGGER) {
            continue;
        }
        let Some(Src::Node { id: g, .. }) = into(&n.id, TRIGGER) else { continue };
        // A function's own trigger, for any call; a handler's, or what a wait gave past it, for
        // a leaf's call (a start, a request), which the text writes in its branch, and for a call
        // of a function of the flow's giving one value read once (a `js()` call's): the text
        // writes it in its branch too, `c ? f(areas.list()) : x`, where it can (below).
        // A step that can fail once reached is one too (a read of a part, a list's method whose
        // function can fail: stage 3 step 4), `c ? xs.filter((x) => x.ok) : undefined`.
        let leaf_call = n.data.body == PlacedBody::Primitive && (CALLS.contains(&n.data.name.as_str()) || holon_core::reach_tied(&n.data.name) || fails_on_reach(n));
        let function = matches!(n.data.body, PlacedBody::Composite { .. })
            && value_outputs(&n.data) == 1
            && wired.from(&n.id).filter(|(s, _, _)| matches!(s, Src::Node { output, .. } if output != holon_core::FAILED)).count() == 1;
        let call = leaf_call || function;
        // Past several waits, what they gave is their list (ts.rs `Reader::waited`), read off
        // the last wait below.
        let waits_listed = |v: &Src| {
            let Src::Node { id, .. } = v else { return false };
            let items: Vec<&Src> = wired.to(id).map(|(s, _, _)| s).collect();
            leaf(id, "list") && items.len() >= 2 && items.iter().all(|s| waits(s))
        };
        // (A function's trigger read twice passes through one node the uses share, lower.rs
        // `connect`: `x?.a ?? keep(x)` in a function, its read reached by the trigger too, stage 3
        // step 4.)
        let passed = |v: &Src| own_trigger(v) || matches!(v, Src::Node { id, .. } if passes_trigger(id));
        if !leaf(g, "guard") || feeds(g) != 1 || !into(g, "value").is_some_and(|v| passed(v) || (call && (tie(v, TRIGGER) || waits(v) || waits_listed(v)))) {
            continue;
        }
        let Some(Src::Node { id: taken, .. }) = into(g, "cond") else { continue };
        // A read whose failure a `try` tests (ts.rs `caught`, its `reads`: `!has_value(failed)`
        // read by the try's test, not by a link of the chain) is written in a `try` of its own,
        // bound, its failure named (`Group::read_failure`, `binding`), with its tie as the `if`
        // it is made in: written inline in its branch, its failure was written as its value, the
        // read twice (S2 4, the grids' "in an if in a try").
        let tested_by_try = holon_core::is_read(&n.data.name)
            && wired.from(&n.id).any(|(s, to, _)| {
                matches!(s, Src::Node { output, .. } if output == holon_core::FAILED)
                    && leaf(to, "has_value")
                    && !wired.from(to).any(|(_, not, _)| leaf(not, "not") && wired.from(not).any(|(_, l, i)| i == "cond" && leaf(l, "guard")))
            });
        if tested_by_try {
            continue;
        }
        if let Some(chain) = taken_chain(taken) {
            placed.push((n.id.clone(), g.clone(), chain));
        }
    }
    // R194: a branch's steps are written in the branch, or each in an `if` of its own. The
    // lowering ties each step placed in a branch where the branch is taken, a tie of its own
    // (lower.rs `taken_between`). The text says that tie by the step's place inline in its branch,
    // or by an `if` of the step's own, `const guard = (c ? c : undefined) ? req : undefined` and
    // `if (guard !== undefined) …` (`ifs`), which reads back as the same tie. A step the block
    // can't write inline in its branch (bound on a line of its own, or its failure unnamed:
    // `Block::bound_in_arm`) keeps
    // its tie (`keep`, the block written again), and so does a step whose value goes into one that
    // keeps it: inline in its branch, its tie gone and written nowhere, it stood above that `if`
    // and read back as made whether the branch is taken or not (`c ? f(areas.list()) : x` read
    // `areas.list()` always).
    let mut keep_tie: HashSet<String> = placed.iter().map(|(id, _, _)| id.clone()).filter(|id| keep.contains(id)).collect();
    loop {
        let mut more = Vec::new();
        for (id, _, _) in placed.iter().filter(|(id, _, _)| !keep_tie.contains(id)) {
            // What its value folds into: through steps that compute, the first step that does
            // something (one with a trigger of its own) on each way.
            let (mut todo, mut seen, mut inline) = (vec![id.clone()], HashSet::new(), true);
            while let Some(at) = todo.pop() {
                for (s, to, _) in wired.from(&at) {
                    let Src::Node { output, .. } = s else { continue };
                    if output == holon_core::FAILED || !seen.insert(to.clone()) {
                        continue;
                    }
                    let Some(next) = by_id.get(to.as_str()) else { continue };
                    if !next.data.inputs.iter().any(|p| p.name == TRIGGER) {
                        todo.push(to.clone());
                        continue;
                    }
                    if keep_tie.contains(to) {
                        inline = false;
                    }
                }
            }
            if !inline {
                more.push(id.clone());
            }
        }
        if more.is_empty() {
            break;
        }
        keep_tie.extend(more);
    }
    // What a branch's test tests: the test, and what it is made of through the leaves the
    // lowering makes a tie's test of (lower.rs `taken_when`'s callers): a `?:`'s test or its
    // `!(c ?? false)`, `!(a === a)` of what `??` reads first, the truth of what `&&` and `||` read
    // before the operand. The block finds the branch a piece would be written in by the same
    // values (`Block::branch_tests`).
    let tested = |c: &Src| -> Vec<Src> {
        let mut out: Vec<Src> = Vec::new();
        let mut todo = vec![c.clone()];
        while let Some(s) = todo.pop() {
            if out.len() > 32 || out.contains(&s) {
                continue;
            }
            out.push(s.clone());
            let Src::Node { id, .. } = &s else { continue };
            let Some(n) = by_id.get(id.as_str()).filter(|n| n.data.body == PlacedBody::Primitive) else { continue };
            match n.data.name.as_str() {
                "default" | "is_truthy" | "drop_null" => todo.extend(into(id, "value").cloned()),
                "not" => todo.extend(into(id, "v").cloned()),
                "equals" if into(id, "a") == into(id, "b") => todo.extend(into(id, "a").cloned()),
                "and" | "or" => todo.extend(n.data.inputs.iter().filter(|p| p.name != TRIGGER).filter_map(|p| into(id, &p.name).cloned())),
                _ => {}
            }
        }
        out
    };
    let mut arm_tests: HashMap<String, Vec<Src>> = HashMap::new();
    for (id, g, chain) in placed {
        if keep_tie.contains(&id) {
            continue;
        }
        // A `?.`'s test (`a === a`, lower.rs `taken_there`) is said by the chain the read is in.
        let there = |c: &Src| matches!(c, Src::Node { id: e, .. } if by_id.get(e.as_str()).is_some_and(|n| n.data.name == "equals") && into(e, "a").is_some() && into(e, "a") == into(e, "b"));
        let tests: Vec<Src> = chain.iter().filter_map(|t| into(t, "cond")).filter(|c| !there(c)).flat_map(tested).collect();
        arm_tests.insert(id.clone(), tests);
        for t in std::iter::once(g).chain(chain) {
            arm_gone.entry(t).or_insert_with(|| id.clone());
        }
        in_arm.insert(id);
    }
    // The tests only those ties read go with them (`a ?? f(x)`'s `!(a === a)`, `a || f(x)`'s
    // `!is_truthy(a)`): the text says them by the branch, and the lowering makes them again.
    let mut grew = !in_arm.is_empty();
    while grew {
        grew = false;
        for n in &nodes {
            if gone.contains(&n.id) || arm_gone.contains_key(&n.id) || n.data.body != PlacedBody::Primitive || n.data.inputs.iter().any(|p| p.name == TRIGGER) || n.data.outputs.iter().any(|o| o.ty == WType::Effect) {
                continue;
            }
            let reads: Vec<&BlockWire> = wired.from(&n.id).collect();
            let only_ties = !reads.is_empty() && reads.iter().all(|(_, to, _)| arm_gone.contains_key(to));
            if only_ties && !outs.iter().any(|(id, _, _)| *id == n.id) {
                let call = arm_gone[&reads[0].1].clone();
                arm_gone.insert(n.id.clone(), call);
                grew = true;
            }
        }
    }
    gone.extend(arm_gone.keys().cloned());
    // A pass-through of the trigger that fed a branch's tie gone with it goes now too, as above.
    for n in &nodes {
        let feeds: Vec<&BlockWire> = wired.from(&n.id).collect();
        if !gone.contains(&n.id) && passes_trigger(&n.id) && feeds.iter().any(|(_, to, _)| gone.contains(to)) && feeds.iter().all(|(_, to, input)| input == TRIGGER || (input == "value" && chain_link(to)) || gone.contains(to)) {
            gone.insert(n.id.clone());
            if let Some(Src::Node { id: c, .. }) = into(&n.id, "cond")
                && wired.from(c).count() == 1
            {
                gone.insert(c.clone());
            }
        }
    }
    // What follows several waits is tied to the list of what each gave, in order (ts.rs
    // `Reader::waited`): a trigger, the answer's test `has_value([a, b])` (the
    // list read once) or a value's held so, `same_value(l, l)`. The text writes it after the
    // last wait, by order alone, as it writes what follows one wait: each read of such a list is
    // read off the last wait, and the list goes.
    let listed = |id: &str| -> Option<Vec<Src>> {
        let mut items: Vec<(&String, &Src)> = wired.to(id).map(|(s, _, input)| (input, s)).collect();
        items.sort_by(|x, y| x.0.cmp(y.0));
        (leaf(id, "list") && !gone.contains(id) && items.len() >= 2 && items.iter().all(|(_, s)| waits(s))).then(|| items.into_iter().map(|(_, s)| s.clone()).collect())
    };
    let tests_lists = |test: &str| match (into(test, "a"), into(test, "b"), into(test, "value")) {
        (Some(Src::Node { id: a, .. }), Some(Src::Node { id: b, .. }), _) => leaf(test, "same_value") && listed(a).is_some() && listed(a) == listed(b),
        (_, _, Some(Src::Node { id: l, .. })) => leaf(test, "has_value") && listed(l).is_some(),
        _ => false,
    };
    let mut last_of: HashMap<String, Src> = HashMap::new();
    for n in &nodes {
        let Some(items) = listed(&n.id) else { continue };
        let reads: Vec<&BlockWire> = wired.from(&n.id).collect();
        // A branch's tie read it too (`arm_gone`), gone with it.
        if !reads.is_empty() && reads.iter().all(|(_, to, input)| input == TRIGGER || tests_lists(to) || gone.contains(to)) && reads.iter().any(|(_, to, _)| !gone.contains(to)) {
            last_of.insert(n.id.clone(), items.last().expect("two or more").clone());
        }
    }
    gone.extend(last_of.keys().cloned());
    // Each such list is on the line of the step that read it (`place_beside`).
    // In the order of their names, not the map's (S2 2h).
    // (The FIRST wire out of each, as `wires.iter().find(..)` gave it.)
    let mut beside: Beside = last_of.keys().map(|l| (l.clone(), wired.from(l).next().map(|(_, to, _)| to.clone()))).collect();
    beside.sort();
    let mut arm_ties: Vec<(String, String)> = arm_gone.into_iter().collect();
    arm_ties.sort();
    beside.extend(arm_ties.into_iter().map(|(id, call)| (id, Some(call))));
    let wires: Vec<BlockWire> = wires
        .iter()
        .map(|(s, to, input)| match s {
            Src::Node { id, .. } if last_of.contains_key(id) => (last_of[id].clone(), to.clone(), input.clone()),
            _ => (s.clone(), to.clone(), input.clone()),
        })
        .collect();
    // The wires past the remap, looked up by step: what reads them below (`reaches`, `answered`,
    // `lazy`, `answers`) read these, and what was defined above reads those before it.
    let later = Wired::new(&wires);
    // S2: past a step that can fail outside a `try`, the lines below are tied to the chain
    // (lower.rs `chain_past`), `guard(!has_value(failed), reach)` for each such step in turn; and
    // the respond takes the first failure that arrived (`failed`, through `coalesce`s). The text
    // writes both by order alone, as JavaScript's lines below a throw aren't run: they go, with
    // their tests, and a tie to one is the block's.
    let failed_out = |src: &Src| matches!(src, Src::Node { id, output } if output == holon_core::FAILED && by_id.get(id.as_str()).is_some_and(|n| fails_on_reach(n)));
    let link = |id: &str, kept: &mut HashMap<String, bool>| -> Option<[String; 3]> {
        if !leaf(id, "guard") {
            return None;
        }
        let Some(Src::Node { id: not, .. }) = into(id, "cond") else { return None };
        let Some(Src::Node { id: has, .. }) = into(not, "v") else { return None };
        (leaf(not, "not") && feeds(not) == 1 && leaf(has, "has_value") && feeds(has) == 1 && into(has, "value").is_some_and(failed_out) && into(id, "value").is_some_and(|v| reaches_kept(v, &by_id, &later, kept)))
            .then(|| [id.to_string(), not.clone(), has.clone()])
    };
    // Each node's link, found once: asked again below of each node and of each tie to one, it was
    // found again each time, and each time `reaches` walked back up the chain (the printer speed
    // step: the chain's length squared, then cubed).
    let link_of: HashMap<String, [String; 3]> = {
        let mut kept = HashMap::new();
        nodes.iter().filter_map(|n| link(&n.id, &mut kept).map(|l| (n.id.clone(), l))).collect()
    };
    let links: HashSet<String> = link_of.values().flatten().cloned().collect();
    let chained = |src: &Src| matches!(src, Src::Node { id, .. } if links.contains(id) && leaf(id, "guard"));
    // A link or a hold of the chain left read by nothing (`without_chain_holds`): it goes, and the
    // printer refuses the canvas (`Chain::leftover`).
    gone.extend(left.iter().flat_map(|(ids, _)| ids.iter().cloned()));
    let leftover: Option<String> = left.first().and_then(|(_, step)| by_id.get(step.as_str())).map(|s| s.data.name.clone());
    // The coalesces of failures: each of whose two sides is a step's failure or one of these. Found
    // from the first on, each new one asking only what reads it: a scan of every node for each
    // one found was the chain's length squared (the printer speed step).
    let of_failures = |id: &str, failures: &HashSet<String>| {
        let part = |s: Option<&Src>| s.is_some_and(|s| failed_out(s) || matches!(s, Src::Node { id, .. } if failures.contains(id)));
        leaf(id, "coalesce") && part(into(id, "a")) && part(into(id, "b"))
    };
    let mut failures: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = nodes.iter().filter(|n| of_failures(&n.id, &failures)).map(|n| n.id.clone()).collect();
    while let Some(f) = todo.pop() {
        if !failures.insert(f.clone()) {
            continue;
        }
        for (_, to, _) in wired.from(&f) {
            if !failures.contains(to) && of_failures(to, &failures) {
                todo.push(to.clone());
            }
        }
    }
    // What answers a handler's uncaught failure: a route's respond, through its `failed`, or
    // another handler's `uncaught` node (lower.rs `uncaught_exit`, 2f), which the text writes as
    // nothing: it goes, and the failures it takes are on no line.
    let takes_failure = |to: &str, input: &str| input == "failed" && by_id.get(to).is_some_and(|n| n.is_template("respond") || n.is_template("uncaught"));
    gone.extend(nodes.iter().filter(|n| n.is_template("uncaught")).map(|n| n.id.clone()));
    // Only those the respond takes or the function's `failed` output gives: one read otherwise
    // is what a `catch (e)` binds (lower.rs `caught`, 2e), written as the text reads it.
    // (Found back from what answers them, through the failures that lead there, once: walked from
    // each failure on, each walk went down the rest of the chain, its length squared.)
    let answered: HashSet<String> = {
        let answers_here = |id: &str| outs.iter().any(|(n, o, port)| n == id && o == "out" && port == holon_core::FAILED) || later.from(id).any(|(_, to, input)| takes_failure(to, input));
        let (mut found, mut todo): (HashSet<String>, Vec<String>) = (HashSet::new(), failures.iter().filter(|f| answers_here(f)).cloned().collect());
        while let Some(id) = todo.pop() {
            if !found.insert(id.clone()) {
                continue;
            }
            for (s, _, _) in later.to(&id) {
                if let Src::Node { id: from, .. } = s
                    && failures.contains(from)
                    && !found.contains(from)
                {
                    todo.push(from.clone());
                }
            }
        }
        found
    };
    let failures: HashSet<String> = failures.into_iter().filter(|f| answered.contains(f)).collect();
    gone.extend(links.iter().cloned());
    for (to, _, parts) in &chain_held {
        if parts.iter().all(|p| !gone.contains(p)) {
            beside.extend(parts.iter().map(|p| (p.clone(), Some(to.clone()))));
            gone.extend(parts.iter().cloned());
        }
    }
    // Each link is on the line of the step it holds to not failing; the failures the respond
    // takes, on the respond's (`place_beside`).
    for parts in nodes.iter().filter_map(|n| link_of.get(&n.id)) {
        let step = into(&parts[2], "value").and_then(|s| match s {
            Src::Node { id, .. } => Some(id.clone()),
            Src::In(_) => None,
        });
        beside.extend(parts.iter().map(|id| (id.clone(), step.clone())));
    }
    let mut failures: Vec<String> = failures.into_iter().collect();
    failures.sort();
    let answer = wires.iter().find(|(_, to, input)| input == "failed" && by_id.get(to.as_str()).is_some_and(|n| n.is_template("respond"))).map(|(_, to, _)| to.clone());
    for f in &failures {
        beside.push((f.clone(), answer.clone()));
    }
    gone.extend(failures);
    let answers_failure = |(_, to, input): &BlockWire| takes_failure(to, input);
    let tied_by_chain: Vec<String> = wires.iter().filter(|(s, _, i)| i == TRIGGER && chained(s)).map(|(_, to, _)| to.clone()).collect();
    let touches_gone = |(src, to, _): &BlockWire| gone.contains(to) || matches!(src, Src::Node { id, .. } if gone.contains(id));
    // A quiet read reached where what it reads came (`missing: nothing`, its trigger wired from
    // its first input's source: a template's reads, a streamed reply's status, lower.rs): no text
    // writes the tie, which the read itself says.
    let with_its_base = |(src, to, input): &BlockWire| {
        input == TRIGGER
            && by_id.get(to.as_str()).is_some_and(|n| n.data.body == PlacedBody::Primitive && holon_core::is_part_read(&n.data.name) && n.param("missing") == "nothing" && n.data.inputs.first().is_some_and(|first| into(to, &first.name) == Some(src)))
    };
    let kept: Vec<BlockWire> = wires.iter().filter(|w| !tie(&w.0, &w.2) && !with_its_base(w) && !touches_gone(w) && !answers_failure(w)).cloned().collect();
    // What a wait's value triggers is made when the run reaches it past the wait, as what the
    // block's trigger feeds is when the run starts.
    let own_or_passed = |s: &Src| own_trigger(s) || matches!(s, Src::Node { id, .. } if passes_trigger(id));
    let lazy = |id: &str| {
        by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && CALLS.contains(&n.data.name.as_str()))
            && later.to(id).any(|(s, _, i)| i == TRIGGER && own_or_passed(s))
            && !outs.iter().any(|(n, _, _)| n == id)
    };
    let mut tied: HashSet<String> = wires.iter().filter(|w| tie(&w.0, &w.2) || (w.2 == TRIGGER && waits(&w.0))).map(|w| w.1.clone()).filter(|id| !lazy(id)).collect();
    tied.extend(tied_by_chain);
    // Where each step stands on the chain, for the text's order to say it (`Chain`).
    let mut chain = Chain { leftover, ..Chain::default() };
    // A step that can fail outside a `try` with no line tied below it has no link (lower.rs
    // `link`, placed only where something ties to it), its failure leaving by what answers it: the
    // respond, through the failures it takes, or the function's `failed` output. It is on the
    // chain all the same: a line tied above it is written above it.
    let answers_here = |id: &str, output: &str| {
        outs.iter().any(|(n, o, port)| n == id && o == output && port == holon_core::FAILED)
            || later.from(id).any(|(s, to, input)| matches!(s, Src::Node { output: o, .. } if o == output) && takes_failure(to, input))
    };
    // The coalesces whose value reaches what answers it, through coalesces: found back from there
    // once, not walked down from each step that can fail, each walk the rest of the chain (the
    // printer speed step).
    let coalesces_answered: HashSet<&str> = {
        let (mut found, mut todo): (HashSet<&str>, Vec<&str>) = (HashSet::new(), nodes.iter().filter(|n| leaf(&n.id, "coalesce") && answers_here(&n.id, "out")).map(|n| n.id.as_str()).collect());
        while let Some(id) = todo.pop() {
            if !found.insert(id) {
                continue;
            }
            for (s, _, _) in later.to(id) {
                if let Src::Node { id: from, output } = s
                    && output == "out"
                    && leaf(from, "coalesce")
                    && !found.contains(from.as_str())
                {
                    todo.push(from.as_str());
                }
            }
        }
        found
    };
    let answers = |id: &str, output: &str| {
        answers_here(id, output) || later.from(id).any(|(s, to, _)| matches!(s, Src::Node { output: o, .. } if o == output) && coalesces_answered.contains(to.as_str()))
    };
    chain.answered = nodes.iter().filter(|n| fails_on_reach(n) && answers(&n.id, holon_core::FAILED)).map(|n| n.id.clone()).collect();
    {
        // How many links hold `id`: it and the links above it, each a link's value. Found once for
        // each link, from the one above it: walked up from each link and each tie to one, it
        // was the chain's length squared (the printer speed step).
        let mut depths: HashMap<&str, usize> = HashMap::new();
        for l in links.iter().filter(|id| leaf(id, "guard")) {
            let (mut at, mut up, mut on) = (l.as_str(), Vec::new(), HashSet::new());
            let mut d = loop {
                if let Some(&d) = depths.get(at) {
                    break d;
                }
                let link = links.contains(at) && leaf(at, "guard");
                if !link || !on.insert(at) {
                    break 0;
                }
                up.push(at);
                match into(at, "value") {
                    Some(Src::Node { id: v, .. }) => at = v.as_str(),
                    _ => break 0,
                }
            };
            for g in up.into_iter().rev() {
                d += 1;
                depths.insert(g, d);
            }
        }
        let depth = |id: &str| -> usize { depths.get(id).copied().unwrap_or(0) };
        // A step can have two links: a `finally`'s own, past which its lines below are (lower.rs
        // `Aside`), and the handler's, past the block's steps and the `finally`'s (stage 3 step
        // 4f). Its place is the furthest, the handler's, whatever order the set hands them out
        // in: the last one seen, it was one or the other from run to run.
        for l in links.iter().filter(|id| leaf(id, "guard")) {
            if let Some(Src::Node { id: not, .. }) = into(l, "cond")
                && let Some(Src::Node { id: has, .. }) = into(not, "v")
                && let Some(Src::Node { id: step, .. }) = into(has, "value")
            {
                let d = depth(l);
                chain.step_at.entry(step.clone()).and_modify(|at| *at = (*at).max(d)).or_insert(d);
            }
        }
        // A step tied to the block (0), to a link (its depth), or by an `if` under one,
        // `guard(c, link)`.
        // The furthest step on the chain whose value `src` strictly needs, through steps that give
        // nothing for nothing (lower.rs `needs_the_last_step`): a test made of a read is nothing
        // wherever the read failed, so what it ties is past the read without a hold of its own.
        let needs = |src: &Src, step_at: &HashMap<String, usize>| -> usize {
            let (mut todo, mut seen, mut far) = (vec![src.clone()], HashSet::new(), 0);
            while let Some(src) = todo.pop() {
                let Src::Node { id, output } = src else { continue };
                if output != holon_core::FAILED
                    && let Some(&k) = step_at.get(&id)
                {
                    far = far.max(k);
                    continue;
                }
                if !seen.insert(id.clone()) {
                    continue;
                }
                let inputs: &[&str] = match by_id.get(id.as_str()).filter(|n| n.data.body == PlacedBody::Primitive).map(|n| n.data.name.as_str()) {
                    Some("guard") => &["cond", "value"],
                    Some("equals" | "not_equals" | "less" | "greater" | "less_eq" | "greater_eq") => &["a", "b"],
                    Some("not") => &["v"],
                    Some("field") => &["record"],
                    _ => &[],
                };
                todo.extend(inputs.iter().filter_map(|i| into(&id, i).cloned()));
            }
            far
        };
        let tied_at = |s: &Src, step_at: &HashMap<String, usize>| match s {
            _ if tie(s, TRIGGER) => Some(0),
            // A value that is always there (a `const`, what a step a person moved onto its
            // handler's start is often wired from: `const c = true`) reaches what it ties where the
            // block starts. Untied, its line was written anywhere, below a step that can fail too,
            // and read back past it (stage 3 step 4 made `req.json.stop` one).
            Src::Node { id, .. } if leaf(id, "const") => Some(0),
            Src::Node { id, .. } if chained(s) => Some(depth(id)),
            Src::Node { id, .. } if leaf(id, "guard") && !links.contains(id) => match into(id, "value") {
                Some(v) if tie(v, TRIGGER) => Some(into(id, "cond").map_or(0, |c| needs(c, step_at))),
                Some(v @ Src::Node { id: l, .. }) if chained(v) => Some(into(id, "cond").map_or(0, |c| needs(c, step_at)).max(depth(l))),
                _ => None,
            },
            _ => None,
        };
        let linked = chain.step_at.clone();
        for (s, to, _) in wires.iter().filter(|(_, _, i)| i == TRIGGER) {
            if let Some(at) = tied_at(s, &linked) {
                chain.tie_at.insert(to.clone(), at);
            }
            if let Src::Node { id: l, .. } = s
                && chained(s)
                && let Some([_, _, has]) = link_of.get(l)
                && let Some(Src::Node { id: step, .. }) = into(has, "value")
            {
                chain.held_past.insert(to.clone(), step.clone());
            }
        }
        for (to, l, _) in &chain_held {
            chain.tie_at.insert(to.clone(), depth(l));
        }
        // A step on the chain with no link (a handler that answers no request places one only
        // where a line ties to it, lower.rs `link`) stands one past where it is tied
        // (`chain_in_order`): a test made of its value is past it as well, as the lowering leaves
        // it unheld (`needs_the_last_step`): `notes[k] === "v" && ping()` in a clock.
        let mut all = linked.clone();
        for n in &nodes {
            if chain.answered.contains(&n.id) && !all.contains_key(&n.id) {
                all.insert(n.id.clone(), chain.tie_at.get(&n.id).copied().unwrap_or(0) + 1);
            }
        }
        if all.len() > linked.len() {
            for (s, to, _) in wires.iter().filter(|(_, _, i)| i == TRIGGER) {
                if let Some(at) = tied_at(s, &all)
                    && chain.tie_at.get(to).is_some_and(|&was| at > was)
                {
                    chain.tie_at.insert(to.clone(), at);
                }
            }
        }
    }
    (nodes.into_iter().filter(|n| !gone.contains(&n.id)).collect(), kept, tied, beside, (in_arm, arm_tests), chain)
}

/// S2: whether `n` is a step that can fail once reached: a pure leaf of
/// [`holon_core::FAILS_WHEN_REACHED`], or a call of a function of the flow's whose failure leaves
/// by its `failed` output (lower.rs `uncaught_step`, 2b). A `===` placed with its failure is one
/// (`a === b`, stage 3 step 5): core's `fails_with` asks.
fn fails_on_reach(n: &Node) -> bool {
    match &n.data.body {
        // Or a call one of whose answers is a failure (2f: another flow's action, awaited).
        // Or a list's method whose function can fail, placed with `failed` (S2 3).
        PlacedBody::Primitive => holon_core::fails_with(&n.data.name, crate::wire::frozen_value(&n.data.params, "missing"), n.data.outputs.iter().any(|o| o.name == holon_core::FAILED)),
        PlacedBody::Composite { .. } => n.data.outputs.iter().any(|o| o.name == holon_core::FAILED),
        _ => false,
    }
}

/// S2: a handler's chain past its steps that can fail outside a `try` (lower.rs `chain_past`),
/// which the text says by order alone: a step on a line below the k-th such step is reached only
/// where none of the first k failed. The order written must say each tie: a step tied at depth k
/// is written after exactly k of them. One the order can't say (a doing step reached whatever a
/// step that can fail above it does, a canvas's independent pieces) is refused: independent pieces
/// wait for the piece rule (S2 step 7, `Promise.allSettled`).
#[derive(Default)]
struct Chain {
    /// Each step that can fail on the chain, with its place on it (1 for the first).
    step_at: HashMap<String, usize>,
    /// Each step tied to the block or to the chain, with how many of those steps it is past.
    tie_at: HashMap<String, usize>,
    /// Each step tied to a link, with the step that link holds to not failing: a `finally`'s own
    /// link counts from where the `finally` starts (lower.rs `Aside`), so its tie (`tie_at`)
    /// is not that step's place on the handler's chain (`step_at`), though it is past it alone.
    held_past: HashMap<String, String>,
    /// Each step that can fail whose failure leaves by what answers it (the respond, the
    /// function's `failed` output), linked or not: on the chain where nothing ties below it too.
    answered: HashSet<String>,
    /// A link or a hold of the chain no text makes, left on a canvas where a line was wired beside
    /// a step that can fail: that step's leaf, for the refusal ([`pieces_wait`]).
    leftover: Option<String>,
}

/// `block` without the steps `shared` names, its own and its lines': a link of the chain past a
/// step that can fail is each line's tied past it, the line holding the step's too (lower.rs
/// `stmt`: `state.f = JSON.parse(x)`'s write past its own parse), which no line makes for another.
fn without(block: &[Stmt], shared: &[String]) -> Vec<Stmt> {
    fn strip(s: &Stmt, shared: &[String]) -> Stmt {
        let mut s = s.clone();
        s.nodes.retain(|id| !shared.contains(id));
        s.kids = s.kids.iter().map(|k| strip(k, shared)).collect();
        s
    }
    block.iter().map(|s| strip(s, shared)).collect()
}

/// The printer's refusal of a canvas piece beside a step that can fail which no JavaScript text
/// writes: `what` is made whether or not `failing` above it fails.
fn pieces_wait(what: &str, failing: &str) -> String {
    format!(
        "{what} runs whether or not {failing} before it fails, and a line below one that fails isn't run: independent pieces wait for the piece rule (S2 step 7, Promise.allSettled), so wire it after {failing}, or leave {failing}'s failure unwired"
    )
}

/// `nodes` and `wires` of a function's body without the holds that tie what a statement's `after`
/// names to the call of the function being reached (lower.rs `entered`): `when(v, trigger ===
/// trigger)`, lowered `guard(same_value(t, t), v)` with `t` the function's own trigger (or the
/// pass-through the lowering places when that feeds several, `guard(true, t)`), read by triggers
/// alone. The text writes the call of a function as what reaches its body, so each trigger it fed
/// is fed `v`, and the hold goes, with its `same_value` once nothing else reads it.
fn without_entered_holds(nodes: Vec<&Node>, wires: Vec<BlockWire>) -> (Vec<&Node>, Vec<BlockWire>) {
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), *n)).collect();
    let wired = Wired::new(&wires);
    // The last wire into an input, as a scan from the end found it.
    let into = |to: &str, input: &str| wired.last_into(to, input);
    let leaf = |id: &str, name: &str| by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    let own_trigger = |src: &Src| match src {
        Src::In(p) => p == TRIGGER,
        Src::Node { id, output } => {
            (id == crate::composites::BOUNDARY_IN && output == TRIGGER)
                || (leaf(id, "guard")
                    && into(id, "value").is_some_and(|v| matches!(v, Src::In(p) if p == TRIGGER) || matches!(v, Src::Node { id, output } if id == crate::composites::BOUNDARY_IN && output == TRIGGER))
                    && matches!(into(id, "cond"), Some(Src::Node { id: c, .. }) if by_id.get(c.as_str()).is_some_and(|c| c.data.name == "const" && c.param("type") == "Boolean" && c.param("value") == "true")))
        }
    };
    let feeds = |id: &str| -> Vec<&BlockWire> { wired.from(id).collect() };
    let entered: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).filter(|id| leaf(id, "same_value") && into(id, "a").is_some_and(own_trigger) && into(id, "b").is_some_and(own_trigger)).collect();
    let holds: HashMap<String, Src> = nodes
        .iter()
        .filter(|n| leaf(&n.id, "guard") && matches!(into(&n.id, "cond"), Some(Src::Node { id, .. }) if entered.contains(id.as_str())))
        .filter(|n| {
            let f = feeds(&n.id);
            !f.is_empty() && f.iter().all(|(_, _, input)| input == TRIGGER)
        })
        .filter_map(|n| into(&n.id, "value").map(|v| (n.id.clone(), v.clone())))
        .collect();
    if holds.is_empty() {
        return (nodes, wires);
    }
    let wires: Vec<BlockWire> = wires
        .into_iter()
        .filter(|(_, to, _)| !holds.contains_key(to))
        .map(|(s, to, input)| match &s {
            Src::Node { id, .. } if holds.contains_key(id) => (holds[id].clone(), to, input),
            _ => (s, to, input),
        })
        .collect();
    let read = |id: &str| wires.iter().any(|(s, _, _)| matches!(s, Src::Node { id: from, .. } if from == id));
    let gone: HashSet<String> = holds.keys().cloned().chain(entered.iter().filter(|id| !read(id)).map(|id| id.to_string())).collect();
    let wires = wires.into_iter().filter(|(_, to, _)| !gone.contains(to)).collect();
    (nodes.into_iter().filter(|n| !gone.contains(&n.id)).collect(), wires)
}

/// `nodes` and `wires` without the holds that tie what a statement's `after` names (a wait's
/// value, the `x` of an `if (x !== undefined)`) to the chain past a step that can fail (lower.rs
/// `stmt_tied`, 2b): `when(has_value(link), v)`, a guard whose test is `has_value` of a chain's
/// link, read by nothing else. The text says the chain by order alone, so each trigger it fed is
/// fed `v`, and the hold goes with its `has_value`; each such trigger, with the link it was held
/// to, for the chain's order (`Chain::tie_at`).
/// The hold and its test stay among the nodes, to go with the chain (`without_block_ties`), each
/// with the first trigger it fed, on whose line they are.
type ChainHeld = Vec<(String, String, [String; 2])>;

/// What [`without_chain_holds`] finds left: each link or hold of the chain read by nothing that no
/// text makes, its nodes and the step that can fail it holds to.
type Left = Vec<(Vec<String>, String)>;

fn without_chain_holds(nodes: Vec<&Node>, wires: Vec<BlockWire>) -> (Vec<&Node>, Vec<BlockWire>, ChainHeld, Left) {
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), *n)).collect();
    let wired = Wired::new(&wires);
    // The last wire into an input, as a scan from the end found it.
    let into = |to: &str, input: &str| wired.last_into(to, input);
    let leaf = |id: &str, name: &str| by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    let feeds = |id: &str| wired.from(id).count();
    let failed = |src: &Src| matches!(src, Src::Node { id, output } if output == holon_core::FAILED && by_id.get(id.as_str()).is_some_and(|n| fails_on_reach(n)));
    let link = |id: &str| {
        leaf(id, "guard")
            && matches!(into(id, "cond"), Some(Src::Node { id: not, .. }) if leaf(not, "not") && matches!(into(not, "v"), Some(Src::Node { id: has, .. }) if leaf(has, "has_value") && into(has, "value").is_some_and(failed)))
            && into(id, "value").is_some_and(|v| reaches(v, &by_id, &wired))
    };
    // A link or a hold read by nothing that no text makes: a hold `when(has_value(link), v)` is
    // placed only for what it ties, and a link outside an HTTP route only where a line below ties
    // to it (lower.rs `link`; a route places each at once). One is left on a canvas where a line
    // tied past a step that can fail was wired beside it instead: the text has no line for it, so
    // the printer refuses it (`Chain::leftover`) rather than write another flow.
    let route = nodes.iter().any(|n| n.is_template("request"));
    let step_of = |l: &str| -> Option<String> {
        let Some(Src::Node { id: not, .. }) = into(l, "cond") else { return None };
        let Some(Src::Node { id: has, .. }) = into(not, "v") else { return None };
        match into(has, "value") {
            Some(Src::Node { id, .. }) => Some(id.clone()),
            _ => None,
        }
    };
    let mut left: Left = Vec::new();
    for n in nodes.iter().filter(|n| leaf(&n.id, "guard") && feeds(&n.id) == 0) {
        let held_to = match into(&n.id, "cond") {
            Some(Src::Node { id: has, .. }) if leaf(has, "has_value") && feeds(has) == 1 => match into(has, "value") {
                Some(Src::Node { id: l, .. }) if link(l) => Some((vec![n.id.clone(), has.clone()], l.clone())),
                _ => None,
            },
            _ => None,
        };
        let found = held_to.or_else(|| (!route && link(&n.id)).then(|| (vec![], n.id.clone())));
        if let Some((ids, l)) = found
            && let Some(step) = step_of(&l)
        {
            left.push((ids, step));
        }
    }
    // A guard whose readers are triggers alone, its test not a `has_value` (a branch's tie).
    let arm_tie = |id: &str| {
        leaf(id, "guard")
            && !matches!(into(id, "cond"), Some(Src::Node { id: c, .. }) if leaf(c, "has_value"))
            && feeds(id) > 0
            && wired.from(id).all(|(_, _, i)| i == TRIGGER)
    };
    let mut holds: HashMap<String, (Src, String, String)> = HashMap::new();
    for n in &nodes {
        if !leaf(&n.id, "guard") {
            continue;
        }
        let Some(Src::Node { id: has, .. }) = into(&n.id, "cond") else { continue };
        let Some(Src::Node { id: l, .. }) = into(has, "value") else { continue };
        // Read by triggers, or as the reach of a branch's tie, `guard(taken, hold)`, which feeds
        // triggers alone: a step in a branch below a step that can fail, past a wait (lower.rs
        // `taken_when` over the held reach). The text says both by place: the branch, and the
        // order.
        let all_triggers = wired.from(&n.id).all(|(_, to, i)| i == TRIGGER || (i == "value" && arm_tie(to)));
        // One read by nothing isn't a hold the text made (`Chain::leftover`): it stays as it is.
        if leaf(has, "has_value") && feeds(has) == 1 && link(l) && all_triggers && feeds(&n.id) > 0
            && let Some(v) = into(&n.id, "value")
        {
            holds.insert(n.id.clone(), (v.clone(), has.clone(), l.clone()));
        }
    }
    if holds.is_empty() {
        return (nodes, wires, vec![], left);
    }
    let mut held: ChainHeld = Vec::new();
    // What a branch's tie triggers: the steps the held reach stands for, through it.
    let tied_by = |g: &str| -> Vec<String> { wired.from(g).filter(|(_, _, i)| i == TRIGGER).map(|(_, to, _)| to.clone()).collect() };
    let wires: Vec<BlockWire> = wires
        .iter()
        .filter(|(_, to, _)| !holds.contains_key(to) && !holds.values().any(|(_, has, _)| has == to))
        .map(|(s, to, input)| match s {
            Src::Node { id, .. } if holds.contains_key(id) => {
                let (v, has, l) = &holds[id];
                let steps = if input == "value" && arm_tie(to) { tied_by(to) } else { vec![to.clone()] };
                for step in steps {
                    held.push((step, l.clone(), [id.clone(), has.clone()]));
                }
                (v.clone(), to.clone(), input.clone())
            }
            _ => (s.clone(), to.clone(), input.clone()),
        })
        .collect();
    (nodes, wires, held, left)
}

/// Whether an action's body answers before its first wait: its hold (ts.rs `waited_on`) is held to
/// the returns not taken, a guard read by nothing whose test isn't the hold's and whose value is
/// the hold, `when(<input>, has_value(w))`. The text says that with a row of `if (test) return
/// value` right above the wait ([`early_answers`]).
fn returns_before_a_wait(nodes: &[&Node], wires: &[BlockWire]) -> bool {
    // The leaves among the nodes, each id with every leaf's name it is given: whether any node
    // with that id is that leaf, as a scan of the nodes asked it.
    let mut leaves: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in nodes.iter().filter(|n| n.data.body == PlacedBody::Primitive) {
        leaves.entry(n.id.as_str()).or_default().push(n.data.name.as_str());
    }
    let leaf = |id: &str, name: &str| leaves.get(id).is_some_and(|names| names.contains(&name));
    let wired = Wired::new(wires);
    // The last wire into an input, as a scan from the end found it.
    let into = |to: &str, input: &str| {
        wired.last_into(to, input).and_then(|s| match s {
            Src::Node { id, .. } => Some(id.as_str()),
            Src::In(_) => None,
        })
    };
    let read = |id: &str| wired.from(id).next().is_some();
    let hold = |h: &str| {
        leaf(h, "guard")
            && into(h, "cond").is_some_and(|d| leaf(d, "has_value") && into(d, "value").is_some_and(|a| leaf(a, "await") || leaf(a, "approval") || leaf(a, "list")))
    };
    nodes.iter().any(|g| leaf(&g.id, "guard") && !read(&g.id) && into(&g.id, "cond").is_some_and(|c| !leaf(c, "has_value")) && into(&g.id, "value").is_some_and(hold))
}

/// What an action's body answers before its first wait, taken out of its graph: the rest prints as
/// an action that waits, and each answer is written back as `if (test) return value` right above
/// the wait, the one form ts.rs reads there (`early_row`).
///
/// ts.rs writes such a return in several places, each a plain shape of `t`, the return's test (a
/// condition bound under a hidden name, which the text can't read again), and `!t` (`!t1 && !t2 &&
/// …` past several, `L` below), what holds where none was taken:
/// - the answer, `t ? v : (<the rest> when !t)`, lowered `coalesce(guard(t, v), guard(!(t ?? false),
///   guard(!t, <the rest>)))`; a `return` with no value, `<the rest> when !t`; the rest the next
///   answer's, the last the waited answer (`waited_answer`);
/// - the hold, `when(<the hold>, L)`;
/// - a call's trigger past the wait, `when(<the wait>, L)`, joined with its branch's conditions
///   (`L && c`);
/// - a value written, `when(v, L)`, and a key written again, `L ? v : <before>`.
///
/// Each is taken back to what the text without the returns gives (`L` dropped; `L ? v : …` is
/// `v`, the value before it written nowhere: ts.rs refuses a key written above the row and again
/// below it), and what is taken out goes on the line of what read it: the return's own step, `v`
/// where `t` holds, on its `if`'s, the answer's on the last `return`'s, the hold's on none. Anything
/// that still reads `t` reads a value the text names (`const big = …`, `if (big) return …`); whether
/// the whole is a flow the text writes, the action read back from its text says ([`same_actions`]).
struct EarlyAnswers {
    /// A stand-in step for each `if (test) return value`, in the order written (`cond` its test,
    /// `value` its value, none for `return` alone), with the step that gives the value where the
    /// test holds.
    stand_ins: Vec<(Node, Option<String>)>,
    /// A branch's `and` that had the returns not taken gathered into it, with what it tests alone.
    remade: Vec<Node>,
    wires: Vec<BlockWire>,
    /// The steps taken out, each with the step on whose line it is written (none: on no line).
    gone: Beside,
    /// The first wait: the stand-ins go just before it, so the row is written there. Before the
    /// rest of a handler that doesn't wait, the first of `past`, else its answer.
    before: String,
    /// Before the rest: the steps past the rows, which the returns not taken tied.
    past: Vec<String>,
    /// Written before the rest of a handler that doesn't wait ([`early_answers`]'s `rest`).
    rest: bool,
    /// Each step taken out for another, and that other.
    renamed: Vec<(String, String)>,
    /// Before the rest: the steps tied where their statement is.
    on_its_line: HashSet<String>,
    /// The handler's answer.
    answer: String,
    /// The writes past the wait whose value (a delete's key) isn't held to the returns not taken:
    /// written by method (`marks.put(k, v)`), which ts.rs ties by its trigger alone, where the
    /// assignment form (`marks[k] = v`) would read back with its value held too.
    methods: HashSet<String>,
}

/// A stand-in's template: no step of the flow's, only where an `if (test) return value` is written.
/// Its name holds a space, which no leaf's, template's or function's name does, and each stand-in
/// is known by its own id (made fresh against the flow's ids), never by how an id starts.
const EARLY_RETURN: &str = "early return";

/// Each step the text leaves out (`gone`) put on the statement of the step it goes with, so it is
/// on that line: explain reads what a line did by the steps on it. One that goes with none is on
/// no line.
fn place_beside(body: &mut [Stmt], gone: &[(String, Option<String>)]) {
    fn find<'s>(body: &'s mut [Stmt], id: &str) -> Option<&'s mut Stmt> {
        for s in body.iter_mut() {
            if s.nodes.iter().any(|n| n == id) {
                return Some(s);
            }
            if let Some(k) = find(&mut s.kids, id) {
                return Some(k);
            }
        }
        None
    }
    for (id, anchor) in gone {
        if let Some(s) = anchor.as_deref().and_then(|a| find(body, a)) {
            s.nodes.push(id.clone());
        }
    }
}

/// Whether the answer of the handler `nodes` (wired by `wires`) opens as a row of returns would
/// ([`early_answers`]): `guard(!t, …)`, or `coalesce(guard(t, v), guard(!(t ?? false), …))`. A
/// look at two or three steps, so a handler that can't have one costs nothing more (taken apart
/// whole, the steps of a big one took a fifth of its writing).
fn may_answer_early(nodes: &[&Node], wires: &[BlockWire]) -> bool {
    let Some(respond) = nodes.iter().find(|n| n.is_template("respond")) else { return false };
    let from = |to: &str, input: &str| {
        wires.iter().rev().find(|(_, t, i)| t == to && i == input).and_then(|(s, _, _)| match s {
            Src::Node { id, .. } => nodes.iter().find(|n| n.id == *id).copied(),
            _ => None,
        })
    };
    let is = |n: Option<&Node>, name: &str| n.is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    let Some(c) = from(&respond.id, "body") else { return false };
    match c.data.name.as_str() {
        "guard" if c.data.body == PlacedBody::Primitive => is(from(&c.id, "cond"), "not"),
        "coalesce" if c.data.body == PlacedBody::Primitive => from(&c.id, "b").is_some_and(|g| is(Some(g), "guard") && from(&g.id, "cond").is_some_and(|n| is(Some(n), "not") && is(from(&n.id, "v"), "default"))),
        _ => false,
    }
}

/// `rest`: the returns before the rest of a handler that doesn't wait (a route's, an action's with
/// no wait, stage 3 step 4b), written as rows of `if (test) return value` above the first step
/// the returns not taken tie, where ts.rs reads them so: each such step past the rows, tied to
/// the handler's start. Else the returns before an action's first wait, right above it.
fn early_answers(nodes: &[&Node], wires: &[BlockWire], rest: bool) -> Result<EarlyAnswers, String> {
    let ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let wires: Vec<BlockWire> = wires.iter().filter(|(_, to, _)| ids.contains(to.as_str())).cloned().collect();
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), *n)).collect();
    let leaf = |id: &str, name: &str| by_id.get(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == name);
    // The wires by where they go and by what they come from, once: asked of each wire again, a
    // test read by many ties (a big handler's) took the handler's writing a fifth longer.
    let mut fed: HashMap<(&str, &str), &Src> = HashMap::new();
    let mut read_from: HashMap<&str, Vec<&BlockWire>> = HashMap::new();
    for w in &wires {
        fed.insert((w.1.as_str(), w.2.as_str()), &w.0);
        if let Src::Node { id, .. } = &w.0 {
            read_from.entry(id.as_str()).or_default().push(w);
        }
    }
    let into = |to: &str, input: &str| fed.get(&(to, input)).map(|s| (*s).clone());
    let node_into = |to: &str, input: &str| match into(to, input) {
        Some(Src::Node { id, .. }) => Some(id),
        _ => None,
    };
    let readers = |id: &str| -> Vec<String> { read_from.get(id).map(|ws| ws.iter().map(|(_, to, _)| to.clone()).collect()).unwrap_or_default() };
    let once = |id: &str| readers(id).len() == 1;
    // A test's `not` read by the answer's guard and, besides, by the guards that tie the reads
    // below it to where they are reached (S2 4; each read of a part, stage 3 step 4), each a guard
    // with it as its condition: those ties are written by the place of the read.
    let once_but_ties = |id: &str| {
        let rs = readers(id);
        rs.len() == 1 || (rs.len() >= 2 && rs.iter().all(|r| leaf(r, "guard") && node_into(r, "cond").as_deref() == Some(id)))
    };
    let no =|id: &str| leaf(id, "default") && by_id[id].param("type") == "Boolean" && by_id[id].param("value") == "false";
    let waits = |s: &Src| matches!(s, Src::Node { id, .. } if leaf(id, "await") || leaf(id, "approval"));
    let items = |id: &str| -> Vec<Src> {
        let mut xs: Vec<(String, Src)> = wires.iter().filter(|(_, to, _)| to == id).map(|(s, _, i)| (i.clone(), s.clone())).collect();
        xs.sort_by(|a, b| a.0.cmp(&b.0));
        xs.into_iter().map(|(_, s)| s).collect()
    };
    let waits_list = |s: &Src| matches!(s, Src::Node { id, .. } if leaf(id, "list") && { let xs = items(id); xs.len() >= 2 && xs.iter().all(&waits) });
    // `when(value, has_value(w))`, `w` what the waits gave: the answer once they are answered.
    let waited = |id: &str| {
        leaf(id, "guard")
            && node_into(id, "cond").is_some_and(|d| leaf(&d, "has_value") && into(&d, "value").is_some_and(|x| waits(&x) || waits_list(&x)))
    };
    let respond = nodes.iter().find(|n| n.is_template("respond")).ok_or("it has no answer")?;
    let before = nodes.iter().find(|n| leaf(&n.id, "await") || leaf(&n.id, "approval")).map(|n| n.id.clone());
    let mut before = match (before, rest) {
        (Some(_), true) => return Err("it waits".into()),
        (Some(w), false) => w,
        (None, false) => return Err("it has no wait".into()),
        // Where the rows go is found below, by the steps they hold.
        (None, true) => respond.id.clone(),
    };
    let not_of = |id: &str| -> Option<Src> { (leaf(id, "not") && once_but_ties(id)).then(|| into(id, "v")).flatten() };
    // `t ? v : (<the rest> when !t)`, lowered `coalesce(guard(t, v), guard(!(t ?? false),
    // guard(!t, <the rest>)))`: its test, its value, the guard giving the value, the rest, and its
    // other steps.
    let shaped = |c: &str| -> Option<(Src, Src, String, Src, [String; 6])> {
        if !(leaf(c, "coalesce") && once(c)) {
            return None;
        }
        let (g1, g2) = (node_into(c, "a")?, node_into(c, "b")?);
        let (t, v) = (into(&g1, "cond")?, into(&g1, "value")?);
        let n2 = node_into(&g2, "cond")?;
        let d2 = (leaf(&n2, "not") && once_but_ties(&n2)).then(|| node_into(&n2, "v")).flatten()?;
        let g3 = node_into(&g2, "value")?;
        let n3 = node_into(&g3, "cond")?;
        let ok = leaf(&g1, "guard") && once(&g1) && leaf(&g2, "guard") && once(&g2) && no(&d2) && once(&d2) && into(&d2, "value").as_ref() == Some(&t) && leaf(&g3, "guard") && once(&g3) && not_of(&n3).as_ref() == Some(&t);
        let rest = into(&g3, "value")?;
        ok.then(|| (t, v, g1, rest, [c.to_string(), g2, n2, d2, g3, n3]))
    };
    // The answers, the outermost first: each its test, its value and the step giving it there.
    let mut rows: Vec<(Src, Option<Src>, Option<String>)> = Vec::new();
    let mut chain: Vec<String> = Vec::new();
    let mut at = into(&respond.id, "body").ok_or("its answer has no value")?;
    // Before the rest, the returns end where the answer stops choosing that way: what is left is
    // the last `return`'s.
    loop {
        let Src::Node { id: c, .. } = at.clone() else {
            if rest {
                break;
            }
            return Err("its answer isn't one the text writes".into());
        };
        if !rest && waited(&c) {
            break;
        }
        if let Some((t, v, g1, next, steps)) = shaped(&c) {
            at = next;
            rows.push((t, Some(v), Some(g1)));
            chain.extend(steps);
            continue;
        }
        if leaf(&c, "coalesce") && once(&c) && !rest {
            return Err("its answer isn't one the text writes".into());
        }
        if leaf(&c, "guard") && once(&c)
            && let Some(n) = node_into(&c, "cond")
            && let Some(t) = not_of(&n)
        {
            at = into(&c, "value").ok_or("its answer isn't one the text writes")?;
            rows.push((t, None, None));
            chain.extend([c, n]);
            continue;
        }
        if rest {
            break;
        }
        return Err("its answer isn't one the text writes".into());
    }
    if rows.is_empty() {
        return Err("its answer doesn't choose before the wait".into());
    }
    // A route's statuses, where its answers' differ, chosen as its bodies are, on the same tests:
    // each row's, and the last `return`'s.
    let mut statuses: Vec<Option<Src>> = vec![None; rows.len()];
    let mut status_chain: Vec<String> = Vec::new();
    let mut status_at: Option<Src> = None;
    if rest && respond.param("status_input") == "true" {
        let mut st = into(&respond.id, "status").ok_or("its status has no value")?;
        for (i, (t, _, _)) in rows.iter().enumerate() {
            let Src::Node { id: c, .. } = st.clone() else { return Err("its status isn't chosen as its answer is".into()) };
            let Some((_, s, g1, next, steps)) = shaped(&c).filter(|(ts, ..)| ts == t) else { return Err("its status isn't chosen as its answer is".into()) };
            statuses[i] = Some(s);
            status_chain.push(g1);
            status_chain.extend(steps);
            st = next;
        }
        status_at = Some(st);
    }
    if rest && respond.param("headers") == "true" {
        return Err("its headers are chosen too".into());
    }
    let tests: Vec<Src> = rows.iter().map(|(t, _, _)| t.clone()).collect();
    let k = tests.len();
    // An `and`'s operands, in the order written.
    let operands = |id: &str| -> Option<Vec<Src>> { by_id[id].data.inputs.iter().map(|p| into(id, &p.name)).collect() };
    // `!t1`, `!t2`, … over the tests in order: their steps.
    let nots = |xs: &[Src]| -> Option<Vec<String>> {
        xs.iter()
            .zip(&tests)
            .map(|(s, t)| match s {
                Src::Node { id, .. } if leaf(id, "not") && into(id, "v").as_ref() == Some(t) => Some(id.clone()),
                // `!(t ?? false)`, the answer's last arm's test: what ties a read in that arm to
                // where its `return` is reached reads it too (S2 4). Its `default` is the
                // answer's, taken out with it.
                Src::Node { id, .. } if leaf(id, "not") && node_into(id, "v").is_some_and(|d| no(&d) && into(&d, "value").as_ref() == Some(t)) => Some(id.clone()),
                _ => None,
            })
            .collect()
    };
    // `L`, `!t1 && … && !tk`, as ts.rs joins the returns not taken: `!t1` alone, else one `and`
    // (lower gathers a chain of `&&` into one step). Its steps.
    let l = |s: &Src| -> Option<Vec<String>> {
        let Src::Node { id, .. } = s else { return None };
        if k == 1 {
            return nots(std::slice::from_ref(s));
        }
        let xs = operands(id).filter(|xs| leaf(id, "and") && xs.len() == k)?;
        let mut steps = nots(&xs)?;
        steps.push(id.clone());
        Some(steps)
    };
    // `!t1 && … && !tj`, j < k: the returns above a later row not taken, as ts.rs joins them,
    // which tie a read in that row's test (`if (order.amount < 0) return …` third, stage 3 step
    // 4). Its steps. (`!t1` alone is [`one_not`]'s, below.)
    let above = |s: &Src| -> Option<Vec<String>> {
        let Src::Node { id, .. } = s else { return None };
        let xs = operands(id).filter(|xs| leaf(id, "and") && xs.len() >= 2 && xs.len() < k)?;
        let mut steps = nots(&xs)?;
        steps.push(id.clone());
        Some(steps)
    };
    let mut instead: HashMap<String, Src> = HashMap::new();
    let mut taken: HashSet<String> = chain.iter().cloned().chain(rows.iter().filter_map(|(_, _, g)| g.clone())).chain(status_chain.iter().cloned()).collect();
    instead.insert(chain[0].clone(), at.clone());
    if let (Some(head), Some(last)) = (status_chain.get(1), &status_at) {
        instead.insert(head.clone(), last.clone());
    }
    let named = |name: &str| -> Vec<String> { nodes.iter().filter(|n| leaf(&n.id, name)).map(|n| n.id.clone()).collect() };
    // `L ? v : <before>`, a key written again: `coalesce(guard(L, v), guard(!(L ?? false), <before>))`.
    for id in named("coalesce") {
        if taken.contains(&id) {
            continue;
        }
        let n = by_id[id.as_str()];
        let (Some(ga), Some(gb)) = (node_into(&n.id, "a"), node_into(&n.id, "b")) else { continue };
        let Some(la) = into(&ga, "cond").and_then(|c| l(&c)) else { continue };
        let Some(nb) = node_into(&gb, "cond").filter(|x| leaf(x, "not")) else { continue };
        let Some(db) = node_into(&nb, "v").filter(|d| no(d)) else { continue };
        let Some(lb) = into(&db, "value").and_then(|c| l(&c)) else { continue };
        if !(leaf(&ga, "guard") && leaf(&gb, "guard") && once(&ga) && once(&gb) && once(&nb) && once(&db)) {
            continue;
        }
        instead.insert(n.id.clone(), into(&ga, "value").ok_or("a value written isn't one the text writes")?);
        taken.extend([n.id.clone(), ga, gb, nb, db]);
        taken.extend(la);
        taken.extend(lb);
    }
    // `L && c`, a branch's condition past the returns: `c`. Gathered with it into one `and`
    // (`!t1 && … && !tk && x && y`), the `and` is kept with what the branch tests alone.
    let mut remade: Vec<(Node, Vec<BlockWire>)> = Vec::new();
    for id in named("and") {
        if taken.contains(&id) {
            continue;
        }
        let Some(xs) = operands(&id) else { continue };
        let (steps, rest) = match xs.first().and_then(&l) {
            Some(steps) => (steps, xs[1..].to_vec()),
            None if k > 1 && xs.len() > k => match nots(&xs[..k]) {
                Some(steps) => (steps, xs[k..].to_vec()),
                None => continue,
            },
            None => continue,
        };
        if rest.is_empty() {
            continue;
        }
        taken.extend(steps);
        if let [c] = rest.as_slice() {
            instead.insert(id.clone(), c.clone());
            taken.insert(id);
            continue;
        }
        let mut and = by_id[id.as_str()].clone();
        and.data.inputs.truncate(rest.len());
        let ws = rest.into_iter().zip(&and.data.inputs).map(|(s, p)| (s, id.clone(), p.name.clone())).collect();
        remade.push((and, ws));
    }
    // `when(true, L)` on a wait's trigger: the wait is reached where no return above it was taken
    // (ts.rs `reach_wait`), and so is a read in a later return's test (stage 3 step 4). The text
    // writes that by the place below the returns, so the tie is the action's own, as a step's
    // tied to its start (`without_block_ties`).
    // A route's start is its request's: a step past the rows is tied to it, as one with no return
    // above it is.
    let start = nodes
        .iter()
        .find(|n| n.is_template("action"))
        .map(|n| Src::Node { id: n.id.clone(), output: "input".into() })
        .or_else(|| rest.then(|| nodes.iter().find(|n| n.is_template("request")).map(|n| Src::Node { id: n.id.clone(), output: "request".into() })).flatten());
    let always = |s: &Src| matches!(s, Src::Node { id, .. } if leaf(id, "const") && by_id[id.as_str()].param("type") == "Boolean" && by_id[id.as_str()].param("value") == "true");
    let read_by = |id: &str| -> Vec<&BlockWire> { read_from.get(id).cloned().unwrap_or_default() };
    // (Or the operators, comparisons and calculations, reached as reads are: stage 3 steps 5, 6.)
    let waits_on = |read: &[&BlockWire]| {
        !read.is_empty()
            && read.iter().all(|(_, to, input)| {
                input == TRIGGER && (leaf(to, "await") || leaf(to, "approval") || by_id.get(to.as_str()).is_some_and(|n| n.data.body == PlacedBody::Primitive && (holon_core::is_part_read(&n.data.name) || holon_core::is_operator(&n.data.name))))
            })
    };
    // Read by the waits (or the reads), or past a step that can fail above them by the chain's
    // hold on them, `when(has_value(link), …)` (lower.rs `tie`), which goes with the chain
    // (`without_chain_holds`).
    let ties_waits = |id: &str| {
        let read = read_by(id);
        waits_on(&read)
            || !read.is_empty()
                && read.iter().all(|(_, to, input)| input == "value" && leaf(to, "guard") && node_into(to, "cond").is_some_and(|c| leaf(&c, "has_value")) && waits_on(&read_by(to)))
    };
    // `!t` or `!(t ?? false)` over one test `t` of the returns: a link of what ties a read in the
    // answer past the wait to where its `return` is reached (S2 4), one guard per return not
    // taken, each on its own test. Its steps.
    let one_not = |s: &Src| -> Option<Vec<String>> {
        let Src::Node { id, .. } = s else { return None };
        if !leaf(id, "not") {
            return None;
        }
        let v = into(id, "v")?;
        let of_test = tests.contains(&v) || matches!(&v, Src::Node { id: d, .. } if no(d) && into(d, "value").is_some_and(|t| tests.contains(&t)));
        of_test.then(|| vec![id.clone()])
    };
    // A read in a value held to the returns not taken (`marks[k] = ok.method` past the wait, the
    // value `when(v, L)`, stage 3 step 4) is tied where that branch is taken over the line's reach,
    // `guard(guard(L, L), reach)` (lower.rs `taken_when`): the text writes it on its line, so the
    // tie is the reach.
    // An arm taken within an arm (the last `return`'s, past its test and the one above it: `!(t ??
    // false)` over `guard(!t, !t)`) is `guard(N1, guard(N2, … guard(Nk, Nk)))`: its steps. Before
    // the rest, an arm within the last `return`'s (a `switch`'s case's: `guard(N1, guard(N2,
    // guard(c, c)))`) is that arm below the rows: its steps, and that arm.
    let arm_steps = |arm: &str, taken: &HashSet<String>| -> Option<(Vec<String>, Option<Src>)> {
        let mut steps = Vec::new();
        let mut at = arm.to_string();
        // Two levels a return: `!(t ?? false)` over `!t`.
        for _ in 0..=2 * tests.len() {
            if !(leaf(&at, "guard") && once(&at) && !taken.contains(&at)) {
                return None;
            }
            let (c, v) = (into(&at, "cond")?, into(&at, "value")?);
            let Some(nots) = l(&c).or_else(|| one_not(&c)) else {
                return (rest && !steps.is_empty()).then(|| (steps, Some(Src::Node { id: at.clone(), output: "out".into() })));
            };
            steps.extend(nots);
            steps.push(at.clone());
            if c == v {
                return Some((steps, None));
            }
            let Src::Node { id, .. } = v else { return None };
            at = id;
        }
        None
    };
    for id in named("guard") {
        if taken.contains(&id) {
            continue;
        }
        let Some(arm) = node_into(&id, "cond") else { continue };
        let Some((steps, within)) = arm_steps(&arm, &taken) else { continue };
        match within {
            Some(inner) => {
                instead.insert(arm, inner);
            }
            None => {
                let reach = into(&id, "value").ok_or("a value isn't one the text writes")?;
                instead.insert(id.clone(), reach);
                taken.insert(id);
            }
        }
        taken.extend(steps);
    }
    // Before the rest, the steps tied where their statement is: each on a line of its own.
    let mut on_its_line: HashSet<String> = HashSet::new();
    // `when(x, L)`: `x`. The hold among them, read by nothing.
    for id in named("guard") {
        if taken.contains(&id) {
            continue;
        }
        let Some(steps) = into(&id, "cond").and_then(|c| l(&c).or_else(|| one_not(&c)).or_else(|| above(&c))) else { continue };
        let value = into(&id, "value").ok_or("a value isn't one the text writes")?;
        // Before the rest, `when(true, L)` on the triggers of the steps past the rows: tied to the
        // start where the rows are written above them.
        // What it ties only ever reaches a trigger, through a guard's value or none (the chain's
        // hold past a step that can fail, a branch's tie in a `?:`): it is the statement's reach.
        // A value held to it (`guard(tie, v)`, a `?:`'s answer on the statement's reach) is the
        // value: the text past the rows holds it so again.
        let mut held_to: Vec<String> = Vec::new();
        let mut tied: Vec<String> = Vec::new();
        let ties_past = rest && always(&value) && {
            let mut todo = vec![id.clone()];
            let mut seen = HashSet::new();
            let mut only = true;
            while let Some(at) = todo.pop() {
                if !seen.insert(at.clone()) {
                    continue;
                }
                let read = read_by(&at);
                only &= !read.is_empty();
                for (_, to, input) in read {
                    match input.as_str() {
                        TRIGGER => tied.push(to.clone()),
                        "value" if leaf(to, "guard") => todo.push(to.clone()),
                        "cond" if at == id && leaf(to, "guard") && !taken.contains(to) => held_to.push(to.clone()),
                        _ => only = false,
                    }
                }
            }
            only
        };
        if ties_past {
            on_its_line.extend(tied);
            for g in held_to {
                let v = into(&g, "value").ok_or("a value isn't one the text writes")?;
                instead.insert(g.clone(), v);
                taken.insert(g);
            }
        }
        let value = match &start {
            Some(start) if always(&value) && (ties_waits(&id) || ties_past) => start.clone(),
            _ => value,
        };
        instead.insert(id.clone(), value);
        taken.insert(id);
        taken.extend(steps);
    }
    let resolve = |s: &Src| {
        let mut s = s.clone();
        for _ in 0..=instead.len() {
            match &s {
                Src::Node { id, .. } if instead.contains_key(id) => s = instead[id].clone(),
                _ => break,
            }
        }
        s
    };
    let mut kept: Vec<BlockWire> = wires
        .iter()
        .filter(|(_, to, _)| !taken.contains(to) && !remade.iter().any(|(n, _)| n.id == *to))
        .chain(remade.iter().flat_map(|(_, ws)| ws))
        .map(|(s, to, i)| (resolve(s), to.clone(), i.clone()))
        .collect();
    let mut stand_ins = Vec::new();
    // Each stand-in's id, one no step of the flow's has.
    let stand_in_ids: Vec<String> = (0..rows.len())
        .map(|i| {
            let mut id = format!("{EARLY_RETURN} {i}");
            while ids.contains(id.as_str()) {
                id.push('\'');
            }
            id
        })
        .collect();
    // A route's row answers as its `respond` does: its status where its answers' differ (`status`),
    // else the respond's, and its answer for an absent body (`missing`).
    let said: Vec<WParam> = match rest && respond.is_template("respond") && !respond.param("missing").is_empty() {
        true => ["status", "missing"].iter().map(|k| WParam::Frozen { name: k.to_string(), value: respond.param(k).to_string() }).collect(),
        false => vec![],
    };
    for (i, (t, v, g)) in rows.iter().enumerate() {
        let mut inputs = vec![WPort::new("cond", WType::Boolean)];
        inputs.extend(v.as_ref().map(|_| WPort::new("value", WType::Any)));
        inputs.extend(statuses[i].as_ref().map(|_| WPort::new("status", WType::Any)));
        let id = stand_in_ids[i].clone();
        // Each through what stands in for it: a test held to where its row is reached (a read on
        // the right of its `&&`, `if (b === 0 && req.json.op === "div")` below another row,
        // `guard(L, and)`) is the test, the place of the row holding it.
        kept.push((resolve(t), id.clone(), "cond".into()));
        if let Some(v) = v {
            kept.push((resolve(v), id.clone(), "value".into()));
        }
        if let Some(st) = &statuses[i] {
            kept.push((resolve(st), id.clone(), "status".into()));
        }
        stand_ins.push((Node::placed(&id, Default::default(), crate::canvas::NodeData::new(EARLY_RETURN, PlacedBody::Template, inputs, vec![], said.clone())), g.clone()));
    }
    // What fed only what was taken out goes too: a key's value before it was written again.
    loop {
        let gone: Vec<String> = nodes
            .iter()
            .filter(|n| !taken.contains(&n.id) && n.id != respond.id && !leaf(&n.id, "await") && !leaf(&n.id, "approval") && n.data.outputs.iter().all(|o| o.ty != WType::Effect))
            .filter(|n| {
                let read: Vec<&BlockWire> = wires.iter().filter(|(s, _, _)| matches!(s, Src::Node { id, .. } if *id == n.id)).collect();
                !read.is_empty() && read.iter().all(|(_, to, _)| taken.contains(to)) && !kept.iter().any(|(s, _, _)| matches!(s, Src::Node { id, .. } if *id == n.id))
            })
            .map(|n| n.id.clone())
            .collect();
        if gone.is_empty() {
            break;
        }
        kept.retain(|(_, to, _)| !gone.contains(to));
        taken.extend(gone);
    }
    // What is taken out is read by nothing kept: anything else is a shape the text can't write. A
    // test read again (`const big = …`, `if (big) return …`, `big` past the wait) is a value the
    // text names, and prints so; whether what reads it is one the text writes, the action read
    // back says ([`same_actions`]).
    if kept.iter().any(|(s, _, _)| matches!(s, Src::Node { id, .. } if taken.contains(id))) {
        return Err("a step it takes apart is read elsewhere".into());
    }
    if tests.iter().any(|t| !matches!(t, Src::Node { .. })) {
        return Err("its test isn't a step".into());
    }
    // Each step taken out on the line of what read it, through what was taken out with it.
    let mut gone = Vec::new();
    for id in nodes.iter().map(|n| &n.id).filter(|id| taken.contains(*id)) {
        let anchor = if let Some(i) = rows.iter().position(|(_, _, g)| g.as_ref() == Some(id)) {
            Some(stand_in_ids[i].clone())
        } else if chain.contains(id) {
            Some(respond.id.clone())
        } else {
            let mut seen = HashSet::new();
            let mut todo = readers(id);
            let mut found = None;
            while let Some(r) = todo.pop() {
                if !seen.insert(r.clone()) {
                    continue;
                }
                if !taken.contains(&r) {
                    found = Some(r);
                    break;
                }
                todo.extend(readers(&r));
            }
            found
        };
        gone.push((id.clone(), anchor));
    }
    // Before the rest: the steps the returns not taken tied (what read a tie or a branch's test
    // taken back to the text's), which the rows go above, in the nodes' order; none, then right
    // above the answer.
    let heads: HashSet<&String> = chain.first().into_iter().chain(status_chain.get(1)).collect();
    let untied: HashSet<String> = instead.keys().filter(|id| !heads.contains(id)).chain(remade.iter().map(|(n, _)| &n.id)).cloned().collect();
    // Past a step that can fail above it, through the chain's hold, `when(has_value(link), …)`
    // (lower.rs `tie`), which goes with the chain (`without_chain_holds`): no step of the text's,
    // what it ties is (a read past a row whose test reads a part that can fail, `if (req.json.d)
    // return …` above `switch (req.json.k)`).
    let hold = |id: &str| leaf(id, "guard") && node_into(id, "cond").is_some_and(|c| leaf(&c, "has_value") && into(&c, "value").is_some_and(|x| !waits(&x) && !waits_list(&x)));
    let unheld = |t: Src| match &t {
        Src::Node { id, .. } if hold(id) => into(id, "value").unwrap_or(t),
        _ => t,
    };
    let past: Vec<String> = match rest {
        true => nodes
            .iter()
            .filter(|n| !taken.contains(&n.id) && n.id != respond.id && !hold(&n.id))
            .filter(|n| wires.iter().any(|(s, to, _)| *to == n.id && matches!(unheld(s.clone()), Src::Node { id, .. } if untied.contains(&id))))
            .map(|n| n.id.clone())
            .collect(),
        false => vec![],
    };
    if let Some(first) = past.first() {
        before = first.clone();
    }
    let remade = remade.into_iter().map(|(n, _)| n).collect();
    // A write past the wait whose value came held to the returns not taken (`marks[k] = v` there)
    // has it so no longer; one whose value didn't was written by method. Before the rest, past
    // the rows: tied by the returns not taken.
    let methods = nodes
        .iter()
        .filter_map(|n| {
            let input = match n.data.name.as_str() {
                "collection_put" => "value",
                "file_write" => "text",
                "collection_delete" => "key",
                "file_delete" => "name",
                _ => return None,
            };
            let held = matches!(into(&n.id, input), Some(Src::Node { id, .. }) if instead.contains_key(&id));
            let beyond = match rest {
                true => past.contains(&n.id) && matches!(into(&n.id, TRIGGER).map(unheld), Some(Src::Node { id, .. }) if untied.contains(&id)),
                false => into(&n.id, TRIGGER).map(|t| resolve(&unheld(t))).is_some_and(|t| waits(&t) || waits_list(&t)),
            };
            (n.data.body == PlacedBody::Primitive && beyond && !held).then(|| n.id.clone())
        })
        .collect();
    // Each step taken out for another (`instead`), with what stands in for it, where that is a step.
    let renamed = instead
        .keys()
        .filter_map(|k| match resolve(&Src::Node { id: k.clone(), output: String::new() }) {
            Src::Node { id, .. } if id != *k && !taken.contains(&id) => Some((k.clone(), id)),
            _ => None,
        })
        .collect();
    Ok(EarlyAnswers { stand_ins, remade, wires: kept, gone, before, methods, past, rest, renamed, on_its_line, answer: respond.id.clone() })
}

impl EarlyAnswers {
    /// Before the rest: a step on a line of its own past the rows that the answer reads, folded
    /// into the `return`, would be tied where the `return` is reached, not where its own line is:
    /// it keeps its line ([`Block::held`]). Not one in a line `named` (a binding's) already.
    fn held(&self, named: impl Fn(&str) -> bool) -> HashSet<String> {
        let mut held = HashSet::new();
        let mut todo = vec![self.answer.clone()];
        let mut seen = HashSet::new();
        while let Some(at) = todo.pop() {
            if !seen.insert(at.clone()) {
                continue;
            }
            // What it answers with: not the failures it joins (`failed`), which no line writes.
            let answers = |input: &str| input != TRIGGER && !(at == self.answer && matches!(input, "failed" | "request"));
            for (s, _, _) in self.wires.iter().filter(|(_, to, input)| *to == at && answers(input)) {
                let Src::Node { id, .. } = s else { continue };
                if self.on_its_line.contains(id) {
                    held.insert(id.clone());
                } else if !named(id) {
                    todo.push(id.clone());
                }
            }
        }
        held
    }

    /// The handler's nodes without what was taken out, the stand-ins just before the first wait.
    fn nodes<'a>(&'a self, nodes: Vec<&'a Node>) -> Vec<&'a Node> {
        let mut kept: Vec<&Node> = nodes.into_iter().filter(|n| !self.gone.iter().any(|(id, _)| *id == n.id)).map(|n| self.remade.iter().find(|r| r.id == n.id).unwrap_or(n)).collect();
        let at = kept.iter().position(|n| n.id == self.before).unwrap_or(kept.len());
        for (k, (s, _)) in self.stand_ins.iter().enumerate() {
            kept.insert(at + k, s);
        }
        kept
    }

    /// The row written right above the first wait, in the order written: each stand-in after what
    /// it reads, which the order by node alone may put past the wait (a value's literal, made
    /// after the wait's step).
    fn above_the_wait(&self, g: &mut Group<'_>) {
        let waits = |id: &str| g.nodes.iter().any(|n| n.id == id && n.data.body == PlacedBody::Primitive && matches!(n.data.name.as_str(), "await" | "approval"));
        // Before the rest, above the first step past the rows, or the answer.
        let at = match self.rest {
            true => g.order.iter().position(|id| *id == self.before || self.past.contains(id)),
            false => g.order.iter().position(|id| waits(id)),
        };
        let Some(at) = at else { return };
        let reads = |id: &str| -> Vec<String> {
            g.incoming
                .iter()
                .filter(|((to, _), _)| to == id)
                .filter_map(|(_, s)| match s {
                    Src::Node { id, .. } => Some(id.clone()),
                    Src::In(_) => None,
                })
                .collect()
        };
        // And the steps that can fail it is past on the chain (`Chain`), which no wire says once the
        // links are gone: a row's test reading `b` past `const a = req.json.a`, a read that can
        // fail above it, has `a` above that row too (`if (t1) return …`, `const a`, `const b`,
        // `if (b === 0) return …`). Pulled up with what the test reads alone, `b` came above `a`,
        // and `a` past the row in a `finally`: another flow. A route's rows alone: an action's
        // stand right above its wait with no line between them (ts.rs refuses one), and a read in
        // their answers is on the chain past the reads after the wait (refund-review's `r.order`
        // past `reviewed.method`), which would come above the rows with it.
        let past_on_chain = |id: &str| -> Vec<String> {
            let Some(&t) = g.chain.tie_at.get(id).filter(|_| self.rest) else { return vec![] };
            g.chain.step_at.iter().filter(|(s, k)| **k <= t && s.as_str() != id).map(|(s, _)| s.clone()).collect()
        };
        let mut order: Vec<String> = g.order[..at].to_vec();
        let mut placed: HashSet<String> = order.iter().cloned().collect();
        for (s, _) in &self.stand_ins {
            let mut need: HashSet<String> = HashSet::new();
            let mut todo = vec![s.id.clone()];
            while let Some(id) = todo.pop() {
                if !placed.contains(&id) && need.insert(id.clone()) {
                    todo.extend(reads(&id));
                    todo.extend(past_on_chain(&id));
                }
            }
            for id in &g.order[at..] {
                if need.contains(id) && placed.insert(id.clone()) {
                    order.push(id.clone());
                }
            }
        }
        order.extend(g.order[at..].iter().filter(|id| !placed.contains(*id)).cloned());
        g.order = order;
    }

    /// Each step taken out put on the statement of the step it goes with, so it has that line.
    fn place(&self, body: &mut [Stmt]) {
        place_beside(body, &self.gone);
        fn drop_stand_ins(body: &mut [Stmt], ids: &[&str]) {
            for s in body.iter_mut() {
                s.nodes.retain(|n| !ids.contains(&n.as_str()));
                drop_stand_ins(&mut s.kids, ids);
            }
        }
        let ids: Vec<&str> = self.stand_ins.iter().map(|(s, _)| s.id.as_str()).collect();
        drop_stand_ins(body, &ids);
    }
}

/// The first input TypeScript can't write as wired: one a node needs and nothing feeds (the
/// lowering refuses one left out), or a request node that isn't the handler's own.
fn unwritable(nodes: &[&Node], incoming: &HashMap<(String, String), Src>, request: Option<&str>) -> Option<String> {
    for n in nodes {
        if request == Some(n.id.as_str()) {
            continue;
        }
        if n.is_template("request") {
            return Some(format!("the request of {} {} is wired into another handler: TypeScript writes one request per route, so give each its own nodes", n.param("method"), n.param("path")));
        }
        for p in &n.data.inputs {
            let optional = n.data.body == PlacedBody::Primitive && is_optional(&n.data.name, &p.name);
            // A respond's `failed` is the handler's uncaught failure, which the text writes as
            // nothing (`without_block_ties`).
            // So is the chain an `if`'s tie holds past such a failure, `when(chain, test)`: the
            // lowering never leaves a guard's value unwired otherwise.
            let chained_tie = n.data.name == "guard" && p.name == "value" && incoming.contains_key(&(n.id.clone(), "cond".to_string()));
            if !(optional || chained_tie || p.name == TRIGGER || (n.is_template("respond") && (p.name == "body" || p.name == "failed")) || n.is_template("uncaught") || incoming.contains_key(&(n.id.clone(), p.name.clone()))) {
                return Some(format!("the input {} of {} isn't wired: TypeScript passes every input a node needs, so wire it", p.name, n.data.name));
            }
        }
    }
    None
}

/// A statement written in a block: its text (several lines for an `if` or a `switch`), the
/// nodes it stands for, and the statements inside it, each on a line of its own.
#[derive(Clone, Debug, Default)]
struct Stmt {
    text: String,
    nodes: Vec<String>,
    kids: Vec<Stmt>,
    /// The collection or folder a write in the assignment form writes: a later read of it is
    /// written before it, as ts.rs refuses a read after one.
    writes: Option<String>,
    /// The collections and folders it reads.
    reads: BTreeSet<String>,
    /// What it waits for (`after`): it goes in `if (x !== undefined)`.
    after: Option<String>,
    /// The test of the branch it is reached in, when its trigger is tied to that alone (a
    /// [`Block::branch_tie`]): it goes in `if (test)`.
    branch: Option<String>,
    /// The `let` declared before that `if` for the value it gives inside.
    declares: Option<String>,
    /// A call on its own line that can fail, whose failure nothing reads (S2 3a): it was made in
    /// a `try` with a step that can fail beside it, and is written in that step's `try`
    /// ([`join_tries`]). A request alone in a `try` reads as one whose catch never runs.
    joins_a_try: bool,
}

/// Each statement of `stmts` that [`Stmt::joins_a_try`] written into the `try` below it, at its
/// start, or else the one above it, at its end: in the order made, and on that `try`'s lines. One
/// with no `try` beside it is written in one of its own.
fn join_tries(stmts: Vec<Stmt>) -> Vec<Stmt> {
    // Where a `try`'s block starts in `s`: after `try {`, which follows only the `let`s declaring
    // what its block gives (`let parsed` above `try { parsed = … }`).
    fn try_open(s: &Stmt) -> Option<usize> {
        if s.joins_a_try {
            return None;
        }
        let mut at = 0;
        loop {
            let rest = &s.text[at..];
            if rest.starts_with("try {\n") {
                return Some(at + "try {\n".len());
            }
            let line = rest.split('\n').next().unwrap_or("");
            if !line.starts_with("let ") || line.len() == rest.len() {
                return None;
            }
            at += line.len() + 1;
        }
    }
    fn is_try(s: &Stmt) -> bool {
        try_open(s).is_some()
    }
    // A statement's nodes and those of the statements in it (an `if`'s), as the `try` it joins
    // holds them.
    fn all_nodes(s: Stmt, into: &mut Vec<String>) {
        into.extend(s.nodes);
        for k in s.kids {
            all_nodes(k, into);
        }
    }
    // Those waiting, into the `try` above them (at its end), or each in one of its own.
    fn above(out: &mut Vec<Stmt>, waiting: &mut Vec<Stmt>) {
        for mut w in waiting.drain(..) {
            match out.last_mut().filter(|l| is_try(l)) {
                Some(last) => {
                    let at = last.text.rfind("\n} catch").or_else(|| last.text.rfind("\n} finally")).unwrap_or(last.text.len());
                    // An `if (has_value(x))` of calls, below the `try` that gives `x`: in that
                    // `try`, below `x = …`, each is reached only where `x` came, which is that test
                    // (ts.rs ties a line in a `try` past the steps above it that can fail).
                    let gives = |x: &str| last.text[..at].lines().any(|l| l.trim_start().starts_with(&format!("{x} = ")));
                    let text = match w.branch.as_deref().and_then(|t| t.strip_prefix("has_value(")?.strip_suffix(')')) {
                        Some(x) if is_identifier(x) && gives(x) => w.kids.iter().map(|k| k.text.clone()).collect::<Vec<_>>().join("\n"),
                        _ => w.text.clone(),
                    };
                    last.text.insert_str(at, &format!("\n{text}"));
                    all_nodes(w, &mut last.nodes);
                }
                None => {
                    w.text = format!("try {{\n{}\n}} catch {{}}", w.text);
                    w.joins_a_try = false;
                    out.push(w);
                }
            }
        }
    }
    let mut out: Vec<Stmt> = Vec::with_capacity(stmts.len());
    let mut waiting: Vec<Stmt> = Vec::new();
    for mut s in stmts {
        if s.joins_a_try {
            waiting.push(s);
            continue;
        }
        // A bare `let x` does nothing: those waiting may go below it, into the `try` after it.
        if !waiting.is_empty() && s.text.starts_with("let ") && !s.text.contains(['=', '\n']) {
            out.push(s);
            continue;
        }
        if let Some(open) = try_open(&s).filter(|_| !waiting.is_empty()) {
            let calls: Vec<String> = waiting.iter().map(|w| w.text.clone()).collect();
            s.text = format!("{}{}\n{}", &s.text[..open], calls.join("\n"), &s.text[open..]);
            for w in waiting.drain(..) {
                all_nodes(w, &mut s.nodes);
            }
        }
        above(&mut out, &mut waiting);
        out.push(s);
    }
    above(&mut out, &mut waiting);
    out
}

/// A top-level item after `flow(…)`: a function, a `js(…)`, a handler; with its trigger's node
/// (on its first line) and its body's statements, for the lines.
struct Item {
    text: String,
    nodes: Vec<String>,
    body: Vec<Stmt>,
    /// A websocket's blocks, each its trigger and its statements, in the order written.
    blocks: Vec<(String, Vec<Stmt>)>,
}

pub struct Printer<'s> {
    store: &'s MapResolver,
    /// The flow's own name: a `flow_start` of its own action is `payment(x)`.
    own: Option<String>,
    names: Names,
    bindings: BTreeMap<String, String>,
    collections: BTreeSet<String>,
    folders: BTreeSet<String>,
    databases: BTreeSet<String>,
    channels: BTreeSet<String>,
    mails: BTreeSet<String>,
    /// The feeds its handlers listen to.
    feeds: BTreeSet<String>,
    /// The queues its handlers listen to or its runs send to.
    queues: BTreeSet<String>,
    /// The flows any `flow_call` or `flow_start` runs an action of, by slug.
    calls: BTreeSet<String>,
    secrets: BTreeSet<String>,
    state: BTreeSet<String>,
    /// The folders file handlers watch, in the handlers' order.
    watched: Vec<String>,
    /// The flow's own actions, by name.
    actions: BTreeSet<String>,
    /// Each function's or `js(…)`'s name, by hash, once written.
    def_names: HashMap<String, String>,
    /// The names the first pass gave them, so the second gives the same.
    seeded: HashMap<String, String>,
    defs: Vec<Item>,
    // What the text uses, imported at its head; gathered while writing.
    vocab: BTreeSet<String>,
    /// Leaves called by their catalog name.
    leaves: BTreeSet<String>,
    uses_state: bool,
    uses_now: bool,
    uses_random: bool,
    uses_random_bytes: bool,
    /// Hosts requested, in the order first met.
    hosts: Vec<String>,
    /// Each flow's actions called or started, by slug.
    flow_actions: BTreeMap<String, BTreeSet<String>>,
    // The names they are imported by, settled between the two passes.
    leaf_local: HashMap<String, String>,
    secret_local: HashMap<String, String>,
    host_local: HashMap<String, String>,
    action_local: HashMap<(String, String), String>,
    /// Every name a binding, a parameter or a function stays clear of.
    avoid: HashSet<String>,
    /// `"holon"`'s words the first pass found the text uses.
    vocab_used: Option<BTreeSet<String>>,
    /// The actions written with a row of returns above their first wait: each one's label and name.
    early: Vec<(String, String)>,
    /// The writes written by method in the action being written ([`EarlyAnswers::methods`]).
    methods: HashSet<String>,
    /// When asked for ([`refused_handlers`]): each handler (or websocket block) whose steps can't
    /// be written, its nodes and why, the rest written on; else the first ends the writing.
    refused: Option<Vec<Refused>>,
    /// Whether a route's returns may be written as rows above the rest ([`written`]): if so, the
    /// handlers not to write so, by their answers' steps.
    rows: Option<HashSet<String>>,
    /// The handlers whose returns were written so, by their answers' steps.
    rowed: HashSet<String>,
}

/// A handler the printer can't write: its nodes, and why.
pub(crate) type Refused = (Vec<String>, String);

/// A flow document as canonical TypeScript. `known` names composites the document doesn't;
/// `bindings` names top-level nodes (a lowering's binding names, so a text keeps its names
/// through `fmt`). The document's units are put into `store` first.
pub fn print(name: Option<&str>, doc: &FlowDocument, store: &mut MapResolver, known: &Names, bindings: &BTreeMap<String, String>) -> Result<String, String> {
    print_lines(name, doc, store, known, bindings).map(|(text, _)| text)
}

/// [`print`], and the line (1-based) each top-level node is written on: a handler's trigger's is
/// its call's first line, an inline node's is its consumer's statement's, a statement's own is
/// where it starts (a `switch`'s case values, the case's). What view mode shows beside a selected
/// node.
///
/// The text is refused when it reads back as another flow ([`same_flow`]): a canvas a person
/// rewired can hold a graph no line of text says, and a text written for it anyway would be
/// saved, deployed and run as something other than what the canvas shows.
pub fn print_lines(name: Option<&str>, doc: &FlowDocument, store: &mut MapResolver, known: &Names, bindings: &BTreeMap<String, String>) -> Result<(String, BTreeMap<String, u32>), String> {
    let (text, lines, back, checked) = read_back(name, doc, store, known, bindings)?;
    if let Ok(back) = &back
        && !checked
    {
        same_flow(doc, known, &back.doc, &lines)?;
    }
    Ok((text, lines))
}

/// A change to a written text, the printer's mistake made on purpose.
#[cfg(test)]
pub(crate) type Miswrite = Box<dyn Fn(&str) -> String>;

#[cfg(test)]
thread_local! {
    /// A test's printer mistake, on purpose: what [`read_back`] writes, changed by it before it is
    /// read again (agree.rs's tests, which hold that a refusal names each place written wrong).
    pub(crate) static MISWRITE: std::cell::RefCell<Option<Miswrite>> = const { std::cell::RefCell::new(None) };
    /// A test's printer mistake, on purpose: the handler (by its label: `GET /a`, `action reset`)
    /// it gives a reason for isn't written, for that reason.
    pub(crate) static MISPRINT: std::cell::RefCell<Option<Misprint>> = const { std::cell::RefCell::new(None) };
}

/// A handler's label, and the printer's made-up reason for not writing it, if it has one.
#[cfg(test)]
pub(crate) type Misprint = Box<dyn Fn(&str) -> Option<String>>;

/// What [`read_back`] gives: the text, each step's line, and the text read again (or the reader's
/// mistake).
/// And whether it was found the same flow unit already ([`written`]).
pub(crate) type ReadBack = (String, BTreeMap<String, u32>, Result<crate::lang::lower::Lowered, crate::lang::lower::LowerError>, bool);

/// [`written`], and its text read back by the reader alone (`lang::compile` prints what it reads,
/// which would come back here): the actions written with a row of returns above their first wait
/// held to `doc`'s ([`same_actions`]), and the reading given to whoever compares the rest, once:
/// [`print_lines`] with [`same_flow`], a text's round trip (agree.rs) in its author's words.
pub(crate) fn read_back(name: Option<&str>, doc: &FlowDocument, store: &mut MapResolver, known: &Names, bindings: &BTreeMap<String, String>) -> Result<ReadBack, String> {
    // fmt read the text to check it ([`write_all`]): that reading is the text's, read back.
    let ((text, lines, early), read, checked) = written(name, doc, store, known, bindings)?;
    #[cfg(test)]
    let (text, back, checked) = match MISWRITE.with(|m| m.borrow().as_ref().map(|f| f(&text))) {
        Some(miswritten) => {
            let back = crate::lang::ts::compile(&miswritten);
            (miswritten, back, false)
        }
        None => (text, Ok(read), checked),
    };
    #[cfg(not(test))]
    let back = Ok(read);
    if let Ok(b) = &back {
        same_actions(doc, known, &b.doc, &early)?;
    }
    Ok((text, lines, back, checked))
}

/// The flow unit `doc` deploys as, its composites restored from `known` too.
pub(crate) fn unit_of(doc: &FlowDocument, known: &Names) -> Result<String, String> {
    let mut store = MapResolver::new();
    restore(doc, &mut store, known);
    let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
    crate::flow::flow_unit(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).map(|h| crate::to_hex(&h))
}

/// How the refusals of [`same_flow`] open, whatever they name: the older members (a rewire, steps
/// it doesn't have, a flow that doesn't build) by [`READS_AS_ANOTHER_FLOW`], the ones the owner
/// worded short (the settings, a step's own value) by [`CANT_BE_WRITTEN`]. Each member is built
/// from one of the two, never from copied words, and [`reads_as_another_flow`] knows the family
/// by them alone: a test that counts these refusals asks it, not their words.
pub const READS_AS_ANOTHER_FLOW: &str = "the text written for this canvas";

/// The opening of the refusals the owner worded short (see [`READS_AS_ANOTHER_FLOW`]).
pub const CANT_BE_WRITTEN: &str = "This change can't be written as code";

/// Whether `refused` is one of [`same_flow`]'s: the canvas would be written as code that reads
/// back as another flow.
pub fn reads_as_another_flow(refused: &str) -> bool {
    [READS_AS_ANOTHER_FLOW, CANT_BE_WRITTEN].iter().any(|opening| refused.contains(opening))
}

/// `back`, the text written for `doc` read again, the same flow unit as `doc`; else refused, naming
/// the step the text wires otherwise (its line in the text, from `lines`) and what to rewire. A
/// `doc` whose flow doesn't build is refused where it is checked whole, in its own words; here
/// only when its text would build, which is then a flow the canvas isn't (a rewire that leaves a
/// value made twice, say, which the text writes once).
fn same_flow(doc: &FlowDocument, known: &Names, back: &FlowDocument, lines: &BTreeMap<String, u32>) -> Result<(), String> {
    let is = unit_of(back, &Names::new());
    match unit_of(doc, known) {
        Ok(was) if is.as_ref() == Ok(&was) => Ok(()),
        Ok(_) => Err(another_flow(doc, back, lines)),
        Err(why) if is.is_ok() => Err(format!("{why}; {READS_AS_ANOTHER_FLOW} wouldn't be so, and would run another flow than the canvas shows, so fix the canvas first")),
        Err(_) => Ok(()),
    }
}

/// Why the text written for `doc` reads as another flow (`back`), for the one who rewired it: the
/// first step, by its line, whose inputs the text wires otherwise, or else the steps the text adds.
/// Steps are matched by what feeds each input in leaf names, followed through guards (node ids
/// aren't kept through a reading), so this names a step but decides nothing: the units do.
fn another_flow(doc: &FlowDocument, back: &FlowDocument, lines: &BTreeMap<String, u32>) -> String {
    fn fed(doc: &FlowDocument, id: &str, input: &str, depth: usize) -> String {
        let Some(w) = doc.edges.iter().find(|w| w.target == id && w.input() == input) else { return "-".into() };
        let name = doc.nodes.iter().find(|n| n.id == w.source).map(|n| n.data.name.clone()).unwrap_or_default();
        if depth > 6 {
            return format!("{name}…");
        }
        let at = |input: &str| fed(doc, &w.source, input, depth + 1);
        match name.as_str() {
            "guard" => format!("guard({}, {})", at("cond"), at("value")),
            "not" => format!("not({})", at("v")),
            "has_value" => format!("has_value({})", at("value")),
            "and" | "or" => format!("{name}({}, {})", at("a"), at("b")),
            _ => format!("{name}.{}", w.output()),
        }
    }
    // Each node's inputs as what feeds them: (node id, its name, the input, what feeds it).
    let wired = |d: &FlowDocument| -> Vec<(String, String, String, String)> {
        let mut v = Vec::new();
        for n in &d.nodes {
            for w in d.edges.iter().filter(|w| w.target == n.id) {
                v.push((n.id.clone(), n.data.name.clone(), w.input().to_string(), fed(d, &n.id, w.input(), 0)));
            }
        }
        v
    };
    let (canvas, read) = (wired(doc), wired(back));
    let unmatched = |of: &[(String, String, String, String)], against: &[(String, String, String, String)]| {
        let mut left: Vec<(&str, &str, &str)> = against.iter().map(|(_, n, i, f)| (n.as_str(), i.as_str(), f.as_str())).collect();
        let mut out = Vec::new();
        for x in of {
            match left.iter().position(|y| *y == (x.1.as_str(), x.2.as_str(), x.3.as_str())) {
                Some(k) => {
                    left.remove(k);
                }
                None => out.push(x.clone()),
            }
        }
        out
    };
    let mut moved = unmatched(&canvas, &read);
    moved.sort_by_key(|(id, ..)| lines.get(id).copied().unwrap_or(u32::MAX));
    if let Some((id, step, input, _)) = moved.first() {
        let line = lines.get(id).map_or_else(String::new, |l| format!(" (line {l})"));
        return format!(
            "{READS_AS_ANOTHER_FLOW} would read back with {step}'s {input}{line} wired otherwise than the canvas has it, and run another flow than the canvas shows: no line of text says this wiring, so undo the last rewire, or wire the step you moved onto the step written above it"
        );
    }
    let mut added: Vec<String> = unmatched(&read, &canvas).into_iter().map(|(_, n, ..)| n).collect();
    added.dedup();
    // Its steps as the canvas has them: what differs is its settings, each by the word the text
    // writes it under; or, settings alike, a step's own value, which no wiring shows.
    if added.is_empty() {
        let none = crate::builder::Settings::default();
        let differ = doc.server.as_ref().unwrap_or(&none).differing_words(back.server.as_ref().unwrap_or(&none));
        if !differ.is_empty() {
            return format!(
                "{CANT_BE_WRITTEN}: the code would come out with other settings than the flow has ({}). Set them again in Settings, or in the code.",
                differ.join(", ")
            );
        }
        return format!("{CANT_BE_WRITTEN}: one step's value would come out different. Undo your last change to a step.");
    }
    format!(
        "{READS_AS_ANOTHER_FLOW} would read back with steps it doesn't have ({}), and run another flow than the canvas shows: no line of text says this wiring, so undo the last rewire, or wire the step you moved onto the step written above it",
        added.join(", ")
    )
}

/// What [`written`] gives: the text, each step's line, and each action written with a row of
/// returns above its first wait (its label and name).
pub type Written = (String, BTreeMap<String, u32>, Vec<(String, String)>);

/// What [`print_lines`] writes, before the actions with a row of returns above their first wait
/// (the third part) are read back ([`same_actions`]), with the flow the text lowers to, which fmt
/// read to check it.
/// With it, whether the text read back was found the same flow unit as `doc` already (`true` where
/// rows were written: the comparison that kept them), so its caller needn't compare it again.
fn written(name: Option<&str>, doc: &FlowDocument, store: &mut MapResolver, known: &Names, bindings: &BTreeMap<String, String>) -> Result<(Written, crate::lang::lower::Lowered, bool), String> {
    // A route's (or a waitless action's) returns are written as rows of `if (test) return value`
    // above the rest where they can be (`early_answers`, stage 3 step 4b): a text whose own
    // returns a person wrote so. Where the rows read back as another flow, or the writing fails
    // with them, it is written as before, the returns folded into the last one and each step past
    // them in the branch they were tied to.
    // That is decided handler by handler, as each would be written alone: the handlers whose rows
    // read back otherwise (their units, [`handlers_otherwise`]) or were refused are written again
    // without them, and the others keep theirs. Some returns are written by rows alone (a switch's
    // past a row whose test reads a part that can fail): in a flow of many routes, one other
    // route's rows misread must not take theirs. The flow written with no rows at all is the last.
    // As [`same_flow`] compares them.
    let same = |back: &crate::lang::lower::Lowered| matches!((unit_of(doc, known), unit_of(&back.doc, &Names::new())), (Ok(a), Ok(b)) if a == b);
    let mut off: HashSet<String> = HashSet::new();
    for _ in 0..3 {
        let ((first, _), rowed) = writing(name, doc, store, known, bindings, false, Some(&off));
        let wrong: HashSet<String> = match first {
            Ok((w, back)) if rowed.is_empty() => return Ok((w, back, false)),
            Ok((w, back)) if same(&back) => return Ok((w, back, true)),
            Err(e) if rowed.is_empty() => return Err(e),
            Ok((_, back)) => {
                let otherwise = handlers_otherwise(doc, known, &back.doc);
                rowed.into_iter().filter(|a| otherwise.iter().any(|ids| ids.contains(a))).collect()
            }
            Err(_) => {
                let ((_, refused), _) = writing(name, doc, store, known, bindings, true, Some(&off));
                rowed.into_iter().filter(|a| refused.iter().any(|(ids, _)| ids.contains(a))).collect()
            }
        };
        if wrong.is_empty() {
            break;
        }
        off.extend(wrong);
    }
    writing(name, doc, store, known, bindings, false, None).0 .0.map(|(w, b)| (w, b, false))
}

/// The handlers of `doc` whose units `back` (the text written for it, read again) has otherwise
/// or not at all, each by its steps in `doc`.
fn handlers_otherwise(doc: &FlowDocument, known: &Names, back: &FlowDocument) -> Vec<Vec<String>> {
    let derive = |d: &FlowDocument, known: &Names| {
        let mut store = MapResolver::new();
        restore(d, &mut store, known);
        let port = d.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
        crate::flow::derive_server(&d.nodes, &d.edges, &mut store, port, d.unit_settings())
    };
    let (was, is) = (derive(doc, known), derive(back, &Names::new()));
    let (was_units, is_units) = (super::agree::units_by_label(&was), super::agree::units_by_label(&is));
    was.trace.into_iter().filter(|(label, _)| was_units.get(label) != is_units.get(label)).map(|(_, ids)| ids).collect()
}

/// Every handler (each websocket block on its own) of `doc` whose steps the printer can't write
/// as text, by its nodes, with why: each handler written whatever those before it gave. None when
/// the flow is refused as a whole (no handler starts it, a consent with no form) or is written.
/// A text's round trip (agree.rs) names each in its writer's words.
pub(crate) fn refused_handlers(name: Option<&str>, doc: &FlowDocument, known: &Names, bindings: &BTreeMap<String, String>) -> Vec<Refused> {
    writing(name, doc, &mut MapResolver::new(), known, bindings, true, None).0 .1
}

/// What [`writing`] gives: the text written with the flow it lowers to (or why not), and the
/// handlers it couldn't write.
type Writing = (Result<(Written, crate::lang::lower::Lowered), String>, Vec<Refused>);

/// [`written`], and, when `each` asks for them, the handlers it can't write ([`refused_handlers`]).
/// `rows`: a route's returns may be written as rows ([`written`]), but in the handlers it names (by
/// their answers' steps); with them, the handlers whose were.
fn writing(name: Option<&str>, doc: &FlowDocument, store: &mut MapResolver, known: &Names, bindings: &BTreeMap<String, String>, each: bool, rows: Option<&HashSet<String>>) -> (Writing, HashSet<String>) {
    let names = restore(doc, store, known);
    let mut p = Printer {
        store,
        own: name.filter(|n| !n.is_empty()).map(String::from),
        names,
        bindings: bindings.clone(),
        collections: BTreeSet::new(),
        folders: BTreeSet::new(),
        databases: BTreeSet::new(),
        channels: BTreeSet::new(),
        mails: BTreeSet::new(),
        feeds: BTreeSet::new(),
        queues: BTreeSet::new(),
        calls: BTreeSet::new(),
        secrets: BTreeSet::new(),
        state: BTreeSet::new(),
        watched: Vec::new(),
        actions: BTreeSet::new(),
        def_names: HashMap::new(),
        seeded: HashMap::new(),
        defs: Vec::new(),
        vocab: BTreeSet::new(),
        leaves: BTreeSet::new(),
        uses_state: false,
        uses_now: false,
        uses_random: false,
        uses_random_bytes: false,
        hosts: Vec::new(),
        flow_actions: BTreeMap::new(),
        leaf_local: HashMap::new(),
        secret_local: HashMap::new(),
        host_local: HashMap::new(),
        action_local: HashMap::new(),
        avoid: HashSet::new(),
        vocab_used: None,
        early: Vec::new(),
        methods: HashSet::new(),
        refused: each.then(Vec::new),
        rows: rows.cloned(),
        rowed: HashSet::new(),
    };
    let written = write_all(&mut p, doc);
    let refused = p.refused.take().unwrap_or_default();
    ((written, refused), p.rowed)
}

/// The flow `doc` written by `p`, from its imports to its last handler.
fn write_all(p: &mut Printer, doc: &FlowDocument) -> Result<(Written, crate::lang::lower::Lowered), String> {
    p.collect_collections(&doc.nodes)?;
    // A mail a handler reads is imported as one it sends through is.
    p.mails.extend(doc.nodes.iter().filter(|n| n.is_template("on_mail")).map(|n| n.param("mail").to_string()));
    p.feeds.extend(doc.nodes.iter().filter(|n| n.is_template("on_feed")).map(|n| n.param("feed").to_string()));
    p.queues.extend(doc.nodes.iter().filter(|n| n.is_template("on_queue")).map(|n| n.param("queue").to_string()));
    for n in doc.nodes.iter().filter(|n| n.is_template("on_file")) {
        let folder = n.param("folder").to_string();
        if !p.watched.contains(&folder) {
            p.watched.push(folder);
        }
    }
    p.actions = doc.nodes.iter().filter(|n| n.is_template("action")).map(|n| n.param("name").to_string()).collect();
    let optional: Vec<String> = doc.server.as_ref().and_then(|s| s.requirements.as_ref()).and_then(|r| r.optional.clone()).unwrap_or_default();
    if let Some(o) = optional.iter().find(|o| optional_secret(o).is_none()) {
        return Err(format!("the consent {o} has no TypeScript form: only a secret is imported optional, with {{ optional: \"true\" }}"));
    }
    let optional: BTreeSet<String> = optional.iter().filter_map(|o| optional_secret(o)).map(String::from).collect();
    p.secrets.extend(optional.iter().cloned());
    p.check_names()?;
    // The first pass names the functions and finds what is imported; the second writes it all
    // with the names the imports settle on, which every binding stays clear of.
    p.avoid = p.fixed_names();
    p.items(doc)?;
    p.seeded = std::mem::take(&mut p.def_names);
    p.vocab_used = Some(p.vocab.clone());
    p.settle_imports();
    p.defs.clear();
    p.vocab.clear();
    p.leaves.clear();
    p.hosts.clear();
    p.flow_actions.clear();
    (p.uses_state, p.uses_now, p.uses_random, p.uses_random_bytes) = (false, false, false, false);
    p.avoid = p.fixed_names();
    p.avoid.extend(p.seeded.values().cloned());
    p.avoid.extend(p.leaf_local.values().cloned());
    p.avoid.extend(p.secret_local.values().cloned());
    p.avoid.extend(p.host_local.values().cloned());
    p.avoid.extend(p.action_local.values().cloned());
    let items = p.items(doc)?;
    let settings = p.settings(doc)?;
    let defs = std::mem::take(&mut p.defs);
    let mut raw: Vec<String> = p.imports(&optional);
    raw.push(String::new());
    raw.push(settings);
    for item in defs.iter().chain(&items) {
        raw.push(String::new());
        raw.push(item.text.clone());
    }
    let raw = raw.join("\n") + "\n";
    let (text, read) = crate::lang::format::format_keeping_bodies(&raw).map_err(|e| format!("the TypeScript written for this flow doesn't read back ({e}), which is the printer's mistake:\n{raw}"))?;
    let lines = lines_of(&text, &defs, &items);
    Ok(((text, lines, std::mem::take(&mut p.early)), read))
}

/// Each action written with a row of returns above its first wait (`early`, its label and name)
/// read back from `text` as the very action `doc` holds. The row's shapes are taken apart by
/// pattern ([`early_answers`]); a canvas edit the row can't say (a test read again by a step past
/// the wait that the text would hold to the returns not taken) could otherwise print as another
/// flow. Said before [`same_flow`], in the row's words. An action `doc` can't make isn't judged
/// here: the action's own error is what is shown.
fn same_actions(doc: &FlowDocument, known: &Names, back: &FlowDocument, early: &[(String, String)]) -> Result<(), String> {
    if early.is_empty() {
        return Ok(());
    }
    let actions = |doc: &FlowDocument, known: &Names| -> HashMap<String, String> {
        let mut store = MapResolver::new();
        restore(doc, &mut store, known);
        let port = doc.server.as_ref().map(|s| s.port.clone()).unwrap_or_default();
        crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, &port, doc.unit_settings()).actions.into_iter().map(|a| (a.name, a.hash)).collect()
    };
    let (was, is) = (actions(doc, known), actions(back, &Names::new()));
    match early.iter().find(|(_, name)| was.get(name).is_some_and(|h| is.get(name) != Some(h))) {
        Some((label, _)) => Err(format!("{label} answers before its first wait in a shape the text can't write (its text reads back as another action): the text writes it as if (test) return value, right above the wait")),
        None => Ok(()),
    }
}

/// Each node's line in `text`, as `items` (after the imports, `flow(…)` and `defs`) wrote them:
/// read from the text as laid out, statement by statement.
fn lines_of(text: &str, defs: &[Item], items: &[Item]) -> BTreeMap<String, u32> {
    let mut lines = BTreeMap::new();
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts()).parse();
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line = |at: u32| starts.partition_point(|s| *s <= at as usize) as u32;
    let top: Vec<&js::Statement> = parsed.program.body.iter().filter(|s| !matches!(s, js::Statement::ImportDeclaration(_))).skip(1).skip(defs.len()).collect();
    for (item, s) in items.iter().zip(top) {
        let at = line(s.span().start);
        for n in &item.nodes {
            lines.entry(n.clone()).or_insert(at);
        }
        if !item.blocks.is_empty() {
            // A websocket: each block's trigger on its key's line, its statements on theirs.
            let written = socket_blocks_of(s);
            for (k, (trigger, body)) in item.blocks.iter().enumerate() {
                match written.get(k).filter(|_| written.len() == item.blocks.len()) {
                    Some((key, f)) => {
                        lines.entry(trigger.clone()).or_insert(line(*key));
                        arrow_lines(f, body, line(*key), &line, &mut lines);
                    }
                    None => {
                        lines.entry(trigger.clone()).or_insert(at);
                        body.iter().for_each(|st| place(st, at, &mut lines));
                    }
                }
            }
            continue;
        }
        let Some(handler) = handler_of(s) else { continue };
        arrow_lines(handler, &item.body, at, &line, &mut lines);
    }
    lines
}

/// Each of a handler's statements' nodes on its line in the arrow `f` as laid out.
fn arrow_lines(f: &js::ArrowFunctionExpression, body: &[Stmt], at: u32, line: &dyn Fn(u32) -> u32, lines: &mut BTreeMap<String, u32>) {
    match &f.body {
        js::ArrowFunctionBody::FunctionBody(b) => walk(body, &b.statements, at, line, lines),
        // An arrow whose body is its answer: every node is on that answer's line.
        answer => {
            let at = answer.as_expression().map(|e| line(e.span().start)).unwrap_or(at);
            for st in body {
                place(st, at, lines);
            }
        }
    }
}

/// A websocket's blocks as laid out, `route.websocket(path, { open: (req) => … })`: where each
/// key starts, and its arrow.
fn socket_blocks_of<'a>(s: &'a js::Statement<'a>) -> Vec<(u32, &'a js::ArrowFunctionExpression<'a>)> {
    let js::Statement::ExpressionStatement(e) = s else { return vec![] };
    let js::Expression::CallExpression(c) = &e.expression else { return vec![] };
    let Some(js::Expression::ObjectExpression(o)) = c.arguments.get(1).and_then(|a| a.as_expression()) else { return vec![] };
    o.properties
        .iter()
        .filter_map(|p| match p {
            js::ObjectPropertyKind::ObjectProperty(p) => match &p.value {
                js::Expression::ArrowFunctionExpression(f) => Some((p.span.start, &**f)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The function a handler's statement passes: its last argument but the options, an arrow.
fn handler_of<'a>(s: &'a js::Statement<'a>) -> Option<&'a js::ArrowFunctionExpression<'a>> {
    let call = match s {
        js::Statement::ExpressionStatement(e) => match &e.expression {
            js::Expression::CallExpression(c) => c,
            _ => return None,
        },
        js::Statement::ExportDeclaration(e) => match &e.declaration {
            js::Declaration::VariableDeclaration(v) => match v.declarations.first().and_then(|d| d.init.as_ref()) {
                Some(js::Expression::CallExpression(c)) => c,
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    call.arguments.iter().find_map(|a| match a.as_expression() {
        Some(js::Expression::ArrowFunctionExpression(f)) => Some(&**f),
        _ => None,
    })
}

/// Each of `stmts`' nodes on its statement's line, and those inside on theirs, `statements` being
/// the text's; where the two don't pair up, on `parent`'s line.
fn walk(stmts: &[Stmt], statements: &[js::Statement], parent: u32, line: &dyn Fn(u32) -> u32, lines: &mut BTreeMap<String, u32>) {
    if stmts.len() != statements.len() {
        for s in stmts {
            place(s, parent, lines);
        }
        return;
    }
    for (s, st) in stmts.iter().zip(statements) {
        let at = line(st.span().start);
        for n in &s.nodes {
            lines.entry(n.clone()).or_insert(at);
        }
        match st {
            js::Statement::IfStatement(i) => {
                let inside: &[js::Statement] = match &i.consequent {
                    js::Statement::BlockStatement(b) => &b.body,
                    one => std::slice::from_ref(one),
                };
                walk(&s.kids, inside, at, line, lines);
            }
            js::Statement::SwitchStatement(w) => {
                let cases: Vec<&js::SwitchCase> = w.cases.iter().filter(|c| !c.consequent.is_empty()).collect();
                if cases.len() != s.kids.len() {
                    s.kids.iter().for_each(|k| place(k, at, lines));
                    continue;
                }
                for (k, c) in s.kids.iter().zip(cases) {
                    let at = line(c.consequent[0].span().start);
                    place(k, at, lines);
                }
            }
            _ => s.kids.iter().for_each(|k| place(k, at, lines)),
        }
    }
}

/// `s`'s nodes, and its statements', all on line `at`.
fn place(s: &Stmt, at: u32, lines: &mut BTreeMap<String, u32>) {
    for n in &s.nodes {
        lines.entry(n.clone()).or_insert(at);
    }
    for k in &s.kids {
        place(k, at, lines);
    }
}

/// Whether `unit` is a `js` node's composite: one child is a module (the engine), another the
/// `const` holding its source.
pub(crate) fn is_js_node(store: &MapResolver, unit: &holon_core::Unit) -> bool {
    js_parts(store, unit).is_some()
}

/// A `js` node's engine unit and source text, when `unit` is one.
fn js_parts<'s>(store: &'s MapResolver, unit: &holon_core::Unit) -> Option<(&'s holon_core::Unit, String)> {
    let UnitBody::Composite { children, .. } = &unit.body else { return None };
    let mut engine: Option<&holon_core::Unit> = None;
    let mut source: Option<String> = None;
    for c in children {
        let child = store.resolve(c)?;
        match &child.body {
            UnitBody::Module { .. } => engine = Some(child),
            UnitBody::Primitive { name } if name == "const" => {
                // The source is the text holding `) => {`; another text (the words of the body's
                // failure, S2 step 5) is not.
                let is_text = child.params.iter().any(|p| matches!(p, holon_core::Param::Frozen { name, value } if name == "type" && value == "Text"));
                if is_text && source.is_none() {
                    source = child.params.iter().find_map(|p| match p {
                        holon_core::Param::Frozen { name, value } if name == "value" && value.contains(") => {") => Some(value.clone()),
                        _ => None,
                    });
                }
            }
            _ => {}
        }
    }
    Some((engine?, source?))
}

/// A js node's body and budgets as `js(function out(a, b) { … }, { fuel, memory })` writes them:
/// the body verbatim, each budget only where it differs from the default.
fn js_parts_ts(store: &MapResolver, unit: &holon_core::Unit) -> Option<(String, Option<u64>, Option<u64>)> {
    let (engine, source) = js_parts(store, unit)?;
    let open = source.find(") => {")?;
    let body = source[open + ") => {".len()..source.len().saturating_sub(1)].to_string();
    let budget = |name: &str, default: u64| -> Option<u64> {
        engine.params.iter().find_map(|p| match p {
            holon_core::Param::Frozen { name: n, value } if n == name => value.parse::<u64>().ok().filter(|v| *v != default),
            _ => None,
        })
    };
    Some((body, budget(holon_core::FUEL_PARAM, holon_module::JS_DEFAULT_FUEL), budget(holon_core::MEMORY_PARAM, holon_module::JS_DEFAULT_MEMORY)))
}

impl<'s> Printer<'s> {
    /// Every collection, folder, database, channel, called flow, secret, state key and mail any
    /// leaf names, the functions' leaves included.
    fn collect_collections(&mut self, nodes: &[Node]) -> Result<(), String> {
        /// The param naming what a leaf reads or writes: a collection's, a folder's, a
        /// database's or a channel's (a piped call's `pipe`), a flow's, a secret's, a state key, or
        /// a mail's.
        fn named_by(leaf: &str) -> Option<&'static str> {
            if leaf == "secret" {
                Some("name")
            } else if leaf == "store_read" || leaf == "store_write" {
                Some("key")
            } else if leaf.starts_with("collection_") {
                Some("collection")
            } else if leaf.starts_with("file_") && leaf != "file_arrival" {
                Some("folder")
            } else if leaf.starts_with("db_") {
                Some("database")
            } else if leaf.starts_with("channel_") {
                Some("channel")
            } else if leaf == "mail_send" {
                Some("mail")
            } else if leaf == "queue_send" {
                Some("queue")
            } else if leaf == "http_stream" {
                // A piped call's channel (empty when it isn't piped).
                Some("pipe")
            } else if leaf == "flow_call" || leaf == "flow_start" {
                Some("flow")
            } else {
                None
            }
        }
        type Found = (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>, BTreeSet<String>);
        fn found(out: &mut Found, param: &str, name: String) {
            if !name.is_empty() {
                match param {
                    "collection" => &mut out.0,
                    "folder" => &mut out.1,
                    "database" => &mut out.2,
                    "flow" => &mut out.4,
                    "name" => &mut out.5,
                    "key" => &mut out.6,
                    "mail" => &mut out.7,
                    "queue" => &mut out.8,
                    _ => &mut out.3,
                }
                .insert(name);
            }
        }
        fn walk(store: &MapResolver, hash: &holon_core::Hash, seen: &mut HashSet<holon_core::Hash>, out: &mut Found) {
            if !seen.insert(*hash) {
                return;
            }
            let Some(unit) = store.resolve(hash) else { return };
            match &unit.body {
                UnitBody::Primitive { name } if named_by(name).is_some() => {
                    let param = named_by(name).expect("checked");
                    if let Some(c) = unit.params.iter().find_map(|p| match p {
                        holon_core::Param::Frozen { name, value } if name == param => Some(value.clone()),
                        _ => None,
                    }) {
                        found(out, param, c);
                    }
                }
                UnitBody::Composite { children, .. } => {
                    for c in children {
                        walk(store, c, seen, out);
                    }
                }
                // A list method's function: what it writes or sends is the file's to import too.
                UnitBody::Primitive { name } if PASSES_EXTRA.contains(&name.as_str()) => {
                    let given = unit.params.iter().find_map(|p| match p {
                        holon_core::Param::Frozen { name, value } if name == "fn" => Some(value.as_str()),
                        _ => None,
                    });
                    if let Some((h, _)) = given.and_then(|f| resolve(store, f).ok()) {
                        walk(store, &h, seen, out);
                    }
                }
                _ => {}
            }
        }
        let mut seen = HashSet::new();
        let mut out: Found = Default::default();
        for n in nodes {
            match &n.data.body {
                PlacedBody::Primitive if named_by(&n.data.name).is_some() => {
                    let param = named_by(&n.data.name).expect("checked");
                    found(&mut out, param, n.param(param).to_string());
                }
                PlacedBody::Primitive if PASSES_EXTRA.contains(&n.data.name.as_str()) && !n.param("fn").is_empty() => {
                    if let Ok((h, _)) = resolve(self.store, n.param("fn")) {
                        walk(self.store, &h, &mut seen, &mut out);
                    }
                }
                PlacedBody::Composite { hash } => {
                    let (h, _) = resolve(self.store, hash)?;
                    walk(self.store, &h, &mut seen, &mut out);
                }
                _ => {}
            }
        }
        (self.collections, self.folders, self.databases, self.channels, self.calls, self.secrets, self.state, self.mails, self.queues) = out;
        // A start of its own action calls no other flow.
        if let Some(own) = &self.own {
            self.calls.remove(own);
        }
        Ok(())
    }

    /// What the text imports by name must be a name TypeScript writes: each store, secret, state
    /// key and action.
    fn check_names(&self) -> Result<(), String> {
        let stores = [("collection", &self.collections), ("folder", &self.folders), ("database", &self.databases), ("channel", &self.channels), ("mail", &self.mails), ("feed", &self.feeds), ("queue", &self.queues)];
        for (kind, names) in stores {
            for n in names.iter().chain(if kind == "folder" { self.watched.iter().collect::<Vec<_>>() } else { vec![] }) {
                if !is_identifier(n) || JS_RESERVED.contains(&n.as_str()) || VOCAB.contains(&n.as_str()) || ["state", "now", "random", "random_bytes"].contains(&n.as_str()) {
                    return Err(format!("the {kind} \"{n}\" has no TypeScript form: TypeScript imports it by its name, so name it as a word (letters, digits, _)"));
                }
            }
        }
        for s in &self.secrets {
            if !is_identifier(s) {
                return Err(format!("the secret \"{s}\" has no TypeScript form: name it as a word (letters, digits, _)"));
            }
        }
        for k in &self.state {
            if !is_identifier(k) {
                return Err(format!("the state key \"{k}\" has no TypeScript form: state.key takes a word (letters, digits, _)"));
            }
        }
        for a in &self.actions {
            if !is_identifier(a) || JS_RESERVED.contains(&a.as_str()) {
                return Err(format!("the action \"{a}\" has no TypeScript form: an action is exported by its name, a word (letters, digits, _)"));
            }
        }
        Ok(())
    }

    /// The names a binding, a parameter or a function never takes, whatever is imported: what
    /// JavaScript keeps, `"holon"`'s words, the stores, the flow's actions.
    fn fixed_names(&self) -> HashSet<String> {
        // `"holon"`'s words the file imports, once the first pass has found which (a function
        // never takes one, whichever).
        let vocab = VOCAB.iter().filter(|w| **w == "flow" || self.vocab_used.as_ref().is_some_and(|used| used.contains(**w)));
        let mut out: HashSet<String> = JS_RESERVED.iter().chain(GLOBALS).chain(vocab).chain(&["state", "now", "random", "random_bytes"]).map(|s| s.to_string()).collect();
        out.extend(self.collections.iter().chain(&self.folders).chain(&self.databases).chain(&self.channels).chain(&self.mails).chain(&self.feeds).chain(&self.queues).chain(&self.watched).cloned());
        out.extend(self.actions.iter().cloned());
        out.extend(self.calls.iter().map(|f| call_noun(f)));
        out
    }

    /// The names the imports go by, once the first pass found them: each its own, but where it
    /// would clash with another name of the file (a function's, a store's, another import's).
    fn settle_imports(&mut self) {
        let mut taken = self.fixed_names();
        taken.extend(self.seeded.values().cloned());
        let claim = |candidates: Vec<String>, taken: &mut HashSet<String>| -> String {
            let mut name = candidates.iter().find(|c| !taken.contains(*c) && !JS_RESERVED.contains(&c.as_str())).cloned().unwrap_or_else(|| candidates[candidates.len() - 1].clone());
            while taken.contains(&name) || JS_RESERVED.contains(&name.as_str()) {
                name.push('_');
            }
            taken.insert(name.clone());
            name
        };
        for leaf in self.leaves.clone() {
            let local = claim(vec![leaf.clone(), format!("{leaf}_")], &mut taken);
            self.leaf_local.insert(leaf, local);
        }
        for s in self.secrets.clone() {
            let local = claim(vec![s.clone(), format!("{s}_secret")], &mut taken);
            self.secret_local.insert(s, local);
        }
        for h in self.hosts.clone() {
            let (base, last) = host_names(&h);
            let local = claim(vec![base.clone(), format!("{base}_{last}")], &mut taken);
            self.host_local.insert(h, local);
        }
        for (slug, actions) in self.flow_actions.clone() {
            for a in actions {
                let local = claim(vec![a.clone(), format!("{}_{a}", call_noun(&slug))], &mut taken);
                self.action_local.insert((slug.clone(), a), local);
            }
        }
    }

    /// The name leaf `leaf` is called by, imported from "holon".
    fn leaf(&mut self, leaf: &str) -> String {
        self.leaves.insert(leaf.to_string());
        self.leaf_local.get(leaf).cloned().unwrap_or_else(|| if JS_RESERVED.contains(&leaf) { format!("{leaf}_") } else { leaf.to_string() })
    }

    /// The name secret `name` is read by.
    fn secret(&mut self, name: &str) -> Result<String, String> {
        if !self.secrets.contains(name) {
            return Err(format!("the secret \"{name}\" has no TypeScript form: name it as a word (letters, digits, _)"));
        }
        Ok(self.secret_local.get(name).cloned().unwrap_or_else(|| name.to_string()))
    }

    /// The name host `host` is called through.
    fn host(&mut self, host: &str) -> String {
        if !self.hosts.iter().any(|h| h == host) {
            self.hosts.push(host.to_string());
        }
        self.host_local.get(host).cloned().unwrap_or_else(|| host_names(host).0)
    }

    /// The name another flow's action is called by.
    fn action(&mut self, flow: &str, action: &str) -> String {
        self.flow_actions.entry(flow.to_string()).or_default().insert(action.to_string());
        self.action_local.get(&(flow.to_string(), action.to_string())).cloned().unwrap_or_else(|| action.to_string())
    }

    /// The imports of what the text uses and declares, in the order the converter writes them.
    fn imports(&self, optional: &BTreeSet<String>) -> Vec<String> {
        let mut holon: Vec<String> = self.vocab.iter().cloned().collect();
        holon.push("flow".into());
        for leaf in &self.leaves {
            let local = &self.leaf_local[leaf];
            holon.push(if local == leaf { leaf.clone() } else { format!("{leaf} as {local}") });
        }
        holon.sort();
        holon.dedup();
        let mut out = vec![format!("import {{ {} }} from \"holon\"", holon.join(", "))];
        if self.uses_state || !self.state.is_empty() {
            out.push("import state from \"state\"".into());
        }
        for s in &self.secrets {
            let local = &self.secret_local[s];
            let with = if optional.contains(s) { " with { optional: \"true\" }" } else { "" };
            out.push(format!("import {local} from \"secret:{s}\"{with}"));
        }
        for c in &self.collections {
            out.push(format!("import {c} from \"collection:{c}\""));
        }
        for f in self.folders.iter().filter(|f| !self.watched.contains(f)) {
            out.push(format!("import {f} from \"folder:{f}\""));
        }
        for d in &self.databases {
            out.push(format!("import {d} from \"database:{d}\""));
        }
        for c in &self.channels {
            out.push(format!("import {c} from \"channel:{c}\""));
        }
        for m in &self.mails {
            out.push(format!("import {m} from \"mail:{m}\""));
        }
        for f in &self.feeds {
            out.push(format!("import {f} from \"feed:{f}\""));
        }
        for q in &self.queues {
            out.push(format!("import {q} from \"queue:{q}\""));
        }
        for f in &self.watched {
            out.push(format!("import {f} from \"folder:{f}\""));
        }
        for h in &self.hosts {
            out.push(format!("import {} from \"host:{h}\"", self.host_local[h]));
        }
        if self.uses_now {
            out.push("import { now } from \"holon:clock\"".into());
        }
        match (self.uses_random, self.uses_random_bytes) {
            (true, true) => out.push("import { random, random_bytes } from \"holon:random\"".into()),
            (true, false) => out.push("import { random } from \"holon:random\"".into()),
            (false, true) => out.push("import { random_bytes } from \"holon:random\"".into()),
            (false, false) => {}
        }
        for (slug, actions) in &self.flow_actions {
            let named: Vec<String> = actions
                .iter()
                .map(|a| {
                    let local = &self.action_local[&(slug.clone(), a.clone())];
                    if local == a { a.clone() } else { format!("{a} as {local}") }
                })
                .collect();
            out.push(format!("import {{ {} }} from \"flow:{slug}\"", named.join(", ")));
        }
        out
    }

    /// `flow("name", { deployment, tags, taint, never_keep })`, from the document's settings: the
    /// block as the text wrote it, or, for a document that keeps its defaults alone (a canvas's),
    /// the block of those (`Deployment::of_defaults`).
    fn settings(&self, doc: &FlowDocument) -> Result<String, String> {
        let name = self.own.clone().unwrap_or_default();
        let mut fields = Vec::new();
        if let Some(s) = &doc.server {
            // A port is written as the number it is: one that reads as another (`08080`, `+80`) or
            // as none (`0`) has no form the text keeps.
            if !s.port.is_empty() && !s.port.parse::<u16>().is_ok_and(|p| p >= 1 && p.to_string() == s.port) {
                return Err(format!("the port \"{}\" has no TypeScript form: a port is a number from 1 to 65535, deployment: {{ port: 8080 }}", s.port));
            }
            if let Some(d) = s.block() {
                fields.push(format!("deployment: {}", d.text()));
            }
        }
        if let Some(s) = &doc.server {
            if !s.tags.is_empty() {
                fields.push(format!("tags: [{}]", s.tags.iter().map(|t| quote(t)).collect::<Vec<_>>().join(", ")));
            }
            if !s.taint.is_empty() {
                fields.push(format!("taint: [{}]", s.taint.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", ")));
            }
            if !s.never_keep.is_empty() {
                fields.push(format!("never_keep: [{}]", s.never_keep.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", ")));
            }
        }
        Ok(if fields.is_empty() { format!("flow({})", quote(&name)) } else { format!("flow({}, {{ {} }})", quote(&name), fields.join(", ")) })
    }

    /// The handlers (routes, clocks, file and mail handlers, actions) in the order of their nodes; the
    /// functions they place go to `defs` as they are met.
    fn items(&mut self, doc: &FlowDocument) -> Result<Vec<Item>, String> {
        let flow_groups = groups_of(&doc.nodes, &doc.edges);
        let (routes, mut errors) = find_routes_in(&doc.nodes, &flow_groups);
        let (clocks, clock_errors) = find_clocks_in(&doc.nodes, &flow_groups);
        errors.extend(clock_errors);
        let (files, file_errors) = find_files_in(&doc.nodes, &flow_groups);
        errors.extend(file_errors);
        let (mails, mail_errors) = find_mails_in(&doc.nodes, &flow_groups);
        errors.extend(mail_errors);
        let (feeds, feed_errors) = find_feeds_in(&doc.nodes, &flow_groups);
        errors.extend(feed_errors);
        let (queues, queue_errors) = find_queues_in(&doc.nodes, &flow_groups);
        errors.extend(queue_errors);
        let (actions, action_errors) = find_actions_in(&doc.nodes, &flow_groups);
        errors.extend(action_errors);
        let (sockets, socket_errors) = find_websockets_in(&doc.nodes, &flow_groups, &routes);
        errors.extend(socket_errors);
        if !errors.is_empty() {
            return Err(format!("{}: TypeScript writes each handler with its own nodes", errors.join("; ")));
        }
        let ids: Vec<&str> = doc.nodes.iter().map(|n| n.id.as_str()).collect();
        let flow = FlowIndex::new(doc);
        let by_id = &flow.by_id;
        let position: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let first = |node_ids: &[String]| node_ids.iter().map(|id| position[id.as_str()]).min().unwrap_or(usize::MAX);
        enum Handler<'r> {
            Route(&'r crate::routes::RouteGroup),
            Clock(&'r crate::routes::ClockGroup),
            File(&'r crate::routes::FileGroup),
            Mail(&'r crate::routes::MailGroup),
            Feed(&'r crate::routes::FeedGroup),
            Queue(&'r crate::routes::QueueGroup),
            Action(&'r crate::routes::ActionGroup),
            /// A websocket's blocks on one path, in the order their nodes are.
            Socket(&'r str, Vec<&'r crate::routes::SocketGroup>),
        }
        let mut paths: Vec<&str> = Vec::new();
        for s in &sockets {
            if !paths.contains(&s.path.as_str()) {
                paths.push(&s.path);
            }
        }
        let socket_handlers = paths.into_iter().map(|path| {
            let mut blocks: Vec<&crate::routes::SocketGroup> = sockets.iter().filter(|s| s.path == path).collect();
            blocks.sort_by_key(|s| first(&s.node_ids));
            (blocks.iter().map(|s| first(&s.node_ids)).min().unwrap_or(usize::MAX), Handler::Socket(path, blocks))
        });
        let mut handlers: Vec<(usize, Handler)> = routes
            .iter()
            .map(|r| (first(&r.node_ids), Handler::Route(r)))
            .chain(clocks.iter().map(|c| (first(&c.node_ids), Handler::Clock(c))))
            .chain(files.iter().map(|f| (first(&f.node_ids), Handler::File(f))))
            .chain(mails.iter().map(|m| (first(&m.node_ids), Handler::Mail(m))))
            .chain(feeds.iter().map(|f| (first(&f.node_ids), Handler::Feed(f))))
            .chain(queues.iter().map(|q| (first(&q.node_ids), Handler::Queue(q))))
            .chain(actions.iter().map(|a| (first(&a.node_ids), Handler::Action(a))))
            .chain(socket_handlers)
            .collect();
        handlers.sort_by_key(|(at, _)| *at);
        let handled: HashSet<&String> = routes
            .iter()
            .flat_map(|r| &r.node_ids)
            .chain(clocks.iter().flat_map(|c| &c.node_ids))
            .chain(files.iter().flat_map(|f| &f.node_ids))
            .chain(mails.iter().flat_map(|m| &m.node_ids))
            .chain(feeds.iter().flat_map(|f| &f.node_ids))
            .chain(queues.iter().flat_map(|q| &q.node_ids))
            .chain(actions.iter().flat_map(|a| &a.node_ids))
            .chain(sockets.iter().flat_map(|s| &s.node_ids))
            .collect();
        let stray: Vec<Vec<String>> = flow_groups.into_iter().filter(|g| !g.iter().any(|id| handled.contains(id))).collect();
        if !stray.is_empty() {
            let what = if doc.nodes.iter().any(|n| n.data.name == "file_arrival") {
                " (a file that arrives is a file handler's parameter now: on.file.created(folder, (f) => …))"
            } else {
                ""
            };
            return Err(format!("nothing starts this flow: add a route, a clock, a file, mail, feed or queue handler or an action{what}"));
        }
        let mut items = Vec::new();
        for (_, handler) in handlers {
            let (ids, item) = match handler {
                Handler::Route(r) => {
                    let request = by_id[r.request_id.as_str()];
                    let item = if !holon_core::METHODS.contains(&r.method.as_str()) {
                        Err(format!("{} {}: TypeScript has no route.{}(…)", r.method, r.path, r.method.to_ascii_lowercase()))
                    } else {
                        let opts = [("resumes", r.resume.as_str()), ("log", log_option(&r.log))];
                        let head = format!("route.{}({}, ", r.method.to_ascii_lowercase(), quote(&r.path));
                        self.vocab.insert("route".into());
                        self.handler(doc, &flow, &r.node_ids, request, Kind::Route, head, options(&opts), &format!("{} {}", r.method, r.path))
                    };
                    (&r.node_ids, item)
                }
                Handler::Clock(c) => {
                    let tick = by_id[c.every_id.as_str()];
                    self.vocab.insert("every".into());
                    let head = format!("every({}, ", quote(&holon_core::period_text(c.seconds)));
                    (&c.node_ids, self.handler(doc, &flow, &c.node_ids, tick, Kind::Every, head, options(&[("log", log_option(&c.log))]), &c.label))
                }
                Handler::File(f) => {
                    let on = by_id[f.on_file_id.as_str()];
                    self.vocab.insert("on".into());
                    let head = format!("on.file.{}({}, ", if f.deleted { "deleted" } else { "created" }, f.folder);
                    (&f.node_ids, self.handler(doc, &flow, &f.node_ids, on, Kind::File, head, options(&[("matching", f.matching.as_str()), ("log", log_option(&f.log))]), &f.label))
                }
                Handler::Mail(m) => {
                    let on = by_id[m.on_mail_id.as_str()];
                    self.vocab.insert("on".into());
                    let head = format!("on.mail({}, ", m.mail);
                    (&m.node_ids, self.handler(doc, &flow, &m.node_ids, on, Kind::Mail, head, options(&[("log", log_option(&m.log))]), &m.label))
                }
                Handler::Feed(f) => {
                    let on = by_id[f.on_feed_id.as_str()];
                    self.vocab.insert("on".into());
                    let head = format!("on.feed({}, ", f.feed);
                    (&f.node_ids, self.handler(doc, &flow, &f.node_ids, on, Kind::Feed, head, options(&[("log", log_option(&f.log))]), &f.label))
                }
                Handler::Queue(q) => {
                    let on = by_id[q.on_queue_id.as_str()];
                    self.vocab.insert("on".into());
                    let head = format!("on.queue({}, ", q.queue);
                    (&q.node_ids, self.handler(doc, &flow, &q.node_ids, on, Kind::Queue, head, options(&[("log", log_option(&q.log))]), &q.label))
                }
                Handler::Action(a) => {
                    let input = by_id[a.action_id.as_str()];
                    self.vocab.insert("action".into());
                    let head = format!("export const {} = action(", a.name);
                    (&a.node_ids, self.handler(doc, &flow, &a.node_ids, input, Kind::Action, head, options(&[("log", log_option(&a.log))]), &a.label))
                }
                // Each block's mistake is kept by the block (`websocket`).
                Handler::Socket(path, blocks) => (&blocks[0].node_ids, self.websocket(doc, &flow, path, &blocks)),
            };
            match item {
                Ok(item) => items.push(item),
                Err(why) => self.refuse(ids, why)?,
            }
        }
        Ok(items)
    }

    /// A handler's (or a websocket block's) mistake, `why`: kept with its nodes when the printer is
    /// asked for every handler it can't write ([`refused_handlers`]), else the writing's end.
    fn refuse(&mut self, ids: &[String], why: String) -> Result<(), String> {
        match &mut self.refused {
            Some(all) => {
                all.push((ids.to_vec(), why));
                Ok(())
            }
            None => Err(why),
        }
    }

    /// A test's printer mistake, on purpose, for the handler `label` ([`MISPRINT`]).
    #[cfg(test)]
    fn misprint(label: &str) -> Result<(), String> {
        MISPRINT.with(|m| m.borrow().as_ref().and_then(|f| f(label))).map_or(Ok(()), Err)
    }

    /// A handler: `head`, its function, `options`, `)`; its trigger is `trigger`.
    #[allow(clippy::too_many_arguments)]
    fn handler(&mut self, doc: &FlowDocument, flow: &FlowIndex, node_ids: &[String], trigger: &Node, kind: Kind, head: String, options: String, label: &str) -> Result<Item, String> {
        let fallback = match kind {
            Kind::Route => "req",
            Kind::Action => "input",
            Kind::File => "f",
            Kind::Mail => "m",
            Kind::Feed => "e",
            Kind::Queue => "m",
            _ => "",
        };
        let (function, body) = self.handler_function(doc, flow, node_ids, trigger, kind, fallback, label)?;
        Ok(Item { text: format!("{head}{function}{options})"), nodes: vec![trigger.id.clone()], body, blocks: vec![] })
    }

    /// `route.websocket(path, { open: …, message: …, close: … }, { log })`: each block's function
    /// as a route's (`open`) or an action's (`message`, and `close`, whose only answer is the
    /// nothing of one that calls alone), in that order.
    fn websocket(&mut self, doc: &FlowDocument, flow: &FlowIndex, path: &str, blocks: &[&crate::routes::SocketGroup]) -> Result<Item, String> {
        let by_id = &flow.by_id;
        self.vocab.insert("route".into());
        let (mut fields, mut written) = (Vec::new(), Vec::new());
        for g in blocks {
            let trigger = by_id[g.socket_id.as_str()];
            let (kind, fallback) = match g.on.as_str() {
                "open" => (Kind::Route, "req"),
                "message" => (Kind::Action, "m"),
                _ => (Kind::Action, "c"),
            };
            let made = if g.on == "close"
                && let Some(r) = g.node_ids.iter().map(|id| by_id[id.as_str()]).find(|n| n.is_template("respond"))
                && (r.param("status") != "204" || doc.edges.iter().any(|w| w.target == r.id && w.input() != "request"))
            {
                Err(format!("{}: a close block answers nobody", g.label))
            } else {
                self.handler_function(doc, flow, &g.node_ids, trigger, kind, fallback, &g.label)
            };
            match made {
                Ok((function, body)) => {
                    fields.push(format!("{}: {function}", g.on));
                    written.push((trigger.id.clone(), body));
                }
                // Kept by its block, the others written on, when every handler's is asked for.
                Err(why) => self.refuse(&g.node_ids, why)?,
            }
        }
        let levels: Vec<(&str, &str)> = blocks.iter().map(|g| (g.on.as_str(), log_option(&g.log))).collect();
        let options = match levels.first() {
            Some((_, first)) if !first.is_empty() && levels.iter().all(|(_, l)| l == first) => format!(", {{ log: {} }}", quote(first)),
            _ if levels.iter().any(|(_, l)| !l.is_empty()) => {
                let each: Vec<String> = levels.iter().filter(|(_, l)| !l.is_empty()).map(|(on, l)| format!("{on}: {}", quote(l))).collect();
                format!(", {{ log: {{ {} }} }}", each.join(", "))
            }
            _ => String::new(),
        };
        Ok(Item { text: format!("route.websocket({}, {{ {} }}{options})", quote(path), fields.join(", ")), nodes: vec![], body: vec![], blocks: written })
    }

    /// A handler's function, `(req) => …`, and its statements; `fallback` names its parameter
    /// when the text gave it none it can keep.
    #[allow(clippy::too_many_arguments)]
    fn handler_function(&mut self, doc: &FlowDocument, flow: &FlowIndex, node_ids: &[String], trigger: &Node, kind: Kind, fallback: &str, label: &str) -> Result<(String, Vec<Stmt>), String> {
        #[cfg(test)]
        Self::misprint(label)?;
        let nodes: Vec<&Node> = node_ids.iter().map(|id| flow.by_id[id.as_str()]).collect();
        // Its own wires only, in the flow's order (`FlowIndex::wires`).
        let ws: Vec<BlockWire> = flow.wires(doc, node_ids);
        let early = match kind == Kind::Action && returns_before_a_wait(&nodes, &ws) {
            true => Some(early_answers(&nodes, &ws, false).map_err(|why| format!("{label} answers before its first wait in a shape the text can't write ({why}): the text writes it as if (test) return value, right above the wait"))?),
            // Before the rest, where the answer has that shape: else written as before.
            false if self.rows.is_some() && matches!(kind, Kind::Route | Kind::Action) && may_answer_early(&nodes, &ws) => {
                early_answers(&nodes, &ws, true).ok().filter(|e| !self.rows.as_ref().is_some_and(|off| off.contains(&e.answer)))
            }
            false => None,
        };
        if early.as_ref().is_some_and(|e| !e.rest) && !self.early.iter().any(|(l, _)| l == label) {
            self.early.push((label.to_string(), trigger.param("name").to_string()));
        }
        if let Some(e) = early.as_ref().filter(|e| e.rest) {
            self.rowed.insert(e.answer.clone());
            // A name the rows took out with a step goes to what stands in for it, unless that
            // has one: `const card = …` held to the statement's tie is the `?:` it held.
            for (from, to) in &e.renamed {
                if let Some(name) = self.bindings.get(from).cloned()
                    && !self.bindings.contains_key(to)
                {
                    self.bindings.insert(to.clone(), name);
                }
            }
        }
        let (nodes, ws) = match &early {
            Some(e) => (e.nodes(nodes), e.wires.clone()),
            None => (nodes, ws),
        };
        let param = if kind == Kind::Every { String::new() } else { self.handle_name(&trigger.id, fallback) };
        // Written again where a step placed in a branch came out on a line of its own: it keeps
        // its tie then (`Block::bound_in_arm`). Each writing keeps more, so it ends.
        let mut keep: HashSet<String> = HashSet::new();
        let (group, read, awaits, body) = loop {
            let mut group = Group::new(nodes.clone(), ws.clone(), vec![], &keep);
            if let Some(e) = &early {
                e.above_the_wait(&mut group);
            }
            if let Some(failing) = &group.chain.leftover {
                return Err(format!("{label}: {}", pieces_wait("a step", failing)));
            }
            if let Some(why) = unwritable(&group.nodes, &group.incoming, Some(&trigger.id)) {
                return Err(format!("{label}: {why}"));
            }
            let request = (kind != Kind::Every).then(|| (trigger.id.clone(), param.clone()));
            self.methods = early.as_ref().map(|e| e.methods.clone()).unwrap_or_default();
            let held = early.as_ref().filter(|e| e.rest).map(|e| e.held(|id| self.bindings.get(id).is_some_and(|b| !hidden(b)))).unwrap_or_default();
            let mut block = Block::new(self, &group, kind, request);
            block.held.extend(held);
            if kind == Kind::Every {
                block.tick = Some(trigger.id.clone());
            }
            let body = block.body();
            let (read, awaits, again) = (block.param_read, block.awaits, std::mem::take(&mut block.bound_in_arm));
            self.methods.clear();
            if !again.is_empty() && !again.is_subset(&keep) {
                keep.extend(again);
                continue;
            }
            break (group, read, awaits, body);
        };
        let mut body = body?;
        place_beside(&mut body, &group.beside);
        if let Some(e) = &early {
            e.place(&mut body);
        }
        let params = if kind == Kind::Every || (!read && param == fallback) { "()".to_string() } else { format!("({param})") };
        let asy = if awaits { "async " } else { "" };
        // A route or action that only answers is its answer; an object alone, in parentheses.
        if let [only] = body.as_slice()
            && matches!(kind, Kind::Route | Kind::Action)
            && let Some(value) = only.text.strip_prefix("return ")
            && only.kids.is_empty()
            && only.after.is_none()
        {
            let object = value.starts_with('{') && is_one_group(value);
            if object || !value.starts_with('{') {
                let value = if object { format!("({value})") } else { value.to_string() };
                return Ok((format!("{asy}{params} => {value}"), body));
            }
        }
        let text = body.iter().map(|s| s.text.clone()).collect::<Vec<_>>().join("\n");
        Ok((format!("{asy}{params} => {{\n{text}\n}}"), body))
    }

    /// The name a handler's parameter goes by: the text's, or `fallback` when it has none it
    /// can keep.
    fn handle_name(&self, id: &str, fallback: &str) -> String {
        let n = self.bindings.get(id).map(|n| ts_name(n)).unwrap_or_else(|| fallback.into());
        let free = is_identifier(&n) && !self.avoid.contains(&n) && local_name(&n) == self.bindings.get(id).cloned().unwrap_or_else(|| local_name(&n));
        if free { n } else { fallback.into() }
    }

    /// A function's name, by hash, taken once: the document's, or one made up from `hint`; the
    /// function is written the first time it is asked for.
    fn function_for(&mut self, hash: &str, hint: &str) -> Result<String, String> {
        if let Some(known) = self.def_names.get(hash) {
            return Ok(known.clone());
        }
        let hname = match self.seeded.get(hash) {
            Some(n) => n.clone(),
            None => {
                let base = identifier(self.names.get(hash).map(String::as_str).unwrap_or(hint));
                let mut hname = base.clone();
                while self.avoid.contains(&hname) || VOCAB.contains(&hname.as_str()) || taken(&hname) || self.def_names.values().any(|n| *n == hname) {
                    hname.push('_');
                }
                hname
            }
        };
        self.def_names.insert(hash.into(), hname.clone());
        let item = self.function(hash, &hname)?;
        self.defs.push(item);
        Ok(hname)
    }

    /// `function name(a, b) { … return … }`, or a js node's `const name = js(…)`: the unit's
    /// children as nodes, its edges as wires, its boundary as the parameters and what it returns.
    /// Functions inside are written first.
    fn function(&mut self, hash: &str, hname: &str) -> Result<Item, String> {
        // The text's names are by the steps' ids in the document. A function's steps, opened,
        // are numbered by their place in it (`child_nodes`), which can be the id of a step of a
        // handler's: written with the handler's names, the function came out otherwise the second
        // time it was printed (statement-archive's `archived` took `text_contains` and `guard_2`).
        // The lowering keeps a function's own names apart (`twice.add-1`), by another numbering,
        // so none of them is found here either way: the function is written with none.
        let outer = std::mem::take(&mut self.bindings);
        let item = self.function_inside(hash, hname);
        self.bindings = outer;
        item
    }

    fn function_inside(&mut self, hash: &str, hname: &str) -> Result<Item, String> {
        let (_, unit) = resolve(self.store, hash)?;
        let unit = unit.clone();
        if is_js_node(self.store, &unit) {
            return self.js_def(&unit, hname);
        }
        let opened = self.open(hash, hname, &unit)?;
        // Written again where a step placed in a branch came out on a line of its own, as a
        // handler is (`handler_function`).
        let mut keep: HashSet<String> = HashSet::new();
        let (ins, body) = loop {
            // Its uncaught failure leaves by `failed` (lower.rs `holon`, 2b): the text says it by
            // the lines alone, as a throw goes up through the call; the `coalesce`s that hand it
            // out go with the chain (`without_block_ties`).
            let mut group = Group::new(opened.children.iter().collect(), opened.wires.clone(), opened.outs.clone(), &keep);
            group.outs.retain(|(_, _, port)| port != holon_core::FAILED);
            let ins = params_of(&group, &unit, hname)?;
            let calls = call_outputs(&unit, self.store);
            let mut block = Block::new(self, &group, Kind::Function, None);
            block.inputs = ins.iter().cloned().collect();
            block.calls = calls;
            for (_, ts) in &ins {
                block.claim(ts);
            }
            let body = block.body();
            let again = std::mem::take(&mut block.bound_in_arm);
            if !again.is_empty() && !again.is_subset(&keep) {
                keep.extend(again);
                continue;
            }
            break (ins, body);
        };
        // What a function can't do, said of the function: the innermost one says it.
        let body = body.map_err(|e| match e.strip_prefix("a function computes: ") {
            Some(rest) => format!("the function \"{hname}\" computes: {rest}"),
            None => e,
        })?;
        let params: Vec<String> = ins.iter().map(|(_, ts)| ts.clone()).collect();
        let text = body.iter().map(|s| s.text.clone()).collect::<Vec<_>>().join("\n");
        Ok(Item { text: format!("function {hname}({}) {{\n{text}\n}}", params.join(", ")), nodes: vec![], body: vec![], blocks: vec![] })
    }

    /// A function's unit opened: its children, its wires, its boundary's inputs as `Src::In` and
    /// its outputs as `(node, output, port)`.
    fn open(&self, hash: &str, hname: &str, unit: &holon_core::Unit) -> Result<Opened, String> {
        let ports = |ps: &[holon_core::Port]| ps.iter().map(WPort::from_core).collect::<Vec<_>>();
        let target = Node::placed("@holon", Default::default(), crate::canvas::NodeData::new(hname, PlacedBody::Composite { hash: hash.into() }, ports(&unit.inputs), ports(&unit.outputs), vec![]));
        let opened = inner_canvas(&target, std::slice::from_ref(&target), &[], self.store, &self.names).map_err(|e| format!("the function \"{hname}\" can't be opened: {e}"))?;
        let mut wires: Vec<BlockWire> = opened.wires.iter().map(|w| (Src::Node { id: w.source.clone(), output: w.output().to_string() }, w.target.clone(), w.input().to_string())).collect();
        let mut outs: Vec<(String, String, String)> = Vec::new();
        if let UnitBody::Composite { edges, .. } = &unit.body {
            for e in edges {
                if e.from_child == BOUNDARY {
                    if let Some(c) = opened.children.get(e.to_child as usize) {
                        let input = c.data.inputs.get(e.to_port as usize).map(|p| p.name.clone()).unwrap_or_default();
                        let port = unit.inputs.get(e.from_port as usize).map(|p| p.name.clone()).unwrap_or_default();
                        wires.push((Src::In(port), c.id.clone(), input));
                    }
                } else if e.to_child == BOUNDARY
                    && let Some(c) = opened.children.get(e.from_child as usize)
                {
                    let output = c.data.outputs.get(e.from_port as usize).map(|p| p.name.clone()).unwrap_or_default();
                    let port = unit.outputs.get(e.to_port as usize).map(|p| p.name.clone()).unwrap_or_default();
                    outs.push((c.id.clone(), output, port));
                }
            }
        }
        // In the order of the unit's outputs, as the function returns them.
        outs.sort_by_key(|(_, _, port)| unit.outputs.iter().position(|p| p.name == *port));
        // A sink left open inside is tied to nothing, which a function's body can't say: it ties
        // each to the function's trigger.
        if opened.children.iter().any(|c| c.data.inputs.iter().any(|p| p.name == TRIGGER) && !wires.iter().any(|(_, to, input)| *to == c.id && input == TRIGGER)) {
            return Err(format!("the function \"{hname}\" has a write or a call tied to nothing: TypeScript ties each to the call of the function, so wire its trigger"));
        }
        Ok(Opened { children: opened.children, wires, outs })
    }
    /// `const name = js(function out(a, b) { … }, { fuel, memory, outputs })`: the body verbatim.
    fn js_def(&mut self, unit: &holon_core::Unit, hname: &str) -> Result<Item, String> {
        let (body, fuel, memory) = js_parts_ts(self.store, unit).ok_or_else(|| format!("the js node \"{hname}\" can't be read back"))?;
        // Its reach and its failure (S2 step 5) are every js function's own: the text writes neither.
        let ins: Vec<&str> = unit.inputs.iter().map(|p| p.name.as_str()).filter(|n| *n != holon_core::TRIGGER).collect();
        let outs: Vec<&str> = unit.outputs.iter().map(|p| p.name.as_str()).filter(|n| *n != holon_core::FAILED).collect();
        for n in ins.iter().chain(&outs) {
            if !is_identifier(n) || JS_RESERVED.contains(n) {
                return Err(format!("the js node \"{hname}\"'s port \"{n}\" has no TypeScript form: name it as a word"));
            }
        }
        self.vocab.insert("js".into());
        let mut opts = Vec::new();
        if let Some(f) = fuel {
            opts.push(format!("fuel: {f}"));
        }
        if let Some(m) = memory {
            opts.push(format!("memory: {m}"));
        }
        let fn_name = match outs.as_slice() {
            [one] => one.to_string(),
            _ => {
                opts.push(format!("outputs: [{}]", outs.iter().map(|o| quote(o)).collect::<Vec<_>>().join(", ")));
                hname.to_string()
            }
        };
        let opts = if opts.is_empty() { String::new() } else { format!(", {{ {} }}", opts.join(", ")) };
        Ok(Item { text: format!("const {hname} = js(function {fn_name}({}) {{{body}}}{opts})", ins.join(", ")), nodes: vec![], body: vec![], blocks: vec![] })
    }

    /// A node's params that differ from its leaf's or template's defaults (a literal's always).
    fn changed_params(&self, n: &Node) -> Vec<(String, String)> {
        let d = &n.data;
        let defaults: Vec<WParam> = match d.body {
            PlacedBody::Template => templates::defaults(&d.name).unwrap_or_default(),
            PlacedBody::Primitive => interface_of(&d.name).map(|u| u.params.iter().map(WParam::from_core).collect()).unwrap_or_default(),
            PlacedBody::Composite { .. } | PlacedBody::Module { .. } => vec![],
        };
        d.params
            .iter()
            .filter_map(|p| match p {
                WParam::Frozen { name, value } => {
                    let keep = d.name == "const"
                        || d.name == "default"
                        || match defaults.iter().find(|x| x.name() == name) {
                            Some(WParam::Frozen { value: v, .. }) => v != value,
                            _ => true,
                        };
                    keep.then(|| (name.clone(), value.clone()))
                }
                WParam::Open { .. } => None,
            })
            .collect()
    }
}

/// The names a host is imported by: its first label that says something (`api.anthropic.com` is
/// `anthropic`), and its last label, added when two hosts would share one.
fn host_names(host: &str) -> (String, String) {
    // Named for the host, not its scheme or port: an address (`192.168.1.20`) by "host".
    let host = host.strip_prefix("http://").unwrap_or(host);
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if name.split('.').all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return ("host".into(), "host".into());
    }
    let labels: Vec<&str> = name.split('.').collect();
    let meaningful: Vec<&str> = labels.iter().take(labels.len().saturating_sub(1).max(1)).copied().filter(|l| !matches!(*l, "api" | "www")).collect();
    let base = identifier(meaningful.first().copied().unwrap_or(name));
    (base, identifier(labels.last().copied().unwrap_or("host")))
}

/// Whether `text` is one bracketed group, an object literal `{ … }` or a list's `[ … ]`, its
/// brackets matched only at its ends.
fn is_one_group(text: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => {
                depth -= 1;
                if depth == 0 && i + 1 < text.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// A function's unit opened ([`Printer::open`]).
struct Opened {
    children: Vec<Node>,
    wires: Vec<BlockWire>,
    outs: Vec<(String, String, String)>,
}

/// A function's parameters: each port and the name it goes by. Its trigger, last and read by
/// nothing but ties, is the one it gets without declaring it.
fn params_of(group: &Group, unit: &holon_core::Unit, hname: &str) -> Result<Vec<(String, String)>, String> {
    if let Some(failing) = &group.chain.leftover {
        return Err(format!("the function \"{hname}\": {}", pieces_wait("a step", failing)));
    }
    if let Some(why) = unwritable(&group.nodes, &group.incoming, None) {
        return Err(format!("the function \"{hname}\": {why}"));
    }
    let mut ins: Vec<String> = unit.inputs.iter().map(|p| p.name.clone()).collect();
    if ins.last().is_some_and(|p| p == TRIGGER) && !group.incoming.values().any(|s| matches!(s, Src::In(p) if p == TRIGGER)) {
        ins.pop();
    }
    ins.into_iter()
        .map(|port| {
            let ts = param_name(&port);
            if !is_identifier(&ts) || JS_RESERVED.contains(&ts.as_str()) || port_of(&ts) != port {
                return Err(format!("the function \"{hname}\"'s input \"{port}\" has no TypeScript form: a parameter is a word"));
            }
            Ok((port, ts))
        })
        .collect()
}

/// What a block is the body of.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Route,
    Action,
    Every,
    File,
    Mail,
    Feed,
    Queue,
    Function,
    /// A function written in place, `(x) => …`: one expression, no statements.
    Lambda,
}

/// The shape a `match` lowers to (match-L4.md §4), as found in a group: a `switch` writes it.
#[derive(Clone)]
struct MatchShape<'g> {
    subject: Src,
    /// Each arm's pattern constants, and the guard holding its value.
    arms: Vec<(Vec<&'g Node>, &'g Node)>,
    /// The guard holding the `default`'s value.
    els: Option<&'g Node>,
    /// Every node the `match` folds in, besides its subject and its values.
    parts: Vec<&'g Node>,
}

/// The statements of one block, and the expressions within them.
struct Block<'p, 's, 'g> {
    p: &'p mut Printer<'s>,
    g: &'g Group<'g>,
    kind: Kind,
    /// The handler's trigger node and its parameter's name (a route's request, a file handler's
    /// file, an action's input).
    request: Option<(String, String)>,
    /// A clock's tick node: it is `now` there.
    tick: Option<String>,
    /// A function's inputs (a function written in place's captured values too): each port and
    /// what it is read as.
    inputs: HashMap<String, String>,
    /// Each node bound, and its name.
    bound: HashMap<String, String>,
    /// The names the block declares, and the lowering's names for them.
    used: HashSet<String>,
    lowered: HashSet<String>,
    /// The nodes that must be bound under a name: a function's output, a value a function
    /// written in place uses from around it.
    forced: HashMap<String, String>,
    /// The nodes bound under a name of their own though used once: a literal `??` or `||` would
    /// read otherwise, a call that `if (x !== undefined)` would tie with its statement.
    held: HashSet<String>,
    /// Of those, the pieces written above a branch that doesn't choose a step placed in a branch
    /// in them ([`Self::lift_out_of_branches`]): their line says each branch the step is in.
    lifted: HashSet<String>,
    /// Bindings from the text not kept: a switch's values, named after the `let` they give.
    ignored: HashSet<String>,
    /// The matches written as a `switch`, by their top node.
    matches: HashMap<String, MatchShape<'g>>,
    /// The match a route answers, written as a `switch` of returns.
    switch_answer: Option<String>,
    /// Beside it, the `match` that chooses its status case by case ([`Self::status_beside`]).
    switch_status: Option<String>,
    /// The nodes a `switch` folds in (its comparisons, guards and chain), and a subject only its
    /// comparisons use.
    absorbed: HashSet<String>,
    /// A function of several outputs read whole, by the last link of the record of its outputs:
    /// the call, then the record and its links, which print as the call.
    wholes: HashMap<String, (&'g Node, Vec<&'g Node>)>,
    /// A function's outputs written as statements, by node, in the order of its outputs: the
    /// lowering names them after their leaves.
    auto: Vec<String>,
    /// A function's outputs that answer a call tied to its trigger (`call_outputs`).
    calls: Vec<String>,
    /// The calls whose answers leave by those outputs, which aren't returned (the lowering names
    /// them again): one nothing else reads is written as a statement of its own.
    unreturned: HashMap<String, usize>,
    /// A function's other outputs: each port and where its value comes from.
    declared: Vec<(String, Src)>,
    /// The nodes rendered into the statement being written, and the stores it reads.
    touched: Vec<String>,
    reads: BTreeSet<String>,
    /// Whether the body reads the handler's parameter, and awaits something.
    param_read: bool,
    awaits: bool,
    /// The parts of what the handler received (and a clock's tick) a function written in place
    /// uses, by the names their `const`s give them; and those `const`s, first in the body.
    captured: HashMap<(String, String), String>,
    aliases: Vec<Stmt>,
    /// R194: the steps placed in a branch whose tie went (`Group::in_arm`) that this writing
    /// couldn't write in their branch: put on a line of their own, where nothing says their
    /// branch, or with a failure no `catch (e)` names (`value`). Written again, they keep it.
    bound_in_arm: HashSet<String>,
}

impl<'p, 's, 'g> Block<'p, 's, 'g> {
    fn new(p: &'p mut Printer<'s>, g: &'g Group<'g>, kind: Kind, request: Option<(String, String)>) -> Block<'p, 's, 'g> {
        let mut used = HashSet::new();
        let mut lowered = HashSet::new();
        if let Some((_, name)) = &request {
            used.insert(name.clone());
            lowered.insert(local_name(name));
        }
        Block {
            p,
            g,
            kind,
            request,
            tick: None,
            inputs: HashMap::new(),
            bound: HashMap::new(),
            used,
            lowered,
            forced: HashMap::new(),
            held: HashSet::new(),
            lifted: HashSet::new(),
            ignored: HashSet::new(),
            matches: HashMap::new(),
            switch_answer: None,
            switch_status: None,
            absorbed: HashSet::new(),
            wholes: HashMap::new(),
            auto: Vec::new(),
            calls: Vec::new(),
            unreturned: HashMap::new(),
            declared: Vec::new(),
            touched: Vec::new(),
            reads: BTreeSet::new(),
            param_read: false,
            awaits: false,
            captured: HashMap::new(),
            aliases: Vec::new(),
            bound_in_arm: HashSet::new(),
        }
    }

    fn handler(&self) -> bool {
        matches!(self.kind, Kind::Route | Kind::Action | Kind::Every | Kind::File | Kind::Mail | Kind::Feed | Kind::Queue)
    }

    // ── what each node is ────────────────────────────────────────────────────────────────────

    fn is_request(&self, id: &str) -> bool {
        self.request.as_ref().is_some_and(|(r, _)| r == id)
    }

    fn is_tick(&self, id: &str) -> bool {
        self.tick.as_deref() == Some(id)
    }

    /// Whether `node` keeps the name the text gave it. A function written in place gave none: its
    /// nodes' ids are its own canvas's, which a top-level node's name may share.
    fn named(&self, node: &Node) -> bool {
        self.kind != Kind::Lambda && self.p.bindings.get(&node.id).is_some_and(|b| !hidden(b)) && !self.ignored.contains(&node.id)
    }

    /// Whether `node` may fold into an expression: no name of its own, and one value.
    fn free(&self, node: &Node) -> bool {
        !(self.is_request(&node.id) || self.is_tick(&node.id) || node.is_template("respond") || matches!(node.data.name.as_str(), "await" | "approval") || self.bound.contains_key(&node.id) || self.named(node)) && self.one_value(node)
    }

    /// Whether `strict_equals` `node` is written `a === b`, which ts.rs reads as it is placed
    /// (lower.rs `strict_equals`, stage 3 step 5): with its failure where it can fail, or as the
    /// catalog has it with a side a `const` (`x === "admin"`). One placed as the catalog has it
    /// with two values (from the palette) never fails, which no `===` says: it is written
    /// `strict_equals(a, b)`.
    fn written_as_eq(&self, node: &Node) -> bool {
        let constant = |input: &str| matches!(self.g.incoming.get(&(node.id.clone(), input.to_string())), Some(Src::Node { id, .. }) if { let c = self.g.node(id); c.data.body == PlacedBody::Primitive && c.data.name == "const" });
        node.data.outputs.iter().any(|o| o.name == holon_core::FAILED) != (constant("a") || constant("b"))
    }

    /// Whether `node`'s one output prints inline at its one consumer.
    fn inline(&self, node: &Node) -> bool {
        self.inline_where_made(node) && !self.made_before_a_branch(node)
    }

    /// [`Self::inline`] but for a step made before a branch it would be written in
    /// ([`Self::made_before_a_branch`]), which [`Self::lands_in_a_branch`] asks of each step it
    /// follows apart: asked through `inline`, a chain of steps each folding into the next (a read
    /// of a read, `a.b.c`) was followed twice at each step, so its time doubled with each.
    fn inline_where_made(&self, node: &Node) -> bool {
        self.free(node)
            && (self.g.consumed_total(node) == 1 || self.absorbed.contains(&node.id) || self.in_arm_once(node))
            && (!self.tied_elsewhere(node) || self.rides_its_statement(node))
            && !self.awaited(node)
            && !self.forced.contains_key(&node.id)
            && !self.held.contains(&node.id)
            && !self.matches.contains_key(&node.id)
            && !self.caught(node)
            && !self.read_past_itself(node)
            && !self.folded_past_its_tie(node)
    }

    /// Whether `node` is written on a line of its own though it could fold into its statement:
    /// folded, a step in it tied past the first `p` steps of the chain without being on it (a
    /// quiet read, a call: `approval(…)`, `e.id` in a branch) would stand to the right of a step
    /// on the chain past those, folded in or read by its name. JavaScript makes it after that
    /// step, and the lowering ties it past it (lower.rs `stmt`, a branch's tie too), which the
    /// canvas doesn't say. Written above that step instead, it stands where its tie puts it: the
    /// largest piece that can ([`Self::lifts_out`]), so `const kept = c ? { …, seq: e.id } :
    /// undefined` above `mentions[`…${post.did}…`] = kept`, but `const asked = approval(…)` alone
    /// above `waiting[level.id] = { … asked.waiting … }`, whose `.waiting` is past `level.id`.
    fn folded_past_its_tie(&self, node: &Node) -> bool {
        let Some(root) = self.fold_root(&node.id) else { return false };
        if !self.lifts_out(&node.id, &root) {
            return false;
        }
        let uses = self.g.value_uses(&node.id);
        let [(parent, _)] = uses.as_slice() else { return true };
        **parent == root || !self.lifts_out(parent, &root)
    }

    /// The statement `id` folds into, through steps read once with no name; none for itself.
    fn fold_root(&self, id: &str) -> Option<String> {
        let mut root = id.to_string();
        for _ in 0..64 {
            let uses = self.g.value_uses(&root);
            let [(to, _)] = uses.as_slice() else { break };
            let n = self.g.node(to);
            if self.named(n) || self.g.consumed_total(n) > 1 {
                break;
            }
            root = to.to_string();
        }
        (root != id).then_some(root)
    }

    /// Whether `id`, folded into `root`, holds a step tied past the first `p` steps of the chain
    /// without being on it, to the right of one past those (see [`Self::folded_past_its_tie`]),
    /// and every step on the chain it holds comes before those: written on a line above them, it
    /// says each tie.
    fn lifts_out(&self, id: &str, root: &str) -> bool {
        let (mut p, mut d) = (usize::MAX, 0);
        self.holds_on_the_chain(id, &mut p, &mut d, 0);
        if p == usize::MAX {
            return false;
        }
        let mut order = Vec::new();
        self.made_in_order(root, id, &mut order, 0);
        order.iter().filter_map(|o| self.g.chain.step_at.get(o).copied()).filter(|&i| i > p).min().is_some_and(|m| d < m)
    }

    /// Of what folds into `id` and `id` itself: the fewest steps of the chain one not on it is
    /// tied past (`p`), and the furthest place on it of one that is (`d`).
    fn holds_on_the_chain(&self, id: &str, p: &mut usize, d: &mut usize, depth: usize) {
        if depth > 64 {
            return;
        }
        if let Some(&i) = self.g.chain.step_at.get(id) {
            *d = (*d).max(i);
        } else if let Some(&t) = self.g.chain.tie_at.get(id) {
            *p = (*p).min(t);
        }
        let Some(n) = self.g.node_at(id) else { return };
        for port in &n.data.inputs {
            if port.name == TRIGGER {
                continue;
            }
            let Some(Src::Node { id: s, output }) = self.g.incoming.get(&(id.to_string(), port.name.clone())) else { continue };
            if output == holon_core::FAILED || self.g.value_uses(s).len() != 1 || self.named(self.g.node(s)) {
                continue;
            }
            self.holds_on_the_chain(s, p, d, depth + 1);
        }
    }

    /// The steps `id`'s expression reads before it reaches `until`, in the order JavaScript makes
    /// them ([`Self::folded_steps`]'s), each one with a name or read twice as itself, not what it
    /// reads; `true` once `until` is reached.
    fn made_in_order(&self, id: &str, until: &str, order: &mut Vec<String>, depth: usize) -> bool {
        let Some(n) = self.g.node_at(id) else { return false };
        if depth > 64 {
            return false;
        }
        for p in &n.data.inputs {
            if p.name == TRIGGER {
                continue;
            }
            let Some(Src::Node { id: s, output }) = self.g.incoming.get(&(id.to_string(), p.name.clone())) else { continue };
            if s == until {
                return true;
            }
            let Some(sn) = self.g.node_at(s) else { continue };
            if output == holon_core::FAILED {
                continue;
            }
            if !self.named(sn) && self.g.value_uses(s).len() == 1 && self.made_in_order(s, until, order, depth + 1) {
                return true;
            }
            order.push(s.clone());
        }
        false
    }

    /// Whether `node`, a host read, a read of a part or an operator (a comparison, a calculation)
    /// tied where its line is reached (S2 4, stage 3 steps 4 to 6), is tied to what the statement
    /// its value folds into (through pure steps, reads of a part of it and operators, each read
    /// once) is tied to: the lowering ties a read on a line
    /// to the line's own tie, so `if (g !== undefined) updates.send({ text: notes["k"] })` gives
    /// both the one tie. Bound on a line of its own instead, the line below it would be tied past
    /// it (lower.rs `chain_past`), which the canvas doesn't say.
    fn rides_its_statement(&self, node: &Node) -> bool {
        if !holon_core::is_read(&node.data.name) && !holon_core::is_part_read(&node.data.name) && !holon_core::is_operator(&node.data.name) {
            return false;
        }
        let Some(tie) = self.g.incoming.get(&(node.id.clone(), TRIGGER.to_string())) else { return false };
        let mut at = node.id.clone();
        for _ in 0..64 {
            let uses = self.g.value_uses(&at);
            let [(to, _)] = uses.as_slice() else { return false };
            let next = self.g.node(to);
            match self.g.incoming.get(&(next.id.clone(), TRIGGER.to_string())) {
                // A read of a part of what it read, or an operator on it, on the same line
                // (`notes["k"].text`, `req.json.n > 10`, `req.json.n * 2`).
                Some(t) if t == tie && next.data.body == PlacedBody::Primitive && (holon_core::is_part_read(&next.data.name) || holon_core::is_operator(&next.data.name)) && !self.named(next) => at = next.id.clone(),
                Some(t) => return t == tie && !holon_core::is_read(&next.data.name) && !holon_core::is_part_read(&next.data.name) && !holon_core::is_operator(&next.data.name),
                None if next.data.body == PlacedBody::Primitive && self.g.consumed_total(next) <= 1 && !self.named(next) => at = next.id.clone(),
                None => return false,
            }
        }
        false
    }

    /// Whether `node` is a step on the chain (`Chain::step_at`) whose value goes, by steps that
    /// fold into one expression with it, into a step tied past a later one: folded in, it would be
    /// on that step's line, above the later step (the canvas writes it on a line of its own, with
    /// a name). One tied past it alone may take it on its line: the lowering reads a line's
    /// doing past the line's own steps to its left (lower.rs `stmt`): past a step on the chain
    /// that it folds into (`files.file(…)` into `await api.put(…)`), what folds on is the line's
    /// too, and may be tied past that one as well.
    fn read_past_itself(&self, node: &Node) -> bool {
        // A function written in place is one expression, read left to right, with every step tied
        // to its own trigger (lower.rs `lambda`, `tie_own`): a chain in it is the one past the
        // left side of a `??` whose right side can fail (`fallback`), in the order the expression
        // reads them, and there is no line to write a step on of its own. (Asked, `(k) =>
        // (j.whole ?? {})[k] ?? JSON.parse("null")` was refused as more than one expression: its
        // `[k]` is tied where the function starts, which read as tied above `j.whole`, hq's
        // `sends`.)
        if self.kind == Kind::Lambda {
            return false;
        }
        let Some(&k) = self.g.chain.step_at.get(&node.id) else { return false };
        let own = k;
        let mut todo = vec![(node.id.clone(), k)];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some((id, k)) = todo.pop() {
            // Where its value goes: its failure goes to the chain's holds, written by order alone.
            for (to, _) in self.g.uses(&id) {
                // Tied past this one alone, it may still fold a step tied past this one in
                // before it (`tied_in_order`): `totals[f.name] = …` past the steps of the value.
                // Tied above it (`t < own`: a write moved onto its handler's start, the step
                // whose value it writes below it), it can't take it on its line either: the
                // lowering reads a line's doing past the line's own steps. On a line of its own,
                // the doing goes in a `finally` (`chain_in_order`).
                // Tied past this very step by a `finally`'s own link (`Chain::held_past`: `state.fin
                // = (state.fin ?? 0) + 1` in a `finally`, stage 3 step 6), it is past it alone.
                let past_it = |t: usize| if self.g.chain.held_past.get(to).is_some_and(|s| *s == id) { k } else { t };
                if self.g.chain.tie_at.get(to).map(|&t| past_it(t)).is_some_and(|t| t < own || (t > k && !self.folds_in_order(to, k, t, own)) || (t == k && !Self::tied_in_order(&self.folded(to), own))) {
                    return true;
                }
                let n = self.g.node(to);
                // One written on a line of its own (`folded_past_its_tie`) is a statement: what
                // folds into it is read there, in its order. A `?:`'s test, read by both its arms,
                // is one expression with them (`absorbed`, as `inline_where_made` takes it): `state.k
                // = req.json.m ? "one" : "two"`, the write moved onto its handler's start, has the
                // read in a `try` and the write in its `finally`. (Before stage 3 step 5 every
                // `?:`'s test was a line of its own, `lands_in_a_branch`, which wrote that so.)
                let folds_on = !self.named(n) && (self.g.consumed_total(n) == 1 || self.absorbed.contains(&n.id)) && !self.folded_past_its_tie(n);
                // Where its fold ends, the expression it is in makes it after every step folded in
                // to its left, as JavaScript makes an expression's parts (a record's fields, a
                // call's arguments) left to right, and the lowering ties each past those to its
                // left: one later on the chain there would stand before it. Unnamed, invoice's
                // `getUTCMonth() + 1` folded into the answer's `month_end`, right of `issued`'s
                // `toISOString()`, which the canvas makes after it (stage 3 step 6).
                if !folds_on && !self.made_in_chain_order(to, own) {
                    return true;
                }
                if seen.insert(to.clone()) && folds_on {
                    let k = self.g.chain.step_at.get(to).map_or(k, |&s| s.max(k));
                    todo.push((to.clone(), k));
                }
            }
        }
        false
    }

    /// R194: whether the steps on the chain past the `k`-th up to the `t`-th, that `to` is tied
    /// past, all fold into `to`'s expression after the `k`-th, in the chain's order: JavaScript
    /// makes a call's arguments left to right, and the lowering ties each past those to its left
    /// (lower.rs `stmt`), so `sp(f(x), rules.list())` is that order written inline. Bound on a line
    /// of its own instead, a step placed in a branch would stand outside it.
    ///
    /// A step tied past the chain that isn't on it (a read that can't fail, `f.name`), folded in,
    /// is made where it is written too: after every step on the chain it is past that folds in
    /// with it. Folded in before them (`totals[f.name] = … payouts[f.name] …`, the key made before
    /// the value), it was read above a step the canvas reads it below.
    fn folds_in_order(&self, to: &str, k: usize, t: usize, own: usize) -> bool {
        let order = self.folded(to);
        let steps: Vec<usize> = order.iter().filter(|(_, on)| *on).map(|(i, _)| *i).collect();
        steps.windows(2).all(|w| w[0] < w[1]) && steps.contains(&k) && (k + 1..=t).all(|i| steps.contains(&i)) && Self::tied_in_order(&order, own)
    }

    /// Whether each step folded in that is tied past the chain without being on it comes after
    /// every step on the chain it is past, in `order` ([`Self::folded_steps`]). Asked of the
    /// `own`-th, the step folding in: of the steps from it on (those before it are asked when
    /// they are).
    fn tied_in_order(order: &[(usize, bool)], own: usize) -> bool {
        order.iter().enumerate().filter(|(_, (_, on))| !on).all(|(at, (past, _))| order[at..].iter().all(|(i, on)| !on || i > past || *i < own))
    }

    /// Whether the steps on the chain folded into `to`'s expression to the left of the `own`-th
    /// (made before it, [`Self::folded`]) are all before it on the chain.
    fn made_in_chain_order(&self, to: &str, own: usize) -> bool {
        let order = self.folded(to);
        let Some(at) = order.iter().position(|&(i, on)| on && i == own) else { return true };
        order[..at].iter().all(|&(i, on)| !on || i < own)
    }

    fn folded(&self, to: &str) -> Vec<(usize, bool)> {
        let mut order = Vec::new();
        self.folded_steps(to, &mut order, 0);
        order
    }

    /// The steps folded into `id`'s expression, in the order JavaScript makes them (each
    /// argument's, left to right, before its own call): each on the chain by its place on it
    /// (`true`), each other tied past it by how many of its steps it is past (`false`).
    fn folded_steps(&self, id: &str, order: &mut Vec<(usize, bool)>, depth: usize) {
        let Some(n) = self.g.node_at(id) else { return };
        if depth > 64 {
            return;
        }
        for p in &n.data.inputs {
            if p.name == TRIGGER {
                continue;
            }
            let Some(Src::Node { id: s, output }) = self.g.incoming.get(&(id.to_string(), p.name.clone())) else { continue };
            let Some(sn) = self.g.node_at(s) else { continue };
            if output == holon_core::FAILED || self.named(sn) || self.g.value_uses(s).len() != 1 {
                continue;
            }
            self.folded_steps(s, order, depth + 1);
            if let Some(&i) = self.g.chain.step_at.get(s) {
                order.push((i, true));
            } else if let Some(&past) = self.g.chain.tie_at.get(s).filter(|&&past| past > 0) {
                order.push((past, false));
            }
        }
    }

    /// Whether `node` is a step that can fail whose failure nothing answers, in a handler's or a
    /// function's lines, where one outside a `try` would end them: written in a `try` of its own
    /// (`Group::caught`).
    fn caught(&self, node: &Node) -> bool {
        !self.g.in_arm.contains(&node.id) && self.uncaught_here(node)
    }

    /// [`Self::caught`] but for where it is written: one placed in a branch of a choice
    /// (`Group::in_arm`) is written in its branch, inline, and the statement it is in gets the
    /// `try` (`binding`).
    fn uncaught_here(&self, node: &Node) -> bool {
        // One whose failure is read is in a `try` of its own wherever it is (2e). Every
        // handler's and function's lines read each failure outside a `try`: a route's answer
        // (lower.rs `respond`), a function's `failed` output, another handler's `uncaught` node
        // (2f, lower.rs `uncaught_exit`). One nothing reads was caught. A lambda's are neither.
        self.kind != Kind::Lambda && (self.g.read_failure.contains(&node.id) || self.g.caught.contains(&node.id))
    }

    /// The output that is the failure of `steps` together, as a `try` holding them gives it: one
    /// step's `failed`, or the `coalesce` of theirs (first failed first) reading each once.
    fn failure_of(&self, steps: &HashSet<String>) -> Option<(String, String)> {
        if steps.len() == 1 {
            return steps.iter().next().map(|id| (id.clone(), holon_core::FAILED.to_string()));
        }
        fn leaves(g: &Group, id: &str, into: &mut Vec<String>) -> bool {
            let of = |id: &str| g.nodes.iter().find(|n| n.id == id).copied();
            if !of(id).is_some_and(|n| n.data.body == PlacedBody::Primitive && n.data.name == "coalesce") {
                return false;
            }
            ["a", "b"].iter().all(|input| match g.incoming.get(&(id.to_string(), input.to_string())) {
                Some(Src::Node { id: f, output }) if output == holon_core::FAILED && of(f).is_some_and(fails_on_reach) => {
                    into.push(f.clone());
                    true
                }
                Some(Src::Node { id: c, output }) if output == "out" => leaves(g, c, into),
                _ => false,
            })
        }
        self.g.nodes.iter().find_map(|n| {
            let mut found = Vec::new();
            (leaves(self.g, &n.id, &mut found) && found.len() == steps.len() && found.iter().all(|f| steps.contains(f))).then(|| (n.id.clone(), "out".to_string()))
        })
    }

    /// `name = text`, in a `try` of its own where `node` is [`Self::caught`]; else `const`.
    fn binding(&mut self, node: &Node, name: String, text: String) -> Stmt {
        let arm = self.touched.iter().any(|id| self.g.in_arm.contains(id) && self.g.nodes.iter().any(|n| n.id == *id && self.uncaught_here(n)));
        if self.caught(node) && self.g.read_failure.contains(&node.id) {
            // Its failure read (2e): named in the catch, as `catch (e)` gives it; the try's own
            // test reads its value alone, and the name is nothing where it gave one.
            let failure = self.fresh_name("failure");
            self.captured.insert((node.id.clone(), holon_core::FAILED.to_string()), failure.clone());
            let mut s = self.statement(format!("try {{\n{name} = {text}\n}} catch (e) {{\n{failure} = e\n}}"));
            s.declares = Some(format!("{name}\nlet {failure}"));
            return s;
        }
        // Steps in its branches whose failure is read: the statement is the `try`, and what
        // `catch (e)` gives is the failure of the steps in it, the first that failed (lower.rs
        // `caught`).
        let failing: HashSet<String> = self.touched.iter().filter(|id| self.g.in_arm.contains(*id) && self.g.nodes.iter().any(|n| n.id == **id && fails_on_reach(n))).cloned().collect();
        if arm
            && failing.iter().any(|id| self.g.read_failure.contains(id))
            && let Some(key) = self.failure_of(&failing)
        {
            let failure = self.fresh_name("failure");
            self.captured.insert(key, failure.clone());
            let mut s = self.statement(format!("try {{\n{name} = {text}\n}} catch (e) {{\n{failure} = e\n}}"));
            s.declares = Some(format!("{name}\nlet {failure}"));
            return s;
        }
        if self.caught(node) || arm {
            let mut s = self.statement(format!("try {{\n{name} = {text}\n}} catch {{}}"));
            s.declares = Some(name);
            return s;
        }
        self.statement(format!("const {name} = {text}"))
    }

    /// `s`, a statement that isn't a binding (a write, a send), in a `try` of its own where it holds
    /// a step placed in a branch of a choice whose failure is caught there (`uncaught_here`), as
    /// [`Self::binding`] writes a binding: `try { state.k = c ? JSON.parse(t) : … } catch {}`.
    /// Bare, the step's failure would end the lines below it (lower.rs `chain_past`); in the
    /// `try`, a failure leaves the statement undone, which the step's absent value does too.
    fn arm_try(&mut self, mut s: Stmt) -> Stmt {
        let arm = s.nodes.iter().any(|id| self.g.in_arm.contains(id) && self.g.nodes.iter().any(|n| n.id == *id && self.uncaught_here(n)));
        if !arm {
            return s;
        }
        let failing: HashSet<String> = s.nodes.iter().filter(|id| self.g.in_arm.contains(*id) && self.g.nodes.iter().any(|n| n.id == **id && fails_on_reach(n))).cloned().collect();
        if failing.iter().any(|id| self.g.read_failure.contains(id))
            && let Some(key) = self.failure_of(&failing)
        {
            let failure = self.fresh_name("failure");
            self.captured.insert(key, failure.clone());
            s.text = format!("try {{\n{}\n}} catch (e) {{\n{failure} = e\n}}", s.text);
            s.declares = Some(failure);
            return s;
        }
        s.text = format!("try {{\n{}\n}} catch {{}}", s.text);
        s
    }

    /// Whether `node` is a call placed in a branch of a choice (`Group::in_arm`) read once besides
    /// what it makes, which leaves by the function's outputs: written in its branch.
    fn in_arm_once(&self, node: &Node) -> bool {
        // What it makes or what its calls answered, leaving by an output (`call_outputs`).
        // A leaf's call (a start, a request) leaves by a port of its own (`calls`).
        let handed = self.g.outs.iter().filter(|(id, output, port)| *id == node.id && (self.calls.contains(port) || node.data.outputs.iter().skip(1).any(|o| o.name == *output))).count();
        // Its failure is no value: read by `catch (e)`, the statement's (`binding`); given by the
        // function's `failed`, the function's.
        let failure = if fails_on_reach(node) { self.g.consumed(&node.id, holon_core::FAILED) } else { 0 };
        self.g.in_arm.contains(&node.id) && self.g.consumed_total(node) == handed + failure + 1
    }

    /// Whether `node` is a call its block makes when reached (tied to the block's trigger) that,
    /// inline, would be written in a branch, where the lowering makes a call only when the branch
    /// needs it: it keeps its binding, a statement of its own.
    fn made_before_a_branch(&self, node: &Node) -> bool {
        self.made_when_reached(node) && self.lands_in_a_branch(node)
    }

    /// Whether `node` is a call its block makes when reached, tied to the block's trigger.
    fn made_when_reached(&self, node: &Node) -> bool {
        // A read that never fails (`?.`, or of what is always there) does nothing where it is
        // reached, and the lowering holds none to a branch (lower.rs `node`): written in one, it
        // reads back alike (`(({ zz1: … })[x] ?? k(x)) < y` in a comparator, kept an arrow).
        if holon_core::reads_quietly(&node.data.name, crate::wire::frozen_value(&node.data.params, "missing")) {
            return false;
        }
        // A list method whose function does something is made as a call is.
        (CALLS.contains(&node.data.name.as_str()) || holon_core::reach_tied(&node.data.name) || PASSES_EXTRA.contains(&node.data.name.as_str())) && self.g.block_tied.contains(&node.id)
    }

    /// Whether `node`'s use, followed through the nodes that print inline, is a branch of a
    /// choice: a `guard`'s value or what a `coalesce` falls back to. Its value's use: a call that
    /// can fail (2f, another flow's action awaited) has its failure read too, by the chain or what
    /// answers it, which says nothing of where its value is written.
    ///
    /// A `?:`'s test is read twice, by its first arm's `guard` and by its other arm's test,
    /// `!(c ?? false)`, whose `guard` falls back to the first (`coalesce`'s `b`): that use is the
    /// test's own, read where the test is, and the first arm's is asked. (Asked of whichever use's
    /// id sorted first, a test whose `default` did landed in the fallback, so a step that takes its
    /// reach in it was written on a line of its own, and a read beside it in the test, tied where
    /// the line starts, below a step that can fail: a piece. Stage 3 step 5: `x > 10 && req.path
    /// !== "/zz" ? "a" : "b"` and a `toSorted` comparator `k(x) < y ? -1 : 1`; and older, since
    /// step 4, with a read that can fail in the test.)
    fn lands_in_a_branch(&self, node: &Node) -> bool {
        let uses = self.g.value_uses(&node.id);
        let first = uses.iter().find(|(to, input)| !self.tests_the_other_arm(to, input)).or(uses.first());
        first.is_some_and(|(to, input)| self.use_lands_in_a_branch(to, input))
    }

    /// Whether `to`'s `input` is the test of a `?:`'s other arm: `default(c, false)`, read by a
    /// `not` alone, read by a `guard`'s `cond` alone ([`Self::lands_in_a_branch`]).
    fn tests_the_other_arm(&self, to: &str, input: &str) -> bool {
        let d = self.g.node(to);
        let one_use = |id: &str, input: &str, leaf: &str| matches!(self.g.value_uses(id).as_slice(), [(n, i)] if i.as_str() == input && self.g.node(n).data.name == leaf);
        input == "value"
            && d.data.body == PlacedBody::Primitive
            && d.data.name == "default"
            && crate::wire::frozen_value(&d.data.params, "value") == Some("false")
            && one_use(to, "v", "not")
            && self.g.value_uses(to).first().is_some_and(|(n, _)| one_use(n, "cond", "guard"))
    }

    /// Whether a value read by `to`'s `input` lands in a branch ([`Self::lands_in_a_branch`]).
    fn use_lands_in_a_branch(&self, to: &str, input: &str) -> bool {
        let next = self.g.node(to);
        match (next.data.name.as_str(), input) {
            // Not a value held to what a wait gave (`held_to_a_wait`), which the text writes as
            // the value alone: `const guard = go.method === "POST" && order.amount > 1 ? go :
            // undefined` past the wait, held so for its read in a branch (stage 3 step 4).
            ("guard", "value") if self.held_to_a_wait(next).is_none() => true,
            ("coalesce", "b") => true,
            // `&&` and `||` read an operand after the first only while those before it decide
            // nothing: the lowering ties a step there to them (lower.rs's `binary`).
            ("and" | "or", input) if input != "a" => true,
            // `inline(next)`, with what it asks of where `next` lands asked once.
            _ => self.inline_where_made(next) && !self.made_when_reached(next) && self.lands_in_a_branch(next),
        }
    }

    /// Whether `node`'s trigger is fed by something other than its block's trigger: it goes in
    /// `if (x !== undefined)`. One fed by what a wait gave isn't: it is written after the wait, in
    /// plain order, as TypeScript writes what follows an `await` ([`Self::waits_for`]).
    fn tied_elsewhere(&self, node: &Node) -> bool {
        self.g.incoming.get(&(node.id.clone(), TRIGGER.to_string())).is_some_and(|src| !self.waits_for(src))
    }

    /// The `guard` that holds an action's answer when its body waits (ts.rs `finish`):
    /// `when(value, has_value(x))`, `x` what its last wait gave (past several the list of what
    /// each gave, read off the last by `without_block_ties`), with the leaves that test `x`.
    /// Written as the value alone: in TypeScript a return after an `await` answers once it is
    /// reached, and reading it back holds it so again.
    fn waited_answer(&self, respond: &Node) -> Option<[&'g Node; 2]> {
        let guard = self.part(respond, "body", "guard", 1)?;
        let [has] = self.held_to_a_wait(guard)?;
        Some([guard, has])
    }

    /// The test of `guard`, when it holds its value to what a wait gave: `when(value, has_value(x))`,
    /// `x` an `await`'s or an `approval`'s output. The answer of an action that waits is held so
    /// (ts.rs `finish`), and a value bound past a wait with a call in one of its branches (lower.rs
    /// `stmt`). Past the wait, the text writes either as the value alone.
    fn held_to_a_wait(&self, guard: &Node) -> Option<[&'g Node; 1]> {
        let has = self.part(guard, "cond", "has_value", 1)?;
        let x = self.g.incoming.get(&(has.id.clone(), "value".to_string()))?;
        self.waits_for(x).then_some([has])
    }

    /// Whether `src` is what a wait gave: an `await`'s or an `approval`'s output, which every write
    /// and call written after it in an action's body is tied to (ts.rs `Reader::waited`).
    fn waits_for(&self, src: &Src) -> bool {
        matches!(src, Src::Node { id, .. } if self.g.nodes.iter().any(|n| n.id == *id && n.data.body == PlacedBody::Primitive && matches!(n.data.name.as_str(), "await" | "approval")))
    }

    /// Whether a trigger waits for `node`: it is a statement of its own, before what waits.
    fn awaited(&self, node: &Node) -> bool {
        self.g.incoming.iter().any(|((_, input), src)| input == TRIGGER && matches!(src, Src::Node { id, .. } if *id == node.id))
    }

    /// The call `head` reads whole, with the record and links before it, when `head` ends the
    /// record lower.rs `whole` makes of a function's outputs: an empty `record`, then one
    /// `with_field` for each value output, in their order and named after it, each its only
    /// read, and no link read but by the next. A call the text named is its `const`.
    fn whole_call(&self, head: &Node) -> Option<(&'g Node, Vec<&'g Node>)> {
        let link = |n: &Node| n.data.name == "with_field" && n.data.body == PlacedBody::Primitive;
        let extended = self.g.uses(&head.id).iter().any(|(to, input)| *input == "record" && link(self.g.node(to)));
        if !link(head) || extended {
            return None;
        }
        let mut links = vec![self.g.node(&head.id)];
        let base = loop {
            let Some(Src::Node { id, .. }) = self.g.incoming.get(&(links[links.len() - 1].id.clone(), "record".to_string())) else { return None };
            let next = self.g.node(id);
            if !link(next) {
                break next;
            }
            if self.g.consumed_total(next) != 1 {
                return None;
            }
            links.push(next);
        };
        if base.data.name != "record" || base.data.body != PlacedBody::Primitive || self.g.consumed_total(base) != 1 {
            return None;
        }
        links.reverse();
        let Some(Src::Node { id, .. }) = self.g.incoming.get(&(links[0].id.clone(), "value".to_string())) else { return None };
        let call = self.g.node(id);
        let calls = self.answers(call);
        // Not its failure (`failed`, 2b), which its line's chain reads, not the record.
        let values: Vec<&str> = call.data.outputs.iter().enumerate().filter(|(k, o)| o.ty != WType::Effect && !calls.contains(k) && !is_failure(&call.data, *k)).map(|(_, o)| o.name.as_str()).collect();
        let failure_reads = self.g.consumers.get(&(call.id.clone(), holon_core::FAILED.to_string())).copied().unwrap_or(0);
        if !matches!(call.data.body, PlacedBody::Composite { .. }) || values.len() != links.len() || self.g.consumed_total(call) - failure_reads != values.len() {
            return None;
        }
        for (l, out) in links.iter().zip(&values) {
            let reads = matches!(self.g.incoming.get(&(l.id.clone(), "value".to_string())), Some(Src::Node { id, output }) if *id == call.id && output == out);
            if l.param("name") != *out || !reads {
                return None;
            }
        }
        if self.named(call) || self.tied_elsewhere(call) || self.awaited(call) {
            return None;
        }
        links.push(base);
        Some((call, links))
    }

    /// The input a `guard(true, input)` passes through, when `node` is one: the lowering places it
    /// for an input used twice, and it prints as the input itself.
    fn pass_through(&self, node: &Node) -> Option<String> {
        if node.data.name != "guard" {
            return None;
        }
        let always = self.inline_source(node, "cond", "const").is_some_and(|c| c.param("type") == "Boolean" && c.param("value") == "true");
        match self.g.incoming.get(&(node.id.clone(), "value".into())) {
            Some(Src::In(port)) if always => Some(port.clone()),
            _ => None,
        }
    }

    /// The node on `node`'s `input`, when it is a leaf `leaf` with no name, used `uses` times.
    fn part(&self, node: &Node, input: &str, leaf: &str, uses: usize) -> Option<&'g Node> {
        match self.g.incoming.get(&(node.id.clone(), input.to_string()))? {
            Src::Node { id, .. } => {
                let n = self.g.node(id);
                (n.data.name == leaf && n.data.body == PlacedBody::Primitive && self.free(n) && self.g.consumed_total(n) == uses).then_some(n)
            }
            Src::In(_) => None,
        }
    }

    /// The node wired to `node`'s `input`, by id.
    fn source_id(&self, node: &Node, input: &str) -> Option<String> {
        match self.g.incoming.get(&(node.id.clone(), input.to_string()))? {
            Src::Node { id, .. } => Some(id.clone()),
            Src::In(_) => None,
        }
    }

    /// The node wired to `node`'s `input`, when it prints inline and is a leaf `leaf`.
    fn inline_source(&self, node: &Node, input: &str, leaf: &str) -> Option<&'g Node> {
        match self.g.incoming.get(&(node.id.clone(), input.to_string()))? {
            Src::Node { id, .. } => {
                let n = self.g.node(id);
                (n.data.name == leaf && !matches!(n.data.body, PlacedBody::Composite { .. }) && self.inline(n)).then_some(n)
            }
            Src::In(_) => None,
        }
    }

    /// The `match` that `node` is the top of, if it is one: a `coalesce` chain of guards, each on
    /// its arm's patterns equalling one shared subject, the last perhaps the `default`'s, on none
    /// of them matching.
    fn match_shape(&self, node: &'g Node) -> Option<MatchShape<'g>> {
        if node.data.name != "coalesce" || node.data.body != PlacedBody::Primitive {
            return None;
        }
        let mut parts = vec![];
        let mut links = vec![];
        let mut cur = node;
        loop {
            links.push(self.part(cur, "b", "guard", 1)?);
            match self.part(cur, "a", "coalesce", 1) {
                Some(inner) => {
                    parts.push(inner);
                    cur = inner;
                }
                None => {
                    links.push(self.part(cur, "a", "guard", 1)?);
                    break;
                }
            }
        }
        links.reverse();
        // The default: the last guard, on `not` of the arms' conditions (their `or`, for several).
        let last = *links.last().expect("two links at least");
        let conds: Vec<String> = links[..links.len() - 1].iter().map(|g| self.source_id(g, "cond")).collect::<Option<_>>()?;
        let mut els = None;
        if let Some(not) = self.part(last, "cond", "not", 1) {
            let any = if conds.len() == 1 {
                (self.source_id(not, "v") == Some(conds[0].clone())).then_some(None)
            } else {
                self.part(not, "v", "or", 1).filter(|or| or.data.inputs.iter().map(|p| self.source_id(or, &p.name)).collect::<Option<Vec<_>>>() == Some(conds.clone())).map(Some)
            };
            if let Some(or) = any {
                parts.push(not);
                parts.extend(or);
                els = Some(last);
            }
        }
        let arm_links = if els.is_some() { &links[..links.len() - 1] } else { &links[..] };
        let uses = 1 + usize::from(els.is_some());
        let mut subject: Option<Src> = None;
        let mut seen: Vec<(&str, &str)> = vec![];
        let mut arms = vec![];
        for g in arm_links {
            parts.push(g);
            let eqs = match self.part(g, "cond", "strict_equals", uses) {
                Some(eq) => vec![eq],
                None => {
                    let or = self.part(g, "cond", "or", uses)?;
                    parts.push(or);
                    or.data.inputs.iter().map(|p| self.part(or, &p.name, "strict_equals", 1)).collect::<Option<Vec<_>>>()?
                }
            };
            let mut consts = vec![];
            for eq in eqs {
                let s = self.g.incoming.get(&(eq.id.clone(), "a".into()))?;
                if subject.get_or_insert_with(|| s.clone()) != s {
                    return None;
                }
                let c = self.part(eq, "b", "const", 1)?;
                let (ty, value) = (c.param("type"), c.param("value"));
                pattern_literal(ty, value)?;
                // Two equal patterns would not read back.
                let same = |(t, v): &(&str, &str)| *t == ty && (*v == value || (ty == "Number" && v.parse::<f64>().ok() == value.parse::<f64>().ok()));
                if seen.iter().any(same) {
                    return None;
                }
                seen.push((ty, value));
                parts.push(eq);
                parts.push(c);
                consts.push(c);
            }
            arms.push((consts, *g));
        }
        if let Some(e) = els {
            parts.push(e);
        }
        Some(MatchShape { subject: subject?, arms, els, parts })
    }

    /// The `c ? a : b` that `node` is the top of, if it is one (lower.rs `ExprKind::If`): `guard(c,
    /// a) ?? guard(!(c ?? false), b)`, one `c` on both sides. Its guards, the `not` and the `default`.
    fn ternary(&self, node: &Node) -> Option<[&'g Node; 4]> {
        if node.data.name != "coalesce" || node.data.body != PlacedBody::Primitive {
            return None;
        }
        let then = self.part(node, "a", "guard", 1)?;
        let taken = self.part(node, "b", "guard", 1)?;
        let not = self.part(taken, "cond", "not", 1)?;
        let held = self.part(not, "v", "default", 1).filter(|d| d.param("type") == "Boolean" && d.param("value") == "false")?;
        let c = self.g.incoming.get(&(then.id.clone(), "cond".to_string()))?;
        (self.g.incoming.get(&(held.id.clone(), "value".to_string())) == Some(c)).then_some([then, taken, not, held])
    }

    /// Whether a `switch` reads `m` back as the same values: ts.rs drops an arm whose value is the
    /// default's (the same name, or the same literal), so such a match stays the expressions it is.
    fn switch_reads_back(&self, m: &MatchShape) -> bool {
        let Some(e) = m.els else { return true };
        let value = |g: &Node| self.g.incoming.get(&(g.id.clone(), "value".to_string())).cloned();
        let literal_of = |src: &Option<Src>| match src {
            Some(Src::Node { id, .. }) => {
                let n = self.g.node(id);
                (n.data.name == "const" && matches!(n.param("type"), "Number" | "Text" | "Boolean")).then(|| (n.param("type").to_string(), n.param("value").to_string()))
            }
            _ => None,
        };
        let els = value(e);
        m.arms.iter().all(|(_, g)| {
            let v = value(g);
            v != els && (literal_of(&v).is_none() || literal_of(&v) != literal_of(&els))
        })
    }

    /// Whether `node` is a value TypeScript writes as a literal ts.rs reads as one (`0`, `"x"`,
    /// `{ k: [1] }`): after `??` it would make a `default`, after `||` or `+` it is refused.
    fn literal_shaped(&self, node: &Node) -> bool {
        if !self.inline(node) || node.data.body != PlacedBody::Primitive {
            return false;
        }
        let input_literal = |input: &str| match self.g.incoming.get(&(node.id.clone(), input.to_string())) {
            Some(Src::Node { id, .. }) => self.literal_shaped(self.g.node(id)),
            _ => false,
        };
        match node.data.name.as_str() {
            "const" => literal(node.param("type"), node.param("value")).is_some() && (node.param("type") != "Json" || node.param("value") == "[]"),
            "record" => true,
            "with_field" => {
                let base = matches!(self.g.incoming.get(&(node.id.clone(), "record".to_string())), Some(Src::Node { id, .. }) if matches!(self.g.node(id).data.name.as_str(), "record" | "with_field"));
                base && input_literal("record") && input_literal("value")
            }
            "list" => node.data.inputs.len() >= 2 && node.data.inputs.iter().all(|p| input_literal(&p.name)),
            "append" => self.inline_source(node, "list", "const").is_some_and(|c| c.param("type") == "Json" && c.param("value") == "[]") && input_literal("item"),
            _ => false,
        }
    }

    // ── before writing ───────────────────────────────────────────────────────────────────────

    /// What the block needs settled before its statements: its switches, the values bound for
    /// how they would read inline, a function's outputs, the names its functions written in
    /// place use from around them.
    fn prepare(&mut self) -> Result<(), String> {
        // Matches, written as a `switch` where ts.rs reads one back the same.
        if self.kind != Kind::Lambda {
            // A chain's inner links are matches too: only the outermost is one.
            let found: Vec<(&'g Node, MatchShape<'g>)> = self.g.nodes.iter().filter_map(|n| self.match_shape(n).map(|m| (*n, m))).collect();
            let inner: HashSet<String> = found.iter().flat_map(|(_, m)| m.parts.iter().map(|p| p.id.clone())).collect();
            for (n, m) in found {
                if inner.contains(&n.id) || !self.switch_reads_back(&m) {
                    continue;
                }
                self.absorbed.extend(m.parts.iter().map(|n| n.id.clone()));
                let patterns: usize = m.arms.iter().map(|(ps, _)| ps.len()).sum();
                if let Src::Node { id, .. } = &m.subject {
                    let s = self.g.node(id);
                    if !self.is_request(id) && !self.is_tick(id) && self.pass_through(s).is_none() && self.free(s) && self.g.consumed_total(s) == patterns {
                        self.absorbed.insert(id.clone());
                    }
                }
                // The values a `let`'s cases give it are named after it in the text read back.
                let base = self.p.bindings.get(&n.id).map(|b| ts_name(strip_version(b)));
                for g in m.arms.iter().map(|(_, g)| *g).chain(m.els) {
                    if let Some(Src::Node { id, .. }) = self.g.incoming.get(&(g.id.clone(), "value".to_string()))
                        && let Some(b) = self.p.bindings.get(id)
                        && base.as_deref().is_some_and(|base| ts_name(strip_version(b)) == base)
                    {
                        self.ignored.insert(id.clone());
                    }
                }
                if self.p.bindings.contains_key(&n.id) {
                    self.ignored.insert(n.id.clone());
                }
                self.matches.insert(n.id.clone(), m);
            }
        }
        // `xs.reduce(f)` without a start reads `xs` once, through the check of what `reduce` is
        // called on (stage 3 step 8), which its fold's `tail` and `head` both read: written in
        // place, once, as the method's ([`Self::headless`]).
        let g = self.g;
        for n in &g.nodes {
            if n.data.name != "fold" || n.data.body != PlacedBody::Primitive {
                continue;
            }
            let source = |input: &str, leaf: &str| match g.incoming.get(&(n.id.clone(), input.to_string())) {
                Some(Src::Node { id, .. }) => Some(g.node(id)).filter(|s| s.data.name == leaf && s.data.body == PlacedBody::Primitive && g.consumed_total(s) == 1),
                _ => None,
            };
            let (Some(t), Some(h)) = (source("list", "tail"), source("init", "head")) else { continue };
            let from = |s: &Node| g.incoming.get(&(s.id.clone(), "list".to_string()));
            if let Some(Src::Node { id, .. }) = from(t)
                && from(t) == from(h)
                && let r = g.node(id)
                && r.data.name == "called_on"
                && r.param("name") == "reduce"
                && g.consumed_total(r) == 2
            {
                self.absorbed.insert(id.clone());
            }
        }
        // A function of several outputs read whole is its call: `summary(x)`, not a `const`
        // whose fields make the record again.
        for n in &g.nodes {
            if let Some(whole) = self.whole_call(n) {
                self.wholes.insert(n.id.clone(), whole);
            }
        }
        // A ternary's condition, read by both its sides, is written once, in place: where both
        // sides are written in it. A side written on a line of its own above it
        // ([`Self::folded_past_its_tie`]: `const guard = !(c ?? false) ? mine?.status : undefined`,
        // its other side reading `e.message`, a step that can fail) parts it, each part reading
        // the condition: it keeps its own line, read by both by its name (written in each, it
        // read back as two).
        for n in &g.nodes {
            let Some([then, taken, ..]) = self.ternary(n) else { continue };
            if self.folded_past_its_tie(then) || self.folded_past_its_tie(taken) {
                continue;
            }
            if let Some(Src::Node { id, .. }) = g.incoming.get(&(then.id.clone(), "cond".to_string())) {
                let c = g.node(id);
                if self.pass_through(c).is_none() && self.free(c) && g.consumed_total(c) == 2 {
                    self.absorbed.insert(id.clone());
                }
            }
        }
        // A route answering a match: a `switch` whose cases return. An action's and a socket's
        // too (2e): a case that throws is an exit, which `picked = fail(…)` doesn't read back as.
        if matches!(self.kind, Kind::Route | Kind::Action)
            && let Some(respond) = self.g.nodes.iter().find(|n| n.is_template("respond"))
            && respond.param("headers") != "true"
            && let Some(top) = self.source_id(respond, "body")
            && self.matches.contains_key(&top)
            && self.g.consumed_total(self.g.node(&top)) == 1
            && literal("Number", respond.param("status")).is_some()
            && literal("Number", respond.param("missing")).is_some()
        {
            // Its status: one for all its cases, or the last `return`'s, 200, where the others are
            // written as rows above; or one chosen case by case beside it.
            let last = self.source_id(respond, "status").is_some_and(|s| {
                let c = self.g.node(&s);
                c.data.name == "const" && c.param("type") == "Number" && c.param("value") == "200"
            }) && respond.param("status") == "200";
            if respond.param("status_input") != "true" || last {
                self.switch_answer = Some(top);
            } else if let Some(status) = self.status_beside(respond, &top) {
                self.switch_answer = Some(top);
                self.switch_status = Some(status);
            }
        }
        // A function's outputs: those written as statements, and the others.
        if matches!(self.kind, Kind::Function | Kind::Lambda) {
            self.outputs()?;
        }
        // What a `coalesce` falls back to, written as a literal, would read as a `default`
        // (`x ?? 0`), parentheses or not: it gets a name.
        for n in &g.nodes {
            if n.data.name != "coalesce" || self.matches.contains_key(&n.id) || self.absorbed.contains(&n.id) {
                continue;
            }
            if let Some(Src::Node { id, .. }) = g.incoming.get(&(n.id.clone(), "b".to_string()))
                && self.literal_shaped(g.node(id))
            {
                self.held.insert(id.clone());
            }
        }
        // A store's read written after the run writes to it is refused (a write is made when the
        // run ends): one the answer reads gets a name, a statement the writes go after.
        let written: HashSet<String> = g
            .nodes
            .iter()
            .filter(|n| matches!(n.data.name.as_str(), "collection_put" | "collection_delete" | "file_write" | "file_delete" | "file_copy") && g.consumed_total(n) == 0)
            .map(|n| self.store_of(n))
            .collect();
        if !written.is_empty() {
            let mut stack: Vec<&'g Node> = Vec::new();
            if let Some(r) = g.nodes.iter().find(|n| n.is_template("respond")) {
                stack.push(r);
            }
            for (id, _, _) in &g.outs {
                stack.push(g.node(id));
            }
            let mut seen = HashSet::new();
            while let Some(cur) = stack.pop() {
                if !seen.insert(cur.id.clone()) {
                    continue;
                }
                for p in &cur.data.inputs {
                    let Some(Src::Node { id, .. }) = g.incoming.get(&(cur.id.clone(), p.name.clone())) else { continue };
                    let s = g.node(id);
                    let reads = matches!(s.data.name.as_str(), "collection_get" | "collection_list" | "file_read" | "file_read_bytes" | "file_list" | "file_lines" | "file_slice");
                    if reads && written.contains(&self.store_of(s)) {
                        self.held.insert(s.id.clone());
                    } else if self.inline(s) || self.matches.contains_key(&s.id) || self.absorbed.contains(&s.id) {
                        stack.push(s);
                    }
                }
            }
        }
        // The values a function written in place uses from around it: each bound under the name
        // the function's input has, so the lowering passes the same.
        let maps: Vec<&'g Node> = self.g.nodes.iter().copied().filter(|n| PASSES_EXTRA.contains(&n.data.name.as_str()) && n.data.body == PlacedBody::Primitive && !n.param("fn").is_empty()).collect();
        for n in maps {
            let (own, base) = (function_takes(&n.data.name), leaf_inputs(&n.data.name));
            if n.data.inputs.len() <= base {
                continue;
            }
            let (_, unit) = resolve(self.p.store, n.param("fn"))?;
            // Its function's trigger, last on both, is the leaf's tie (`function_text`).
            let ports: Vec<String> = unit.inputs.iter().skip(own).filter(|p| p.name != TRIGGER).map(|p| p.name.clone()).collect();
            let extras: Vec<&WPort> = n.data.inputs[base..].iter().filter(|p| p.name != TRIGGER).collect();
            if ports.windows(2).any(|w| w[0] >= w[1]) || ports.len() != extras.len() {
                return Err(format!("{}: the values its function uses from around it aren't in the order TypeScript passes them", n.data.name));
            }
            for (port, input) in ports.iter().zip(extras) {
                match self.g.incoming.get(&(n.id.clone(), input.name.clone())) {
                    Some(Src::In(p)) if p == port => {}
                    // The function's own input, used in more than one place: the lowering passes
                    // it on through a guard that always holds, and the printer writes it as the
                    // input it is (`range(text_length(nm)).map((i) => nm.charCodeAt(i))`).
                    Some(Src::Node { id, .. }) if self.pass_through(self.g.node(id)).as_deref() == Some(port.as_str()) => {}
                    Some(Src::Node { id, output }) if self.is_request(id) && (output == "request" || output == "file" || output == "message" || output == "event" || output == "input") && local_name(&self.request.as_ref().expect("checked").1) == *port => {}
                    // A part of what the handler received, or a clock's tick: no node, so a name
                    // for it is a `const` of its own, `const r = req.json`.
                    Some(Src::Node { id, output }) if self.is_request(id) || self.is_tick(id) => {
                        let key = (id.clone(), output.clone());
                        let ts = ts_name(port);
                        match self.captured.get(&key) {
                            Some(t) if *t == ts => {}
                            Some(_) => return Err(format!("{}: a value its function uses has two names", n.data.name)),
                            None => {
                                if local_name(&ts) != *port || !self.ok(&ts) {
                                    return Err(format!("{}: the value its function uses as \"{port}\" has no name TypeScript gives it", n.data.name));
                                }
                                let source = self.value(&Src::Node { id: id.clone(), output: output.clone() })?.0;
                                self.claim(&ts);
                                self.aliases.push(Stmt { text: format!("const {ts} = {source}"), ..Default::default() });
                                self.captured.insert(key, ts);
                            }
                        }
                    }
                    Some(Src::Node { id, .. }) if !self.is_request(id) && !self.is_tick(id) && value_outputs(&self.g.node(id).data) == 1 => {
                        let ts = ts_name(port);
                        if local_name(&ts) != *port || self.forced.get(id).is_some_and(|t| *t != ts) {
                            return Err(format!("{}: the value its function uses as \"{port}\" has no name TypeScript gives it", n.data.name));
                        }
                        self.force(id, &ts)?;
                    }
                    _ => return Err(format!("{}: the value its function uses as \"{port}\" isn't one TypeScript can name", n.data.name)),
                }
            }
        }
        self.lift_out_of_branches();
        // A call inside a statement that waits for a value would wait with it: bound on its own
        // when it doesn't.
        let tied: Vec<&'g Node> = self.g.nodes.iter().copied().filter(|n| self.tied_elsewhere(n)).collect();
        for n in tied {
            let tie = self.g.incoming.get(&(n.id.clone(), TRIGGER.to_string())).cloned();
            let mut stack: Vec<&'g Node> = vec![n];
            while let Some(cur) = stack.pop() {
                for p in &cur.data.inputs {
                    let Some(Src::Node { id, .. }) = self.g.incoming.get(&(cur.id.clone(), p.name.clone())) else { continue };
                    let s = self.g.node(id);
                    if !self.inline(s) {
                        continue;
                    }
                    if s.data.inputs.iter().any(|q| q.name == TRIGGER) && self.g.incoming.get(&(s.id.clone(), TRIGGER.to_string())).cloned() != tie {
                        self.held.insert(s.id.clone());
                    } else {
                        stack.push(s);
                    }
                }
            }
        }
        Ok(())
    }

    /// A step placed in a branch whose tie went (`Group::in_arm`) is written in its branch, and its
    /// text read back ties it to every branch it is written in (lower.rs `taken_when`): the piece
    /// it is in is written in no branch it isn't placed in. Followed up from the step through
    /// what it folds into, each branch it passes is one its tests say (`Group::arm_tests`), which
    /// closes there, or one that doesn't choose it: the piece made up to the last it is in gets a
    /// line of its own above that branch. So `const sid = x.id ?? `S${s.n + 1}`` stays above
    /// `t === "" ? … : { id: sid }` (folded in, `s.n` read back tied to the else as well), and
    /// `const v = x?.b.c` above `t ? v : s`: a `?.` chain says its own test, closed where the
    /// chain ends. (Before, a piece made before a `?:`, `&&`, `||` or `??` folded into it, and the
    /// text was refused as reading back as another step's value: hq's `add_step`, stage 3's
    /// step of four refusals.)
    fn lift_out_of_branches(&mut self) {
        let g = self.g;
        let mut placed: Vec<&String> = g.arm_tests.keys().collect();
        placed.sort();
        for s in placed {
            let tests = &g.arm_tests[s];
            let (mut top, mut at, mut in_one) = (s.clone(), s.clone(), false);
            for _ in 0..64 {
                if !self.inline_where_made(g.node(&at)) {
                    break;
                }
                let uses = g.value_uses(&at);
                let [(to, input)] = uses.as_slice() else { break };
                match self.branch_tests(to, input) {
                    Some(keys) if keys.iter().any(|k| tests.contains(k)) => {
                        top = to.to_string();
                        in_one = true;
                    }
                    Some(_) => {
                        self.held.insert(top.clone());
                        self.lifted.insert(top);
                        break;
                    }
                    // A `?:`'s arm closes where its arms join; a `?.` chain where it ends, before
                    // the first branch it is folded into.
                    None if top == at && (self.joins(to, input) || (!in_one && g.shorted.contains(s))) => top = to.to_string(),
                    None => {}
                }
                at = to.to_string();
            }
        }
    }

    /// Where a value read by `to`'s `input` is a branch of a choice, what its test tests, as the
    /// lowering makes it (`Group::arm_tests`): a `guard`'s value by its test, what `??` falls back
    /// to by what it reads first, an operand of `&&` or `||` past the first by those before it.
    fn branch_tests(&self, to: &str, input: &str) -> Option<Vec<Src>> {
        let n = self.g.node(to);
        if n.data.body != PlacedBody::Primitive {
            return None;
        }
        let into = |i: &str| self.g.incoming.get(&(to.to_string(), i.to_string())).cloned();
        match (n.data.name.as_str(), input) {
            ("guard", "value") if self.held_to_a_wait(n).is_none() => into("cond").map(|c| vec![c]),
            ("coalesce", "b") if !self.joins(to, input) => into("a").map(|a| vec![a]),
            ("and" | "or", input) if input != "a" => Some(n.data.inputs.iter().map(|p| p.name.as_str()).take_while(|p| *p != input).filter_map(into).collect()),
            _ => None,
        }
    }

    /// Whether `to` joins the arms of a `?:` or a `match` (`guard(c, a) ?? guard(!c, b)`, lower.rs)
    /// and `input` is one: no branch of its own, its arms' guards are.
    fn joins(&self, to: &str, input: &str) -> bool {
        let n = self.g.node(to);
        let leaf = |i: &str, names: &[&str]| matches!(self.g.incoming.get(&(to.to_string(), i.to_string())), Some(Src::Node { id, .. }) if { let s = self.g.node(id); s.data.body == PlacedBody::Primitive && names.contains(&s.data.name.as_str()) });
        n.data.body == PlacedBody::Primitive && n.data.name == "coalesce" && matches!(input, "a" | "b") && leaf("b", &["guard"]) && leaf("a", &["guard", "coalesce"])
    }

    /// Node `id` bound under `ts`, or why it can't be.
    fn force(&mut self, id: &str, ts: &str) -> Result<(), String> {
        if self.forced.get(id).is_some_and(|t| t == ts) {
            return Ok(());
        }
        if !self.ok(ts) {
            return Err(format!("the name \"{ts}\" is taken where TypeScript needs it for a value"));
        }
        self.claim(ts);
        self.forced.insert(id.to_string(), ts.to_string());
        Ok(())
    }

    /// A function's outputs: the last ones written as statements where the lowering names them so
    /// after their leaves, the others returned, each bound under its name where it can be.
    fn outputs(&mut self) -> Result<(), String> {
        let mut outs = self.g.outs.clone();
        for (_, _, port) in &outs {
            if outs.iter().filter(|(_, _, p)| p == port).count() > 1 {
                return Err(format!("the output \"{port}\" is given twice"));
            }
        }
        // The answers of the calls tied to its trigger leave last, named by the lowering, which
        // names them again (`call_port`): they aren't returned.
        if self.kind == Kind::Function {
            let names = |k: usize| {
                let mut taken: Vec<String> = outs[..k].iter().map(|(_, _, p)| p.clone()).collect();
                for _ in k..outs.len() {
                    let p = call_port(|n| taken.iter().any(|t| t == n) || self.inputs.contains_key(n));
                    taken.push(p);
                }
                taken.split_off(k)
            };
            let called = |k: usize| {
                outs[k..].iter().all(|(id, output, port)| self.calls.contains(port) && !outs[..k].iter().any(|(i, o, _)| i == id && o == output))
                    && names(k) == outs[k..].iter().map(|(_, _, p)| p.clone()).collect::<Vec<_>>()
            };
            if let Some(k) = (1..outs.len()).find(|&k| called(k)) {
                for (id, _, _) in &outs[k..] {
                    *self.unreturned.entry(id.clone()).or_default() += 1;
                }
                outs.truncate(k);
            }
            // Before them, the effects of the functions it places that nothing in it reads: the
            // lowering names each after the port it left its own by (`put`, then `put_2`), and
            // names them again, so they aren't returned either.
            let handed = |k: usize| {
                let mut taken: Vec<String> = outs[..k].iter().map(|(_, _, p)| p.clone()).collect();
                outs[k..].iter().all(|(id, output, port)| {
                    let n = self.g.node(id);
                    let effect = matches!(n.data.body, PlacedBody::Composite { .. }) && n.data.outputs.iter().any(|o| o.name == *output && o.ty == WType::Effect);
                    let mut name = output.clone();
                    let mut m = 1;
                    while taken.contains(&name) || self.inputs.contains_key(&name) {
                        m += 1;
                        name = format!("{output}_{m}");
                    }
                    taken.push(name.clone());
                    effect && name == *port && self.g.consumed_total(n) > outs.iter().filter(|(i, _, _)| i == id).count()
                })
            };
            if let Some(k) = (1..outs.len()).find(|&k| handed(k)) {
                outs.truncate(k);
            }
        }
        let statementable = |b: &Block, id: &str| {
            let n = b.g.node(id);
            value_outputs(&n.data) == 1 && (n.data.outputs[0].ty == WType::Effect || CALLS.contains(&n.data.name.as_str())) && b.g.consumed_total(n) == 1 && n.data.body == PlacedBody::Primitive
        };
        let mut split = outs.len();
        if self.kind == Kind::Function {
            for k in (1..outs.len()).rev() {
                let tail = &outs[k..];
                if !tail.iter().all(|(id, _, _)| statementable(self, id)) {
                    continue;
                }
                let declared: Vec<String> = outs[..k].iter().map(|(_, _, p)| p.clone()).collect();
                let leaves: Vec<String> = tail.iter().map(|(id, _, _)| self.g.node(id).data.name.clone()).collect();
                if auto_names(&declared, &leaves) == tail.iter().map(|(_, _, p)| p.clone()).collect::<Vec<_>>() {
                    split = k;
                    break;
                }
            }
        }
        self.auto = outs[split..].iter().map(|(id, _, _)| id.clone()).collect();
        self.declared = outs[..split].iter().map(|(id, output, port)| (port.clone(), Src::Node { id: id.clone(), output: output.clone() })).collect();
        if self.declared.is_empty() {
            return Err("a function returns its value: it has no output TypeScript returns".into());
        }
        // Each output's value bound under the output's name, where it is a node of one output
        // used there alone: `const slug = …; return slug`.
        let declared = self.declared.clone();
        for (port, src) in &declared {
            let Src::Node { id, .. } = src else { continue };
            let n = self.g.node(id);
            let ts = ts_name(port);
            // Its failure handed out (`failed`, 2b) isn't a use of its value: `const p =
            // JSON.parse(t); return p` stays so, where a function's failure leaves by its own
            // output. (Counted, it was written `return { p: json_parse }`, which JavaScript reads
            // as a record where Holon's call gives the one output's value.)
            let failure_reads = (0..n.data.outputs.len()).filter(|&k| is_failure(&n.data, k)).map(|k| self.g.consumed(id, &n.data.outputs[k].name)).sum::<usize>();
            let alone = value_outputs(&n.data) == 1 && self.g.consumed_total(n) - failure_reads == 1 && !self.is_request(id) && !self.is_tick(id);
            let nameable = port != "out" && is_identifier(&ts) && local_name(&ts) == *port && !self.forced.contains_key(id);
            if self.kind == Kind::Function && nameable && (alone || self.matches.contains_key(id)) && self.ok(&ts) {
                self.force(id, &ts)?;
            }
        }
        Ok(())
    }

    // ── statements ───────────────────────────────────────────────────────────────────────────

    /// The block's statements, its answer last.
    fn body(&mut self) -> Result<Vec<Stmt>, String> {
        self.prepare()?;
        let mut stmts: Vec<Stmt> = std::mem::take(&mut self.aliases);
        let mut autos: HashMap<String, Stmt> = HashMap::new();
        let mut respond: Option<&'g Node> = None;
        let order = self.g.order.clone();
        for id in &order {
            let node = self.g.node(id);
            if self.is_request(id) || self.is_tick(id) || self.pass_through(node).is_some() {
                continue;
            }
            // An answer before the wait ([`early_answers`]): `if (test) return value`.
            if node.is_template(EARLY_RETURN) {
                self.begin();
                let test = self.condition(node, "cond", 0)?;
                let text = match self.kind {
                    Kind::Route => format!("if ({test}) return {}", self.early_answer(node)?),
                    _ => match self.arg(node, "value")? {
                        Some((value, _)) => format!("if ({test}) return {value}"),
                        None => format!("if ({test}) return"),
                    },
                };
                let mut s = self.statement(text);
                s.nodes.push(node.id.clone());
                stmts.push(s);
                continue;
            }
            if node.is_template("respond") {
                if !matches!(self.kind, Kind::Route | Kind::Action) {
                    return Err("an answer outside a route or an action: a clock and a file handler answer nobody".into());
                }
                respond = Some(node);
                continue;
            }
            if self.switch_answer.as_deref() == Some(id.as_str()) || self.switch_status.as_deref() == Some(id.as_str()) {
                continue;
            }
            if self.auto.contains(id) {
                self.begin();
                let s = self.effect_statement(node)?;
                let mut s = self.arm_try(s);
                self.after_of(node, &mut s)?;
                autos.insert(id.clone(), s);
                continue;
            }
            if self.matches.contains_key(id) {
                let name = self.bind(node);
                let mut lets = self.let_switch(node, &name)?;
                stmts.append(&mut lets);
                continue;
            }
            // A call of the function's whose answer only leaves by an output not returned: made,
            // its answer bound and unread, as `const response = api.post(…)` says (alone, the
            // call would read back as an effect with no answer).
            if self.unreturned.get(id).is_some_and(|&left_out| self.g.consumed_total(node) == left_out) {
                if self.g.in_arm.contains(id) {
                    self.bound_in_arm.insert(id.clone());
                }
                self.begin();
                let single = self.one_value(node);
                let (text, _) = self.render(node, if single { &node.data.outputs[0].name } else { "" })?;
                let name = self.bind(node);
                // In an `if (x !== undefined)`, declared before it with `let` (`ifs`).
                let mut s = if self.tied_elsewhere(node) && !self.caught(node) {
                    let mut s = self.statement(format!("{name} = {text}"));
                    s.declares = Some(name);
                    s
                } else {
                    self.binding(node, name, text)
                };
                self.after_of(node, &mut s)?;
                stmts.push(s);
                continue;
            }
            if self.inline(node) || self.wholes.values().any(|(call, _)| call.id == *id) || self.branch_tie(node) {
                continue;
            }
            if self.g.in_arm.contains(id) && !self.lifted.contains(id) {
                self.bound_in_arm.insert(id.clone());
            }
            self.begin();
            let total = self.g.consumed_total(node);
            let single = self.one_value(node);
            let effect = single && node.data.outputs[0].ty == WType::Effect;
            let call = single && CALLS.contains(&node.data.name.as_str());
            let statement = total == 0 && (effect || call || (!single && node.data.outputs.iter().any(|o| o.ty == WType::Effect)));
            if statement {
                if !self.handler() {
                    return Err(format!("the function's {} leaves through no output, which TypeScript can't say: wire it to one", node.data.name));
                }
                let s = if effect {
                    self.effect_statement(node)?
                } else {
                    let text = self.render(node, "")?.0;
                    self.statement(text)
                };
                let mut s = self.arm_try(s);
                // A call that can fail (a request, S2 3a) whose failure nothing reads was made in
                // a `try`: written in one (`join_tries`). Bare, its failure would end the lines
                // below it (lower.rs `chain_past`).
                s.joins_a_try = self.caught(node);
                self.after_of(node, &mut s)?;
                stmts.push(s);
                continue;
            }
            if node.data.name == "store_write" {
                return Err(format!("state.set({}, …)'s answer is used, which TypeScript can't say: state.{} = value is a statement; wait for the write with if (…) in a later version", node.param("key"), node.param("key")));
            }
            // A binding. Rendered first: a function is written (and its name taken) on first use.
            let (text, _) = self.render(node, if single { &node.data.outputs[0].name } else { "" })?;
            let name = self.bind(node);
            if self.tied_elsewhere(node) {
                let mut s = if self.caught(node) {
                    self.binding(node, name, text)
                } else {
                    let mut s = self.statement(format!("{name} = {text}"));
                    s.declares = Some(name);
                    s
                };
                self.after_of(node, &mut s)?;
                stmts.push(s);
            } else {
                let s = self.binding(node, name, text);
                stmts.push(s);
            }
        }
        // The answer, last.
        let mut answer = Vec::new();
        match self.kind {
            Kind::Route | Kind::Action => {
                if let Some(r) = respond {
                    answer = self.answer(r)?;
                }
            }
            Kind::Function | Kind::Lambda => answer = self.returns()?,
            Kind::Every | Kind::File | Kind::Mail | Kind::Feed | Kind::Queue => {}
        }
        if self.handler() {
            reads_first(&mut stmts);
        }
        for id in self.auto.clone() {
            stmts.push(autos.remove(&id).expect("written"));
        }
        let mut out = join_tries(self.chain_in_order(self.ifs(stmts))?);
        out.extend(answer);
        if self.kind == Kind::Function && self.awaits {
            return Err("a function computes: what it waits for (a request, another flow's action) is a handler's".into());
        }
        Ok(out)
    }

    /// The statements in an order that says the block's chain ([`Chain`]): each step tied at depth
    /// k written after exactly k steps that can fail. A run of statements tied at a depth the
    /// order has passed is written above the steps past it where it was made before them and reads
    /// nothing of theirs (a function's steps keep an order of their own, so there always where it
    /// reads nothing: `ping(x)` above `JSON.parse(t)`); else, right after them, it is a `finally`
    /// (2b): `try { A } finally { C }` without a catch runs C whether A failed or not, and A's
    /// failure goes on, so what is below is past it again (lower.rs `stmt`). A step whose failure
    /// is answered (`Chain::answered`) is on the chain though no line is tied below it. Any other
    /// order is refused, as a named debt: independent
    /// pieces wait for the piece rule (S2 step 7, `Promise.allSettled`), and
    /// crates/holon/src/tests/reached.rs counts them.
    /// Whether `s` reads what a statement of `block` makes, however far up (or a collection or
    /// folder one of them writes, or writes one they read): written above them, it would read
    /// what isn't made yet.
    /// Whether `s` was made before every statement of `block`: in a function, whose unit keeps
    /// its steps in an order of their own (not the text's), always; in a handler, whose steps
    /// keep the text's order, where its first step comes before theirs. One made after them was
    /// written below them, in a `finally`.
    fn made_before(&self, s: &Stmt, block: &[Stmt]) -> bool {
        if self.kind == Kind::Function {
            return true;
        }
        fn first(s: &Stmt, at: &HashMap<&str, usize>) -> Option<usize> {
            s.nodes.iter().filter_map(|id| at.get(id.as_str()).copied()).chain(s.kids.iter().filter_map(|k| first(k, at))).min()
        }
        let at: HashMap<&str, usize> = self.g.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
        match (first(s, &at), block.iter().filter_map(|b| first(b, &at)).min()) {
            (Some(a), Some(b)) => a < b,
            _ => false,
        }
    }

    /// Whether `s` does nothing where it is written: each of its steps touches nothing outside
    /// what it is given (the core's empty manifest: no call, no store, no state, no clock), and
    /// none can fail; a read that never fails (`?.`, or of what is always there) is one. Where it
    /// stands among the lines is its tie's alone.
    fn does_nothing(&self, s: &Stmt) -> bool {
        s.reads.is_empty()
            && s.writes.is_none()
            && s.kids.is_empty()
            && s.nodes.iter().all(|id| {
                self.g.nodes.iter().find(|n| n.id == *id).is_some_and(|n| {
                    n.data.body == PlacedBody::Primitive
                        && !fails_on_reach(n)
                        && !PASSES_EXTRA.contains(&n.data.name.as_str())
                        && holon_core::capabilities_of(&n.data.name, &[]).is_some_and(|c| c.is_pure())
                })
            })
    }

    fn reads_any(&self, s: &Stmt, block: &[Stmt]) -> bool {
        fn nodes_of<'s>(s: &'s Stmt, out: &mut Vec<&'s String>) {
            out.extend(s.nodes.iter());
            for k in &s.kids {
                nodes_of(k, out);
            }
        }
        fn stores(s: &Stmt, reads: &mut BTreeSet<String>, writes: &mut BTreeSet<String>) {
            reads.extend(s.reads.iter().cloned());
            writes.extend(s.writes.iter().cloned());
            for k in &s.kids {
                stores(k, reads, writes);
            }
        }
        let mut made = Vec::new();
        for b in block {
            nodes_of(b, &mut made);
        }
        let made: HashSet<&str> = made.into_iter().map(String::as_str).collect();
        let (mut br, mut bw, mut sr, mut sw) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for b in block {
            stores(b, &mut br, &mut bw);
        }
        stores(s, &mut sr, &mut sw);
        if !sr.is_disjoint(&bw) || !sw.is_disjoint(&br) || !sw.is_disjoint(&bw) {
            return true;
        }
        let mut todo = Vec::new();
        nodes_of(s, &mut todo);
        let mut todo: Vec<String> = todo.into_iter().cloned().collect();
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(id) = todo.pop() {
            for ((to, _), src) in &self.g.incoming {
                if *to == id
                    && let Src::Node { id: from, .. } = src
                {
                    if made.contains(from.as_str()) {
                        return true;
                    }
                    if seen.insert(from.clone()) {
                        todo.push(from.clone());
                    }
                }
            }
        }
        false
    }

    fn chain_in_order(&self, mut stmts: Vec<Stmt>) -> Result<Vec<Stmt>, String> {
        let chain = &self.g.chain;
        // The steps on the chain: each linked one, and each with no line tied below it whose
        // failure is answered (`Chain::answered`): one past the depth it is tied at. (One read by
        // nothing may be caught by a `catch` that answers nothing, a clock's: not on it.)
        let mut step_at = chain.step_at.clone();
        for n in &self.g.nodes {
            if chain.answered.contains(&n.id) && !step_at.contains_key(&n.id) {
                // One tied by what isn't a tie of the block's or the chain's (an `if` in a `try`,
                // `guard(c, true)`) is tied to nothing past a step that can fail: at 0 (2c).
                let t = chain.tie_at.get(&n.id).copied().unwrap_or(0);
                step_at.insert(n.id.clone(), t + 1);
            }
        }
        if step_at.is_empty() {
            return Ok(stmts);
        }
        fn nodes_of(s: &Stmt, out: &mut Vec<String>) {
            out.extend(s.nodes.iter().cloned());
            for k in &s.kids {
                nodes_of(k, out);
            }
        }
        let all = |s: &Stmt| {
            let mut v = Vec::new();
            nodes_of(s, &mut v);
            v
        };
        let ties = |s: &Stmt| all(s).iter().filter_map(|id| chain.tie_at.get(id).copied()).collect::<BTreeSet<usize>>();
        let steps = |s: &Stmt| all(s).into_iter().filter(|id| step_at.contains_key(id)).collect::<Vec<String>>();
        let step = |id: &str| self.g.nodes.iter().find(|n| n.id == id).map_or(id.to_string(), |n| n.data.name.clone());
        let mut out: Vec<Stmt> = Vec::new();
        // Each chain step written so far, with the index in `out` of its statement.
        let mut past: Vec<(String, usize)> = Vec::new();
        let mut i = 0;
        // A wait: an action waits on a line of its own, never in a `try` (ts.rs `WAIT_ALONE`).
        let waits_in = |s: &Stmt| all(s).iter().any(|id| self.g.nodes.iter().any(|n| n.id == *id && n.data.body == PlacedBody::Primitive && matches!(n.data.name.as_str(), "await" | "approval")));
        let refuse = |id: Option<&str>, k: usize, past: &[(String, usize)]| {
            let failing = past.get(k).or(past.last()).map_or_else(|| "a step that can fail".to_string(), |(f, _)| step(f));
            let what = id.map_or_else(|| "a step".to_string(), step);
            pieces_wait(&what, &failing)
        };
        while i < stmts.len() {
            // What an early return's value alone reads is reached only where that return is
            // taken, where no line below it is: the lowering builds the answer last, so it is tied
            // past every step of the body (lower.rs `tie_block`), which says nothing where none
            // of those is reached. Its tie is the row's (stage 3 step 4: `if (t) return { id:
            // order.id }` above the wait, a branch below it).
            let returned = self.returned_only(&all(&stmts[i]));
            let mut t: BTreeSet<usize> = all(&stmts[i]).iter().filter(|id| !returned.contains(*id)).filter_map(|id| chain.tie_at.get(id).copied()).collect();
            // A line tied past steps that can fail on the same line, to their right: what
            // `a ?? b` falls back to past `a` (lower.rs `fallback`, 2f), and what a line does after
            // a step of its own (lower.rs `stmt`), which JavaScript runs left to right. It says
            // its ties as the line's first; the read back is checked whole.
            let own = steps(&stmts[i]).len();
            if own > 0 && !t.is_empty() && t.first().is_some_and(|&k| k >= past.len()) && t.last().is_some_and(|&k| k <= past.len() + own) {
                t = BTreeSet::from([past.len()]);
            }
            let first_off = all(&stmts[i]).into_iter().find(|id| chain.tie_at.get(id).is_some_and(|&k| k != past.len()));
            // The statements from the one with step k + 1 on that a line tied at k reads (`const
            // guard = … ? req : undefined` and the `let` it assigns, for a call in a branch of
            // `?:`), none on the chain or tied past k, and reading none of the others: carried
            // above step k + 1 with it, in their order. The layout writes a line where its
            // value is first wanted, so a step that can fail on a line below may come first
            // (`return req.json.d ? got : "no"`'s read, its own line for the branch it decides).
            let carry: Option<Vec<usize>> = match (t.len(), t.iter().next().copied()) {
                (1, Some(k)) if k < past.len() && steps(&stmts[i]).is_empty() => {
                    let block = &out[past[k].1..];
                    let read: Vec<usize> = (0..block.len()).filter(|&j| self.reads_any(&stmts[i], &block[j..=j]) || declared_for(&block[j], &stmts[i])).collect();
                    let rest: Vec<Stmt> = (0..block.len()).filter(|j| !read.contains(j)).map(|j| block[j].clone()).collect();
                    let free = |b: &Stmt| steps(b).is_empty() && ties(b).iter().all(|&x| x <= k) && !self.reads_any(b, &rest);
                    (!read.is_empty() && read.iter().all(|&j| free(&block[j])) && self.made_before(&stmts[i], &rest) && !self.reads_any(&stmts[i], &rest)).then_some(read)
                }
                _ => None,
            };
            // A line tied past steps that can fail none of the lines written yet holds, in a
            // function, whose lines come here in the unit's order, its effects last
            // ([`Self::auto`]): the first line below that holds the next of them, ready where the
            // order is (tied past the steps written and its own alone), reading nothing of the
            // lines from this one on, and passing over no other of the function's effects (whose
            // order names its outputs), is written here, above it, where the chain places it, and
            // the order goes on from it (the last arm before the refusal: no order taken already
            // changes). `++state.f` above `const put = marks.put("k", x)`, the `++` a calculation
            // that can fail (stage 3 step 6): the mirror of the arm that writes a function's
            // effect above steps written already (below). Held by agree.rs's row "a function whose
            // effect that can fail comes before its other lines". The line may hold steps of its
            // own past those, which the line below holds none of: `const y = JSON.stringify(a) ===
            // JSON.stringify(b)` comes before `const x = (n / 2).toFixed(1)` in the unit's order,
            // its `===` past the division and the method's check of what it is called on, all of a
            // `return { x, y }` (since stage 3 step 6 each output's own line: before, refused as a
            // piece, hq's `misc`).
            let mine: Vec<usize> = steps(&stmts[i]).iter().filter_map(|id| step_at.get(id).copied()).collect();
            let ahead: Option<usize> = if self.kind == Kind::Function && t.first().is_some_and(|&k| k > past.len()) {
                let is_auto = |s: &Stmt| all(s).iter().any(|id| self.auto.contains(id));
                (i + 1..stmts.len()).find(|&j| {
                    let own = steps(&stmts[j]);
                    !own.is_empty()
                        && mine.iter().all(|&m| m > past.len() + own.len())
                        && own.iter().filter_map(|id| step_at.get(id)).min() == Some(&(past.len() + 1))
                        && ties(&stmts[j]).iter().all(|&x| x >= past.len() && x <= past.len() + own.len())
                        && !stmts[i..j].iter().any(is_auto)
                        && !self.reads_any(&stmts[j], &without(&stmts[i..j], &all(&stmts[j])))
                        && !waits_in(&stmts[j])
                })
            } else {
                None
            };
            match (t.len(), t.iter().next().copied()) {
                (0, _) => {}
                (1, Some(k)) if k == past.len() => {}
                // A block (an `if`'s, a `try`'s) whose own lines say the chain in their order:
                // each written after exactly the steps above it, the block's own included, as
                // lower.rs `stmt` counts them line by line inside a block too. JavaScript runs a
                // block's lines in order and stops at the one that fails.
                _ if t.iter().all(|&k| k >= past.len()) && self.block_in_order(&stmts[i], past.len(), &step_at).is_some() => {}
                (1, Some(k))
                    if k < past.len()
                        && steps(&stmts[i]).is_empty()
                        && (self.made_before(&stmts[i], &out[past[k].1..]) || self.does_nothing(&stmts[i]))
                        && !self.reads_any(&stmts[i], &out[past[k].1..]) =>
                {
                    // Read nothing of the statements from the one with step k + 1 on, and made
                    // before them: written above them, where its line says its tie, as its author
                    // wrote it. Or doing nothing (`const text = req.text`, a read that never fails
                    // that its line read in a branch of `?:` to the right of a step that can fail,
                    // read where its line is: lower.rs `stmt`), where its tie alone places it. Forced by the text, not a piece rule: a doing line above a step
                    // that can fail (`ping(x); const p = JSON.parse(x)`) reads to this graph, and
                    // a function's statements come here in the unit's order, not the author's.
                    // Held by agree.rs's row "a function with a doing line above a step that can
                    // fail". Any other line beside a failure is a piece, which waits for the
                    // piece rule (below).
                    let from = past[k].1;
                    for p in past.iter_mut().filter(|p| p.1 >= from) {
                        p.1 += 1;
                    }
                    out.insert(from, stmts[i].clone());
                    i += 1;
                    continue;
                }
                (1, Some(k)) if carry.is_some() => {
                    let from = past[k].1;
                    let carried = carry.expect("matched");
                    let mut moved: Vec<Stmt> = Vec::new();
                    for (n, j) in carried.iter().enumerate() {
                        moved.push(out.remove(from + j - n));
                    }
                    moved.push(stmts[i].clone());
                    for p in past.iter_mut().filter(|p| p.1 >= from) {
                        let above = carried.iter().filter(|&&j| from + j < p.1).count();
                        p.1 = p.1 + moved.len() - above;
                    }
                    for (n, m) in moved.into_iter().enumerate() {
                        out.insert(from + n, m);
                    }
                    i += 1;
                    continue;
                }
                // A line whose own steps come on the chain before steps written already, from
                // the k + 1-th on, reading nothing of their lines and made before them: written
                // above them, where the chain places it, as a doing line above a step that can
                // fail is (above). A function's lines come here in the unit's order, its effects
                // last ([`Self::auto`]): `++state.inner` above `const parsed = JSON.parse(t)`, the
                // `++` a calculation that can fail (stage 3 step 6). Held by agree.rs's row "a
                // function with a doing line above a step that can fail". (A line written past
                // them, whose steps are, is below: their `finally`.)
                _ if t.first().is_some_and(|&k| k < past.len())
                    && {
                        let k = *t.first().expect("matched");
                        let from = past[k].1;
                        let mut own: Vec<(usize, Option<usize>)> = steps(&stmts[i]).iter().filter_map(|id| step_at.get(id).map(|&p| (p, chain.tie_at.get(id).copied()))).collect();
                        own.sort_unstable();
                        !own.is_empty()
                            && own.iter().enumerate().all(|(j, &(p, tie))| p == k + 1 + j && tie == Some(k + j))
                            && t.iter().all(|&x| x <= k + own.len())
                            && past.iter().filter(|q| q.1 >= from).all(|q| step_at.get(&q.0).is_some_and(|&s| s > k + own.len()))
                            && self.made_before(&stmts[i], &out[from..])
                            && !self.reads_any(&stmts[i], &out[from..])
                            && !waits_in(&stmts[i])
                    } =>
                {
                    let k = *t.first().expect("matched");
                    let from = past[k].1;
                    for p in past.iter_mut().filter(|p| p.1 >= from) {
                        p.1 += 1;
                    }
                    out.insert(from, stmts[i].clone());
                    let returned = self.returned_only(&all(&stmts[i]));
                    let mut own: Vec<String> = steps(&stmts[i]).into_iter().filter(|id| !returned.contains(id)).collect();
                    own.sort_by_key(|id| step_at.get(id).copied());
                    past.splice(k..k, own.into_iter().map(|id| (id, from)));
                    i += 1;
                    continue;
                }
                // A `finally` that can fail: a line tied at k whose own steps come on the chain
                // right after those of the statements from the one with step k + 1 on runs
                // whether or not they failed, and the lines below it are past them all. Those
                // statements are a `try` block, and it is the block's `finally` (lower.rs
                // `Aside`: a `finally`'s lines are past the steps above the `try` and its own
                // alone, its steps stand past the block's on the chain, and its failure is the one
                // that goes on, as JavaScript's last throw is). Forced by the text, not a piece
                // rule: held by agree.rs's row "a try with a finally whose step can fail" and
                // tests/reached.rs `a_finally_that_fails_runs_as_javascript`, and written for a
                // step a person moved onto what is above a failure (remittance-mail's map onto
                // the `const` its `if` reads, printer_ends). Its line alone: a line below it is
                // past its steps, as the lines below the `try` are, and gets a `try` of its own.
                // Its line's steps are tied as the line says them, left to right, on the
                // `finally`'s own chain, which starts at k: the first at k, each after it past the
                // one before it (k + j: JavaScript doesn't read `was.last` in `entry.seq >
                // was.last` where `entry.seq` failed), and what the line does past them; two steps
                // of the line each moved onto k are two pieces, and one past the steps of the
                // `try` too (the handler's chain) another flow. And the `try` holds no step at or
                // above k: tied past `req.json.a` in `JSON.parse(req.json.a)`, a line isn't past
                // that line's parse, and no `finally` says it. A step no handler's link is past
                // stands where its `finally`'s own chain puts it, k + 1 + j: a function links only
                // where a line below ties to it (lower.rs `chain_past`), so `++state.f` in a
                // function's `finally` with nothing below it, a calculation that can fail since
                // stage 3 step 6, is placed by the `finally`'s link alone. The read back is
                // checked whole.
                _ if t.first().is_some_and(|&k| k < past.len())
                    && {
                        let k = *t.first().expect("matched");
                        let mut own: Vec<(usize, Option<usize>)> = steps(&stmts[i]).iter().filter_map(|id| step_at.get(id).map(|&p| (p, chain.tie_at.get(id).copied()))).collect();
                        own.sort_unstable();
                        !own.is_empty()
                            && own.iter().enumerate().all(|(j, &(p, tie))| (p == past.len() + 1 + j || p == k + 1 + j) && tie == Some(k + j))
                            && t.iter().skip(1).all(|&x| x > k && x <= k + own.len())
                            && past.iter().filter(|q| q.1 >= past[k].1).all(|q| step_at.get(&q.0).is_some_and(|&s| s > k))
                            && !waits_in(&stmts[i])
                            && !out[past[k].1..].iter().any(&waits_in)
                    } =>
                {
                    let k = *t.first().expect("matched");
                    let from = past[k].1;
                    let base = past.len();
                    let mut finally = Vec::new();
                    let mut own: Vec<String> = Vec::new();
                    // The `finally`'s lines: this one, and each below it that goes on its own
                    // chain, tied past all of the `finally`'s steps so far (k + m) and its own
                    // steps right after them, as lower.rs `stmt` ties a block's lines one by one:
                    // `++state.fin` and then `q = decodeURIComponent(…)`, the `++` a calculation
                    // that can fail (stage 3 step 6), the decode past it. A line below the `try`
                    // is past the block's steps too, on the handler's chain (base + m), never k + m.
                    loop {
                        let m = own.len();
                        let s = &stmts[i];
                        let mut o: Vec<(usize, Option<usize>)> = steps(s).iter().filter_map(|id| step_at.get(id).map(|&p| (p, chain.tie_at.get(id).copied()))).collect();
                        o.sort_unstable();
                        let goes_on = m == 0 || {
                            let ts = ties(s);
                            ts.first() == Some(&(k + m)) && ts.iter().all(|&x| x <= k + m + o.len()) && o.iter().enumerate().all(|(j, &(p, tie))| (p == base + 1 + m + j || p == k + 1 + m + j) && tie == Some(k + m + j)) && !waits_in(s)
                        };
                        if !goes_on {
                            break;
                        }
                        let returned = self.returned_only(&all(s));
                        let mut mine: Vec<String> = steps(s).into_iter().filter(|id| !returned.contains(id)).collect();
                        mine.sort_by_key(|id| step_at.get(id).copied());
                        own.extend(mine);
                        finally.push(s.clone());
                        i += 1;
                        if i == stmts.len() {
                            break;
                        }
                    }
                    let block: Vec<Stmt> = out.drain(from..).collect();
                    let (lets, wrapped) = try_finally(block, finally);
                    out.extend(lets);
                    let at = out.len();
                    out.push(wrapped);
                    for p in past.iter_mut().filter(|p| p.1 >= from) {
                        p.1 = at;
                    }
                    past.extend(own.into_iter().map(|id| (id, at)));
                    continue;
                }
                (1, Some(k)) if k < past.len() => {
                    // A `finally`: the statements from the one with step k + 1 on are its `try`,
                    // and this one and those right after it tied at k its `finally`. Forced by
                    // the text, not a piece rule: a `try` with a `finally` and no catch, its block
                    // able to fail, reads to this graph (lower.rs `stmt`: a `finally`'s lines are
                    // past the steps above the `try` alone, as JavaScript runs them whether the
                    // block failed or not). Held by agree.rs's row "a try with a finally and no
                    // catch" and tests/reached.rs
                    // `a_canvas_piece_beside_a_failure_waits_for_the_piece_rule`.
                    let from = past[k].1;
                    let mut finally = Vec::new();
                    // A wait isn't one: an action waits on a line of its own, never in a `try`
                    // (ts.rs `WAIT_ALONE`), so a wait moved onto its action's start, showing
                    // what a step that can fail read, is a piece too (`approval(…, { shows: {
                    // title: asked.title } })`).
                    while i < stmts.len() && ties(&stmts[i]).iter().all(|&j| j == k) && (finally.is_empty() || !ties(&stmts[i]).is_empty()) && steps(&stmts[i]).is_empty() && !waits_in(&stmts[i]) {
                        finally.push(stmts[i].clone());
                        i += 1;
                    }
                    // A step that can fail itself beside the failure, not right after it on the
                    // chain (two independent pieces): no `finally` holds it, as its steps would
                    // stand past those of the `try` around it, which a line below it is past.
                    // (One right after is a `finally` of its own, above.) No text writes it:
                    // refused, as every shape the text doesn't make. (Taking none and
                    // going on wrapped the same statements without end.)
                    if finally.is_empty() {
                        return Err(refuse(first_off.as_deref(), k, &past));
                    }
                    let block: Vec<Stmt> = out.drain(from..).collect();
                    // A name the block or the `finally` binds is read below them too: declared
                    // before the `try` (a step moved onto its handler's start, `const decision =
                    // await approval(…)`, is the `finally`'s, its value read below). So is one
                    // declared bare above where it is given (`let map` above `if (guard !==
                    // undefined) { map = … }`, [`Self::ifs`]; a caught step's `let failure`): the
                    // `finally` reads it.
                    let (lets, wrapped) = try_finally(block, finally);
                    out.extend(lets);
                    out.push(wrapped);
                    continue;
                }
                // A function's line that holds the next step, moved up to here (`ahead`).
                _ if ahead.is_some() => {
                    let s = stmts.remove(ahead.expect("matched"));
                    stmts.insert(i, s);
                    continue;
                }
                _ => return Err(refuse(first_off.as_deref(), t.iter().next().copied().unwrap_or(0), &past)),
            }
            let at = out.len();
            let returned = self.returned_only(&all(&stmts[i]));
            past.extend(steps(&stmts[i]).into_iter().filter(|id| !returned.contains(id)).map(|id| (id, at)));
            out.push(stmts[i].clone());
            i += 1;
        }
        Ok(out)
    }

    /// The steps among `ids` that an early return's value alone reads (an `if (test) return
    /// value` row above an action's first wait, [`EarlyAnswers`]): reached only where its return
    /// is taken, where no line below is, so none is past them (lower.rs ties the wait past the
    /// test's steps alone).
    fn returned_only(&self, ids: &[String]) -> HashSet<String> {
        let upstream = |id: &str, input: &str| -> HashSet<String> {
            let mut seen = HashSet::new();
            let mut todo: Vec<String> = match self.g.incoming.get(&(id.to_string(), input.to_string())) {
                Some(Src::Node { id, .. }) => vec![id.clone()],
                _ => vec![],
            };
            while let Some(at) = todo.pop() {
                if seen.insert(at.clone()) {
                    todo.extend(self.g.incoming.iter().filter(|((to, _), _)| *to == at).filter_map(|(_, s)| match s {
                        Src::Node { id, .. } => Some(id.clone()),
                        Src::In(_) => None,
                    }));
                }
            }
            seen
        };
        let mut only = HashSet::new();
        for row in ids.iter().filter(|id| self.g.nodes.iter().any(|n| n.id == **id && n.data.name == EARLY_RETURN && n.data.body == PlacedBody::Template)) {
            let test = upstream(row, "cond");
            only.extend(upstream(row, "value").into_iter().filter(|id| !test.contains(id)));
        }
        only
    }

    /// Whether the lines of `s`, a block or a line, say the chain in their order, starting past
    /// `from` steps that can fail: each line tied past exactly the steps written above it (its
    /// own on its line too, left to right, as [`Self::chain_in_order`] takes a line's), each step
    /// at its place on the chain. The steps past `s`'s end, if so.
    fn block_in_order(&self, s: &Stmt, from: usize, step_at: &HashMap<String, usize>) -> Option<usize> {
        let chain = &self.g.chain;
        let ties: BTreeSet<usize> = s.nodes.iter().filter_map(|id| chain.tie_at.get(id).copied()).collect();
        let own: Vec<&String> = s.nodes.iter().filter(|id| step_at.contains_key(*id)).collect();
        let ok_ties = ties.iter().all(|&k| k == from) || (ties.first().is_some_and(|&k| k >= from) && ties.last().is_some_and(|&k| k <= from + own.len()));
        let ok_steps = own.iter().all(|id| step_at.get(*id).is_some_and(|&p| p > from && p <= from + own.len()));
        if !ok_ties || !ok_steps {
            return None;
        }
        let mut at = from + own.len();
        for k in &s.kids {
            at = self.block_in_order(k, at, step_at)?;
        }
        Some(at)
    }

    /// A new statement starts: nothing rendered into it yet.
    fn begin(&mut self) {
        self.touched.clear();
        self.reads.clear();
    }

    /// The statement being written, `text`, with the nodes rendered into it.
    fn statement(&mut self, text: String) -> Stmt {
        Stmt { text, nodes: std::mem::take(&mut self.touched), reads: std::mem::take(&mut self.reads), ..Default::default() }
    }

    /// What `s`, `node`'s statement, waits for, when its trigger is fed by a value: the value as
    /// the text reads it.
    fn after_of(&mut self, node: &Node, s: &mut Stmt) -> Result<(), String> {
        if !self.tied_elsewhere(node) {
            return Ok(());
        }
        let assigned = s.declares.is_some() || s.writes.is_some() || s.text.starts_with("state.");
        if !assigned && !self.sink(node) {
            return Err(format!("{} waits for a value, which TypeScript says only of a write, a request, a send, an action called or started or a function of the flow's: bind it, or wait for its value with ??", node.data.name));
        }
        let saved = std::mem::take(&mut self.touched);
        // Tied to its branch's test alone: written in that branch, the tie as nothing.
        if let Some(Src::Node { id, .. }) = self.g.incoming.get(&(node.id.clone(), TRIGGER.to_string())).cloned()
            && let tie = self.g.node(&id)
            && self.branch_tie(tie)
        {
            // `if (x)` for `is_truthy(x)`, as an `if` reads its test (`condition`).
            let test = self.condition(tie, "cond", 0)?;
            s.nodes.append(&mut self.touched);
            s.nodes.push(tie.id.clone());
            if let Some(Src::Node { id: always, .. }) = self.g.incoming.get(&(tie.id.clone(), "value".to_string())) {
                s.nodes.push(always.clone());
            }
            self.touched = saved;
            s.branch = Some(test);
            return Ok(());
        }
        let x = self.arg(node, TRIGGER)?.map(|v| wrap(v, REL)).expect("tied");
        s.nodes.append(&mut self.touched);
        self.touched = saved;
        s.after = Some(x);
        Ok(())
    }

    /// Whether what `node` reads from at `input` is always there where it is read (a record a
    /// handler is given, a record or a list the text builds: `templates::always_there`): the
    /// lowering places a read of it as one that can't fail, which the text writes with a plain
    /// `.` ([`dot`]).
    /// What a plain read reads, `base`, in parentheses where it is a chain with a `?.` that the
    /// read isn't held to (`Group::shorted`): `(o?.size).n`, read wherever the line is, where
    /// `o?.size.n` reads `.n` only where `o` is there.
    fn after_chain(&self, node: &Node, base: String) -> String {
        if node.param("missing") != "nothing" && !self.g.shorted.contains(&node.id) && optional_chain(&base) { format!("({base})") } else { base }
    }

    /// Whether a read written `a.b` or `a[k]` reads back with `node`'s own setting: one set to
    /// fail, of a value that is always there, reads back set to give nothing, as the lowering
    /// makes a read of such a value (it can't fail): written by its name instead,
    /// `lookup(tenants, k)`, as a read placed from the palette or called by name is.
    fn reads_back_alike(&self, node: &Node, input: &str) -> bool {
        node.param("missing") == "nothing" || !self.reads_what_is_there(node, input)
    }

    fn reads_what_is_there(&self, node: &Node, input: &str) -> bool {
        matches!(self.g.incoming.get(&(node.id.clone(), input.to_string())), Some(Src::Node { id, output }) if {
            let from = self.g.node(id);
            crate::templates::always_there(&from.data.body, &from.data.name, output)
        })
    }

    /// Whether `node` is the tie of a branch's statements and nothing else: `when(true, test)`
    /// (`test ? true : undefined`), unnamed, read only by the triggers of statements that make a
    /// call or a send, which ts.rs ties so in `if (test) …`. The text writes it as that `if`, the
    /// tie as nothing (the map's rule 6). A write in the assignment form isn't among them: in an
    /// `if` its value is held instead, which the printer writes as the value's own choice.
    fn branch_tie(&self, node: &Node) -> bool {
        if node.data.body != PlacedBody::Primitive || node.data.name != "guard" || self.named(node) || self.bound.contains_key(&node.id) || self.forced.contains_key(&node.id) {
            return false;
        }
        // Past a wait a branch's statement is tied to `when(w, test)`, `w` what the wait gave
        // (ts.rs `trigger`); a return past the wait ties what follows it so too, which `if (test)`
        // doesn't read back as. That one stays as it is written today.
        // Past a step that can fail, `when(chain, test)`: the chain went (`without_block_ties`),
        // and its value with it.
        let always = match self.g.incoming.get(&(node.id.clone(), "value".to_string())) {
            Some(Src::Node { id, .. }) => {
                let c = self.g.node(id);
                c.data.body == PlacedBody::Primitive && c.data.name == "const" && c.param("type") == "Boolean" && c.param("value") == "true"
            }
            None => true,
            _ => false,
        };
        if !always || !self.g.incoming.contains_key(&(node.id.clone(), "cond".to_string())) {
            return false;
        }
        let uses = self.g.uses(&node.id);
        !uses.is_empty()
            && uses.iter().all(|(to, input)| {
                let to = self.g.node(to);
                let name = to.data.name.as_str();
                // A read on the statement's line, tied as the line is (`rides_its_statement`):
                // `if (c) console.warn("seen", req.json.id)` (stage 3 step 4). Not one whose
                // failure is read (in a `try`, where the `try` joins its failures): its `catch
                // (e)` names it in the branch, and what reads it is past the branch, which an
                // `if (test)` block's name can't reach; the tie is named, `if (g !== undefined)`,
                // as a parse's there is.
                if *input == TRIGGER && self.rides_its_statement(to) {
                    return !self.g.read_failure.contains(&to.id);
                }
                *input == TRIGGER
                    && self.g.consumed_total(to) == 0
                    && !self.unreturned.contains_key(&to.id)
                    && self.sink(to)
                    && !(name.starts_with("collection_") || name.starts_with("file_") || name == "store_write")
            })
    }

    /// Whether `node`, written as a statement, is one ts.rs ties to what an `if (x !== undefined)`
    /// waits for (`contains_sink`, `calls_function`): a request, an action called or started, a
    /// send, a write by method, a call of a function of the flow's.
    fn sink(&self, node: &Node) -> bool {
        let name = node.data.name.as_str();
        matches!(node.data.body, PlacedBody::Composite { .. })
            || matches!(name, "http_request" | "http_upload" | "http_stream" | "flow_call" | "flow_start" | "channel_send" | "mail_send" | "queue_send" | "log" | "collection_put" | "collection_delete" | "db_exec" | "db_insert" | "db_update" | "db_delete")
            || (name.starts_with("file_") && !matches!(name, "file_list" | "file_lines" | "file_slice" | "file_read" | "file_read_bytes" | "file_serve"))
    }

    /// The statements in order, those waiting for one value together in one
    /// `if (x !== undefined)`: one short statement on the `if`'s line, else in braces, a binding
    /// given its value inside declared before it with `let`.
    fn ifs(&self, stmts: Vec<Stmt>) -> Vec<Stmt> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < stmts.len() {
            // Those reached in one branch, together in its `if (test)`.
            if let Some(test) = stmts[i].branch.clone() {
                let mut group = vec![stmts[i].clone()];
                i += 1;
                while i < stmts.len() && stmts[i].branch.as_deref() == Some(test.as_str()) {
                    group.push(stmts[i].clone());
                    i += 1;
                }
                // A binding given its value there is read by nothing (`branch_tie`): declared in
                // the branch, as the text that made it did.
                // One in a `try` of its own (`caught`) is declared before its `try`, in the branch.
                for s in group.iter_mut().filter(|s| s.declares.is_some()) {
                    s.text = match s.text.starts_with("try {") {
                        true => format!("let {}\n{}", s.declares.as_deref().unwrap_or_default(), s.text),
                        false => format!("const {}", s.text),
                    };
                    s.declares = None;
                }
                let text = match group.as_slice() {
                    [one] if !one.text.starts_with("const ") && !one.text.contains('\n') && one.text.len() + test.len() < 80 => format!("if ({test}) {}", one.text),
                    _ => format!("if ({test}) {{\n{}\n}}", group.iter().map(|s| s.text.clone()).collect::<Vec<_>>().join("\n")),
                };
                // Calls that can fail, each made in a `try` (`join_tries`): so is their `if`.
                let joins_a_try = group.iter().all(|s| s.joins_a_try);
                out.push(Stmt { text, kids: group, joins_a_try, branch: joins_a_try.then_some(test), ..Default::default() });
                continue;
            }
            let Some(x) = stmts[i].after.clone() else {
                // A step in a `try` of its own (`caught`): declared before it.
                if let Some(l) = &stmts[i].declares {
                    out.push(Stmt { text: format!("let {l}"), ..Default::default() });
                }
                out.push(stmts[i].clone());
                i += 1;
                continue;
            };
            let mut group = vec![stmts[i].clone()];
            i += 1;
            // Several share one `if` only when what they wait for is a name: ts.rs names anything
            // else once per `if`.
            while is_identifier(&x) && i < stmts.len() && stmts[i].after.as_deref() == Some(x.as_str()) {
                group.push(stmts[i].clone());
                i += 1;
            }
            let lets: Vec<String> = group.iter().filter_map(|s| s.declares.clone()).collect();
            for l in &lets {
                out.push(Stmt { text: format!("let {l}"), ..Default::default() });
            }
            if let [one] = group.as_slice()
                && lets.is_empty()
                && !one.text.contains('\n')
                && one.text.len() + x.len() < 80
            {
                out.push(Stmt { text: format!("if ({x} !== undefined) {}", one.text), kids: group, ..Default::default() });
                continue;
            }
            let text = format!("if ({x} !== undefined) {{\n{}\n}}", group.iter().map(|s| s.text.clone()).collect::<Vec<_>>().join("\n"));
            out.push(Stmt { text, kids: group, ..Default::default() });
        }
        out
    }

    /// A name for `node`: one it must have, the one it had in a text, else one from what it is.
    fn bind(&mut self, node: &Node) -> String {
        if let Some(name) = self.bound.get(&node.id) {
            return name.clone();
        }
        if let Some(name) = self.forced.get(&node.id).cloned() {
            self.bound.insert(node.id.clone(), name.clone());
            return name;
        }
        let suggested = match self.p.bindings.get(&node.id).filter(|b| !hidden(b)) {
            Some(b) if self.matches.contains_key(&node.id) => ts_name(strip_version(b)),
            Some(b) if !self.ignored.contains(&node.id) => ts_name(b),
            _ => self.suggestion(node),
        };
        let base = identifier(&suggested);
        let mut name = base.clone();
        let mut n = 2;
        while !self.ok(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        self.claim(&name);
        self.bound.insert(node.id.clone(), name.clone());
        name
    }

    /// Whether the block may declare `ts`: a name TypeScript writes, none of the file's, none the
    /// block has, and one the lowering knows by a name nothing else here has, which reads back as
    /// `ts` again.
    fn ok(&self, ts: &str) -> bool {
        let lowered = local_name(ts);
        is_identifier(ts) && !self.p.avoid.contains(ts) && !self.used.contains(ts) && !self.lowered.contains(&lowered) && !self.p.avoid.contains(&lowered) && ts_name(&lowered) == ts && !ts.starts_with('$')
    }

    /// A name of the block's own from `base`: `base`, else `base_2`, `base_3`, ….
    fn fresh_name(&mut self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while !self.ok(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        self.claim(&name);
        name
    }

    fn claim(&mut self, ts: &str) {
        self.used.insert(ts.to_string());
        self.lowered.insert(local_name(ts));
    }

    /// A name from what `node` is.
    fn suggestion(&self, node: &Node) -> String {
        if let Some((call, _)) = self.wholes.get(&node.id) {
            return self.suggestion(call);
        }
        let d = &node.data;
        let s = match d.name.as_str() {
            "field" | "secret" | "await" | "approval" => node.param("name"),
            "store_read" => node.param("key"),
            "collection_get" => "item",
            "collection_list" => "page",
            "collection_put" => "saved",
            "collection_delete" => "removed",
            "file_read" => "text",
            "file_read_bytes" => "bytes",
            "file_list" => "files",
            "file_handle" => "file",
            "file_serve" => "served",
            "file_lines" => "lines",
            "file_slice" => "part",
            "file_write" => "written",
            "http_request" | "http_upload" | "http_stream" => "response",
            "channel_send" => "sent",
            "mail_send" => "mailed",
            "log" => "logged",
            "queue_send" => "queued",
            "flow_call" => node.param("action"),
            "flow_start" => "started",
            "stripe_verify" => "verified",
            "clock" => "t",
            "const" => "c",
            "coalesce" if self.matches.contains_key(&node.id) => "picked",
            _ => match &d.body {
                PlacedBody::Composite { hash } => return self.p.def_names.get(hash).or(self.p.seeded.get(hash)).cloned().map(|n| format!("{n}_result")).unwrap_or_else(|| d.name.clone()),
                _ => d.name.as_str(),
            },
        };
        if s.is_empty() { "v".into() } else { s.to_string() }
    }

    /// An effect nobody reads, as a statement: in the assignment form where there is one.
    fn effect_statement(&mut self, node: &Node) -> Result<Stmt, String> {
        let d = &node.data;
        // By method where its value isn't held to the returns above it ([`EarlyAnswers::methods`]).
        let by_method = self.p.methods.contains(&node.id);
        let (text, writes) = match d.name.as_str() {
            _ if by_method => {
                let store = if d.name.starts_with("collection_") { node.param("collection") } else { node.param("folder") }.to_string();
                (self.render(node, "")?.0, Some(store))
            }
            "store_write" => {
                self.p.uses_state = true;
                (format!("state.{} = {}", node.param("key"), self.required(node, "value", 0)?), None)
            }
            "collection_put" => {
                let c = node.param("collection").to_string();
                (format!("{c}[{}] = {}", self.required(node, "key", 0)?, self.required(node, "value", 0)?), Some(c))
            }
            "collection_delete" => {
                let c = node.param("collection").to_string();
                (format!("delete {c}[{}]", self.required(node, "key", 0)?), Some(c))
            }
            "file_write" => {
                let f = node.param("folder").to_string();
                (format!("{f}[{}] = {}", self.required(node, "name", 0)?, self.required(node, "text", 0)?), Some(f))
            }
            "file_delete" => {
                let f = node.param("folder").to_string();
                (format!("delete {f}[{}]", self.required(node, "name", 0)?), Some(f))
            }
            // A copy reads as a write when what it copies is a handle read here (the lowering
            // makes it a copy again), else as the method.
            "file_copy" if self.copies_a_handle(node) => {
                let f = node.param("folder").to_string();
                (format!("{f}[{}] = {}", self.required(node, "name", 0)?, self.required(node, "from", 0)?), Some(f))
            }
            _ => (self.render(node, "")?.0, None),
        };
        self.touched.push(node.id.clone());
        let mut s = self.statement(text);
        s.writes = writes;
        Ok(s)
    }

    /// Whether `node`'s `from` is a file's handle, straight from `file_handle` or the file a
    /// handler was given.
    fn copies_a_handle(&self, node: &Node) -> bool {
        match self.g.incoming.get(&(node.id.clone(), "from".to_string())) {
            Some(Src::Node { id, .. }) => self.g.node(id).data.name == "file_handle" || self.g.node(id).is_template("on_file"),
            _ => false,
        }
    }

    /// A match bound by name: `let name`, then a `switch` whose cases each give it its value.
    fn let_switch(&mut self, top: &Node, name: &str) -> Result<Vec<Stmt>, String> {
        let m = self.matches[&top.id].clone();
        self.begin();
        self.touched.push(top.id.clone());
        for n in &m.parts {
            self.touched.push(n.id.clone());
        }
        let subject = self.subject(&m)?;
        let mut head = self.statement(String::new());
        let mut kids = Vec::new();
        let mut lines = vec![format!("switch ({subject}) {{")];
        let count = m.arms.len() + usize::from(m.els.is_some());
        let mut k = 0;
        for (consts, guard) in m.arms.iter().map(|(c, g)| (Some(c), *g)).chain(m.els.map(|e| (None, e))) {
            match consts {
                Some(consts) => lines.extend(consts.iter().map(|c| format!("case {}:", pattern_literal(c.param("type"), c.param("value")).expect("a literal pattern")))),
                None => lines.push("default:".into()),
            }
            self.begin();
            let value = self.required(guard, "value", 0)?;
            lines.push(format!("{name} = {value}"));
            k += 1;
            if k < count {
                lines.push("break".into());
            }
            kids.push(self.statement(String::new()));
        }
        lines.push("}".into());
        head.text = lines.join("\n");
        head.kids = kids;
        Ok(vec![Stmt { text: format!("let {name}"), ..Default::default() }, head])
    }

    /// A switch's subject, as its `switch (…)` reads it.
    fn subject(&mut self, m: &MatchShape) -> Result<String, String> {
        Ok(self.value(&m.subject)?.0)
    }

    /// A route's status chosen case by case: the `match` beside the one its body is (`top`), of the
    /// same subject and the same cases in the same order, each giving a number the text writes. A
    /// switch whose cases return, below which `return status(400)` answers the rest (ts.rs merges
    /// the returns into one answer, its status chosen as its body is). Written as that switch,
    /// each case's `return` saying its status: else as two switches, one assigning the body and
    /// one the status, whose cases a step tied to its case (a calculation that can fail, stage 3
    /// step 6) reads back tied otherwise below a row of returns (`case "add": return a + b`, past
    /// `if (req.json === undefined) return status(400)`).
    fn status_beside(&self, respond: &Node, top: &str) -> Option<String> {
        if self.kind != Kind::Route {
            return None;
        }
        let s = self.source_id(respond, "status")?;
        let (sm, m) = (self.matches.get(&s)?, self.matches.get(top)?);
        let same = |a: &[&Node], b: &[&Node]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.param("type") == y.param("type") && x.param("value") == y.param("value"));
        let number = |g: &Node| {
            self.source_id(g, "value").is_some_and(|c| {
                let c = self.g.node(&c);
                c.data.name == "const" && c.param("type") == "Number"
            })
        };
        (s != top
            && self.g.consumed_total(self.g.node(&s)) == 1
            && sm.subject == m.subject
            && sm.arms.len() == m.arms.len()
            && sm.arms.iter().zip(&m.arms).all(|((a, g), (b, _))| same(a, b) && number(g))
            && sm.els.is_some() == m.els.is_some()
            && sm.els.is_none_or(number))
        .then_some(s)
    }

    /// What the route or action answers, as its `return`, last.
    fn answer(&mut self, node: &'g Node) -> Result<Vec<Stmt>, String> {
        self.begin();
        self.touched.push(node.id.clone());
        let (status, missing) = (node.param("status").to_string(), node.param("missing").to_string());
        if let Some(top) = self.switch_answer.clone() {
            return self.switch_returns(node, &top, &status, &missing);
        }
        let body = match self.waited_answer(node) {
            Some(held) if self.kind == Kind::Action => {
                for n in held {
                    self.touch(n);
                }
                self.arg(held[0], "value")?
            }
            _ => self.arg(node, "body")?,
        };
        let headers = if node.param("headers") == "true" { self.arg(node, "headers")? } else { None };
        // A status chosen among the returns, the last one's left where the others are written as
        // rows (`early_answers`): 200 is said by no status at all.
        let wired = if node.param("status_input") == "true" { self.arg(node, "status")?.filter(|w| w.0 != "200") } else { None };
        // The body of a streamed call: the reply forwards it, with the call's status.
        let streamed = self.source_id(node, "body").map(|id| self.g.node(&id)).is_some_and(|f| {
            f.data.name == "field" && f.param("name") == "body" && self.source_id(f, "record").is_some_and(|c| self.g.node(&c).data.name == "http_stream" && self.g.node(&c).param("pipe").is_empty())
        });
        let calls_alone = self.g.nodes.iter().any(|n| CALLS.contains(&n.data.name.as_str())) && !self.g.nodes.iter().any(|n| n.data.outputs.iter().any(|p| p.ty == WType::Effect));
        let nothing = body.is_none() && headers.is_none() && wired.is_none() && status == "204" && missing == "404";
        if self.kind == Kind::Action {
            if nothing && calls_alone {
                return Ok(vec![]);
            }
            let Some(body) = body.filter(|_| headers.is_none() && wired.is_none() && status == "200" && missing == "404" && !streamed) else {
                return Err("an action answers with a value it returns: a status, headers or an answer for nothing have no TypeScript form there".into());
            };
            return Ok(vec![self.statement(format!("return {}", body.0))]);
        }
        if nothing && calls_alone {
            return Ok(vec![]);
        }
        let value = match body {
            None => {
                if headers.is_some() {
                    return Err("an answer with headers and no body has no TypeScript form: respond(body, { headers })".into());
                }
                self.p.vocab.insert("status".into());
                (format!("status({})", wired.map(|w| w.0).unwrap_or_else(|| status.clone())), MEMBER)
            }
            Some(b) if headers.is_some() || streamed => {
                self.p.vocab.insert("respond".into());
                let mut opts = Vec::new();
                if let Some(h) = headers {
                    opts.push(format!("headers: {}", h.0));
                }
                if streamed {
                    opts.push("stream: true".into());
                    if let Some(w) = &wired {
                        // The call's own status: a read of "status" of the call whose body it
                        // forwards (lower.rs, a quiet read reached with the call).
                        let call_of = |input: &str| self.source_id(node, input).map(|id| self.g.node(&id)).filter(|f| f.data.name == "field").and_then(|f| self.source_id(f, "record").map(|c| (f.param("name").to_string(), c)));
                        let own = matches!((call_of("status"), call_of("body")), (Some((s, a)), Some((_, b))) if s == "status" && a == b);
                        if !own {
                            return Err(format!("a streamed reply answers with its call's status, not {}", w.0));
                        }
                    }
                } else if let Some(w) = wired {
                    opts.push(format!("status: {}", w.0));
                }
                if !streamed && node.param("status_input") != "true" && status != "200" {
                    opts.push(format!("status: {status}"));
                }
                (format!("respond({}, {{ {} }})", b.0, opts.join(", ")), MEMBER)
            }
            Some(b) => match wired {
                Some(w) => {
                    self.p.vocab.insert("status".into());
                    (format!("status({}, {})", w.0, b.0), MEMBER)
                }
                None if status != "200" => {
                    self.p.vocab.insert("status".into());
                    (format!("status({status}, {})", b.0), MEMBER)
                }
                None => b,
            },
        };
        let text = if missing != "404" { self.missing(value, &missing) } else { value.0 };
        Ok(vec![self.statement(format!("return {text}"))])
    }

    /// A route's row's answer ([`early_answers`], before the rest): `status(missing)` where its body
    /// is absent; else its value, `status(s, value)` where its status isn't 200, `status(s)` for an
    /// empty body, and `?? status(missing)` where the route says one, as each of its answers with a
    /// body says it (ts.rs `merge_responses`).
    fn early_answer(&mut self, node: &'g Node) -> Result<String, String> {
        let missing = node.param("missing").to_string();
        let value = self.arg(node, "value")?;
        let status = match node.data.inputs.iter().any(|p| p.name == "status") {
            true => self.arg(node, "status")?.map(|s| s.0),
            false => None,
        }
        .unwrap_or_else(|| node.param("status").to_string());
        Ok(match value {
            None => {
                self.p.vocab.insert("status".into());
                format!("status({missing})")
            }
            Some((v, _)) if v == "\"\"" => {
                self.p.vocab.insert("status".into());
                format!("status({status})")
            }
            Some(v) => {
                let answer = match status.as_str() {
                    "200" => v,
                    _ => {
                        self.p.vocab.insert("status".into());
                        (format!("status({status}, {})", v.0), MEMBER)
                    }
                };
                if missing != "404" { self.missing(answer, &missing) } else { answer.0 }
            }
        })
    }

    /// `value ?? status(missing)`: the answer when the value is absent.
    fn missing(&mut self, value: (String, u8), missing: &str) -> String {
        self.p.vocab.insert("status".into());
        let left = if value.1 == COALESCE || value.1 >= BITOR { value.0 } else { format!("({})", value.0) };
        format!("{left} ?? status({missing})")
    }

    /// A route answering a match: `switch (s) { case p: return v … }`, each case returning its
    /// arm's answer, then the answer when no case matched.
    fn switch_returns(&mut self, respond: &Node, top: &str, status: &str, missing: &str) -> Result<Vec<Stmt>, String> {
        let m = self.matches[top].clone();
        self.touched.push(top.to_string());
        for n in &m.parts {
            self.touched.push(n.id.clone());
        }
        let _ = respond;
        // Each case's status, where one is chosen case by case ([`Self::status_beside`]): its
        // number, said by the case's own `return`.
        let mut statuses: Option<Vec<String>> = None;
        if let Some(s) = self.switch_status.clone() {
            let sm = self.matches[&s].clone();
            self.touched.push(s);
            self.touched.extend(sm.parts.iter().map(|n| n.id.clone()));
            let mut each = Vec::new();
            for g in sm.arms.iter().map(|(_, g)| *g).chain(sm.els) {
                self.touched.push(g.id.clone());
                let c = self.source_id(g, "value").expect("a status case is a number");
                each.push(self.g.node(&c).param("value").to_string());
                self.touched.push(c);
            }
            statuses = Some(each);
        }
        let subject = self.subject(&m)?;
        let mut head = self.statement(String::new());
        let mut kids = Vec::new();
        let mut lines = vec![format!("switch ({subject}) {{")];
        for (i, (consts, guard)) in m.arms.iter().map(|(c, g)| (Some(c), *g)).chain(m.els.map(|e| (None, e))).enumerate() {
            match consts {
                Some(consts) => lines.extend(consts.iter().map(|c| format!("case {}:", pattern_literal(c.param("type"), c.param("value")).expect("a literal pattern")))),
                None => lines.push("default:".into()),
            }
            self.begin();
            let value = self.arg(guard, "value")?.ok_or("a match's arm has no value")?;
            let value = match statuses.as_ref().map(|each| each[i].as_str()) {
                // A case of its own status: `return status(400)` gives no body ("").
                Some(own) if own != "200" => {
                    self.p.vocab.insert("status".into());
                    (if value.0 == "\"\"" { format!("status({own})") } else { format!("status({own}, {})", value.0) }, MEMBER)
                }
                Some(_) => value,
                None if status != "200" => {
                    self.p.vocab.insert("status".into());
                    (format!("status({status}, {})", value.0), MEMBER)
                }
                None => value,
            };
            let text = if missing != "404" { self.missing(value, missing) } else { value.0 };
            lines.push(format!("return {text}"));
            kids.push(self.statement(String::new()));
        }
        lines.push("}".into());
        head.text = lines.join("\n");
        head.kids = kids;
        let mut out = vec![head];
        if m.els.is_none() && missing != "404" {
            self.p.vocab.insert("status".into());
            out.push(Stmt { text: format!("return status({missing})"), ..Default::default() });
        }
        Ok(out)
    }

    /// What a function returns: its declared outputs, `return x`, `return { a, b: … }`.
    fn returns(&mut self) -> Result<Vec<Stmt>, String> {
        self.begin();
        let declared = self.declared.clone();
        let mut fields = Vec::new();
        for (port, src) in &declared {
            if let Src::Node { id, .. } = src
                && self.is_request(id)
            {
                return Err(format!("the output \"{port}\" is the request passed straight through: put a node between"));
            }
            let value = self.value(src)?;
            fields.push((port.clone(), value));
        }
        let text = match fields.as_slice() {
            [(port, value)] if port == "out" => {
                let bound = matches!(&declared[0].1, Src::Node { id, .. } if self.bound.contains_key(id));
                if bound { format!("return {{ out: {} }}", value.0) } else { format!("return {}", value.0) }
            }
            [(port, value)] if matches!(&declared[0].1, Src::Node { id, .. } if self.forced.get(id).is_some_and(|t| local_name(t) == *port && *t == value.0)) => format!("return {}", value.0),
            _ => format!("return {{ {} }}", fields.iter().map(|(k, v)| field(k, &v.0)).collect::<Vec<_>>().join(", ")),
        };
        Ok(vec![self.statement(text)])
    }
}

/// Whether `name` is one ts.rs makes for a value the text doesn't name (`cond_1`, `subject_2`,
/// `parts_3`): the value is written where it was, and the name made again.
fn hidden(name: &str) -> bool {
    ["cond_", "subject_", "parts_", "waited_"].iter().any(|p| name.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// `name` without the `_2` a new value of it was given: `r_4` is `r`.
fn strip_version(name: &str) -> &str {
    match name.rsplit_once('_') {
        Some((stem, n)) if !stem.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    }
}

/// The names the lowering gives a function's effects written as statements, after `declared`:
/// each after its leaf, a second one numbered, and an underscore after one that clashes.
fn auto_names(declared: &[String], leaves: &[String]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut names: Vec<String> = declared.to_vec();
    let mut out = Vec::new();
    for leaf in leaves {
        let base = match leaf.as_str() {
            "collection_put" => "put",
            "collection_delete" => "delete",
            "file_write" => "written",
            "file_copy" => "copied",
            "file_create" | "file_create_copy" => "created",
            "file_delete" => "deleted",
            "store_write" => "write",
            "egress" | "channel_send" => "sent",
            "mail_send" => "mailed",
            "log" => "logged",
            "queue_send" => "queued",
            _ => "effect",
        };
        let n = counts.entry(base).or_insert(0);
        *n += 1;
        let mut name = if *n == 1 { base.to_string() } else { format!("{base}_{n}") };
        while names.contains(&name) {
            name.push('_');
        }
        names.push(name.clone());
        out.push(name);
    }
    out
}

/// The statements in the text's order, but a write to a collection or folder moved after the
/// later ones that read it: a write is made when the run ends, so a read anywhere reads what was
/// there before it, and ts.rs, which reads in order, refuses a read after it.
fn reads_first(stmts: &mut Vec<Stmt>) {
    let mut i = 0;
    let mut moved = 0;
    while i < stmts.len() {
        if let Some(store) = stmts[i].writes.clone()
            && let Some(last) = (i + 1..stmts.len()).rev().find(|&j| stmts[j].reads.contains(&store))
            && moved < stmts.len() * stmts.len()
        {
            let w = stmts.remove(i);
            stmts.insert(last, w);
            moved += 1;
            continue;
        }
        i += 1;
    }
}

impl<'p, 's, 'g> Block<'p, 's, 'g> {
    // ── expressions ──────────────────────────────────────────────────────────────────────────

    /// Whether node `n` gives one value, its first output: it has one, or it is a function whose
    /// others answer the calls it makes.
    fn one_value(&self, n: &Node) -> bool {
        let outs = value_outputs(&n.data);
        outs == 1 || outs > 1 && {
            // An output both answers a call and is handed out (an Effect a function placed in a
            // branch makes) is counted once. A failure (`failed`) is no value: not counted, and
            // the outputs past it are found by place all the same.
            // A function whose request can fail gives that failure at `failed`, which answers the
            // call too (builder.rs `call_outputs`): no value, not counted twice (S2 3a).
            let mut calls: BTreeSet<usize> = self.answers(n).into_iter().filter(|&k| !is_failure(&n.data, k)).collect();
            calls.extend((1..n.data.outputs.len()).filter(|&k| !is_failure(&n.data, k) && self.handed(n, k)));
            // Every one an answer of a call, its first too: the first is its value, as the
            // lowering reads a function placed whole (lower.rs `whole`). A function whose last
            // list method can fail returns that method's answer, and the answer of one before it
            // leaves past it (`call_port`): `task_waits(t)` of `(t.plan ?? []).filter(…).map(…)`,
            // `[out, called]` (before, bound, `task_waits_result.out`, which read back otherwise).
            match outs.checked_sub(calls.len()) {
                Some(1) => !calls.contains(&0),
                Some(0) => calls.contains(&0) && matches!(n.data.body, PlacedBody::Composite { .. }),
                _ => false,
            }
        }
    }

    /// Whether `n`'s output `k` is what it hands out, read by nothing here: a list method's `did`
    /// (what its function made), or, in a function written in place, any Effect its list method
    /// hands out (lower.rs `handed_effects`). Neither is a value the text names.
    fn handed(&self, n: &Node, k: usize) -> bool {
        let Some(p) = n.data.outputs.get(k) else { return false };
        let handing = (p.name == DID && PASSES_EXTRA.contains(&n.data.name.as_str()) && n.data.body == PlacedBody::Primitive) || self.kind == Kind::Lambda || self.g.in_arm.contains(&n.id);
        handing && p.ty == WType::Effect && !self.g.incoming.values().any(|src| matches!(src, Src::Node { id, output } if *id == n.id && *output == p.name))
    }

    /// The outputs of node `n`, a function placed, that answer a call it makes (`call_outputs`),
    /// by index: neither its value nor an effect.
    fn answers(&self, n: &Node) -> Vec<usize> {
        let PlacedBody::Composite { hash } = &n.data.body else { return vec![] };
        let Ok((_, unit)) = resolve(self.p.store, hash) else { return vec![] };
        let calls = call_outputs(unit, self.p.store);
        unit.outputs.iter().enumerate().filter(|(_, p)| calls.contains(&p.name)).map(|(k, _)| k).collect()
    }

    fn touch(&mut self, n: &Node) {
        self.touched.push(n.id.clone());
    }

    /// What feeds `node`'s `input`, as text, if anything does.
    fn arg(&mut self, node: &Node, input: &str) -> Result<Option<(String, u8)>, String> {
        let Some(src) = self.g.incoming.get(&(node.id.clone(), input.to_string())).cloned() else { return Ok(None) };
        Ok(Some(self.value(&src)?))
    }

    /// What feeds `node`'s `input`, in parentheses where it binds less tightly than `min`.
    fn required(&mut self, node: &Node, input: &str, min: u8) -> Result<String, String> {
        match self.arg(node, input)? {
            Some(v) => Ok(wrap(v, min)),
            None => Err(format!("{}: its {input} isn't wired", node.data.name)),
        }
    }

    /// A source as text: a parameter, the handler's parameter or a part of it, a name, or the node
    /// written in place.
    fn value(&mut self, src: &Src) -> Result<(String, u8), String> {
        match src {
            Src::In(port) => match self.inputs.get(port) {
                Some(t) => Ok((t.clone(), ATOM)),
                None => Err(format!("the function's input \"{port}\" is read where TypeScript has no name for it")),
            },
            Src::Node { id, output } => {
                if let Some(name) = self.captured.get(&(id.clone(), output.clone())) {
                    return Ok((name.clone(), ATOM));
                }
                if let Some((req, name)) = &self.request
                    && req == id
                {
                    let name = name.clone();
                    self.param_read = true;
                    return Ok(if ["request", "file", "message", "event", "input"].contains(&output.as_str()) { (name, ATOM) } else { (format!("{name}.{output}"), MEMBER) });
                }
                if self.is_tick(id) {
                    self.p.uses_now = true;
                    return Ok(("now".into(), ATOM));
                }
                if let Some(name) = self.bound.get(id).cloned() {
                    let node = self.g.node(id);
                    return Ok(if self.one_value(node) && node.data.outputs[0].name == *output { (name, ATOM) } else { (format!("{name}.{output}"), MEMBER) });
                }
                // R194: a failure of a step written in its branch that no `catch (e)` named: the
                // step is written again in an `if` of its own, where a `try` can name it.
                if output == holon_core::FAILED && self.g.in_arm.contains(id) {
                    self.bound_in_arm.insert(id.clone());
                }
                let node = self.g.node(id);
                if let Some(port) = self.pass_through(node) {
                    self.touch(node);
                    if let Some(c) = self.inline_source(node, "cond", "const") {
                        self.touch(c);
                    }
                    return self.value(&Src::In(port));
                }
                self.render(node, output)
            }
        }
    }

    /// `node` as an expression, with its precedence; `output` is which, for one of several.
    fn render(&mut self, node: &Node, output: &str) -> Result<(String, u8), String> {
        self.touch(node);
        let d = &node.data;
        match &d.body {
            PlacedBody::Composite { hash } => {
                let hname = self.p.function_for(hash, &d.name)?;
                let mut args = Vec::new();
                for p in d.inputs.iter().filter(|p| p.name != TRIGGER) {
                    args.push(self.required(node, &p.name, COND)?);
                }
                let call = format!("{hname}({})", args.join(", "));
                let one = self.one_value(node) && d.outputs[0].name == output;
                return Ok(if !one && !output.is_empty() { (format!("{call}.{output}"), MEMBER) } else { (call, MEMBER) });
            }
            PlacedBody::Module { .. } => return Err(format!("the module node {} has no TypeScript form: write it as js(…)", d.name)),
            PlacedBody::Template => {
                return match d.name.as_str() {
                    "stripe_verify" => {
                        self.p.vocab.insert("stripe".into());
                        let mut args = Vec::new();
                        for input in ["request", "secret", "now"] {
                            args.push(self.required(node, input, COND)?);
                        }
                        let tolerance = node.param("tolerance");
                        if tolerance != "300" && !tolerance.is_empty() {
                            args.push(format!("{{ tolerance: {} }}", param_value(tolerance)));
                        }
                        let call = format!("stripe.verify({})", args.join(", "));
                        Ok(if output.is_empty() { (call, MEMBER) } else { (format!("{call}.{output}"), MEMBER) })
                    }
                    other => Err(format!("a {other} node where TypeScript has no place for it")),
                };
            }
            PlacedBody::Primitive => {}
        }
        let atom = |s: String| Ok((s, ATOM));
        let member = |s: String| Ok((s, MEMBER));
        let function = matches!(self.kind, Kind::Function | Kind::Lambda);
        match d.name.as_str() {
            "const" => match literal(node.param("type"), node.param("value")).filter(|_| node.param("type") != "Json" || node.param("value") == "[]") {
                Some(l) => Ok(l),
                None => self.generic(node),
            },
            "clock" if self.kind == Kind::Every => self.generic(node),
            "clock" => {
                self.p.uses_now = true;
                atom("now".into())
            }
            "random_bytes" => {
                self.p.uses_random_bytes = true;
                atom("random_bytes".into())
            }
            "random" => {
                self.p.uses_random = true;
                atom("random".into())
            }
            "secret" => atom(self.p.secret(node.param("name"))?),
            "store_read" => {
                self.p.uses_state = true;
                member(format!("state.{}", node.param("key")))
            }
            "field" if is_identifier(node.param("name")) && node.param("name") != "length" && self.reads_back_alike(node, "record") => {
                let name = node.param("name").to_string();
                let base = self.receiver(node, "record")?;
                let base = self.after_chain(node, base);
                // A field of the request record named as one of the request's parts.
                let clash = matches!(self.g.incoming.get(&(node.id.clone(), "record".into())), Some(Src::Node { id, output }) if self.is_request(id) && output == "request" && self.g.node(id).data.outputs.iter().any(|p| p.name == name))
                    && REQUEST_PARTS.contains(&name.as_str());
                let dot = dot(node, self.reads_what_is_there(node, "record"));
                member(if clash { format!("{base}.request{dot}{name}") } else { format!("{base}{dot}{name}") })
            }
            "lookup" if self.reads_back_alike(node, "record") => {
                let base = self.required(node, "record", MEMBER)?;
                let base = self.after_chain(node, base);
                let key = self.required(node, "key", COND)?;
                member(format!("{base}{}[{key}]", chain(node, self.reads_what_is_there(node, "record"))))
            }
            // `xs[i]`, where `i` is known to be a number and `xs` isn't known to be a text or a
            // record, as the lowering reads it back to `get`; else by its name.
            "get" if self.known(node, "index", WType::Number) && !self.known(node, "list", WType::Text) && !self.known(node, "list", WType::Record) && self.reads_back_alike(node, "list") => {
                let base = self.required(node, "list", MEMBER)?;
                let base = self.after_chain(node, base);
                let i = self.required(node, "index", COND)?;
                member(format!("{base}{}[{i}]", chain(node, self.reads_what_is_there(node, "list"))))
            }
            "json_parse" if node.param("fn").is_empty() => member(format!("JSON.parse({})", self.required(node, "text", COND)?)),
            "json_parse" => {
                let t = self.required(node, "text", COND)?;
                let f = self.function_text(node)?;
                member(format!("JSON.parse({t}, {f})"))
            }
            "json_stringify" => self.json_stringify(node),
            "keys" => member(format!("Object.keys({})", self.required(node, "record", COND)?)),
            "values" => member(format!("Object.values({})", self.required(node, "record", COND)?)),
            "from_entries" => member(format!("Object.fromEntries({})", self.required(node, "entries", COND)?)),
            "has" => {
                // `r.hasOwnProperty(k)` where the text wrote it so: a method, read off `r` first.
                if let Some(m) = self.checked(node, "record", "hasOwnProperty")? {
                    let k = self.required(node, "key", COND)?;
                    return member(format!("{m}({k})"));
                }
                let r = self.required(node, "record", COND)?;
                let k = self.required(node, "key", COND)?;
                member(format!("Object.hasOwn({r}, {k})"))
            }
            "same_value" => {
                let a = self.required(node, "a", COND)?;
                let b = self.required(node, "b", COND)?;
                member(format!("Object.is({a}, {b})"))
            }
            "group_by" => {
                let xs = self.required(node, "list", COND)?;
                let f = self.function_text(node)?;
                member(format!("Object.groupBy({xs}, {f})"))
            }
            "date_part" | "date_text" | "date_set" => self.date_form(node),
            "date_utc" if self.every_wired(node) => {
                let ports: Vec<String> = d.inputs.iter().map(|p| p.name.clone()).collect();
                member(format!("Date.UTC({})", self.texts(node, &ports)?.join(", ")))
            }
            "date_parse" => member(format!("Date.parse({})", self.required(node, "text", COND)?)),
            // What a method is called on, alone: the method that answers it, as the text reads each
            // back (`x.valueOf()`, `x.slice()`, `x.concat()`, `[...x.values()]`, `x.map((x) => x)`);
            // else by its name.
            "called_on" if self.arg_wired(node, "value") && matches!(node.param("name"), "valueOf" | "slice" | "concat" | "values" | "map") => {
                let base = self.receiver(node, "value")?;
                let base = self.after_chain(node, base);
                let dot = dot(node, false);
                match node.param("name") {
                    "values" => atom(format!("[...{base}{dot}values()]")),
                    "map" => member(format!("{base}{dot}map((x) => x)")),
                    name => member(format!("{base}{dot}{name}()")),
                }
            }
            "uppercase" | "lowercase" => match self.on(node, "s", if d.name == "uppercase" { "toUpperCase" } else { "toLowerCase" })? {
                Some(m) => member(format!("{m}()")),
                None => self.generic(node),
            },
            "split" | "join" | "index_of" if self.p.changed_params(node).is_empty() => {
                let (subject, arg, method, then) = match d.name.as_str() {
                    "split" => ("text", "sep", "split", Some("limit")),
                    "join" => ("list", "sep", "join", None),
                    _ => ("haystack", "needle", "indexOf", Some("from")),
                };
                if self.arg_wired(node, subject)
                    && self.arg_wired(node, arg)
                    && let Some(m) = self.on(node, subject, method)?
                {
                    let a = self.required(node, arg, COND)?;
                    let more = match then.filter(|t| self.arg_wired(node, t)) {
                        Some(t) => format!(", {}", self.required(node, t, COND)?),
                        None => String::new(),
                    };
                    return member(format!("{m}({a}{more})"));
                }
                self.generic(node)
            }
            // `.length`, where what it is read on is known to be a text, a list or bytes, as the
            // lowering picks the leaf by it.
            "text_length" | "length" | "bytes_length" if self.length_known(node) => {
                let input = &d.inputs[0].name;
                match self.on(node, input, "length")? {
                    Some(m) => member(m),
                    None => self.generic(node),
                }
            }
            "text_at" | "code_at" | "from_codes" | "text_contains" | "trim" | "pad" | "repeat" | "replace" | "normalize" | "uri_encode" | "uri_decode" | "is_well_formed" => self.text_form(node),
            "base64" if node.param("bytes") == "latin1" && node.param("alphabet") == "standard" && self.arg_wired(node, "text") => {
                let f = if node.param("mode") == "decode" { "atob" } else { "btoa" };
                member(format!("{f}({})", self.required(node, "text", COND)?))
            }
            "map" | "fold" | "any" | "all" | "filter" | "find" | "find_index" | "find_last" | "find_last_index" | "sort_by" => self.map(node, None),
            "at" | "indices" | "entries" | "includes" | "last_index_of" | "reverse" | "sort" | "to_spliced" | "with_item" | "fill" | "copy_within" | "flat" | "is_list" | "unique" => self.list_form(node),
            "slice" if matches!(node.param("mode"), "end" | "substring") => self.list_form(node),
            "math" | "max" | "min" | "aggregate" | "atan2" | "power" | "remainder" | "negate" | "bitwise" | "number_test" | "to_number" | "number_format" => self.number_form(node),
            "concat" => self.concat(node),
            "as_text" => atom(format!("`${{{}}}`", self.required(node, "value", 0)?)),
            "record" => atom("{}".into()),
            "with_field" if let Some((call, links)) = self.wholes.get(&node.id).cloned() => {
                for l in links {
                    self.touch(l);
                }
                self.render(call, "")
            }
            "with_field" => self.record(node),
            "merge" | "insert" if self.every_wired(node) => self.record(node),
            "list" if d.inputs.len() >= 2 => {
                let mut items = Vec::new();
                for p in &d.inputs {
                    items.push(self.required(node, &p.name, COND)?);
                }
                atom(format!("[{}]", items.join(", ")))
            }
            "append" => {
                let item = self.required(node, "item", COND)?;
                if let Some(c) = self.inline_source(node, "list", "const").filter(|c| c.param("type") == "Json" && c.param("value") == "[]") {
                    self.touch(c);
                    return atom(format!("[{item}]"));
                }
                let list = self.required(node, "list", COND)?;
                atom(format!("[...{list}, {item}]"))
            }
            // `typeof x`: what `type_of` says, "undefined" where nothing arrives.
            "default"
                if node.param("type") == "Text"
                    && node.param("value") == "undefined"
                    && let Some(t) = self.inline_source(node, "value", "type_of").filter(|t| self.arg_wired(t, "value")) =>
            {
                self.touch(t);
                Ok((format!("typeof {}", self.required(t, "value", UNARY)?), UNARY))
            }
            // `a ?? 5`: its value read through `drop_null`. Without one it isn't `??` (a null would
            // pass), and is written as the leaf it is.
            "default" => match literal(node.param("type"), node.param("value")) {
                Some((l, _)) => match self.coalesce_left(node, "value")? {
                    Some(v) => Ok((format!("{v} ?? {l}"), COALESCE)),
                    None => self.generic(node),
                },
                None => self.generic(node),
            },
            "coalesce" => {
                if let Some(parts) = self.ternary(node) {
                    for p in parts {
                        self.touch(p);
                    }
                    let [then, taken, ..] = parts;
                    let c = self.condition(then, "cond", COALESCE)?;
                    let t = self.required(then, "value", COND)?;
                    let e = self.required(taken, "value", COND)?;
                    return Ok((format!("{c} ? {t} : {e}"), COND));
                }
                // `a ?? b`: its `a` read through `drop_null`. Without one it is the first that arrived,
                // a null included, which `??` isn't: written as the leaf it is, `coalesce(a, b)`.
                let Some(a) = self.coalesce_left(node, "a")? else { return self.generic(node) };
                let b = self.required(node, "b", BITOR)?;
                Ok((format!("{a} ?? {b}"), COALESCE))
            }
            "guard" if self.kind == Kind::Action && self.held_to_a_wait(node).is_some() => {
                for n in self.held_to_a_wait(node).expect("just found") {
                    self.touch(n);
                }
                self.arg(node, "value")?.ok_or_else(|| "guard: its value isn't wired".to_string())
            }
            "guard" => {
                let c = self.condition(node, "cond", COALESCE)?;
                // An `if`'s tie past a step that can fail, `when(chain, test)`: the chain went
                // (`without_block_ties`), and the text says it by order alone, so the tie is the
                // test's, `when(true, test)`, as before any such step.
                let v = match self.g.incoming.contains_key(&(node.id.clone(), "value".to_string())) {
                    true => self.required(node, "value", COND)?,
                    false => "true".to_string(),
                };
                Ok((format!("{c} ? {v} : undefined"), COND))
            }
            "add" | "multiply" | "and" | "or" if d.inputs.len() >= 2 => {
                let (op, prec) = match d.name.as_str() {
                    "add" => ("+", ADD),
                    "multiply" => ("*", MUL),
                    "and" => ("&&", AND),
                    _ => ("||", OR),
                };
                let mut parts = Vec::new();
                // Its sides: a calculation's reach is where its line is (stage 3 step 6), no side.
                for (i, p) in d.inputs.iter().filter(|p| p.name != TRIGGER).enumerate() {
                    let same = matches!(self.g.incoming.get(&(node.id.clone(), p.name.clone())), Some(Src::Node { id, .. }) if !self.bound.contains_key(id) && self.g.node(id).data.name == d.name && self.inline(self.g.node(id)));
                    let v = self.arg(node, &p.name)?.ok_or_else(|| format!("{}: its {} isn't wired", d.name, p.name))?;
                    let min = if i == 0 && !same { prec } else { prec + 1 };
                    parts.push(wrap(v, min));
                }
                Ok((parts.join(&format!(" {op} ")), prec))
            }
            "subtract" | "divide" => {
                let (op, prec) = if d.name == "subtract" { ("-", ADD) } else { ("/", MUL) };
                let a = self.required(node, "a", prec)?;
                let b = self.required(node, "b", prec + 1)?;
                Ok((format!("{a} {op} {b}"), prec))
            }
            "compare" if ["<", "<=", ">", ">="].contains(&node.param("op")) => {
                let a = self.required(node, "a", REL)?;
                let b = self.required(node, "b", REL + 1)?;
                Ok((format!("{a} {} {b}", node.param("op")), REL))
            }
            // `===` is strict_equals (stage 3, step 2); a plain `equals` prints as its call, and so
            // does a `strict_equals` `===` doesn't read back as ([`Self::written_as_eq`]).
            "strict_equals" if self.written_as_eq(node) => {
                let a = self.required(node, "a", EQ)?;
                let b = self.required(node, "b", EQ + 1)?;
                Ok((format!("{a} === {b}"), EQ))
            }
            "not" => {
                if let Some(eq) = self.inline_source(node, "v", "strict_equals")
                    && self.written_as_eq(eq)
                {
                    self.touch(eq);
                    let a = self.required(eq, "a", EQ)?;
                    let b = self.required(eq, "b", EQ + 1)?;
                    return Ok((format!("{a} !== {b}"), EQ));
                }
                let v = self.condition(node, "v", UNARY)?;
                Ok((format!("!{v}"), UNARY))
            }
            // The stores, by their names: `notes[k]`, `notes.list({ limit: 50 })`, `files.put(n, t)`.
            "collection_get" | "file_read" => {
                let store = self.store_of(node);
                self.reads.insert(store.clone());
                let key = self.required(node, if d.name == "file_read" { "name" } else { "key" }, COND)?;
                member(format!("{store}[{key}]"))
            }
            // A file's bytes: `inbox.bytes(name)`.
            "file_read_bytes" => {
                let store = self.store_of(node);
                self.reads.insert(store.clone());
                let name = self.required(node, "name", COND)?;
                member(format!("{store}.bytes({name})"))
            }
            "collection_list" | "file_list" => {
                let store = self.store_of(node);
                self.reads.insert(store.clone());
                let mut opts = Vec::new();
                for input in ["prefix", "after"] {
                    if let Some((t, _)) = self.arg(node, input)? {
                        opts.push(field(input, &t));
                    }
                }
                if node.param("limit") != "100" {
                    opts.push(format!("limit: {}", param_value(node.param("limit"))));
                }
                member(format!("{store}.list({})", if opts.is_empty() { String::new() } else { object(&opts) }))
            }
            "collection_put" | "file_write" | "file_create" => {
                let store = self.store_of(node);
                let (k, v) = match d.name.as_str() {
                    "collection_put" => ("key", "value"),
                    _ => ("name", "text"),
                };
                let key = self.required(node, k, COND)?;
                let value = self.required(node, v, COND)?;
                let method = if d.name == "file_create" { "create" } else { "put" };
                member(format!("{store}.{method}({key}, {value})"))
            }
            "collection_delete" | "file_delete" | "file_handle" => {
                let store = self.store_of(node);
                let key = self.required(node, if d.name == "collection_delete" { "key" } else { "name" }, COND)?;
                member(format!("{store}.{}({key})", if d.name == "file_handle" { "file" } else { "delete" }))
            }
            // A file as a route's answer: `site.serve(name)`, the handle its own.
            "file_serve" => {
                let store = self.store_of(node);
                match self.inline_source(node, "file", "file_handle").filter(|h| h.param("folder") == store) {
                    Some(h) => {
                        self.touch(h);
                        let name = self.required(h, "name", COND)?;
                        member(format!("{store}.serve({name})"))
                    }
                    None => self.generic(node),
                }
            }
            "file_copy" | "file_create_copy" => {
                let store = self.store_of(node);
                let name = self.required(node, "name", COND)?;
                let from = self.required(node, "from", COND)?;
                member(format!("{store}.{}({name}, {from})", if d.name == "file_copy" { "copy" } else { "create_copy" }))
            }
            "file_lines" => {
                let store = self.store_of(node);
                self.reads.insert(store.clone());
                let name = self.required(node, "name", COND)?;
                let mut opts = Vec::new();
                if let Some((t, _)) = self.arg(node, "from")? {
                    opts.push(field("from", &t));
                }
                if node.param("limit") != "100" {
                    opts.push(format!("limit: {}", param_value(node.param("limit"))));
                }
                let opts = if opts.is_empty() { String::new() } else { format!(", {}", object(&opts)) };
                member(format!("{store}.lines({name}{opts})"))
            }
            "file_slice" => {
                let store = self.store_of(node);
                self.reads.insert(store.clone());
                let name = self.required(node, "name", COND)?;
                let offset = self.required(node, "offset", COND)?;
                let length = self.required(node, "length", COND)?;
                member(format!("{store}.slice({name}, {})", object(&[field("offset", &offset), field("length", &length)])))
            }
            "store_write" => Err(format!("state.set({}, …) is a write only a statement makes: state.{} = value", node.param("key"), node.param("key"))),
            "db_query" | "db_one" | "db_exec" => match self.db_values(node)? {
                Some(values) => {
                    let mut args = vec![quote(node.param("sql"))];
                    args.extend(values);
                    if d.name == "db_exec" && !node.param("expect").is_empty() {
                        args.push(format!("{{ expect: {} }}", node.param("expect")));
                    } else if !node.param("expect").is_empty() {
                        return self.generic(node);
                    }
                    member(format!("{}.{}({})", node.param("database"), &d.name["db_".len()..], args.join(", ")))
                }
                None => self.generic(node),
            },
            "db_find" | "db_find_one" | "db_insert" | "db_update" | "db_delete" => match self.document_args(node)? {
                Some(args) => member(format!("{}.{}({})", node.param("database"), &d.name["db_".len()..], args.join(", "))),
                None => self.generic(node),
            },
            "log" => member(format!("console.{}({})", node.param("level"), self.required(node, "message", COND)?)),
            "channel_send" => member(format!("{}.send({})", node.param("channel"), self.required(node, "pack", COND)?)),
            "mail_send" => member(format!("{}.send({})", node.param("mail"), self.required(node, "message", COND)?)),
            "queue_send" => member(format!("{}.send({})", node.param("queue"), self.required(node, "message", COND)?)),
            "channel_subscribe" => match node.param("from") {
                "kept" => member(format!("{}.subscribe({{ from: \"kept\" }})", node.param("channel"))),
                _ => member(format!("{}.subscribe()", node.param("channel"))),
            },
            "http_request" | "http_upload" | "http_stream" => {
                let method = node.param("method").to_ascii_lowercase();
                if !["get", "post", "put", "patch", "delete", "head"].contains(&method.as_str()) {
                    return Err(format!("a request with the method {} has no TypeScript form: get, post, put, patch, delete or head", node.param("method")));
                }
                // A call over plain HTTP is to the host as its import writes it, `http://`.
                let address = if node.param("scheme") == "http" { format!("http://{}", node.param("host")) } else { node.param("host").to_string() };
                let host = self.p.host(&address);
                let path = self.required(node, "path", COND).map_err(|_| format!("a request to {} without a path has no TypeScript form: wire its path", node.param("host")))?;
                let mut opts = Vec::new();
                for input in ["headers", "body", "file"] {
                    if let Some((t, _)) = self.arg(node, input)? {
                        opts.push(field(input, &t));
                    }
                }
                let pipe = node.param("pipe").to_string();
                let piped = d.name == "http_stream" && !pipe.is_empty();
                if d.name == "http_stream" && !piped {
                    opts.push("stream: true".into());
                }
                let opts = if opts.is_empty() { String::new() } else { format!(", {}", object(&opts)) };
                let call = format!("{host}.{method}({path}{opts})");
                if piped {
                    return member(format!("{pipe}.pipe({call})"));
                }
                if function {
                    return member(call);
                }
                self.awaits = true;
                Ok((format!("await {call}"), UNARY))
            }
            "flow_call" | "flow_start" => {
                // A function may start an action: the start is tied to the call of the function
                // (lower.rs `entered`). Calling one, awaited, is a handler's (ts.rs refuses it in
                // a function), and a call not awaited reads as a start.
                if function && d.name == "flow_call" {
                    return Err("a function computes: calling another flow's action is a handler's".into());
                }
                let (flow, action) = (node.param("flow").to_string(), node.param("action").to_string());
                let input = match self.arg(node, "input")? {
                    Some(v) => wrap(v, COND),
                    None => String::new(),
                };
                let own = self.p.own.as_deref() == Some(flow.as_str());
                if d.name == "flow_call" {
                    if own {
                        return Err(format!("await {action}(…) would wait for this flow's own action, which a flow can't yet: start it, {action}(x)"));
                    }
                    let local = self.p.action(&flow, &action);
                    self.awaits = true;
                    return Ok((format!("await {local}({input})"), UNARY));
                }
                let local = if own {
                    if !self.p.actions.contains(&action) {
                        return Err(format!("this flow starts its own action \"{action}\", which it doesn't have"));
                    }
                    action
                } else {
                    self.p.action(&flow, &action)
                };
                member(format!("{local}({input})"))
            }
            "await" => {
                if function {
                    return Err("a function computes: waiting for an event is a handler's".into());
                }
                if self.kind == Kind::Route {
                    return Err("a route answers and is done, so it doesn't wait for an event: start an action that waits".into());
                }
                self.p.vocab.insert("event".into());
                let expires = node.param("expires");
                let options = match expires.parse::<u64>() {
                    Ok(604800) => String::new(),
                    Ok(s) if s > 0 => format!(", {{ expires: {} }}", quote(&duration(s))),
                    _ => return Err(format!("an event's expiry of {expires} seconds has no TypeScript form")),
                };
                self.awaits = true;
                Ok((format!("await event({}{options})", quote(node.param("name"))), UNARY))
            }
            "approval" => {
                if function {
                    return Err("a function computes: waiting for people to decide is a handler's".into());
                }
                if self.kind == Kind::Route {
                    return Err("a route answers and is done, so it doesn't wait for an approval: start an action that waits".into());
                }
                self.p.vocab.insert("approval".into());
                let expires = node.param("expires");
                let mut options = vec![];
                match expires.parse::<u64>() {
                    Ok(604800) => {}
                    Ok(s) if s > 0 => options.push(format!("expires: {}", quote(&duration(s)))),
                    _ => return Err(format!("an approval's expiry of {expires} seconds has no TypeScript form")),
                }
                let steps = node.param("steps");
                let Some(steps) = holon_core::approval::Steps::parse(steps) else {
                    return Err(format!("an approval's steps {steps:?} aren't steps: person, or person*2 for 2 people"));
                };
                options.extend(approval_options(&steps));
                // What those who decide it see of the run, when the flow names it.
                if let Some(v) = self.arg(node, "shows")? {
                    options.push(format!("shows: {}", wrap(v, COND)));
                }
                let options = if options.is_empty() { String::new() } else { format!(", {{ {} }}", options.join(", ")) };
                self.awaits = true;
                Ok((format!("await approval({}{options})", quote(node.param("name"))), UNARY))
            }
            _ => self.generic(node),
        }
    }

    /// Whether `node`'s `input` is wired.
    fn arg_wired(&self, node: &Node, input: &str) -> bool {
        self.g.incoming.contains_key(&(node.id.clone(), input.to_string()))
    }

    /// The left of `??`, in parentheses unless it is a `??` itself or binds tighter than `&&`,
    /// which TypeScript refuses beside it.
    /// The left side of `a ?? b` written by `node`'s `input`: what a `drop_null` written in place
    /// there reads, as lower.rs places one for `??` (a null counts as missing, as in JavaScript),
    /// or a step's output that is never null (`WType::never_null`), which lower.rs reads as it is.
    /// None otherwise: then `node` isn't `??` (a null would pass), and is written as its leaf.
    fn coalesce_left(&mut self, node: &Node, input: &str) -> Result<Option<String>, String> {
        let (text, prec) = match self.inline_source(node, input, "drop_null").filter(|n| self.arg_wired(n, "value")) {
            Some(n) => {
                self.touch(n);
                self.arg(n, "value")?.ok_or_else(|| "drop_null: its value isn't wired".to_string())?
            }
            None if self.known_by(node, input, WType::never_null) => self.arg(node, input)?.ok_or_else(|| format!("{}: its {input} isn't wired", node.data.name))?,
            None => return Ok(None),
        };
        Ok(Some(if prec == COALESCE || prec >= BITOR { text } else { format!("({text})") }))
    }

    /// Whether every input `node` names is wired.
    fn all_wired(&self, node: &Node, inputs: &[&str]) -> bool {
        inputs.iter().all(|i| self.arg_wired(node, i))
    }

    /// Whether what feeds `node`'s `input` reads back as a value the lowering knows is a number
    /// (lower.rs `leaf_form`): a node's `Number` output, by its name or written in place.
    fn known_number(&self, node: &Node, input: &str) -> bool {
        self.known(node, input, WType::Number)
    }

    /// Whether what feeds `node`'s `input` is a node's output of type `ty`, by its name or
    /// written in place.
    /// What feeds `node`'s `input`, as a condition reads it: an `is_truthy` written in place is
    /// the value it reads (`!x` for `!is_truthy(x)`), as ts.rs reads a condition that isn't a
    /// Boolean; one around a Boolean, which the reading wouldn't add, is written.
    fn condition(&mut self, node: &Node, input: &str, prec: u8) -> Result<String, String> {
        if let Some(t) = self.inline_source(node, input, "is_truthy").filter(|t| self.arg_wired(t, "value") && !self.boolean(t, "value")) {
            self.touch(t);
            return self.required(t, "value", prec);
        }
        self.required(node, input, prec)
    }

    /// Whether what feeds `node`'s `input` is a Boolean as the lowering knows one: a node's output
    /// of that type, or a choice among Booleans (`a ?? b`, `c ? a : b`, `a && b`, `a || b`), as
    /// lower.rs's `boolean` knows it.
    fn boolean(&self, node: &Node, input: &str) -> bool {
        if self.known(node, input, WType::Boolean) {
            return true;
        }
        let Some(Src::Node { id, .. }) = self.g.incoming.get(&(node.id.clone(), input.to_string())) else { return false };
        let src = self.g.node(id);
        let sides: Vec<&str>;
        let chosen: &[&str] = match src.data.name.as_str() {
            "coalesce" => &["a", "b"],
            "guard" | "drop_null" => &["value"],
            "select" => &["if_true", "if_false"],
            "and" | "or" => {
                sides = src.data.inputs.iter().map(|p| p.name.as_str()).filter(|p| *p != TRIGGER).collect();
                &sides
            }
            _ => return false,
        };
        chosen.iter().all(|p| self.boolean(src, p))
    }

    fn known(&self, node: &Node, input: &str, ty: WType) -> bool {
        self.known_by(node, input, |t| *t == ty)
    }

    /// Whether what feeds `node`'s `input` is a node's output whose type `is` takes, by its name
    /// or written in place.
    fn known_by(&self, node: &Node, input: &str, is: impl Fn(&WType) -> bool) -> bool {
        let Some(Src::Node { id, output }) = self.g.incoming.get(&(node.id.clone(), input.to_string())) else { return false };
        if self.captured.contains_key(&(id.clone(), output.clone())) || self.request.as_ref().is_some_and(|(r, _)| r == id) || self.is_tick(id) {
            return false;
        }
        let src = self.g.node(id);
        // What a method is called on gives what it was given, of its type (lower.rs `called`).
        if src.data.body == PlacedBody::Primitive && src.data.name == "called_on" {
            return self.known_by(src, "value", is);
        }
        let port = src.data.outputs.iter().find(|p| p.name == *output).or_else(|| if value_outputs(&src.data) == 1 { src.data.outputs.first() } else { None });
        self.pass_through(src).is_none() && port.is_some_and(|p| is(&p.ty))
    }

    /// Method `method` of what feeds `node`'s `input`, written up to its arguments (`x.method`), as
    /// the text reads it back (stage 3 step 8): off a `called_on` step of the method, its value with
    /// the step's own `.` or `?.` ([`Self::checked`]); off a value always there, with a plain `.`.
    /// Off anything else, none: the text reads `x.method(…)` with a `called_on` step before it, so
    /// the leaf is written by its name, as it reads back.
    fn on(&mut self, node: &Node, input: &str, method: &str) -> Result<Option<String>, String> {
        if let Some(m) = self.checked(node, input, method)? {
            return Ok(Some(m));
        }
        if self.reads_what_is_there(node, input) {
            return Ok(Some(format!("{}.{method}", self.receiver(node, input)?)));
        }
        // A list the text builds (`[a, b]`, `[...xs, y]`): JavaScript makes it before the method
        // is read, so the reader places no check (ts.rs `built_in_place`).
        if self.builds_a_list(node, input) {
            return Ok(Some(format!("{}.{method}", self.in_place_list(node, input)?)));
        }
        Ok(None)
    }

    /// Whether what feeds `node`'s `input` is a list the text builds with items or spreads
    /// (`append`, `extend`: `[a, b]`, `[...xs, y]`, ts.rs `list_of`).
    fn builds_a_list(&self, node: &Node, input: &str) -> bool {
        matches!(self.g.incoming.get(&(node.id.clone(), input.to_string())), Some(Src::Node { id, .. }) if {
            let from = self.g.node(id);
            from.data.body == PlacedBody::Primitive && matches!(from.data.name.as_str(), "append" | "extend")
        })
    }

    /// What feeds `node`'s `input` as a list written in place: as it is, where it is written so
    /// (`[a, b]`); else copied, `[...xs]`, which reads back as `xs` and places no check before a
    /// method read off it.
    fn in_place_list(&mut self, node: &Node, input: &str) -> Result<String, String> {
        let xs = self.required(node, input, COND)?;
        Ok(if xs.starts_with('[') && xs.ends_with(']') && is_one_group(&xs) { xs } else { format!("[...{xs}]") })
    }

    /// Method `method` of what feeds `node`'s `input` where a `called_on` step of it does, written in
    /// place: what it reads, its `.` or `?.`, and its name, `method` or one the text writes for
    /// the same (`x.sort` for `x.toSorted`, as the text wrote it).
    fn checked(&mut self, node: &Node, input: &str, method: &str) -> Result<Option<String>, String> {
        let Some(r) = self.inline_source(node, input, "called_on").filter(|r| self.arg_wired(r, "value") && names_the_method(method, r.param("name"))) else { return Ok(None) };
        self.touch(r);
        let base = self.receiver(r, "value")?;
        let base = self.after_chain(r, base);
        Ok(Some(format!("{base}{}{}", dot(r, false), r.param("name"))))
    }

    /// Whether `.length` of what feeds `node` (a `text_length`, `length` or `bytes_length`) is known
    /// to be the one the lowering picks: a text, a list or bytes.
    fn length_known(&self, node: &Node) -> bool {
        let Some(input) = node.data.inputs.first().map(|p| p.name.clone()) else { return false };
        match node.data.name.as_str() {
            "text_length" => self.known(node, &input, WType::Text),
            "length" => self.known_by(node, &input, |t| matches!(t, WType::List(_))),
            _ => self.known(node, &input, WType::Bytes),
        }
    }

    /// A number method's receiver: a number literal in parentheses, as `5.toFixed()` doesn't
    /// parse.
    fn receiver(&mut self, node: &Node, input: &str) -> Result<String, String> {
        let x = self.required(node, input, MEMBER)?;
        Ok(if x.starts_with(|c: char| c.is_ascii_digit() || c == '.') { format!("({x})") } else { x })
    }

    /// A number leaf in its JavaScript form (ts.rs reads each back to its leaf), or by its name
    /// where it has none: a family value with no form, an input left out.
    fn number_form(&mut self, node: &Node) -> Result<(String, u8), String> {
        let d = &node.data;
        let member = |s: String| Ok((s, MEMBER));
        match d.name.as_str() {
            "math" if self.arg_wired(node, "x") && family_values("math", "fn").is_some_and(|v| v.contains(&node.param("fn"))) => {
                let x = self.required(node, "x", COND)?;
                member(format!("Math.{}({x})", node.param("fn")))
            }
            "max" | "min" if d.inputs.iter().all(|p| self.arg_wired(node, &p.name)) => {
                let mut args = Vec::new();
                for p in &d.inputs {
                    args.push(self.required(node, &p.name, COND)?);
                }
                member(format!("Math.{}({})", d.name, args.join(", ")))
            }
            "aggregate" if self.arg_wired(node, "xs") => {
                let f = node.param("fn");
                match f {
                    "sum_precise" => member(format!("Math.sumPrecise({})", self.required(node, "xs", COND)?)),
                    "max" | "min" | "hypot" => {
                        // `Math.hypot(a, b)` built its list in place.
                        if f == "hypot"
                            && let Some(list) = self.inline_source(node, "xs", "list").filter(|l| l.data.inputs.len() >= 2 && l.data.inputs.iter().all(|p| self.arg_wired(l, &p.name)))
                        {
                            self.touch(list);
                            let mut items = Vec::new();
                            for p in &list.data.inputs {
                                items.push(self.required(list, &p.name, COND)?);
                            }
                            return member(format!("Math.hypot({})", items.join(", ")));
                        }
                        member(format!("Math.{f}(...{})", self.required(node, "xs", COND)?))
                    }
                    _ => self.generic(node),
                }
            }
            "atan2" if self.all_wired(node, &["y", "x"]) => {
                let y = self.required(node, "y", COND)?;
                let x = self.required(node, "x", COND)?;
                member(format!("Math.atan2({y}, {x})"))
            }
            "power" if self.all_wired(node, &["a", "b"]) => {
                // Right-associative, and its left can't be a unary expression (`(-2) ** x`).
                let a = self.required(node, "a", MEMBER)?;
                let b = self.required(node, "b", POW)?;
                Ok((format!("{a} ** {b}"), POW))
            }
            "remainder" if self.all_wired(node, &["a", "b"]) => {
                let a = self.required(node, "a", MUL)?;
                let b = self.required(node, "b", MUL + 1)?;
                Ok((format!("{a} % {b}"), MUL))
            }
            // `-x`; a side that begins with a sign is put in parentheses, `-(-x)`, never `--x`. Of
            // a number written in place it is called by name: `-5` reads back as the number.
            "negate" if self.arg_wired(node, "x") && self.inline_source(node, "x", "const").is_none_or(|c| matches!(c.param("type"), "Text" | "Boolean")) => {
                let x = self.required(node, "x", UNARY)?;
                let x = if x.starts_with(['-', '+']) { format!("({x})") } else { x };
                Ok((format!("-{x}"), UNARY))
            }
            "bitwise" if self.all_wired(node, &["a", "b"]) => {
                let (op, prec) = match node.param("op") {
                    "and" => ("&", BITAND),
                    "or" => ("|", BITOR),
                    "xor" => ("^", BITXOR),
                    "shl" => ("<<", SHIFT),
                    "shr" => (">>", SHIFT),
                    "ushr" => (">>>", SHIFT),
                    "imul" => {
                        let a = self.required(node, "a", COND)?;
                        let b = self.required(node, "b", COND)?;
                        return member(format!("Math.imul({a}, {b})"));
                    }
                    _ => return self.generic(node),
                };
                let a = self.required(node, "a", prec)?;
                let b = self.required(node, "b", prec + 1)?;
                Ok((format!("{a} {op} {b}"), prec))
            }
            "number_test" if self.arg_wired(node, "x") => {
                let call = match (node.param("test"), node.param("coerce")) {
                    ("finite", "none") => "Number.isFinite",
                    ("integer", "none") => "Number.isInteger",
                    ("safe_integer", "none") => "Number.isSafeInteger",
                    ("nan", "number") => "isNaN",
                    ("finite", "number") => "isFinite",
                    _ => return self.generic(node),
                };
                member(format!("{call}({})", self.required(node, "x", COND)?))
            }
            "to_number" if self.arg_wired(node, "x") => {
                let radix = self.arg_wired(node, "radix");
                let call = match (node.param("grammar"), radix) {
                    ("number", false) => "Number",
                    ("float", false) => "parseFloat",
                    ("int", _) => "parseInt",
                    _ => return self.generic(node),
                };
                let x = self.required(node, "x", COND)?;
                let r = if radix { format!(", {}", self.required(node, "radix", COND)?) } else { String::new() };
                member(format!("{call}({x}{r})"))
            }
            "number_format" if self.arg_wired(node, "x") => {
                let digits = self.arg_wired(node, "digits");
                let method = match node.param("style") {
                    "fixed" => "toFixed",
                    "precision" => "toPrecision",
                    "exponential" => "toExponential",
                    "string" if digits || self.known_number(node, "x") => "toString",
                    _ => return self.generic(node),
                };
                let Some(m) = self.on(node, "x", method)? else { return self.generic(node) };
                let d = if digits { self.required(node, "digits", COND)? } else { String::new() };
                member(format!("{m}({d})"))
            }
            _ => self.generic(node),
        }
    }

    /// A text leaf in its JavaScript form (ts.rs reads each back to its leaf): `s.charAt(i)`,
    /// `s.startsWith(t, p)`, `s.trim()`, `s.padStart(n, f)`, `s.replaceAll(a, b)`,
    /// `s.normalize("NFD")`, `encodeURIComponent(s)`, `String.fromCharCode(a, b)`, …; by name
    /// where its inputs aren't wired as JavaScript passes them, in order with none left out
    /// before one given.
    fn text_form(&mut self, node: &Node) -> Result<(String, u8), String> {
        let d = &node.data;
        let wired: Vec<bool> = d.inputs.iter().map(|p| self.arg_wired(node, &p.name)).collect();
        let given = wired.iter().take_while(|w| **w).count();
        let complete = d.inputs.iter().skip(given).all(|p| is_optional(&d.name, &p.name)) && !wired[given..].iter().any(|w| *w);
        if given == 0 || !complete {
            return self.generic(node);
        }
        let ports: Vec<String> = d.inputs.iter().take(given).map(|p| p.name.clone()).collect();
        let call = |f: &str, args: Vec<String>| Ok((format!("{f}({})", args.join(", ")), MEMBER));
        match (d.name.as_str(), node.param("mode"), node.param("set")) {
            ("from_codes", "unit", _) => return call("String.fromCharCode", self.texts(node, &ports)?),
            ("from_codes", "point", _) => return call("String.fromCodePoint", self.texts(node, &ports)?),
            ("uri_encode", _, "component") => return call("encodeURIComponent", self.texts(node, &ports)?),
            ("uri_encode", _, "uri") => return call("encodeURI", self.texts(node, &ports)?),
            ("uri_decode", _, "component") => return call("decodeURIComponent", self.texts(node, &ports)?),
            ("uri_decode", _, "uri") => return call("decodeURI", self.texts(node, &ports)?),
            _ => {}
        }
        let method = match (d.name.as_str(), node.param(family_param(&d.name))) {
            ("text_at", _) => "charAt",
            ("code_at", "unit") => "charCodeAt",
            ("code_at", "point") => "codePointAt",
            ("text_contains", "start") => "startsWith",
            ("text_contains", "end") => "endsWith",
            ("trim", "both") => "trim",
            ("trim", "start") => "trimStart",
            ("trim", "end") => "trimEnd",
            ("pad", "start") => "padStart",
            ("pad", "end") => "padEnd",
            ("repeat", _) => "repeat",
            ("replace", "first") => "replace",
            ("replace", "all") => "replaceAll",
            ("normalize", _) => "normalize",
            ("is_well_formed", _) => "isWellFormed",
            _ => return self.generic(node),
        };
        let Some(m) = self.on(node, &ports[0], method)? else { return self.generic(node) };
        let mut args = self.texts(node, &ports[1..])?;
        if d.name == "normalize" && node.param("form") != "NFC" {
            args.push(quote(node.param("form")));
        }
        Ok((format!("{m}({})", args.join(", ")), MEMBER))
    }

    /// The collection, folder or database a store's leaf names.
    fn store_of(&self, node: &Node) -> String {
        let d = &node.data;
        let param = if d.name.starts_with("collection_") {
            "collection"
        } else if d.name.starts_with("db_") {
            "database"
        } else {
            "folder"
        };
        node.param(param).to_string()
    }

    /// A leaf called by its catalog name, imported from "holon": its inputs in order up to the
    /// first one unwired, the others and the params it changes in a last object.
    fn generic(&mut self, node: &Node) -> Result<(String, u8), String> {
        let local = self.p.leaf(&node.data.name);
        let mut args = Vec::new();
        let mut named = Vec::new();
        let mut gap = false;
        for p in node.data.inputs.iter().filter(|p| p.name != TRIGGER) {
            match self.arg(node, &p.name)? {
                Some(v) if !gap => args.push(wrap(v, COND)),
                Some(v) => {
                    if VARIADIC.contains(&node.data.name.as_str()) {
                        return Err(format!("{}: its {} is wired after one that isn't, which TypeScript can't pass", node.data.name, p.name));
                    }
                    named.push(field(&p.name, &wrap(v, COND)));
                }
                None => gap = true,
            }
        }
        // A `map`'s or `fold`'s function is written in order; a family's `fn` (`math`) by name.
        for (k, v) in self.p.changed_params(node) {
            if k != "fn" || !PASSES_EXTRA.contains(&node.data.name.as_str()) {
                named.push(format!("{}: {}", key(&k), param_value(&v)));
            }
        }
        if named.is_empty() {
            // A last record would be read as the call's options: in parentheses, it is passed.
            if let Some(last) = args.last_mut()
                && last.starts_with('{')
                && last != "{}"
                && is_one_group(last)
            {
                *last = format!("({last})");
            }
        } else {
            args.push(object(&named));
        }
        Ok((format!("{local}({})", args.join(", ")), MEMBER))
    }

    /// A higher-order leaf as its method: `xs.map(f)`, `xs.reduce(f, init)` (`xs.reduceRight(f,
    /// init)` over the list reversed in place), `xs.filter(f)`, `xs.some(f)`, `xs.toSorted(f)`, …;
    /// `method` names another (`flatMap`). The function is written in place when the text didn't
    /// name it, the values it uses from around it by their names.
    fn map(&mut self, node: &Node, method: Option<&str>) -> Result<(String, u8), String> {
        let d = &node.data;
        if node.param("fn").is_empty() {
            return Err(format!("{} without a function has no TypeScript form", d.name));
        }
        let fold = d.name == "fold";
        let reversed = if fold { self.inline_source(node, "list", "reverse").filter(|r| self.arg_wired(r, "list")) } else { None };
        let headless = if fold && reversed.is_none() { self.headless(node) } else { None };
        let method = method.unwrap_or(match d.name.as_str() {
            "fold" if reversed.is_some() => "reduceRight",
            "fold" => "reduce",
            "any" => "some",
            "all" => "every",
            "find_index" => "findIndex",
            "find_last" => "findLast",
            "find_last_index" => "findLastIndex",
            "sort_by" => "toSorted",
            other => other,
        });
        // The list the method is called on: what `reverse` reverses for `reduceRight`; for
        // `reduce` without a start, the list `tail` and `head` read ([`Self::headless`]).
        let at = reversed.or(headless.map(|(t, _)| t)).unwrap_or(node);
        let list = match self.on(at, "list", method)? {
            Some(m) => m,
            // A list that may be missing, with no check before the method: copied in place, the
            // method read off the copy without one (ts.rs `built_in_place`), as the canvas has it.
            None => format!("{}.{method}", self.in_place_list(at, "list")?),
        };
        for n in reversed.into_iter().chain(headless.map(|(t, h)| [t, h]).into_iter().flatten()) {
            self.touch(n);
        }
        let init = if fold && headless.is_none() { Some(self.required(node, "init", COND)?) } else { None };
        let f = self.function_text(node)?;
        Ok(match init {
            Some(init) => (format!("{list}({f}, {init})"), MEMBER),
            None => (format!("{list}({f})"), MEMBER),
        })
    }

    /// `xs.reduce(f)` without a start, as ts.rs lowers it: the fold of `tail(xs)` from
    /// `head(xs)`, the two reading one list, each read here alone.
    fn headless(&self, node: &Node) -> Option<(&'g Node, &'g Node)> {
        let t = self.inline_source(node, "list", "tail")?;
        let h = self.inline_source(node, "init", "head")?;
        let from = |n: &Node| self.g.incoming.get(&(n.id.clone(), "list".to_string()));
        (from(t)?.clone() == from(h)?.clone()).then_some((t, h))
    }

    /// A list leaf in its JavaScript form: `xs.at(i)`, `[...xs.keys()]`, `xs.toSorted()`,
    /// `xs.slice(s, e)`, `[...xs].fill(v)`, `xs.flat(Infinity)`, `[...new Set(xs)]`, …; by name
    /// where its inputs aren't wired as JavaScript passes them, in order with none left out
    /// before one given.
    fn list_form(&mut self, node: &Node) -> Result<(String, u8), String> {
        let d = &node.data;
        let wired: Vec<bool> = d.inputs.iter().map(|p| self.arg_wired(node, &p.name)).collect();
        let given = wired.iter().take_while(|w| **w).count();
        let complete = d.inputs.iter().skip(given).all(|p| is_optional(&d.name, &p.name)) && !wired[given..].iter().any(|w| *w);
        if given == 0 || !complete || (d.name != "flat" && !self.p.changed_params(node).iter().all(|(k, _)| k == "mode")) {
            return self.generic(node);
        }
        let ports: Vec<String> = d.inputs.iter().take(given).map(|p| p.name.clone()).collect();
        let (atom, member) = (|s: String| Ok((s, ATOM)), |s: String| Ok((s, MEMBER)));
        match d.name.as_str() {
            // A record's pairs where it is known to be one, `Object.entries(r)`; else a list's.
            "entries" if self.known(node, &ports[0], WType::Record) => member(format!("Object.entries({})", self.required(node, &ports[0], COND)?)),
            "indices" | "entries" => {
                // `xs.map((_, i) => i)`: a map with the index answering it, which ts.rs's `mapped`
                // reads as the indices of the list `map` is called on.
                if d.name == "indices"
                    && let Some(m) = self.checked(node, &ports[0], "map")?
                {
                    return member(format!("{m}((_, i) => i)"));
                }
                match self.on(node, &ports[0], if d.name == "indices" { "keys" } else { "entries" })? {
                    Some(m) => atom(format!("[...{m}()]")),
                    None => self.generic(node),
                }
            }
            "unique" => atom(format!("[...new Set({})]", self.required(node, &ports[0], COND)?)),
            "is_list" => member(format!("Array.isArray({})", self.required(node, &ports[0], COND)?)),
            "flat" => {
                let depth = match node.param("depth") {
                    "1" => String::new(),
                    "all" => "Infinity".into(),
                    // A number as written, which reads back as written.
                    d if d.strip_prefix('-').unwrap_or(d).starts_with(|c: char| c.is_ascii_digit()) && d.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) && d.parse::<f64>().is_ok_and(f64::is_finite) => d.to_string(),
                    _ => return self.generic(node),
                };
                // `xs.flatMap(f)`: a map spread one level, written in place.
                if depth.is_empty()
                    && let Some(m) = self.inline_source(node, "list", "map").filter(|m| !m.param("fn").is_empty())
                {
                    self.touch(m);
                    return self.map(m, Some("flatMap"));
                }
                let m = match self.on(node, &ports[0], "flat")? {
                    Some(m) => m,
                    None => format!("{}.flat", self.in_place_list(node, &ports[0])?),
                };
                member(format!("{m}({depth})"))
            }
            // A change in place, of a copy: `[...xs]` is the list itself, read back.
            "fill" | "copy_within" => {
                let method = if d.name == "fill" { "fill" } else { "copyWithin" };
                // Of a list the text changes in place, `xs.fill(v)`, read off it first.
                if let Some(m) = self.checked(node, &ports[0], method)? {
                    let args = self.texts(node, &ports[1..])?;
                    return member(format!("{m}({})", args.join(", ")));
                }
                let xs = self.required(node, &ports[0], COND)?;
                let args = self.texts(node, &ports[1..])?;
                member(format!("[...{xs}].{method}({})", args.join(", ")))
            }
            "to_spliced" => {
                let xs = match self.on(node, &ports[0], "toSpliced")? {
                    Some(m) => m,
                    None => format!("{}.toSpliced", self.in_place_list(node, &ports[0])?),
                };
                let mut args = self.texts(node, &ports[1..given.min(3)])?;
                if given == 4 {
                    // The items as written, `a, b`, from the list they make, else spread.
                    let items = self.required(node, "items", COND)?;
                    match items.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                        Some(inner) if !inner.trim().is_empty() && is_one_group(&items) => args.push(inner.to_string()),
                        _ => args.push(format!("...{items}")),
                    }
                }
                member(format!("{xs}({})", args.join(", ")))
            }
            other => {
                let method = match other {
                    "at" => "at",
                    "includes" => "includes",
                    "last_index_of" => "lastIndexOf",
                    "reverse" => "toReversed",
                    "sort" => "toSorted",
                    "with_item" => "with",
                    _ if node.param("mode") == "substring" => "substring",
                    _ => "slice",
                };
                let m = match self.on(node, &ports[0], method)? {
                    Some(m) => m,
                    // A list's own method, of a list that may be missing and no check before it:
                    // read off the list copied in place, as `map`'s is ([`Self::in_place_list`]).
                    None if matches!(other, "at" | "includes" | "last_index_of" | "reverse" | "sort" | "with_item") => format!("{}.{method}", self.in_place_list(node, &ports[0])?),
                    None => return self.generic(node),
                };
                let args = self.texts(node, &ports[1..])?;
                member(format!("{m}({})", args.join(", ")))
            }
        }
    }

    /// Whether what feeds `node`'s `input` is written as a text in quotes or a template, as a
    /// literal, a `concat` or an `as_text` in place can be: a text's `concat` reads such an
    /// argument as itself, where it reads anything else as `String(x)` writes it.
    fn text_written(&self, node: &Node, input: &str) -> bool {
        self.inline_source(node, input, "const").is_some_and(|c| c.param("type") == "Text") || self.inline_source(node, input, "concat").is_some() || self.inline_source(node, input, "as_text").is_some()
    }

    /// What feeds each of `node`'s `inputs`, as arguments.
    fn texts(&mut self, node: &Node, inputs: &[String]) -> Result<Vec<String>, String> {
        inputs.iter().map(|i| self.required(node, i, COND)).collect()
    }

    /// A `concat` of texts and values, each written in place, as a template: `` `${a}-${b}` ``.
    /// One of values only, or with two texts side by side, is a call, as a template would read
    /// otherwise.
    fn concat(&mut self, node: &Node) -> Result<(String, u8), String> {
        let ins: Vec<String> = node.data.inputs.iter().map(|p| p.name.clone()).collect();
        // `s.toWellFormed()`: the text and "", which is the text for a text and nothing else.
        if let [s, e] = ins.as_slice()
            && self.arg_wired(node, s)
            && let Some(c) = self.inline_source(node, e, "const").filter(|c| c.param("type") == "Text" && c.param("value").is_empty())
            && let Some(m) = self.on(node, s, "toWellFormed")?
        {
            self.touch(c);
            return Ok((format!("{m}()"), MEMBER));
        }
        // `s.concat(a, …)` on a text known to be one, each argument as `String(x)` writes it or a
        // text in quotes: what the lowering reads back as these nodes.
        if ins.len() >= 2
            && self.known(node, &ins[0], WType::Text)
            && !self.text_written(node, &ins[0])
            && ins[1..].iter().all(|i| self.inline_source(node, i, "const").is_some_and(|c| c.param("type") == "Text") || self.inline_source(node, i, "as_text").is_some_and(|a| !self.text_written(a, "value")))
            && let Some(m) = self.on(node, &ins[0], "concat")?
        {
            let mut args = Vec::new();
            for i in &ins[1..] {
                if let Some(a) = self.inline_source(node, i, "as_text") {
                    self.touch(a);
                    args.push(self.required(a, "value", COND)?);
                } else {
                    args.push(self.required(node, i, COND)?);
                }
            }
            return Ok((format!("{m}({})", args.join(", ")), MEMBER));
        }
        let mut pieces = Vec::new();
        let mut touched = Vec::new();
        let mut values = 0;
        let mut last_text = false;
        for p in &node.data.inputs {
            if let Some(c) = self.inline_source(node, &p.name, "const")
                && c.param("type") == "Text"
                && !c.param("value").is_empty()
                && !last_text
            {
                touched.push(c);
                pieces.push(Err(template_text(c.param("value"))));
                last_text = true;
            } else if let Some(a) = self.inline_source(node, &p.name, "as_text") {
                touched.push(a);
                pieces.push(Ok(a));
                values += 1;
                last_text = false;
            } else {
                return self.generic(node);
            }
        }
        if values == 0 || pieces.len() < 2 {
            return self.generic(node);
        }
        for t in touched {
            self.touch(t);
        }
        let mut out = String::from("`");
        for piece in pieces {
            match piece {
                Err(text) => out.push_str(&text),
                Ok(a) => out.push_str(&format!("${{{}}}", self.required(a, "value", 0)?)),
            }
        }
        out.push('`');
        Ok((out, ATOM))
    }

    /// A higher-order leaf's function as its method takes it: written in place when the text
    /// didn't name it, the values it uses from around it by their names; else by its name.
    fn function_text(&mut self, node: &Node) -> Result<String, String> {
        let d = &node.data;
        let (own, base) = (function_takes(&d.name), leaf_inputs(&d.name));
        let hash = node.param("fn").to_string();
        if hash.is_empty() {
            return Err(format!("{} without a function has no TypeScript form", d.name));
        }
        let (_, unit) = resolve(self.p.store, &hash)?;
        // A function that does something takes its trigger last, which the leaf passes it from
        // its own: the block's tie, not a value the text names.
        let ports: Vec<String> = unit.inputs.iter().skip(own).filter(|p| p.name != TRIGGER).map(|p| p.name.clone()).collect();
        let mut captures = Vec::new();
        for (port, input) in ports.iter().zip(d.inputs.iter().skip(base).filter(|p| p.name != TRIGGER)) {
            let text = self.required(node, &input.name, ATOM)?;
            captures.push((port.clone(), text));
        }
        match self.p.lambda_text(&hash, &captures, own)? {
            Some(f) => Ok(f),
            None if captures.is_empty() => self.p.function_for(&hash, "f"),
            None => Err(format!("{}'s function uses values from around it and is more than one expression, which TypeScript can't write in place: give the values to it some other way", d.name)),
        }
    }

    /// `JSON.stringify(x)`, with the replacer and the indent where they are set: the function,
    /// the keys as a list, or `null`; the indent as a number of spaces, or a text.
    fn json_stringify(&mut self, node: &Node) -> Result<(String, u8), String> {
        let (keys, f, indent) = (node.param("keys"), node.param("fn"), node.param("indent"));
        if !keys.is_empty() && !f.is_empty() {
            return Err("json_stringify with both keys and a function has no TypeScript form: JavaScript's replacer is one or the other".into());
        }
        // The keys as ts.rs writes them, a list of texts, read back the same.
        let listed = match keys {
            "" => None,
            k => match serde_json::from_str::<Vec<String>>(k) {
                Ok(list) if serde_json::to_string(&list).is_ok_and(|s| s == k) => Some(format!("[{}]", list.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", "))),
                _ => return self.generic(node),
            },
        };
        let mut args = vec![self.required(node, "value", COND)?];
        let replacer = if f.is_empty() { listed } else { Some(self.function_text(node)?) };
        let space = match indent {
            "" => None,
            s if s.len() <= 10 && s.bytes().all(|b| b == b' ') => Some(s.len().to_string()),
            s => Some(quote(s)),
        };
        if replacer.is_some() || space.is_some() {
            args.push(replacer.unwrap_or_else(|| "null".into()));
        }
        args.extend(space);
        Ok((format!("JSON.stringify({})", args.join(", ")), MEMBER))
    }

    /// A date leaf as a method of `new Date(t)`: `new Date(t).getUTCHours()`,
    /// `new Date(t).toISOString()`, `new Date(t).setUTCHours(h, m)`, and `new Date(t).getTime()`
    /// for the time value; by name where JavaScript has no such method or call, a date read at an
    /// offset among them.
    fn date_form(&mut self, node: &Node) -> Result<(String, u8), String> {
        let d = &node.data;
        let given = d.inputs.len() - 1;
        let method = match (d.name.as_str(), node.param("part"), node.param("format")) {
            ("date_part", part, _) => DATE_GETTERS.iter().find(|(_, p)| *p == part).map(|(m, _)| *m),
            ("date_text", _, "iso") => Some("toISOString"),
            ("date_text", _, "utc") => Some("toUTCString"),
            ("date_set", part, _) => DATE_SETTERS.iter().find(|(_, p, takes)| *p == part && given <= *takes).map(|(m, ..)| *m),
            _ => None,
        };
        let utc = d.name == "date_set" || !self.arg_wired(node, "offset");
        let Some(method) = method.filter(|_| utc && self.arg_wired(node, "time") && (d.name != "date_set" || self.every_wired(node))) else { return self.generic(node) };
        let t = self.required(node, "time", COND)?;
        let ports: Vec<String> = if d.name == "date_set" { d.inputs.iter().skip(1).map(|p| p.name.clone()).collect() } else { Vec::new() };
        let args = self.texts(node, &ports)?;
        Ok((format!("new Date({t}).{method}({})", args.join(", ")), MEMBER))
    }


    /// A record built in place as the items of the literal ts.rs reads back as it: a chain of
    /// `with_field`s its fields, an `insert` its `[k]: v`, a `merge` its spreads, each on what it
    /// builds on when that is built in place too (`{ ...a, ...b, k: v }`), else spread.
    fn built(&mut self, node: &Node) -> Result<Vec<String>, String> {
        match node.data.name.as_str() {
            "record" => Ok(Vec::new()),
            "merge" => {
                let mut items = Vec::new();
                for (i, p) in node.data.inputs.iter().enumerate() {
                    // The first, built in place with something in it, is read back as its items.
                    match self.builder_source(node, &p.name, &["with_field", "insert"]) {
                        Some(b) if i == 0 => {
                            self.touch(b);
                            items.extend(self.built(b)?);
                        }
                        _ => items.push(format!("...{}", self.required(node, &p.name, COND)?)),
                    }
                }
                Ok(items)
            }
            "insert" => {
                let mut items = self.base_items(node)?;
                let k = self.required(node, "key", COND)?;
                let v = self.required(node, "value", COND)?;
                items.push(format!("[{k}]: {v}"));
                Ok(items)
            }
            _ => self.fields_of(node),
        }
    }

    /// What a `with_field` or an `insert` builds on, as items: none for `{}`, a `merge`'s or an
    /// `insert`'s own, else the record spread.
    fn base_items(&mut self, node: &Node) -> Result<Vec<String>, String> {
        if let Some(b) = self.builder_source(node, "record", &["record", "merge", "insert"]) {
            self.touch(b);
            return self.built(b);
        }
        Ok(vec![format!("...{}", self.required(node, "record", COND)?)])
    }

    /// The node feeding `input`, written in place, when it is one of `leaves` with every input
    /// wired.
    fn builder_source(&self, node: &Node, input: &str, leaves: &[&str]) -> Option<&'g Node> {
        leaves.iter().find_map(|l| self.inline_source(node, input, l)).filter(|b| self.every_wired(b))
    }

    fn every_wired(&self, node: &Node) -> bool {
        node.data.inputs.iter().all(|p| self.arg_wired(node, &p.name))
    }

    /// A record built in place as a record literal: `{ k: v, … }` from a `record()`, `{ ...base,
    /// k: v, … }` from anything else.
    fn record(&mut self, node: &Node) -> Result<(String, u8), String> {
        Ok((object(&self.built(node)?), ATOM))
    }

    /// A chain of `with_field`s as items: what it builds on, then its fields.
    fn fields_of(&mut self, node: &Node) -> Result<Vec<String>, String> {
        let mut chain: Vec<&Node> = vec![self.g.node(&node.id)];
        let mut keys: Vec<String> = vec![node.param("name").to_string()];
        let base = loop {
            let cur = *chain.last().expect("one at least");
            match self.inline_source(cur, "record", "with_field") {
                // A key given twice is two records: the inner one the base.
                Some(inner) if !keys.iter().any(|k| k == inner.param("name")) => {
                    keys.push(inner.param("name").to_string());
                    chain.push(inner);
                }
                _ => break cur,
            }
        };
        // Every link but `node`, which its own render places, on the line it is written on: the
        // first of them too, once the chain is turned (it was left off, its field's value read
        // as the line's by explain).
        for c in &chain[1..] {
            self.touch(c);
        }
        chain.reverse();
        let mut items = self.base_items(base)?;
        for c in &chain {
            let value = self.required(c, "value", COND)?;
            items.push(field(c.param("name"), &value));
        }
        Ok(items)
    }

    /// A database call's values, one for each `$n` of its SQL, when they are a list written in
    /// place (`[]`, one appended to it, or a `list`) and as many as the SQL takes: as the text
    /// writes them after the SQL. `None`: it is called as the leaf it is.
    fn db_values(&mut self, node: &Node) -> Result<Option<Vec<String>>, String> {
        let write = node.data.name == "db_exec";
        let Ok(tables) = holon_core::sql::tables(node.param("sql"), write) else { return Ok(None) };
        if tables.reads.is_empty() && tables.writes.is_empty() {
            return Ok(None);
        }
        self.listed_values(node, tables.params)
    }

    /// A document call's arguments as the text writes them: the collection, its records with
    /// their holes filled by the values listed in place (`$1` the first, and each once, in the
    /// order the records are written), then `{ sort, limit, expect }`. `None`: it is called as
    /// the leaf it is.
    fn document_args(&mut self, node: &Node) -> Result<Option<Vec<String>>, String> {
        use holon_core::documents::{parse, Tpl};
        let name = node.data.name.as_str();
        let collection = node.param("collection");
        if !holon_core::documents::is_collection_name(collection) {
            return Ok(None);
        }
        let parts: &[&str] = match name {
            "db_insert" => &["document"],
            "db_update" => &["filter", "update"],
            _ => &["filter"],
        };
        let mut templates = Vec::new();
        for part in parts {
            let Ok(t) = parse(node.param(part)) else { return Ok(None) };
            templates.push(t);
        }
        let sort = match node.param("sort") {
            "" => None,
            text => match parse(text) {
                Ok(t) => Some(t),
                Err(_) => return Ok(None),
            },
        };
        // The holes in the order written: as the lowering numbers them, else it is a leaf.
        fn holes(t: &Tpl, out: &mut Vec<usize>) {
            match t {
                Tpl::Hole(n) => out.push(*n),
                Tpl::List(items) => items.iter().for_each(|i| holes(i, out)),
                Tpl::Object(fields) => fields.iter().for_each(|(_, v)| holes(v, out)),
                _ => {}
            }
        }
        let mut order = Vec::new();
        templates.iter().chain(&sort).for_each(|t| holes(t, &mut order));
        if order.iter().enumerate().any(|(i, n)| *n != i + 1) || sort.as_ref().is_some_and(|t| !t.holes().is_empty()) {
            return Ok(None);
        }
        // Each template must be one the text writes: no null, numbers as TypeScript reads them.
        fn written(t: &Tpl, values: &[String]) -> Option<String> {
            Some(match t {
                Tpl::Null => return None,
                Tpl::Bool(b) => b.to_string(),
                Tpl::Number(n) => is_number(n).then(|| n.clone())?,
                Tpl::Text(t) => quote(t),
                Tpl::Hole(n) => values.get(n - 1)?.clone(),
                Tpl::List(items) => format!("[{}]", items.iter().map(|i| written(i, values)).collect::<Option<Vec<_>>>()?.join(", ")),
                Tpl::Object(fields) => object(&fields.iter().map(|(k, v)| Some(format!("{}: {}", key(k), written(v, values)?))).collect::<Option<Vec<_>>>()?),
            })
        }
        let placeholders: Vec<String> = (0..order.len()).map(|_| "x".to_string()).collect();
        if templates.iter().chain(&sort).any(|t| written(t, &placeholders).is_none()) {
            return Ok(None);
        }
        let Some(values) = self.listed_values(node, order.len())? else { return Ok(None) };
        // A value the lowering would read as a constant of the record, not a value in it.
        let constant = |v: &str| v.starts_with(['"', '[', '{', '-']) || v.starts_with(|c: char| c.is_ascii_digit()) || v == "true" || v == "false";
        if values.iter().any(|v| constant(v)) {
            return Ok(None);
        }
        let mut opts = Vec::new();
        if let Some(t) = &sort {
            opts.push(format!("sort: {}", written(t, &values).expect("checked")));
        }
        for named in ["limit", "expect"] {
            if !node.param(named).is_empty() {
                opts.push(format!("{named}: {}", node.param(named)));
            }
        }
        let mut args = vec![quote(collection)];
        for (i, t) in templates.iter().enumerate() {
            // A find's filter of everything is left out, unless options follow it.
            if i == 0 && matches!(name, "db_find" | "db_find_one") && matches!(t, Tpl::Object(f) if f.is_empty()) && opts.is_empty() {
                continue;
            }
            args.push(written(t, &values).expect("checked"));
        }
        if !opts.is_empty() {
            args.push(object(&opts));
        }
        Ok(Some(args))
    }

    /// The values a call lists in place for its `count` holes: `[]`, one appended to it, or a
    /// `list` of exactly `count`. `None` when they aren't written so.
    fn listed_values(&mut self, node: &Node, count: usize) -> Result<Option<Vec<String>>, String> {
        let empty = |c: &Node| c.param("type") == "Json" && c.param("value") == "[]";
        let none = self.inline_source(node, "params", "const").filter(|c| empty(c));
        let one = self.inline_source(node, "params", "append").filter(|a| self.inline_source(a, "list", "const").is_some_and(empty));
        let several = self.inline_source(node, "params", "list").filter(|l| l.data.inputs.len() >= 2);
        let given = match (none, one, several) {
            (Some(_), _, _) => 0,
            (_, Some(_), _) => 1,
            (_, _, Some(l)) => l.data.inputs.len(),
            _ => return Ok(None),
        };
        if given != count {
            return Ok(None);
        }
        let mut values = Vec::new();
        if let Some(c) = none {
            self.touch(c);
        } else if let Some(a) = one {
            let c = self.inline_source(a, "list", "const").expect("checked");
            self.touch(a);
            self.touch(c);
            values.push(self.required(a, "item", COND)?);
        } else if let Some(l) = several {
            self.touch(l);
            for p in &l.data.inputs {
                values.push(self.required(l, &p.name, COND)?);
            }
        }
        Ok(Some(values))
    }
}

impl<'s> Printer<'s> {
    /// A function the text wrote in place (one it never named: `fn_1`, `fn_2`…, or none) whose
    /// body is one expression: `(x) => …`, the values it uses from around it read by the names
    /// `captures` gives them. `None` for a named function, or one that needs statements.
    fn lambda_text(&mut self, hash: &str, captures: &[(String, String)], own: usize) -> Result<Option<String>, String> {
        let anonymous = match self.names.get(hash) {
            None => true,
            Some(n) => n.strip_prefix("fn_").is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit())),
        };
        if !anonymous || self.def_names.contains_key(hash) {
            return Ok(None);
        }
        let (_, unit) = resolve(self.store, hash)?;
        let unit = unit.clone();
        // What it does is tied to a trigger its leaf passes it, last; and handed out at outputs
        // after its answer, which the leaf hands out (lower.rs `handed_effects`): neither is
        // written.
        let triggered = unit.inputs.last().is_some_and(|p| p.name == TRIGGER);
        // Nor its failure, which its leaf gives on (`failed`, S2 3): the text says it by the
        // step in it that can fail.
        let handed = unit.outputs.iter().skip(1).all(|p| p.ty == holon_core::Type::Effect || p.name == holon_core::FAILED);
        if is_js_node(self.store, &unit) || unit.outputs.is_empty() || !handed || unit.inputs.len() != own + captures.len() + usize::from(triggered) {
            return Ok(None);
        }
        let Ok(mut opened) = self.open(hash, "fn", &unit) else { return Ok(None) };
        // Its failure leaves by `failed` with the chain past its steps that can fail (lower.rs
        // `holon`, 2b), which the group takes away as a function's (`function`): the text says
        // it by the order the expression reads them in.
        opened.outs.retain(|(_, _, port)| *port == unit.outputs[0].name || port == holon_core::FAILED);
        // A parameter the function doesn't use is held by a node nothing reads (lower.rs
        // `UNUSED`, or a `list` holding two), which the body leaves out.
        let own_param = |src: &Src| matches!(src, Src::In(p) if unit.inputs.iter().take(own).any(|q| q.name == *p));
        let held: HashSet<&str> = opened
            .children
            .iter()
            .filter(|c| {
                let inside = |src: &Src| match src {
                    Src::In(_) => true,
                    Src::Node { id, .. } => opened.children.iter().any(|k| k.id == *id),
                };
                let fed: Vec<&Src> = opened.wires.iter().filter(|(src, to, _)| *to == c.id && inside(src)).map(|(src, _, _)| src).collect();
                (c.data.name == UNUSED || c.data.name == "list" && fed.len() >= 2)
                    && c.data.body == PlacedBody::Primitive
                    && fed.len() == c.data.inputs.len()
                    && fed.iter().all(|src| own_param(src))
                    && !opened.wires.iter().any(|(src, _, _)| matches!(src, Src::Node { id, .. } if *id == c.id))
                    && !opened.outs.iter().any(|(id, _, _)| *id == c.id)
            })
            .map(|c| c.id.as_str())
            .collect();
        let children = opened.children.iter().filter(|c| !held.contains(c.id.as_str())).collect();
        let wires = opened.wires.iter().filter(|(_, to, _)| !held.contains(to.as_str())).cloned().collect();
        let mut group = Group::new(children, wires, opened.outs.clone(), &HashSet::new());
        group.outs.retain(|(_, _, port)| port != holon_core::FAILED);
        if unwritable(&group.nodes, &group.incoming, None).is_some() {
            return Ok(None);
        }
        let mut params = Vec::new();
        for p in unit.inputs.iter().take(own) {
            let ts = param_name(&p.name);
            if !is_identifier(&ts) || JS_RESERVED.contains(&ts.as_str()) || port_of(&ts) != p.name {
                return Ok(None);
            }
            params.push((p.name.clone(), ts));
        }
        let mut block = Block::new(self, &group, Kind::Lambda, None);
        for (port, ts) in &params {
            block.inputs.insert(port.clone(), ts.clone());
            block.claim(ts);
        }
        for (port, text) in captures {
            block.inputs.insert(port.clone(), text.clone());
        }
        let Ok(body) = block.body() else { return Ok(None) };
        let [only] = body.as_slice() else { return Ok(None) };
        let Some(expr) = only.text.strip_prefix("return ") else { return Ok(None) };
        if !only.kids.is_empty() || expr.starts_with("{ out:") {
            return Ok(None);
        }
        let expr = if expr.starts_with('{') { format!("({expr})") } else { expr.to_string() };
        let params: Vec<String> = params.into_iter().map(|(_, ts)| ts).collect();
        Ok(Some(format!("({}) => {expr}", params.join(", "))))
    }
}

/// An object literal of `items`: `{ a, b: 1 }`, or `{}`.
fn object(items: &[String]) -> String {
    if items.is_empty() { "{}".into() } else { format!("{{ {} }}", items.join(", ")) }
}

/// A route's request's parts, each an output of its node: a field of the request record of one of
/// these names is read through `req.request`.
const REQUEST_PARTS: &[&str] = &["request", "params", "query", "headers", "body", "json"];

/// How many outputs node `d` has as a value: all of them, but the `failed` output of a leaf that
/// can fail (core's `CAN_FAIL`), which carries its failure and is no value of it. The reader
/// wires nothing to it yet (S2 step 1), so a leaf that has one is written as it was before.
fn value_outputs(d: &crate::canvas::NodeData) -> usize {
    (0..d.outputs.len()).filter(|&k| !is_failure(d, k)).count()
}

/// Whether output `k` of node `d` is its failure: the `failed` output of a leaf that can fail.
fn is_failure(d: &crate::canvas::NodeData, k: usize) -> bool {
    let fails = match &d.body {
        // Or a list's method, its function's failure given on (S2 3).
        PlacedBody::Primitive => holon_core::can_fail(&d.name).is_some() || PASSES_EXTRA.contains(&d.name.as_str()),
        // A function of the flow's: its uncaught failure (lower.rs `holon`, 2b).
        PlacedBody::Composite { .. } => true,
        _ => false,
    };
    fails && d.outputs.get(k).is_some_and(|o| o.name == holon_core::FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::FlowBuilder;
    use crate::flow::flow_unit;
    use crate::lang::compile;
    use crate::{samples, to_hex};

    /// A text that reads back with the canvas's steps but other settings is refused naming the
    /// settings, not a rewire. If this fails, a setting that can't be written back is reported as
    /// steps the canvas doesn't have.
    #[test]
    fn a_text_that_differs_only_in_settings_is_refused_naming_them() {
        let l = compile("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 }, taint: [\"pin\"] })\n\nroute.get(\"/\", () => \"ok\")\n").unwrap();
        let mut back = l.doc.clone();
        let s = back.server.as_mut().unwrap();
        s.port = "8081".into();
        s.taint = vec![];
        let said = another_flow(&l.doc, &back, &BTreeMap::new());
        assert_eq!(said, "This change can't be written as code: the code would come out with other settings than the flow has (port, taint). Set them again in Settings, or in the code.");
        assert!(reads_as_another_flow(&said), "one of the family: {said}");
        assert!(!said.contains("rewire"), "{said}");

        // Each setting by the word the text writes it under, never the document's field.
        let l = compile("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080, keep: { runs: 50 }, limits: { max_requests: 9 }, allowed_origins: [\"https://a.example\"] } })\n\nroute.get(\"/\", () => \"ok\")\n").unwrap();
        fn limit(back: &mut FlowDocument, name: &str, n: u64) {
            back.server.as_mut().unwrap().requirements.as_mut().unwrap().extra.get_mut("limits").unwrap()[name] = n.into();
        }
        type Change = fn(&mut FlowDocument);
        let rows: [(&str, Change); 5] = [
            ("limits", |b| limit(b, "max_requests", 10)),
            ("keep", |b| limit(b, "keep_runs", 60)),
            ("allowed_origins", |b| b.server.as_mut().unwrap().browsers = Some("https://b.example".into())),
            ("tags", |b| b.server.as_mut().unwrap().tags = vec!["payments".into()]),
            ("deployment", |b| b.server.as_mut().unwrap().deployment.as_mut().unwrap().limits.get_mut("max_requests").unwrap().reason = Some("why".into())),
        ];
        for (word, change) in rows {
            let mut back = l.doc.clone();
            change(&mut back);
            let said = another_flow(&l.doc, &back, &BTreeMap::new());
            assert!(said.contains(&format!("than the flow has ({word})")) && reads_as_another_flow(&said), "{word}: {said}");
        }

        // Steps, wiring and settings alike: a step's own value is what differs, said so.
        let said = another_flow(&l.doc, &l.doc, &BTreeMap::new());
        assert_eq!(said, "This change can't be written as code: one step's value would come out different. Undo your last change to a step.");
        assert!(reads_as_another_flow(&said), "one of the family: {said}");
    }

    /// A canvas's port is written only as the number it is, 1 to 65535: one that would print as
    /// another port, or that the reader refuses, is refused here with the reader's own fix.
    #[test]
    fn a_canvas_port_is_written_only_as_the_number_it_is() {
        let l = compile("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.get(\"/\", () => \"ok\")\n").unwrap();
        for port in ["0", "+80", "08080", "65536", "-1", "80a", " 80"] {
            let mut doc = l.doc.clone();
            doc.server.as_mut().unwrap().port = port.into();
            let said = refused(&doc);
            assert!(said.contains("a port is a number from 1 to 65535"), "{port:?}: {said}");
        }
        for port in ["1", "8080", "65535"] {
            let mut doc = l.doc.clone();
            doc.server.as_mut().unwrap().port = port.into();
            let text = printed(Some("f"), &doc, &BTreeMap::new());
            assert!(text.contains(&format!("deployment: {{ port: {port} }}")), "{port}: {text}");
            assert_eq!(compile(&text).unwrap().doc.server.unwrap().port, port, "{port} reads back as written");
        }
    }

    /// A host's import is named for its name, never its scheme or port: `http://localhost:8080`
    /// is `localhost`, as `meter.local:8080` is `meter`; an address is `host`.
    #[test]
    fn a_hosts_import_is_named_without_its_port() {
        assert_eq!(host_names("http://localhost:8080"), ("localhost".into(), "localhost".into()));
        assert_eq!(host_names("localhost"), ("localhost".into(), "localhost".into()));
        assert_eq!(host_names("meter.local:8080"), ("meter".into(), "local".into()));
        assert_eq!(host_names("http://api.example.com:8443"), ("example".into(), "com".into()));
        assert_eq!(host_names("http://192.168.1.20:8080"), ("host".into(), "host".into()));
    }

    fn hash_of(doc: &FlowDocument) -> String {
        let mut store = MapResolver::new();
        restore(doc, &mut store, &Names::new());
        let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
        to_hex(&flow_unit(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).unwrap_or_else(|e| panic!("{e}")))
    }

    fn printed(name: Option<&str>, doc: &FlowDocument, bindings: &BTreeMap<String, String>) -> String {
        print(name, doc, &mut MapResolver::new(), &Names::new(), bindings).unwrap_or_else(|e| panic!("{}: {e}", name.unwrap_or_default()))
    }

    /// Why `doc` has no TypeScript form.
    fn refused(doc: &FlowDocument) -> String {
        print(Some("f"), doc, &mut MapResolver::new(), &Names::new(), &BTreeMap::new()).expect_err("printed")
    }

    /// The round trip: printed, compiled again, the same unit; printed again, the same text.
    fn round_trips(name: &str, doc: &FlowDocument, bindings: &BTreeMap<String, String>) -> String {
        let text = printed(Some(name), doc, bindings);
        let back = compile(&text).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
        assert_eq!(hash_of(&back.doc), hash_of(doc), "{name}: the printed text lowers to another unit:\n{text}");
        let again = printed(Some(name), &back.doc, &back.names);
        assert_eq!(again, text, "{name}: printing isn't idempotent");
        text
    }

    /// `src` compiled and printed back as it is written.
    fn prints_back(src: &str) -> String {
        let l = compile(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
        let text = round_trips(l.name.as_deref().unwrap_or_default(), &l.doc, &l.names);
        assert_eq!(text, src, "fmt keeps it as written");
        text
    }

    /// **Guards:** a handler longer than any fixed count of steps that can fail is written back as
    /// written: 100 lines, each with a read of a part and two calculations, 301 steps on its chain.
    /// **Why:** stage 3 step 6: once a calculation could fail, a route of 86 such lines (257 links
    /// past its steps) was written as another flow, its steps' reach followed only 256 guards
    /// deep (`reaches`), and the compile refused it.
    /// **If it fails:** the refusal, or the text written back.
    #[test]
    fn a_handler_past_any_count_of_steps_that_can_fail_prints_back() {
        let lines: String = (1..=100).map(|i| format!("  const a{i} = a{} * 2 + req.json.k\n", i - 1)).collect();
        prints_back(&format!(
            "import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"long\", {{ deployment: {{ port: 8999 }} }})\n\nroute.post(\"/\", (req) => {{\n  const a0 = req.json.a\n{lines}  state.last = a100\n  return a100\n}})\n"
        ));
    }

    /// **Guards:** a piece of an expression made before a choice, holding a step tied to a branch
    /// of its own (what follows a `?.`, an operand of `&&`, an arm of `?:`, what `??` falls back
    /// to), is written above the choice on a line of its own, and one the text wrote in a branch
    /// stays in it: read back, each step is tied to the branches it was in, no more.
    /// **Why:** stage 3's step of four refusals: hq's `add_step`, `const sid = x.id ?? `S${s.n +
    /// 1}`` read in the else of a `?:`, was written with its `??` in the else, its `s.n` read back
    /// tied to the else as well, and the text refused as another flow; so for `?.`, `&&` and `?:`.
    /// **If it fails:** the refusal, or the text written back.
    #[test]
    fn a_piece_made_before_a_choice_stays_above_it() {
        prints_back(
            r#"import { flow, route } from "holon"

flow("lifted", { deployment: { port: 8999 } })

function chained(x, s, t) {
  const c = x?.b.c
  return t === 1 ? c : s
}

function both(x, s, t) {
  const and = x && s.n
  return t === 1 ? and : 0
}

function chosen(x, s, t) {
  const coalesce = x ? s.n : 0
  return t === 1 ? coalesce : 1
}

function fallen(x, s) {
  const coalesce = x.id ?? `S${s.n + 1}`
  return x.t === "" ? { bad: 1 } : { id: coalesce }
}

function twice(x, s, t) {
  const coalesce = x ?? s.n
  const coalesce_2 = coalesce ?? t.k
  return t === 1 ? coalesce_2 : 0
}

function inside(x, s, t) {
  return t === 1 ? (x.id ?? s.n) : 0
}

route.post("/", (req) => ({
  a: chained(req.json.x, req.json.s, req.json.t),
  b: both(req.json.x, req.json.s, req.json.t),
  c: chosen(req.json.x, req.json.s, req.json.t),
  d: fallen(req.json.x, req.json.s),
  e: twice(req.json.x, req.json.s, req.json.t),
  f: inside(req.json.x, req.json.s, req.json.t),
}))
"#,
        );
    }

    /// Printing a flow looks up each of its wires a few times, however many handlers share the
    /// flow: each handler's block is given its own wires only, and looks them up through an index
    /// built once per list ([`Wired`]). Counted, not timed: the wires the blocks index, over a
    /// flow of `n` routes and one of `4n`. Given every wire of the flow (as each handler once
    /// was), the count grows with the routes times the wires, sixteenfold; given its own, fourfold.
    #[test]
    fn a_print_looks_at_each_wire_a_few_times() {
        let flow = |n: usize| {
            let mut s = String::from("import { flow, route, status } from \"holon\"\nimport notes from \"collection:notes\"\n\nflow(\"many\", { deployment: { port: 18940 } })\n");
            for i in 0..n {
                s.push_str(&format!("\nroute.put(\"/n{i}/:id\", (req) => {{\n  notes[req.params.id] = req.json\n  return req.json ?? status(400)\n}})\n"));
            }
            s
        };
        let looked_up = |n: usize| {
            let l = compile(&flow(n)).unwrap_or_else(|e| panic!("{e}"));
            WIRE_LOOKUPS.with(|c| c.set(0));
            printed(l.name.as_deref(), &l.doc, &l.names);
            (WIRE_LOOKUPS.with(|c| c.get()), l.doc.edges.len())
        };
        let ((few, few_wires), (many, many_wires)) = (looked_up(10), looked_up(40));
        assert_eq!(many_wires, 4 * few_wires, "each route has as many wires");
        assert!(few > 0, "the blocks index their wires");
        assert!(many <= 5 * few, "four times the routes, {few} wires looked up became {many}: more than four times as many, a handler looks through other handlers' wires");
    }

    /// A number index (`e[0]`, a list's item) prints back as written, and `get` by its name where
    /// the index isn't known to be a number.
    #[test]
    fn a_number_index_prints_as_written() {
        prints_back("import { action, flow } from \"holon\"
import state from \"state\"

flow(\"f\")

function g(entries) {
  return entries.map((e) => [e[0], e[1] * 2])
}

export const t = action((x) => {
  state.x = x.xs[0]
  state.y = g(x.b)
})
");
        prints_back("import { action, flow, get } from \"holon\"
import state from \"state\"

flow(\"f\")

export const t = action((x) => {
  state.x = get(x.xs, x.i)
})
");
    }

    /// A log line prints back as written, in the standard library's form: console.log and the
    /// rest, each level its own method, and its one text (several values written to it are the
    /// template that reads as one).
    #[test]
    fn a_log_line_prints_as_written() {
        prints_back("import { flow, route } from \"holon\"

flow(\"f\", { deployment: { port: 8300 } })

route.get(\"/hi/:name\", (req) => {
  console.log(`hello ${req.params.name}`)
  console.warn(\"careful\")
  console.debug(\"quiet\")
  return `Hello, ${req.params.name}`
})
");
    }

    /// A function returning a record lowers to an output per key, and read whole to the record
    /// of them: it prints as its call, in place too (a map's function using values from around
    /// it), and a call the text named keeps its `const`.
    #[test]
    fn a_function_read_whole_prints_as_its_call() {
        prints_back("import { action, flow } from \"holon\"
import state from \"state\"

flow(\"f\")

function both(x) {
  const a = x + 1
  const b = x * 2
  return { a, b }
}

export const t = action((x) => {
  state.x = x.ys.map((y) => [y, both(x.k + y)])
  state.y = both(x.k)
  const p = both(x.j)
  state.z = { a: p.a, b: p.b }
})
");
    }

    /// A date read in UTC prints as `new Date(t)`'s method; read at an offset, or as its date
    /// alone, it prints by name, its offset after the date.
    #[test]
    fn a_date_at_an_offset_prints_by_name() {
        prints_back("import { action, date_part, date_text, flow } from \"holon\"
import state from \"state\"

flow(\"f\")

export const t = action((x) => {
  state.a = new Date(x.t).getUTCHours()
  state.b = new Date(x.t).toISOString()
  state.c = date_part(x.t, \"+01:00\", { part: \"hours\" })
  state.d = date_text(x.t, x.offset)
  state.e = date_text(x.t, { format: \"date\" })
})
");
    }

    /// `src` compiled and printed back, round-tripping.
    fn reprinted(src: &str) -> String {
        let l = compile(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
        round_trips(l.name.as_deref().unwrap_or_default(), &l.doc, &l.names)
    }

    /// Each sample, compiled from its text and printed, compiles to the same unit and prints the
    /// same text again; the names it gives survive.
    #[test]
    fn every_sample_round_trips_from_its_text() {
        for (name, src) in crate::lang::lower::tests::sample_texts() {
            let first = compile(src).unwrap_or_else(|e| panic!("{name}: {e}"));
            let text = round_trips(name, &first.doc, &first.names);
            if name == "guarded-api" {
                assert!(text.contains("const ok = "), "{text}");
                assert!(text.contains("const receipt = "), "{text}");
            }
        }
    }

    /// Each sample as the builder makes it, with no names: the printer makes them up.
    #[test]
    fn every_sample_round_trips_from_its_builder() {
        for s in samples::samples() {
            let doc = samples::build(s).unwrap();
            round_trips(s.name, &doc, &BTreeMap::new());
        }
    }

    /// A function that places `stripe.verify` keeps the template's unit, and prints it back as
    /// `stripe.verify(…)`, at its own tolerance too, never as a function of its own.
    #[test]
    fn a_function_placing_a_template_prints_it_back() {
        for opts in ["", ", { tolerance: 60 }"] {
            let src = format!(
                "import {{ flow, route, status, stripe }} from \"holon\"\nimport key from \"secret:key\"\nimport {{ now }} from \"holon:clock\"\n\nflow(\"v\", {{ deployment: {{ port: 8000 }} }})\n\nfunction check(req) {{\n  const verified = stripe.verify(req, key, now{opts})\n  return verified.event\n}}\n\nroute.post(\"/v\", (req) => check(req) ?? status(400))\n"
            );
            let text = reprinted(&src);
            assert!(text.contains("stripe.verify(") && text.contains(opts), "{text}");
            assert_eq!(text.matches("function ").count(), 1, "{text}");
        }
    }

    #[test]
    fn the_canonical_form_of_two_samples() {
        let hello = samples::build(samples::sample("hello-api").unwrap()).unwrap();
        assert_eq!(
            printed(Some("hello-api"), &hello, &BTreeMap::new()),
            "import { flow, route } from \"holon\"\n\nflow(\"hello-api\", { deployment: { port: 8101 } })\n\nroute.get(\"/hello/:name\", (req) => `Hello, ${req.params.name}`)\n"
        );
        let heartbeat = samples::build(samples::sample("heartbeat").unwrap()).unwrap();
        assert_eq!(
            printed(Some("heartbeat"), &heartbeat, &BTreeMap::new()),
            "import { every, flow } from \"holon\"\nimport state from \"state\"\nimport times from \"collection:times\"\nimport { now } from \"holon:clock\"\n\nflow(\"heartbeat\")\n\nevery(\"10s\", () => {\n  state.last_beat = now\n  const default_2 = state.beats ?? 0\n  state.beats = default_2 + 1\n  times[`${default_2}`] = now\n  state.first_beat = state.first_beat ?? now\n})\n"
        );
        let likes = compile(samples::sample("likes").unwrap().text).unwrap();
        let text = printed(Some("likes"), &likes.doc, &likes.names);
        assert!(text.contains("import likes from \"collection:likes\"\n"), "{text}");
        assert!(text.contains("  likes[id] = n\n"), "{text}");
        assert!(text.contains("(req) => `${likes[req.params.id] ?? 0} likes`)"), "{text}");
        assert!(text.contains("route.get(\"/likes\", () => likes.list())"), "{text}");
    }

    /// The number leaves called by name: a family's `fn` is a name, where a `map`'s is its
    /// function; an optional radix or digits left out is left unwired. Printed, each is written
    /// in its JavaScript form.
    #[test]
    fn the_number_leaves_called_by_name_round_trip() {
        let src = "import { action, aggregate, flow, math, max, number_format, power, to_number } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  const x = to_number(input.text, { grammar: \"int\" })\n  const y = to_number(input.text, 16, { grammar: \"int\" })\n  return { text: number_format(math(power(max(x, y, 3), 2), { fn: \"sqrt\" }), 2, { style: \"fixed\" }), h: aggregate([x, y], { fn: \"hypot\" }) }\n})\n";
        let lowered = compile(src).unwrap_or_else(|e| panic!("{e}"));
        let math = lowered.doc.nodes.iter().find(|n| n.data.name == "math").expect("a math");
        assert_eq!(math.param("fn"), "sqrt");
        let reads: Vec<usize> = lowered.doc.nodes.iter().filter(|n| n.data.name == "to_number").map(|n| lowered.doc.edges.iter().filter(|w| w.target == n.id).count()).collect();
        assert_eq!(reads, [1, 2], "the radix wired only where it is given");
        let text = reprinted(src);
        // `toFixed` of what `Math.sqrt` gives, which may be nothing (of a negative number), is
        // written by name: as the method, the text reads a check before it (stage 3 step 8).
        assert!(text.contains("number_format(Math.sqrt(Math.max(x, y, 3) ** 2), 2, { style: \"fixed\" })"), "{text}");
        assert!(text.contains("parseInt(input.text, 16)"), "{text}");
        assert!(text.contains("Math.hypot(x, y)"), "{text}");
        assert!(!text.contains("from \"holon\"\nimport") && text.starts_with("import { action, flow, number_format } from \"holon\"\n"), "no other leaf is imported:\n{text}");
    }

    /// **Guards:** `-x` prints back as written, its parentheses where JavaScript needs them: around
    /// a sum, around a negation of a negation (`-(-a)`, never `--a`), and around a negation raised
    /// to a power.
    /// **Why:** stage 3, 2026-12-22: `-x` is its own step (`negate`), so its failure says "cannot
    /// negate"; it was `x * -1`, written back as that.
    /// **If it fails:** the text written back.
    #[test]
    fn a_negation_prints_back_as_written() {
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/\", (req) => {\n  const a = req.json.a\n  return { n: -a, twice: -(-a), squared: (-a) ** 2, sum: -(a + 1), product: -a * 3 }\n})\n";
        prints_back(src);
    }

    /// A file served prints back as the folder's `serve`, its handle its own.
    #[test]
    fn a_served_file_prints_back_as_serve() {
        let src = "import { flow, respond, route, status } from \"holon\"\nimport site from \"folder:site\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.get(\"/assets/*file\", (req) => site.serve(`assets/${req.params.file}`))\n\nroute.get(\"/gone\", () => status(410, site.serve(\"410.html\")))\n\nroute.get(\"/down\", () =>\n  respond(site.serve(\"a.zip\"), { headers: { \"content-disposition\": \"attachment\" } }),\n)\n\nroute.get(\"/*path\", (req) => site.serve(req.params.path) ?? site.serve(\"index.html\"))\n";
        prints_back(src);
    }

    /// Each record, JSON and date form prints back as written: `fmt` keeps the forms.
    #[test]
    fn the_record_and_date_leaves_print_as_javascript_writes_them() {
        let src = "import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  const r = input.r\n  const made = { ...r, k: 1 }\n  return {\n    values: Object.values(r),\n    entries: Object.entries(made),\n    pairs: Object.fromEntries(input.pairs),\n    groups: Object.groupBy(input.xs, (x) => x.kind),\n    merged: { ...r, ...input.s, k: 1 },\n    first: { a: 1, ...r, ...input.s },\n    keyed: { ...made, [input.k]: 2, b: 3 },\n    has: Object.hasOwn(r, input.k),\n    same: Object.is(r, input.s),\n    kind: typeof r,\n    parsed: JSON.parse(input.t, (k, v) => [k, v]),\n    text: JSON.stringify(r, [\"id\", \"name\"], 2),\n    tabbed: JSON.stringify(r, null, \"\\t\"),\n    replaced: JSON.stringify(r, (k, v) => [k, v]),\n    time: new Date(input.t).getTime(),\n    hours: new Date(input.t).getUTCHours(),\n    iso: new Date(input.t).toISOString(),\n    utc: new Date(input.t).toUTCString(),\n    midnight: new Date(input.t).setUTCHours(0, 0, 0, 0),\n    built: Date.UTC(2000, 1, 29),\n    read: Date.parse(input.t),\n  }\n})\n";
        prints_back(src);
    }

    /// Records built by name in shapes a literal reads otherwise print as literals that read back
    /// as the same nodes: a merge of a merge spreads it whole, an empty first record is spread.
    #[test]
    fn the_record_leaves_called_by_name_round_trip() {
        let src = "import { action, flow, insert, merge, type_of } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  const r = input.r\n  return { a: merge(merge(r, input.s), input.u), b: merge({}, r), c: insert(insert(r, input.k, 1), input.j, 2), d: type_of(r), e: { ...merge(r, input.s), k: 1 } }\n})\n";
        let text = reprinted(src);
        assert!(text.contains("a: { ...{ ...r, ...input.s }, ...input.u }"), "{text}");
        assert!(text.contains("b: { ...{}, ...r }"), "{text}");
        assert!(text.contains("c: { ...r, [input.k]: 1, [input.j]: 2 }"), "{text}");
        assert!(text.contains("d: type_of(r)"), "{text}");
        assert!(text.contains("e: { ...r, ...input.s, k: 1 }"), "{text}");
    }

    /// Each number leaf in its JavaScript form prints back as written: `fmt` keeps the forms.
    #[test]
    fn the_number_leaves_print_as_javascript_writes_them() {
        let src = "import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  const a = parseFloat(input.a)\n  const b = parseInt(input.b, 16)\n  const n = Number(input.n)\n  return {\n    root: Math.sqrt(a),\n    big: Math.max(a, b, n),\n    most: Math.max(...input.xs),\n    h: Math.hypot(a, b),\n    sum: Math.sumPrecise(input.xs),\n    angle: Math.atan2(a, b),\n    p: a ** (b ** 2),\n    q: (a ** b) ** 2,\n    m: a % b,\n    bits: ((((a & b) | (n ^ 3)) << 2) >> 1) >>> 0,\n    neg: a * -1,\n    mul: Math.imul(a, b),\n    finite: Number.isFinite(a),\n    whole: Number.isInteger(a),\n    safe: Number.isSafeInteger(a),\n    nan: isNaN(input.s),\n    fin: isFinite(input.s),\n    fixed: a.toFixed(2),\n    prec: b.toPrecision(3),\n    exp: n.toExponential(),\n    text: a.toString(),\n    hex: b.toString(16),\n    lit: (5).toFixed(1),\n    pi: 3.141592653589793,\n  }\n})\n";
        prints_back(src);
    }

    /// A number written as a method's receiver keeps its parentheses, as `(5).toFixed(1)` does:
    /// printed `5.at(0)`, it read as `5.` and then a name, which doesn't parse.
    #[test]
    fn a_number_receiver_keeps_its_parentheses() {
        let src = "import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  return { a: (5).at(0), s: (5).slice(1), i: (5).includes(5) }\n})\n";
        let text = reprinted(src);
        for form in ["(5).at(0)", "(5).slice(1)", "(5).includes(5)"] {
            assert!(text.contains(form), "{form}: {text}");
        }
    }

    /// Each text leaf in its JavaScript form prints back as written: `fmt` keeps the forms,
    /// `.length` where the value is known to be a text or a list, and `+` beside a text.
    #[test]
    fn the_text_leaves_print_as_javascript_writes_them() {
        let src = r#"import { action, flow } from "holon"

flow("f")

export const t = action((input) => {
  const s = input.s.trim()
  const n = parseFloat(input.n)
  return {
    len: s.length,
    pieces: s.split(",", 2).length,
    c: s.charAt(1),
    code: s.charCodeAt(0),
    point: s.codePointAt(2),
    made: String.fromCharCode(97, n),
    emoji: String.fromCodePoint(128512),
    starts: s.startsWith("a"),
    ends: s.endsWith("z", 3),
    has: s.includes("b", 1),
    at: s.indexOf("b", 2),
    last: s.lastIndexOf("b", 4),
    mid: s.slice(1, -1),
    sub: s.substring(1, 3),
    left: s.trimStart(),
    right: s.trimEnd(),
    padded: s.padStart(5, "0"),
    wide: s.padEnd(8),
    again: s.repeat(3),
    once: s.replace("a", "b"),
    all: s.replaceAll("a", "$&$&"),
    nfc: s.normalize(),
    nfd: s.normalize("NFD"),
    ok: s.isWellFormed(),
    whole: s.toWellFormed(),
    joined: s.concat("-", n),
    enc: encodeURIComponent(s),
    uri: encodeURI(s),
    dec: decodeURIComponent(s),
    full: decodeURI(s),
    b64: btoa(s),
    text: atob(s),
    label: "n=" + n + s,
    first: s < input.t,
  }
})
"#;
        prints_back(src);
    }

    /// The text leaves called by name print in their JavaScript forms where they have one and
    /// what they are called on is always there (a text written in place), and by name where the
    /// form would read back otherwise: of a value that may be missing, which a method reads
    /// through a check first (stage 3 step 8), `text_length` of a value not known to be a text,
    /// `slice`'s `length` mode.
    #[test]
    fn the_text_leaves_called_by_name_round_trip() {
        let src = "import { action, code_at, flow, pad, replace, slice, text_contains, text_length, trim, uri_encode } from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((input) => {\n  const s = \" ab \"\n  return { a: trim(input.s, { side: \"start\" }), b: pad(input.s, 4), c: text_contains(input.s, \"x\", { at: \"end\" }), d: replace(input.s, \"a\", \"b\", { count: \"all\" }), e: text_length(input.s), f: slice(input.s, 1, 2, { mode: \"length\" }), g: uri_encode(input.s, { set: \"uri\" }), h: code_at(input.s, 1, { mode: \"point\" }), ja: trim(s, { side: \"start\" }), jb: pad(s, 4), jc: text_contains(s, \"x\", { at: \"end\" }), jd: replace(s, \"a\", \"b\", { count: \"all\" }), jh: code_at(s, 1, { mode: \"point\" }) }\n})\n";
        let text = reprinted(src);
        for form in [
            "a: trim(input.s, { side: \"start\" })",
            "b: pad(input.s, 4)",
            "c: text_contains(input.s, \"x\", { at: \"end\" })",
            "d: replace(input.s, \"a\", \"b\", { count: \"all\" })",
            "e: text_length(input.s)",
            "f: slice(input.s, 1, 2)",
            "g: encodeURI(input.s)",
            "h: code_at(input.s, 1, { mode: \"point\" })",
            "ja: s.trimStart()",
            "jb: s.padStart(4)",
            "jc: s.endsWith(\"x\")",
            "jd: s.replaceAll(\"a\", \"b\")",
            "jh: s.codePointAt(1)",
        ] {
            assert!(text.contains(form), "{form}: {text}");
        }
    }

    /// Each list leaf in its JavaScript form prints back as written: the methods that take a
    /// function, written in place with the values they use from around it, the value forms of
    /// the methods that change a list in place, and a parameter a function doesn't use.
    #[test]
    fn the_list_leaves_print_as_javascript_writes_them() {
        let src = r#"import { action, flow, range } from "holon"

flow("f")

export const t = action((input) => {
  const xs = input.xs
  const min = input.min
  const who = input.who
  const scores = xs.map((x) => x.score)
  return {
    kept: xs.filter((x) => x.score >= min),
    sorted: xs.toSorted((a, b) => b.score - a.score),
    names: [...new Set(xs.map((x) => x.name))],
    top: xs.find((x) => x.score > 90),
    at: xs.findIndex((x) => x.name === who),
    any: xs.some((x) => x.score > 99),
    all: xs.every((x) => x.score > 0),
    fl: xs.findLast((x) => x.score > 1),
    fli: xs.findLastIndex((x) => x.score > 1),
    last: scores.at(-1),
    has: scores.includes(50),
    li: scores.lastIndexOf(50),
    i: scores.indexOf(50),
    rev: scores.toReversed(),
    ordered: scores.toSorted(),
    part: scores.slice(1, -1),
    rest: scores.slice(1),
    spl: scores.toSpliced(1, 1, 7, 8),
    cut: scores.toSpliced(1),
    put: scores.toSpliced(0, 0, ...input.more),
    w: scores.with(0, 1),
    filled: [...scores].fill(0, 1),
    cw: [...scores].copyWithin(0, 1),
    list: Array.isArray(xs),
    keys: [...scores.keys()],
    ent: [...scores.entries()],
    fm: scores.flatMap((x) => [x, x]),
    deep: input.nested.flat(Infinity),
    two: input.nested.flat(2),
    one: input.nested.flat(),
    right: scores.reduceRight((acc, x) => acc + x, 0),
    zeros: range(3).map((_) => 0),
    pairs: scores.toSorted((_, b) => b - 1),
    kept_order: scores.toSorted((_, __) => 0),
  }
})
"#;
        prints_back(src);
    }

    /// The forms the reader lowers to others print as what they lower to, and read back the
    /// same: an index as `indices`, `reduce` without a start over `head` and `tail`,
    /// `Array.from` and `Array.of` as the list, a change in place of a list of the handler's
    /// own as its value form.
    #[test]
    fn the_list_forms_lowered_print_as_what_they_lower_to() {
        let src = r#"import { action, flow } from "holon"

flow("f")

export const t = action((input) => {
  const xs = input.xs
  const own = [3, 1, 2]
  const sorted = own.sort((a, b) => a - b)
  return {
    ranked: xs.map((x, i) => x + i),
    places: xs.map((x, i) => i),
    same: xs.map((x) => x),
    total: xs.reduce((a, b) => a + b),
    counted: Array.from({ length: 3 }, (_, i) => i * 2),
    zeros: Array.from({ length: 2 }, () => 0),
    upto: Array.from({ length: 4 }, (_, i) => i),
    of: Array.of(1, 2),
    doubled: Array.from(xs, (x) => x * 2),
    once: Array.from(new Set(xs)),
    copy: Array.from(xs),
    values: [...xs.values()],
    joined: xs.join(),
    copied: [...xs].sort(),
    sorted,
    all: xs.slice(),
  }
})
"#;
        let text = reprinted(src);
        for form in [
            // A method reads what it is called on through a check (stage 3 step 8), written in
            // place where the method is; a list written in place, `[...xs]`, needs none.
            "ranked: [...xs.map((_, i) => i)].map((i) => get(xs, i) + i)",
            "places: xs.map((_, i) => i)",
            "same: xs.map((x) => x),",
            "total: xs.reduce((a, b) => a + b)",
            "counted: [...range(3)].map((i) => i * 2)",
            "zeros: [...range(2)].map((_) => 0)",
            "upto: range(4)",
            "of: [1, 2]",
            "doubled: [...xs].map((x) => x * 2)",
            "once: [...new Set(xs)]",
            "copy: xs,",
            "values: [...xs.values()],",
            "joined: xs.join(\",\")",
            "copied: [...xs].toSorted()",
            "const sorted = own.toSorted((a, b) => a - b)",
            "all: xs.slice(),",
        ] {
            assert!(text.contains(form), "{form}:\n{text}");
        }
    }

    /// How long the log keeps runs, and the other limits, in `flow(…)`: in the order the limits
    /// are listed, whole seconds as a duration.
    #[test]
    fn keep_and_limits_print_in_the_flow_s_settings() {
        let clock = |settings: &str| format!("import {{ every, flow }} from \"holon\"
import state from \"state\"

flow(\"f\"{settings})

every(\"1s\", () => {{
  state.n = 1
}})
");
        for keep in [", { deployment: { keep: { runs: 5, days: 1 } } }", ", { deployment: { keep: { runs: 500 } } }", ", { deployment: { keep: { days: 30 } } }", ""] {
            prints_back(&clock(keep));
        }
        // A canvas's limits, kept as numbers in the server's units, print each in the largest unit
        // it is whole in, and compile back to the same.
        let mut doc = compile(&clock(", { deployment: { keep: { days: 2 } } }")).unwrap().doc;
        let server = doc.server.as_mut().unwrap();
        let requirements = server.requirements.as_mut().unwrap();
        requirements.extra["limits"]["max_requests"] = 80.into();
        requirements.extra["limits"]["run_budget_ms"] = 60000.into();
        requirements.extra["limits"]["claim_wait_ms"] = 1500.into();
        requirements.extra["limits"]["max_await_seconds"] = 7200.into();
        // The canvas keeps the block its defaults make (Deployment::of_defaults), as the editor
        // keeps a block beside its limits.
        let limits = requirements.extra["limits"].as_object().unwrap().clone();
        server.deployment = crate::deployment::Deployment::of_defaults(None, &limits, None);
        let text = printed(Some("f"), &doc, &BTreeMap::new());
        assert!(text.contains("keep: { days: 2 }"), "{text}");
        for limit in ["max_requests: 80", "run_budget_minutes: 1", "claim_wait_ms: 1500", "max_await_minutes: 120"] {
            assert!(text.contains(limit), "{limit}: {text}");
        }
        let back = compile(&text).unwrap_or_else(|e| panic!("{e}
{text}"));
        assert_eq!(back.doc.server.and_then(|s| s.requirements).map(|r| r.extra["limits"].clone()), doc.server.and_then(|s| s.requirements).map(|r| r.extra["limits"].clone()));
    }

    /// The deployment block (deployment.rs): written in the text, compiled and printed back, it is
    /// the same: every limit under every name it takes (each unit), with a default, a floor and a
    /// reason, keep's and the port's, the origins with theirs; its defaults are what a first deploy
    /// starts from, and the block is the server unit's.
    #[test]
    fn the_deployment_block_round_trips_in_every_unit() {
        use crate::deployment::{self as dep, Deployment};
        let route = |block: &str| format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {block} }})\n\nroute.get(\"/\", () => {{\n  return \"ok\"\n}})\n");
        let back = |block: &str| -> Deployment {
            let l = compile(&route(block)).unwrap_or_else(|e| panic!("{e}\n{block}"));
            let text = round_trips("f", &l.doc, &l.names);
            let again = compile(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            assert_eq!(again.doc.server, l.doc.server, "{text}");
            // The text and the canvas it makes are one unit, the block in it: a plain default as
            // much as a floor, so the server can say where a deployment differs from it.
            let unit = |s: &crate::builder::Settings| crate::routes::server_unit(vec![], s.unit());
            let (canvas, written) = (l.doc.server.clone().unwrap(), again.doc.server.clone().unwrap());
            assert_eq!(unit(&written), unit(&canvas), "{text}");
            assert!(unit(&canvas).params.iter().any(|p| matches!(p, holon_core::Param::Frozen { name, .. } if name == "deployment")), "the block in the unit: {text}");
            l.doc.server.unwrap().block().unwrap()
        };
        for (written, limit, unit) in dep::written_names() {
            // A value that is a whole number of the server's unit in every unit of its kind.
            let (d, m) = (6, 4);
            let block = format!("{{ port: 8080, limits: {{ {written}: {{ default: {d}, min: {m}, reason: \"why {written}\" }} }} }}");
            let got = back(&block);
            let s = &got.limits[limit];
            assert_eq!((s.default, s.min, s.unit.as_deref(), s.reason.as_deref()), (dep::to_server(limit, unit, d), dep::to_server(limit, unit, m), unit, Some(format!("why {written}").as_str())), "{written}");
            assert_eq!(got.starting_limits()[limit], dep::to_server(limit, unit, d).unwrap());
            let bare = back(&format!("{{ port: 8080, limits: {{ {written}: 6 }} }}"));
            assert_eq!(bare.limits[limit], dep::Setting { default: dep::to_server(limit, unit, 6), unit: unit.map(str::to_string), ..Default::default() });
        }
        let all = back(r#"{ port: { default: 8080, reason: "the proxy sends here" }, keep: { runs: 500, days: { min: 90, reason: "disputes take three months" } }, limits: { request_timeout_seconds: { default: 45, min: 30, reason: "the bank answers in up to 25 s" }, max_request_mib: 5 }, allowed_origins: { default: ["https://app.example"], reason: "the shop's pages" } }"#);
        assert_eq!(all.port(), Some(8080));
        assert_eq!(all.floors().iter().map(|f| (f.limit.as_str(), f.min)).collect::<Vec<_>>(), [("keep_run_days", 90), ("request_timeout_ms", 30_000)]);
        let l = compile(&route(r#"{ port: 8080, keep: { days: { min: 90 } }, limits: { run_budget_seconds: 60 }, allowed_origins: "*" }"#)).unwrap();
        let settings = l.doc.server.clone().unwrap();
        assert_eq!(settings.port, "8080");
        assert_eq!(settings.browsers.as_deref(), Some("*"));
        let limits = &settings.requirements.as_ref().unwrap().extra["limits"];
        assert_eq!((limits["keep_run_days"].as_u64(), limits["run_budget_ms"].as_u64()), (Some(90), Some(60_000)), "a floor without a default starts there");
        let unit = crate::routes::server_unit(vec![], settings.unit());
        assert!(unit.params.iter().any(|p| matches!(p, holon_core::Param::Frozen { name, value } if name == "deployment" && Deployment::from_param(value).as_ref() == settings.deployment.as_ref())));
        let text = round_trips("f", &l.doc, &l.names);
        assert!(text.contains("run_budget_seconds: 60"), "the unit as written: {text}");
        assert!(!text.contains("port: 8080,\n  keep"), "said inside the block, not beside it: {text}");
        // As fmt writes it: each part on its line, limits by the server's names.
        prints_back(
            r#"import { flow, route } from "holon"

flow("f", {
  deployment: {
    port: { default: 8080, reason: "the proxy sends here" },
    keep: { runs: 500, days: { min: 90, reason: "disputes take three months" } },
    limits: {
      max_request_mib: 5,
      request_timeout_seconds: { default: 45, min: 30, reason: "the bank answers in up to 25 s" },
    },
    allowed_origins: { default: ["https://app.example"], reason: "the shop's pages" },
  },
})

route.get("/", () => "ok")
"#,
        );
    }

    /// The keys a flow line took before the deployment block (port, keep, limits, browsers) are
    /// refused in one sentence for them all, the cause and then the settings to write, built from
    /// the person's own values: moved into the block (one the line already has, never a second),
    /// a limit in the unit `holon fmt` writes, the line's other settings kept. Each line it gives,
    /// pasted back as the flow's settings, is taken, and reads as the same settings the old line
    /// said. If this fails, the refusal suggests a line the reader refuses, or one that says other
    /// settings than the person wrote.
    #[test]
    fn a_flow_lines_old_keys_are_refused_with_the_line_to_write_which_is_taken() {
        let text = |settings: &str, routes: bool| {
            let body = if routes { "route.get(\"/\", () => \"ok\")" } else { "export const go = action(() => 1)" };
            format!("import {{ action, flow, route }} from \"holon\"\n\nflow(\"f\", {settings})\n\n{body}\n")
        };
        // What a line's settings say, as the server keeps them: port, keep's runs and days, each
        // limit, the web pages, and the taint.
        type Said = (Option<u64>, Option<u64>, Option<u64>, Vec<(String, u64)>, Vec<String>, Vec<String>);
        let said = |doc: &FlowDocument| -> Said {
            let s = doc.server.as_ref().unwrap();
            let d = s.deployment.clone().unwrap_or_default();
            let keep = d.keep.clone().unwrap_or_default();
            (
                d.port.as_ref().and_then(|p| p.default),
                keep.runs.as_ref().and_then(|k| k.default),
                keep.days.as_ref().and_then(|k| k.default),
                d.limits.iter().map(|(l, v)| (l.clone(), v.default.unwrap())).collect(),
                d.allowed_origins.as_ref().map(|o| o.default.clone()).unwrap_or_default(),
                s.taint.clone(),
            )
        };
        let rows: [(&str, bool, &str, Said); 10] = [
            // As the owner was shown them.
            ("{ port: 18963, limits: { max_requests: 7 } }", true, "port and limits now go inside deployment: write { deployment: { port: 18963, limits: { max_requests: 7 } } }",
                (Some(18963), None, None, vec![("max_requests".into(), 7)], vec![], vec![])),
            ("{ port: 18963 }", true, "port now goes inside deployment: write { deployment: { port: 18963 } }", (Some(18963), None, None, vec![], vec![], vec![])),
            ("{ limits: { run_budget_ms: 5000 } }", false, "limits now go inside deployment: write { deployment: { limits: { run_budget_seconds: 5 } } }",
                (None, None, None, vec![("run_budget_ms".into(), 5000)], vec![], vec![])),
            ("{ browsers: [\"https://shop.example\"] }", false, "browsers is now allowed_origins, inside deployment: write { deployment: { allowed_origins: [\"https://shop.example\"] } }",
                (None, None, None, vec![], vec!["https://shop.example".into()], vec![])),
            // Not shown: keep, and a line that has a block already, which takes them, never a second.
            ("{ keep: { runs: 5 } }", false, "keep now goes inside deployment: write { deployment: { keep: { runs: 5 } } }", (None, Some(5), None, vec![], vec![], vec![])),
            ("{ deployment: { keep: { runs: 500 } }, port: 1 }", true, "port goes inside the deployment block this line already has: write { deployment: { port: 1, keep: { runs: 500 } } }",
                (Some(1), Some(500), None, vec![], vec![], vec![])),
            // keep's runs and days, a limit and another, are each moved on their own: one beside
            // the block joins the other inside it.
            ("{ deployment: { keep: { runs: 5 } }, keep: { days: 1 } }", false, "keep goes inside the deployment block this line already has: write { deployment: { keep: { runs: 5, days: 1 } } }",
                (None, Some(5), Some(1), vec![], vec![], vec![])),
            ("{ deployment: { limits: { max_requests: 2 } }, limits: { run_budget_ms: 5000 } }", false,
                "limits go inside the deployment block this line already has: write { deployment: { limits: { max_requests: 2, run_budget_seconds: 5 } } }",
                (None, None, None, vec![("max_requests".into(), 2), ("run_budget_ms".into(), 5000)], vec![], vec![])),
            // Every old key of the line in one sentence, its other settings kept.
            (
                "{ taint: [\"pin\"], port: 8080, keep: { days: 30 }, limits: { request_timeout_ms: 45000, max_requests: 9 }, browsers: \"https://a.example, https://b.example\" }",
                true,
                "port, keep and limits now go inside deployment, and browsers is now allowed_origins there: write { deployment: { port: 8080, keep: { days: 30 }, limits: { max_requests: 9, request_timeout_seconds: 45 }, allowed_origins: [\"https://a.example\", \"https://b.example\"] }, taint: [\"pin\"] }",
                (Some(8080), None, Some(30), vec![("max_requests".into(), 9), ("request_timeout_ms".into(), 45000)], vec!["https://a.example".into(), "https://b.example".into()], vec!["pin".into()]),
            ),
            ("{ deployment: { port: 8080 }, limits: { max_requests: 3 }, browsers: \"*\" }", true,
                "limits go inside the deployment block this line already has, and browsers is now allowed_origins there: write { deployment: { port: 8080, limits: { max_requests: 3 }, allowed_origins: [\"*\"] } }",
                (Some(8080), None, None, vec![("max_requests".into(), 3)], vec!["*".into()], vec![])),
        ];
        for (old, routes, refused, settings) in rows {
            let e = compile(&text(old, routes)).map(|_| ()).expect_err(old).to_string();
            assert!(e.contains(refused), "{old}:\n  {e}\n  wants {refused}");
            let line = refused.split_once("write ").unwrap().1;
            let taken = compile(&text(line, routes)).unwrap_or_else(|e| panic!("{old}: the line it gives is refused: {line}: {e}"));
            assert_eq!(said(&taken.doc), settings, "{old}: the line it gives says other settings: {line}");
        }
        // A key both in the block and beside it can't be moved: one is kept, the person's choice,
        // said as any key written twice is; a limit by the names the person wrote, at the one beside.
        for (old, routes, refused) in [
            ("{ deployment: { port: 2 }, port: 1 }", true, "key \"port\" is written twice, inside deployment and beside it: keep the one you mean"),
            ("{ deployment: { keep: { runs: 5 } }, keep: { days: 2, runs: 9 } }", false, "3:65: keep's runs inside deployment and beside it are one setting: keep the one you mean"),
            ("{ deployment: { allowed_origins: [\"*\"] }, browsers: \"*\" }", false, "browsers is allowed_origins now, and the deployment block has allowed_origins already: keep the one you mean"),
            ("{ deployment: { limits: { run_budget_minutes: 1 } }, limits: { max_requests: 2, run_budget_ms: 5000 } }", false, "3:91: run_budget_minutes inside deployment and run_budget_ms beside it are one limit: keep the one you mean"),
        ] {
            let e = compile(&text(old, routes)).map(|_| ()).expect_err(old).to_string();
            assert!(e.contains(refused), "{old}:\n  {e}\n  wants {refused}");
        }
        // The line's other settings are checked first: the line it gives is never one the reader
        // refuses for a setting it kept as written.
        for (old, refused) in [
            ("{ port: 1, tag: [\"x\"] }", "a flow's settings are deployment, taint, never_keep and tags, not \"tag\""),
            ("{ port: 1, tags: [\"Not A Tag\"] }", "isn't a tag"),
            ("{ port: 1, taint: \"pin\" }", "taint lists keys in quotes"),
            ("{ port: 1, taint: [\"pin\"], never_keep: [\"pin\"] }", "is never kept, so it needn't be tainted too"),
        ] {
            let e = compile(&text(old, true)).map(|_| ()).expect_err(old).to_string();
            assert!(e.contains(refused) && !e.contains("write {"), "{old}:\n  {e}\n  wants {refused}");
        }
    }

    /// What the deployment block refuses, each said where it is written.
    #[test]
    fn the_deployment_block_says_what_it_refuses() {
        let route = |settings: &str| format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ {settings} }})\n\nroute.get(\"/\", () => \"ok\")\n");
        for (settings, said) in [
            (r#"port: 8080, deployment: { keep: { runs: 5 } }"#, "port goes inside the deployment block this line already has"),
            (r#"deployment: { port: 8080 }, browsers: "*""#, "browsers is now allowed_origins, inside the deployment block this line already has"),
            (r#"deployment: { port: 8080, browsers: "*" }"#, "allowed_origins"),
            (r#"deployment: { port: { default: 8080, min: 80 } }"#, "port takes no floor"),
            (r#"deployment: { port: 70000 }"#, "a port is from 1 to 65535"),
            (r#"deployment: { port: 8080, allowed_origins: { default: "*", min: 1 } }"#, "allowed_origins takes no floor"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: "1m" } }"#, "not text"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: 1.5 } }"#, "a whole number"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: { default: 30, min: 60 } } }"#, "default, 30, is below its min, 60"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: { max: 60 } } }"#, "floors only"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: { reason: "why" } } }"#, "gives a default or a min"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: { default: 30, reason: "" } } }"#, "one line of 1 to 200"),
            (r#"deployment: { port: 8080, limits: { run_budget_seconds: 60, run_budget_ms: 1000 } }"#, "run_budget_ms is said once: it is run_budget_seconds too"),
            (r#"deployment: { port: 8080, limits: { run_budget: 60 } }"#, "run_budget isn't a limit a flow can set"),
            (r#"deployment: { port: 8080, limits: { max_memory: 60 } }"#, "max_memory takes its unit in its name: max_memory_mib"),
            (r#"deployment: { port: 8080, limits: { max_await_ms: 2000 } }"#, "isn't a limit a flow can set"),
            (r#"deployment: { port: 8080, limits: { keep_runs: 60 } }"#, "is said by keep"),
            (r#"deployment: { port: 8080, keep: { runs: 0 } }"#, "1 or more"),
            (r#"deployment: { port: 8080, keep: { hours: 5 } }"#, "keep has runs and days"),
            (r#"deployment: { port: 8080, ports: 5 }"#, "a deployment says port, keep, limits and allowed_origins"),
            (r#"deployment: 8080"#, "deployment is an object"),
        ] {
            let e = compile(&route(settings)).map(|_| ()).expect_err(settings);
            assert!(e.to_string().contains(said), "{settings}: {e}");
        }
    }

    /// A js node (docs/L4s/js-node-L4.md): its body prints back verbatim, a `}` in a string or a
    /// template notwithstanding, its budgets only where they differ from the defaults; the printed
    /// text lowers to the same units; and the node runs, through the engine, as the body says.
    #[test]
    fn a_js_node_prints_back_verbatim_lowers_to_the_same_units_and_runs() {
        let src = "import { flow, js, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8201 } })\n\nconst score = js(\n  function score(estimates, tags) {\n  // a } in a comment, \"}\" in a string, `}` in a template: none ends the body\n  const total = estimates.reduce((a, b) => a + b, 0);\n  const label = `${tags.length}:${total > 10 ? \"heavy\" : \"light\"}`;\n  return { total, weight: label };\n},\n  { fuel: 50000000, outputs: [\"total\", \"weight\"] },\n)\n\nconst shout = js(function said(s) {\n  return s.toUpperCase() + \"!\";\n})\n\nroute.post(\"/x\", (req) => {\n  const s = score(req.json.estimates, req.json.tags)\n  return { total: s.total, weight: s.weight, said: shout(req.json.title) }\n})\n";
        let lowered = compile(src).unwrap_or_else(|e| panic!("{e}"));
        let text = round_trips("f", &lowered.doc, &lowered.names);
        assert!(text.contains("  const total = estimates.reduce((a, b) => a + b, 0);\n"), "the body verbatim: {text}");
        assert!(text.contains("{ fuel: 50000000, outputs: [\"total\", \"weight\"] }"), "{text}");
        assert!(text.contains("const shout = js(function said(s) {"), "one output, named by the function: {text}");
        assert!(!text.contains("memory"), "the default memory isn't written: {text}");
        // The node runs: its unit, from the document restored, through a resolver with the engine.
        let mut store = MapResolver::new();
        restore(&lowered.doc, &mut store, &Names::new());
        let names = lowered.doc.names.clone().unwrap_or_default();
        let hash_named = |want: &str| holon_core::parse_hash(names.iter().find(|(_, n)| n.as_str() == want).map(|(h, _)| h.as_str()).unwrap()).unwrap();
        let engine = holon_module::Engine::new();
        let with = holon_module::WithEngine::new(&store, &engine);
        let n = |x: f64| holon_core::Value::Number(x);
        let score = store.resolve(&hash_named("score")).unwrap().clone();
        // Its reach and its failure (S2 step 5) after the ports the text names.
        assert_eq!(score.outputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["total", "weight", holon_core::FAILED]);
        assert_eq!(score.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["estimates", "tags", holon_core::TRIGGER]);
        let reached = Some(holon_core::Value::Boolean(true));
        let estimates = holon_core::Value::List(vec![n(4.0), n(8.0)]);
        let tags = holon_core::Value::List(vec![holon_core::Value::Text("a".into())]);
        let outs = holon_core::eval(&score, &[Some(estimates), Some(tags.clone()), reached.clone()], &with);
        assert_eq!(outs.as_slice(), &[Some(n(12.0)), Some(holon_core::Value::Text("1:heavy".into())), None], "{:?}", with.take_failure());
        // A body that throws (`reduce` of a text): no value, and its failure in a js call's words.
        let outs = holon_core::eval(&score, &[Some(holon_core::Value::Text("x".into())), Some(tags), reached.clone()], &with);
        let message = match &outs[2] {
            Some(holon_core::Value::Record(r)) => r.get("message").cloned(),
            _ => None,
        };
        assert!(outs[0].is_none() && matches!(&message, Some(holon_core::Value::Text(m)) if m.starts_with("the js call failed (threw): TypeError")), "{outs:?}");
        let shout = store.resolve(&hash_named("shout")).unwrap().clone();
        let said = holon_core::eval(&shout, &[Some(holon_core::Value::Text("hi".into())), reached], &with);
        assert_eq!(said.as_slice(), &[Some(holon_core::Value::Text("HI!".into())), None], "{:?}", with.take_failure());
        assert!(holon_core::module_limits_of(&score, &store)[holon_core::FUEL_LIMIT] == 50_000_000);
    }

    /// A call bound as a statement is made when the run reaches it, so a branch reading it keeps
    /// it a statement; one written in a branch is made only when the branch is taken, and stays
    /// there. Two units, each printed as written.
    #[test]
    fn a_call_stays_where_it_was_written_beside_a_branch() {
        let head = "import { flow, route } from \"holon\"\nimport a from \"host:a.example\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\n";
        let reached = format!("{head}route.get(\"/a\", async (req) => {{\n  const page = await a.get(\"/x\")\n  return req.json.go ? page.body : undefined\n}})\n");
        let in_branch = format!("{head}route.get(\"/a\", async (req) => (req.json.go ? (await a.get(\"/x\")).body : undefined))\n");
        let mut hashes = Vec::new();
        for src in [&reached, &in_branch] {
            prints_back(src);
            hashes.push(hash_of(&compile(src).unwrap().doc));
        }
        assert_ne!(hashes[0], hashes[1], "made when reached, or when the branch is taken");
    }

    /// A function's call is made when the run reaches it, whatever reads its answer: bound on a
    /// statement, when the function is entered; in a branch, when the branch is taken too (as
    /// JavaScript evaluates it, reached's cases 9 and 14). Either way its answer leaves the
    /// boundary as `called`, and a function placing it gives that on as its own. The printer
    /// leaves them out of what each returns, and the lowering names them again.
    #[test]
    fn a_functions_call_leaves_by_a_port_it_doesnt_return() {
        let head = "import { flow, route } from \"holon\"\nimport api from \"host:api.example\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\n";
        let route = "route.post(\"/a\", async (req) => {\n  const got = await ask2(\"a\")\n  return req.json.c ? got : \"no\"\n})\n";
        let ask2 = "async function ask2(x) {\n  const got = await ask(x)\n  return got ?? 0\n}\n";
        let reached = format!("{head}async function ask(x) {{\n  const sent = await api.post(\"/in\", {{ body: x }})\n  return x === \"a\" ? sent.status : 0\n}}\n\n{ask2}\n{route}");
        let in_branch = format!("{head}async function ask(x) {{\n  return x === \"a\" ? (await api.post(\"/in\", {{ body: x }})).status : 0\n}}\n\n{ask2}\n{route}");
        // The lowering's ports, read by the reader alone.
        let outputs = |src: &str, f: &str| {
            let l = crate::lang::ts::compile(src).unwrap();
            let mut store = MapResolver::new();
            restore(&l.doc, &mut store, &Names::new());
            let hash = l.doc.nodes.iter().find(|n| n.data.name == "ask2").and_then(|n| match &n.data.body {
                PlacedBody::Composite { hash } => Some(hash.clone()),
                _ => None,
            });
            let (_, ask2) = resolve(&store, &hash.expect("ask2 placed")).unwrap();
            let unit = if f == "ask2" { ask2.clone() } else { inner(&store, ask2, "ask") };
            unit.outputs.iter().map(|p| p.name.clone()).collect::<Vec<_>>()
        };
        fn inner(store: &MapResolver, outer: &holon_core::Unit, name: &str) -> holon_core::Unit {
            let UnitBody::Composite { children, .. } = &outer.body else { panic!("a composite") };
            children.iter().filter_map(|h| store.resolve(h)).find(|u| matches!(u.body, UnitBody::Composite { .. }) && u.inputs.iter().any(|p| p.name == "x")).cloned().unwrap_or_else(|| panic!("{name} placed"))
        }
        // A function's request prints in the printer's form (§11): the same unit, not the same text.
        let text = reprinted(&reached);
        assert!(text.contains("return x === \"a\" ? response.status : 0\n}") && text.contains("return ask_result ?? 0\n}"), "returned as written, the call aside:\n{text}");
        // And the request's failure (S2 3a: a request can fail), which a function gives on as
        // its own (`failed`, §6.5a), the caller's line ending there.
        assert_eq!(outputs(&reached, "ask"), ["out", "called", "failed"], "ask's request leaves");
        assert_eq!(outputs(&reached, "ask2"), ["out", "called", "failed"], "and ask2 gives it on");
        assert_eq!(outputs(&in_branch, "ask"), ["out", "called", "failed"], "made in a branch where the branch is taken, read or not");
        assert_eq!(outputs(&in_branch, "ask2"), ["out", "called", "failed"]);
        // Tied to the call of the function (lower.rs `holon`), it is written back as made in the
        // branch, and taken.
        assert!(compile(&in_branch).is_ok(), "{:?}", compile(&in_branch).err());
    }

    /// **Guards:** a statement reached only in a branch is written back in that branch's `if`, its
    /// tie as nothing (the map's rule 6, step C11), for each kind of statement that makes a call or
    /// a send (an action started, another flow's action called, a request, a log line, a send to a
    /// channel, a mail and a queue, a function of the flow's that writes, its answer bound or not),
    /// in a route, an `else`, nested and below a return; and each reads back as the same unit.
    /// **Why:** the printer wrote such a statement as `const guard = c ? true : undefined` and
    /// `if (guard !== undefined) …`: the same steps, but not the text written.
    /// **If it fails:** the case names the statement and the shape, and what was printed.
    #[test]
    fn a_statement_reached_in_a_branch_is_written_in_its_if() {
        let calls = [
            "ping(req.json)",
            "await charge(1)",
            "await api.post(\"/in\", { body: \"x\" })",
            "console.warn(\"seen\", req.json.id)",
            "updates.send({ n: 1 })",
            "ops.send({ to: \"a@acme.com\", subject: \"s\", text: \"hi\" })",
            "jobs.send({ data: { n: 1 } })",
            "keep(req.json.a)",
            "const kept = keep(req.json.a)",
        ];
        let shapes = [
            ("an if", "  if (req.json.c) {\n    @CALL@\n  }\n"),
            ("an else", "  if (req.json.c) {\n    ++state.n\n  } else {\n    @CALL@\n  }\n"),
            ("nested ifs", "  if (req.json.c) {\n    if (req.json.d) {\n      @CALL@\n    }\n  }\n"),
            ("below a return", "  if (req.json.stop) return \"stopped\"\n  if (req.json.c) {\n    @CALL@\n  }\n"),
        ];
        let head = "import { action, flow, route } from \"holon\"\nimport state from \"state\"\nimport api from \"host:api.example.com\"\nimport updates from \"channel:updates\"\nimport ops from \"mail:ops\"\nimport jobs from \"queue:jobs\"\nimport { charge } from \"flow:billing\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nexport const ping = action((x) => ++state.pinged)\n\nfunction keep(x) {\n  state.kept = x\n  return 1\n}\n";
        let mut wrong = Vec::new();
        for call in calls {
            for (shape, body) in shapes {
                let src = format!("{head}\nroute.post(\"/\", async (req) => {{\n{}  return \"end\"\n}})\n", body.replace("@CALL@", call));
                let l = match compile(&src) {
                    Ok(l) => l,
                    Err(e) => {
                        wrong.push(format!("{call} | {shape}: refused: {e}"));
                        continue;
                    }
                };
                let text = round_trips("f", &l.doc, &l.names);
                if text.contains("!== undefined") || text.contains("? true : undefined") {
                    wrong.push(format!("{call} | {shape}: its tie is written:\n{text}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// **Guards:** a call in a branch of a line's value (`??`, `?:`, `&&`, `||`), on a line under a
    /// test that has a value where the read in it failed (`(notes[k] ?? "") === "v"`), in an `if`
    /// and below a return, reads back as the same steps: the hold to the read is outermost on the
    /// call, under the branch's tie as over it.
    /// **Why:** the lowering held the call to the branch over the hold to the read, and the text
    /// the canvas writes back (`const guard = … ; if (guard !== undefined) started = ping({})`)
    /// holds it the other way: another flow, refused (stage 3, the grids' "after ?? in an if"
    /// once `===` gives false where a side is missing).
    /// **If it fails:** the case names the branch, the test and the shape, and the refusal.
    #[test]
    fn a_call_in_a_branch_under_a_test_with_a_value_where_its_read_failed_reads_back_as_written() {
        let branches = ["req.json.v ?? ping({})", "req.json.d ? ping({}) : undefined", "req.json.d && ping({})", "req.json.d || ping({})"];
        let tests = ["(notes[req.json.k] ?? \"\") === \"v\"", "notes[req.json.k] ?? false", "has_value(notes[req.json.k])"];
        let shapes = [("an if", "  if (@TEST@) {\n    const got = @BRANCH@\n  }\n"), ("below a return", "  if (@TEST@) return \"stopped\"\n  const got = @BRANCH@\n")];
        let head = "import { action, flow, has_value, route } from \"holon\"\nimport state from \"state\"\nimport notes from \"collection:notes\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nexport const ping = action(() => ++state.pinged)\n";
        let mut wrong = Vec::new();
        for branch in branches {
            for test in tests {
                for (shape, body) in shapes {
                    let src = format!("{head}\nroute.post(\"/\", (req) => {{\n{}  return \"end\"\n}})\n", body.replace("@TEST@", test).replace("@BRANCH@", branch));
                    if let Err(e) = compile(&src) {
                        wrong.push(format!("{branch} | {test} | {shape}: {e}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// **Guards:** a read written with `?.` (a field, a record's key, a list's index, at the head
    /// of a chain, in its middle, in a function and in a list method's function) is a read step
    /// whose `missing` setting is `nothing`, and is written back with its `?.`; a plain read's is
    /// `fail`, written back with its `.` or `[…]`.
    /// **Why:** the reader dropped the `?`, so `r?.a` and `r.a` were one step and the canvas wrote
    /// `r.a` back. The owner keeps it on the same step, as a setting (2026-12-19, "Same step with
    /// a setting."): stage 3, step 3, ahead of step 4, where only a plain read fails.
    /// (`(o?.size).n` is the chain cut: `.n` read wherever the line is, as `const k = o?.size`
    /// and `k.n` read it, which a function, written with no names of its own, writes so.)
    /// **If it fails:** the printed text, or the reads whose setting isn't what their text wrote.
    #[test]
    fn a_read_written_with_optional_chaining_keeps_it_both_ways() {
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction size(o) {\n  return (o?.size).n\n}\n\nroute.post(\"/\", (req) => {\n  const k = req.json?.k\n  const ns = req.json.xs.map((x) => x?.n)\n  return {\n    a: req.json?.a?.b,\n    c: req.json.c?.d.e,\n    e: req.json?.[k],\n    i: req.json.xs?.[0],\n    p: req.json.p,\n    s: size(req.json.o),\n    ns,\n  }\n})\n";
        let l = compile(src).unwrap_or_else(|e| panic!("{e}"));
        // The route's own reads (a function's and a list method's are in their units: the text
        // printed back holds them).
        let mut reads: Vec<String> = l.doc.nodes.iter().filter(|n| ["field", "lookup", "get"].contains(&n.data.name.as_str())).map(|n| format!("{} {}", if n.data.name == "field" { n.param("name") } else { &n.data.name }, n.param("missing"))).collect();
        reads.sort();
        let want = ["a nothing", "b nothing", "c fail", "d nothing", "e fail", "get nothing", "k nothing", "lookup nothing", "o fail", "p fail", "xs fail", "xs fail"];
        assert_eq!(reads, want, "each read's setting is the one its text wrote");
        prints_back(src);
    }

    /// **Guards:** a write past an action's wait, below a row of returns (`marks.put`, `marks[k] =`,
    /// a delete either way, a folder's put either way), reads back as the same action, the value
    /// held to the returns or not as the text wrote it.
    /// **Why:** the printer wrote `marks.put(k, v)` as `marks[k] = v`, which reads back with its
    /// value held to the returns not taken: another action, so the text was refused (the waits
    /// grid's 108 flows, C11).
    #[test]
    fn a_write_past_a_wait_below_a_return_reads_back_as_written() {
        let writes = ["marks.put(\"k\", ok.method)", "marks[\"k\"] = ok.method", "marks.put(\"k\", \"v\")", "delete marks[ok.method]", "marks.delete(ok.method)", "files.put(\"a.txt\", ok.method)", "files[\"a.txt\"] = ok.method", "delete files[\"a.txt\"]"];
        let mut wrong = Vec::new();
        for write in writes {
            for above in ["  if (input.stop) return \"stopped\"\n", "  if (input.stop) return \"stopped\"\n  if (input.n > 10) return \"big\"\n"] {
                let src = format!("import {{ action, event, flow, route }} from \"holon\"\nimport marks from \"collection:marks\"\nimport files from \"folder:files\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nexport const pay = action(async (input) => {{\n{above}  const ok = await event(\"ok\", {{ expires: \"1h\" }})\n  {write}\n  return \"done\"\n}})\n\nroute.post(\"/go\", (req) => pay(req.json))\n");
                match compile(&src) {
                    Ok(l) => {
                        round_trips("f", &l.doc, &l.names);
                    }
                    Err(e) => wrong.push(format!("{write} | {}: {e}", above.trim())),
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Another flow's action awaited is called, one not awaited started, the flow's own by its
    /// name; what waits for a value goes in `if (x !== undefined)`.
    #[test]
    fn calls_and_starts_print_as_actions_and_round_trip() {
        prints_back(
            "import { flow, route } from \"holon\"\nimport c from \"collection:c\"\nimport { charge, refund, reset } from \"flow:billing-v2\"\n\nflow(\"shop\", { deployment: { port: 8180 } })\n\nroute.post(\"/orders\", async (req) => {\n  const charged = await charge({ amount: req.json.total })\n  const found = c[req.json.id]\n  if (found !== undefined) await reset()\n  await refund(1)\n  return charged.answer\n})\n",
        );
        prints_back(
            "import { action, event, flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/a\", (req) => {\n  const started = pay(req.json)\n  return started.waiting.paid\n})\n\nexport const pay = action(async (order) => {\n  const paid = await event(\"paid\", { expires: \"1h\" })\n  return paid.method\n})\n",
        );
        prints_back(
            "import { flow, route } from \"holon\"\nimport { charge } from \"flow:billing\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/a\", (req) => {\n  charge(req.json)\n})\n",
        );
    }

    /// **Guards:** each kind of call the compiler ties to what an `if (x !== undefined)` waits
    /// for (ts.rs `contains_sink`, `calls_function`: an action started or called, a request, a
    /// log line, a send, a write by method, a function of the flow's that writes) prints inside
    /// it and reads back as the same unit.
    /// **Why:** the printer's own list of those calls (`sink`) lacked an action started and a call of
    /// a function of the flow's: a flow making one inside `if (x !== undefined)` compiled and
    /// deployed, and explain, which prints the deployed document, refused every run of it (found
    /// by R99's explain sweep, 2026-11-19).
    #[test]
    fn every_call_that_waits_for_a_value_prints_inside_its_if() {
        let calls: &[(&str, &str, &str)] = &[
            ("an action of the flow's started", "", "ping(found)"),
            ("another flow's action started", "import { charge } from \"flow:billing\"\n", "charge(found)"),
            ("another flow's action called", "import { charge } from \"flow:billing\"\n", "await charge(found)"),
            ("a request", "import api from \"host:example.com\"\n", "await api.post(\"/a\", { body: found })"),
            ("a log line", "", "console.warn(\"found\", found)"),
            ("a message on a channel", "import drops from \"channel:drops\"\n", "drops.send(found)"),
            ("a mail", "import ops from \"mail:ops\"\n", "ops.send({ to: \"a@acme.com\", subject: \"s\", text: found })"),
            ("a message on a queue", "import payouts from \"queue:payouts\"\n", "payouts.send(found)"),
            ("a row put", "", "c.put(\"k\", found)"),
            ("a row deleted", "", "c.delete(found)"),
            ("a file deleted", "import drafts from \"folder:drafts\"\n", "drafts.delete(found)"),
            ("a database statement", "import bank from \"database:bank\"\n", "bank.exec(\"delete from t where id = $1\", found)"),
            ("a function of the flow's that writes", "", "keep(found)"),
        ];
        let mut wrong = Vec::new();
        for (what, import, call) in calls {
            let src = format!(
                "import {{ action, flow, route }} from \"holon\"\nimport c from \"collection:c\"\n{import}\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nfunction keep(v) {{\n  c.put(\"kept\", v)\n  return \"kept\"\n}}\n\nexport const ping = action((x) => x.n + 1)\n\nroute.post(\"/a\", async (req) => {{\n  const found = c[req.json.id]\n  if (found !== undefined) {{\n    {call}\n  }}\n  return \"end\"\n}})\n"
            );
            let l = match compile(&src) {
                Ok(l) => l,
                Err(e) => {
                    wrong.push(format!("{what}: doesn't compile: {e}"));
                    continue;
                }
            };
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| round_trips("f", &l.doc, &l.names))) {
                Ok(text) if text.contains("if (found !== undefined)") => {}
                Ok(text) => wrong.push(format!("{what}: printed without its if:\n{text}")),
                Err(e) => wrong.push(format!("{what}: {}", e.downcast_ref::<String>().cloned().unwrap_or_default())),
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// **Guards:** every approval's steps print as the language writes them and read back as
    /// themselves: for each steps of the universe (`holon_core::approval::universe`), the printed
    /// text compiles to the same canonical steps, prints back as written, and fmt of it is itself.
    /// **Why:** the canonical text is the permission a person approves: a printed form that read
    /// back otherwise would change what a flow asks for at a fmt.
    #[test]
    fn every_approval_s_steps_print_and_read_back_as_themselves() {
        for steps in holon_core::approval::universe() {
            let options = approval_options(&steps);
            let options = if options.is_empty() { String::new() } else { format!(", {{ {} }}", options.join(", ")) };
            let src = format!(
                "import {{ action, approval, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nroute.post(\"/a\", (req) => pay(req.json))\n\nexport const pay = action(async (order) => {{\n  const payout = await approval(\"payout\"{options})\n  return payout.approved\n}})\n"
            );
            let l = compile(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
            let node = l.doc.nodes.iter().find(|n| n.data.name == "approval").expect("an approval");
            assert_eq!(node.param("steps"), steps.text(), "{src}");
            // Printed as fmt writes it (a long one over lines), it lowers to the same unit.
            round_trips(l.name.as_deref().unwrap_or_default(), &l.doc, &l.names);
        }
    }

    /// An approval prints as it is written, its options only where they aren't the defaults, what
    /// it shows last.
    #[test]
    fn approvals_print_back() {
        for options in [
            "",
            ", { people: 2 }",
            ", { shows: order }",
            ", {\n    people: 2,\n    shows: { amount: order.amount, payee: order.payee },\n  }",
            ", {\n    expires: \"1d\",\n    steps: [{ role: \"reviewer\" }, { role: \"approver\" }],\n    shows: { amount: order.amount, to: `${order.payee} (${order.account})` },\n  }",
            ", { expires: \"1d\" }",
            ", { expires: \"1h\", people: 3 }",
            ", {\n    expires: \"1d\",\n    steps: [\n      { role: \"classifier\", kind: \"agent\" },\n      { role: \"reviewer\" },\n      { role: \"approver\", people: 2 },\n    ],\n  }",
            ", {\n    steps: [{ role: \"reviewer\" }, { role: \"approver\" }],\n    order: \"any\",\n  }",
            ", { steps: [[{ role: \"a\" }, {}], { role: \"c\" }] }",
        ] {
            prints_back(&format!(
                "import {{ action, approval, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nroute.post(\"/a\", (req) => pay(req.json))\n\nexport const pay = action(async (order) => {{\n  const payout = await approval(\"payout\"{options})\n  return payout.approved\n}})\n"
            ));
        }
    }

    /// The ties the lowering makes aren't written: a route's writes, a function's own trigger;
    /// what waits for a value is (docs/L4s/triggers-L4.md).
    #[test]
    fn ties_print_as_the_text_wrote_them_and_round_trip() {
        let text = reprinted(
            "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport c from \"collection:c\"\n\nflow(\"f\", { deployment: { port: 8100 } })\n\nfunction keep(v) {\n  const put = c.put(\"k\", v)\n  state.last = v\n  return put\n}\n\nroute.post(\"/k\", (req) => {\n  const id = req.params.id\n  const r = keep(id)\n  if (r.put !== undefined) state.seen = id\n  state.hits = (state.hits ?? 0) + 1\n  return id\n})\n",
        );
        assert!(text.contains("function keep(v) {"), "its trigger isn't declared: {text}");
        assert!(text.contains("  if (r.put !== undefined) state.seen = id\n"), "{text}");
        assert!(text.contains("  state.hits = (state.hits ?? 0) + 1\n"), "tied to the request, nothing written: {text}");
        assert!(!text.contains("trigger"), "{text}");
    }

    /// File handlers print back as written, in order, each with its file's name; a handle
    /// written to a folder is a copy.
    #[test]
    fn file_handlers_print_back_as_written() {
        prints_back(
            "import { flow, on, route } from \"holon\"\nimport state from \"state\"\nimport done from \"folder:done\"\nimport drop from \"folder:drop\"\n\nflow(\"sort\", { deployment: { port: 8080 } })\n\non.file.created(\n  drop,\n  (sheet) => {\n    done[sheet.name] = sheet\n    drop[`seen/${sheet.name}`] = \"seen\"\n  },\n  { matching: \"*.csv\" },\n)\n\non.file.deleted(drop, (f) => {\n  state.last = f.name\n})\n\nroute.get(\"/last\", () => state.last)\n",
        );
    }

    /// Mail handlers print back as written, the mail imported as one sent through is.
    #[test]
    fn mail_handlers_print_back_as_written() {
        prints_back(
            "import { flow, on, route } from \"holon\"\nimport state from \"state\"\nimport remit from \"mail:remit\"\n\nflow(\"remit\", { deployment: { port: 8080 } })\n\non.mail(remit, (message) => {\n  state.last = message.subject\n})\n\nroute.get(\"/last\", () => state.last)\n",
        );
        prints_back("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport remit from \"mail:remit\"\n\nflow(\"remit\")\n\non.mail(\n  remit,\n  (m) => {\n    state.from = m.from\n  },\n  { log: \"lazy\" },\n)\n");
    }

    /// Feed handlers print back as written, the feed imported.
    #[test]
    fn feed_handlers_print_back_as_written() {
        prints_back(
            "import { flow, on, route } from \"holon\"\nimport state from \"state\"\nimport prices from \"feed:prices\"\n\nflow(\"ticks\", { deployment: { port: 8080 } })\n\non.feed(prices, (event) => {\n  state.last = event.data\n})\n\nroute.get(\"/last\", () => state.last)\n",
        );
        prints_back("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport prices from \"feed:prices\"\n\nflow(\"ticks\")\n\non.feed(\n  prices,\n  (e) => {\n    state.name = e.event\n  },\n  { log: \"lazy\" },\n)\n");
    }

    /// Queue handlers print back as written, a queue sent to imported as one listened to is.
    #[test]
    fn queue_handlers_print_back_as_written() {
        prints_back(
            "import { flow, on, route } from \"holon\"\nimport state from \"state\"\nimport payouts from \"queue:payouts\"\nimport retries from \"queue:retries\"\n\nflow(\"payouts\", { deployment: { port: 8080 } })\n\non.queue(payouts, (message) => {\n  state.last = message.data\n  retries.send({ data: message.data, group: message.group })\n})\n\nroute.get(\"/last\", () => state.last)\n",
        );
        prints_back("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport payouts from \"queue:payouts\"\n\nflow(\"payouts\")\n\non.queue(\n  payouts,\n  (m) => {\n    state.count = m.count\n  },\n  { log: \"lazy\" },\n)\n");
    }

    /// A websocket prints back as one call, its blocks in order, each an arrow; its levels as
    /// one when they are one, else by block.
    #[test]
    fn websockets_print_back_as_written() {
        prints_back(
            "import { flow, route } from \"holon\"\nimport people from \"collection:people\"\nimport room from \"channel:room\"\n\nflow(\"room\", { deployment: { port: 8132 } })\n\nroute.websocket(\"/room/:name\", {\n  open: (req) => {\n    people[req.conn] = req.params.name\n    return room.subscribe()\n  },\n  message: (m) => {\n    room.send({ from: people[m.conn], text: m.text })\n  },\n  close: (c) => {\n    delete people[c.conn]\n  },\n})\n",
        );
        prints_back("import { flow, route } from \"holon\"\n\nflow(\"echo\", { deployment: { port: 8132 } })\n\nroute.websocket(\"/echo\", { message: (m) => m.json.n + 1 }, { log: \"lazy\" })\n");
        prints_back(
            "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"echo\", { deployment: { port: 8132 } })\n\nroute.websocket(\n  \"/echo\",\n  {\n    message: (m) => m.text,\n    close: (c) => {\n      state.last = c.code\n    },\n  },\n  { log: { message: \"unrecorded\" } },\n)\n",
        );
        // A method is written as an arrow, the blocks kept in the order written; a level by block
        // that is every block's, as one.
        let text = reprinted("import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"echo\", { deployment: { port: 8132 } })\n\nroute.websocket(\"/echo\", {\n  close(c) {\n    state.last = c.code\n  },\n  message(m) {\n    return m.text\n  },\n}, { log: { message: \"lazy\", close: \"lazy\" } })\n");
        assert_eq!(
            text,
            "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"echo\", { deployment: { port: 8132 } })\n\nroute.websocket(\n  \"/echo\",\n  {\n    close: (c) => {\n      state.last = c.code\n    },\n    message: (m) => m.text,\n  },\n  { log: \"lazy\" },\n)\n"
        );
    }

    /// Actions print back as written, each with the name of what was sent.
    #[test]
    fn actions_print_back_as_written() {
        prints_back(
            "import { action, every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"ticker\")\n\nevery(\"2s\", () => {\n  state.ticks = (state.ticks ?? 0) + 1\n})\n\nexport const reset = action((input) => {\n  state.ticks = input.to ?? 0\n  return { was: state.ticks ?? 0 }\n})\n\nexport const ping = action((sent) => sent)\n",
        );
    }

    /// A document call's records are written in the call, its values in place.
    #[test]
    fn document_calls_print_their_records_with_their_values_in_place() {
        let text = reprinted(
            "import { flow, route } from \"holon\"\nimport notes from \"database:notes\"\n\nflow(\"notes\", { deployment: { port: 8160 } })\n\nroute.post(\"/n/:who\", (req) => {\n  const mine = notes.find(\"notes\", { owner: req.params.who, \"state.now\": { \"$in\": [\"open\", req.json.also] } }, { sort: { at: -1 }, limit: 20 })\n  const everything = notes.find_one(\"notes\")\n  notes.insert(\"notes\", { owner: req.params.who, text: `${req.json.text}!`, tags: [\"new\"], pinned: false })\n  notes.update(\"notes\", { _id: { \"$oid\": req.json.id } }, { \"$set\": { text: req.json.text } }, { expect: 1 })\n  notes.delete(\"notes\", { owner: req.params.who, done: true })\n  return { mine, everything }\n})\n",
        );
        for written in [
            "{ owner: req.params.who, \"state.now\": { \"$in\": [\"open\", req.json.also] } },",
            "{ sort: { at: -1 }, limit: 20 },",
            "notes.find_one(\"notes\")",
            "text: `${req.json.text}!`,",
            "{ \"$set\": { text: req.json.text } },",
            "{ expect: 1 },",
            "notes.delete(\"notes\", { owner: req.params.who, done: true })",
        ] {
            assert!(text.contains(written), "{written}\n{text}");
        }
    }

    /// Without the author's names (a document the editor opens from a deploy), each value used
    /// once is written where it is used, a template inside a template too.
    #[test]
    fn a_template_inside_a_part_round_trips() {
        let src = "import { flow, route, sha256, slice } from \"holon\"\nimport { now } from \"holon:clock\"\nimport { random } from \"holon:random\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.get(\"/x/:id\", (req) => {\n  const seed = sha256(`${random}:${now}:${req.params.id}`)\n  const by = req.query.by ?? \"someone\"\n  return `${req.params.id}-${slice(seed, 0, 6)} via ${by}`\n})\n";
        let first = compile(src).unwrap_or_else(|e| panic!("{e}"));
        let text = round_trips("f", &first.doc, &BTreeMap::new());
        assert!(text.contains("`${req.params.id}-${slice(sha256(`${random}:${now}:${req.params.id}`), 0, 6)} via ${req.query.by ?? \"someone\"}`"), "{text}");
    }

    /// A one-expression function the text wrote in place prints back in place, and a value it
    /// uses from around it as the name it is.
    #[test]
    fn functions_written_in_place_print_back_in_place() {
        let text = reprinted(
            "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nfunction priced(items, rate) {\n  return items.map((p) => p * rate)\n}\n\nroute.post(\"/x\", (req) => {\n  const rate = req.query.rate ?? 2\n  const total = req.json.prices.reduce((acc, p) => acc + p * rate, 0)\n  const r = req.json\n  const values = Object.keys(r).map((k) => r[k])\n  return { total, values, held: priced([1, 2], 3), doubled: [1].map((x) => x * 2) }\n})\n",
        );
        for line in [
            "  return items.map((p) => p * rate)\n",
            // A part of the request a function uses is named by a const, first; read by it after.
            "(req) => {\n  const r = req.json\n",
            "  const total = r.prices.reduce((acc, p) => acc + p * rate, 0)\n",
            "  const values = Object.keys(r).map((k) => r[k])\n",
            "doubled: [1].map((x) => x * 2)",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
        assert!(!text.contains("function fn"), "no function written in place printed as one:\n{text}");
    }

    #[test]
    fn the_natural_spellings_print_as_written() {
        let text = reprinted(
            "import { action, event, flow, route, status } from \"holon\"\nimport state from \"state\"\nimport tok from \"secret:tok\"\nimport notes from \"collection:notes\"\nimport h from \"host:h.example\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nfunction twice(n) {\n  return n + n\n}\n\nroute.post(\"/x\", async (req) => {\n  const item = notes[req.params.id] ?? { k: [1, \"a\"] }\n  const ok = req.headers.authorization === `Bearer ${tok}` && !item.done\n  const sent = await h.post(\"/p\", { body: JSON.stringify({ ...item, n: twice(item.n) }) })\n  notes[req.params.id] = ok ? item : {}\n  return status(201, ok ? { status: sent.status } : undefined) ?? status(401)\n})\n\nexport const pay = action(async (input) => {\n  const paid = await event(\"paid\", { expires: \"2h\" })\n  state.last = { ...input, paid_via: paid.method }\n})\n",
        );
        for line in [
            "function twice(n) {\n  return n + n\n}",
            "  const item = notes[req.params.id] ?? { k: [1, \"a\"] }\n",
            "  const ok = req.headers.authorization === `Bearer ${tok}` && !item.done\n",
            "  const sent = await h.post(\"/p\", { body: JSON.stringify({ ...item, n: twice(item.n) }) })\n",
            "  const paid = await event(\"paid\", { expires: \"2h\" })\n",
            "  notes[req.params.id] = ok ? item : {}\n",
            "  state.last = { ...input, paid_via: paid.method }\n",
            "status(201, ok ? { status: sent.status } : undefined) ?? status(401)",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
    }

    /// A canvas grouped by hand: a function grouped by proposal, placed twice; a variadic leaf;
    /// a function of several outputs with an effect; a lookup with a dynamic key.
    #[test]
    fn a_hand_grouped_canvas_round_trips_with_its_proposed_names_and_odd_shapes() {
        let mut b = FlowBuilder::new();
        b.begin_holon("shout");
        let up = b.node("uppercase", &[], None).unwrap();
        let bang = b.node("const", &[("value".into(), "!".into()), ("type".into(), "Text".into())], None).unwrap();
        let cat = b.node("concat", &[], None).unwrap();
        b.wire(&up, "out", &cat, "a").unwrap();
        b.wire(&bang, "out", &cat, "b").unwrap();
        let shout = b.end_holon("shout", &["words".into()], &["said".into()]).unwrap();
        let req = b.node("request", &[("method".into(), "POST".into()), ("path".into(), "/x".into())], None).unwrap();
        let s1 = b.place(&shout, None);
        let s2 = b.place(&shout, None);
        let three = b.node("concat", &[], None).unwrap();
        b.arity(&three, 3).unwrap();
        b.wire(&req, "body", &s1, "words").unwrap();
        b.wire(&req, "body", &s2, "words").unwrap();
        b.wire(&s1, "said", &three, "a").unwrap();
        b.wire(&s2, "said", &three, "b").unwrap();
        b.wire(&req, "body", &three, "c").unwrap();
        let look = b.node("lookup", &[], None).unwrap();
        b.wire(&req, "json", &look, "record").unwrap();
        b.wire(&three, "out", &look, "key").unwrap();
        // A read of a part is reached where its line is (stage 3 step 4): tied to the request, as
        // the editor's fix for a step not tied to a trigger ties it.
        b.wire(&req, "request", &look, "trigger").unwrap();
        let respond = b.node("respond", &[], None).unwrap();
        b.wire(&req, "request", &respond, "request").unwrap();
        b.wire(&look, "out", &respond, "body").unwrap();
        let doc = b.finish(crate::builder::Settings { port: "8080".into(), ..Default::default() });
        let text = round_trips("canvas", &doc, &BTreeMap::new());
        // Drawn without the check a method reads what it is called on through (stage 3 step 8), the
        // leaves are written by name: as methods, the text would read one before each.
        assert!(text.contains("function shout(s) {\n  return concat(uppercase(s), \"!\")\n}"), "its input as core proposed it: {text}");
        assert!(text.contains("concat(shout(req.body), shout(req.body), req.body)"), "{text}");
        assert!(text.contains("req.json[concat("), "{text}");
    }

    /// What TypeScript can't write is refused, saying what to change.
    #[test]
    fn what_typescript_cant_write_is_refused() {
        // Two routes' requests wired into one node.
        let mut b = FlowBuilder::new();
        let r1 = b.node("request", &[("method".into(), "GET".into()), ("path".into(), "/a".into())], None).unwrap();
        let r2 = b.node("request", &[("method".into(), "GET".into()), ("path".into(), "/b".into())], None).unwrap();
        let c = b.node("concat", &[], None).unwrap();
        b.wire(&r1, "body", &c, "a").unwrap();
        b.wire(&r2, "body", &c, "b").unwrap();
        let why = refused(&b.finish(Default::default()));
        assert!(why.contains("GET /a") && why.contains("GET /b"), "{why}");
        // Nodes under no handler.
        let mut b = FlowBuilder::new();
        b.node("uppercase", &[], None).unwrap();
        assert_eq!(refused(&b.finish(Default::default())), "nothing starts this flow: add a route, a clock, a file, mail, feed or queue handler or an action");
        // A state write whose answer is used, in a route.
        let mut b = FlowBuilder::new();
        let req = b.node("request", &[("method".into(), "POST".into()), ("path".into(), "/k".into())], None).unwrap();
        let w = b.node("store_write", &[("key".into(), "last".into())], None).unwrap();
        let respond = b.node("respond", &[], None).unwrap();
        b.wire(&req, "body", &w, "value").unwrap();
        b.wire(&req, "request", &respond, "request").unwrap();
        b.wire(&w, "out", &respond, "body").unwrap();
        let why = refused(&b.finish(Default::default()));
        assert!(why.contains("state.last = value"), "{why}");
    }

    #[test]
    fn each_node_knows_its_line() {
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.get(\"/x\", (req) => {\n  const n = req.params.id\n  return `${n} likes`\n})\n";
        let first = compile(src).unwrap();
        let (text, lines) = print_lines(Some("f"), &first.doc, &mut MapResolver::new(), &Names::new(), &first.names).unwrap();
        assert_eq!(text, src);
        let line_of = |leaf: &str| first.doc.nodes.iter().filter(|n| n.data.name == leaf).map(|n| lines[&n.id]).collect::<Vec<_>>();
        assert_eq!(line_of("request"), [5], "the request is the route's call");
        assert_eq!(line_of("field"), [6]);
        assert_eq!(line_of("as_text"), [7], "an inline node is its consumer's statement");
        assert_eq!(line_of("respond"), [7]);
        assert_eq!(line_of("concat"), [7]);
        // A route that only answers: every node on its line.
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.get(\"/x\", (req) => `${req.params.id} likes`)\n";
        let first = compile(src).unwrap();
        let (_, lines) = print_lines(Some("f"), &first.doc, &mut MapResolver::new(), &Names::new(), &first.names).unwrap();
        assert!(first.doc.nodes.iter().all(|n| lines[&n.id] == 5), "{lines:?}");
    }

    /// **Guards:** every step of every sample is on a line of the printed text.
    /// **Why:** explain reads what a line did by the steps on it, the roots first (those feeding
    /// no other step on it), and the editor links text and canvas by them: a record literal
    /// setting two fields after a spread (`{ ...found, state: "done", via }`) left its first
    /// field's step off its line, so that field's value (`"done"`) stood as a root and explain
    /// said the line gave it (found by R99's explain of a resumed run, 2026-11-19).
    #[test]
    fn every_samples_steps_each_have_a_line() {
        let mut wrong = Vec::new();
        for (name, src) in crate::lang::lower::tests::sample_texts() {
            let first = compile(src).unwrap_or_else(|e| panic!("{name}: {e}"));
            let (_, lines) = print_lines(Some(name), &first.doc, &mut MapResolver::new(), &Names::new(), &first.names).unwrap_or_else(|e| panic!("{name}: {e}"));
            // An answer the text leaves out has no line: a route of calls alone answering 204
            // (`answer`'s `nothing && calls_alone`, the fan-out sample's).
            // And the end a handler other than a route's gives its failure outside a `try` (S2 2f,
            // lower.rs `uncaught_exit`): no statement writes it, the failing line is its own, and
            // the run's record says what failed (explain's "failed outside a try").
            let end = |n: &Node| {
                (n.data.name == "respond" && n.param("status") == "204" && !first.doc.edges.iter().any(|w| w.target == n.id && w.target_handle.as_deref() == Some("body")))
                    || n.is_template("uncaught")
            };
            // And the `coalesce`s that join the failures such an end takes, where several steps
            // can fail outside a `try` (lower.rs `uncaught_failure`): they go with it (above,
            // "the failures it takes are on no line").
            let by_id: HashMap<&str, &Node> = first.doc.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
            let joins_for_end = |n: &Node| {
                let mut at = n;
                while at.data.name == "coalesce" {
                    let Some(next) = first.doc.edges.iter().find(|w| w.source == at.id).and_then(|w| by_id.get(w.target.as_str())) else { return false };
                    at = next;
                }
                !std::ptr::eq(at, n) && end(at)
            };
            let left_out = |n: &Node| end(n) || joins_for_end(n);
            // A wait's hold, which the text writes by order alone, is on no line, and must not
            // be: on the wait's line it would stand for what the wait gave (`wait_holds`).
            let holds = crate::lang::lower::wait_holds(&first.doc, &first.names);
            wrong.extend(first.doc.nodes.iter().filter(|n| !lines.contains_key(&n.id) && !left_out(n) && !holds.contains(n.id.as_str())).map(|n| format!("{name}: {} ({})", n.id, n.data.name)));
            wrong.extend(holds.iter().filter(|id| lines.contains_key(**id)).map(|id| format!("{name}: {id}, of a wait's hold, is on line {}", lines[*id])));
        }
        assert!(wrong.is_empty(), "{} steps on no line:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// **Guards:** an action that answers before its first wait prints back as written: a row of
    /// `if (test) return value` (or `return` alone) right above the wait, after what is written
    /// above the row, and past the wait what it sends, writes, tests and waits for again. The
    /// steps the returns add to the graph (the answer's choice, the hold, and what follows the wait
    /// kept to the returns not taken) print as the row, each on a line but the hold's. A
    /// `{ return v }` block is the same flow and prints in the plain form; the canvas alone (no
    /// names) prints the same flow back; a shape the row can't say is refused, naming the form.
    /// **Why:** the canvas, the step view, explain and both editors show a flow by its printed
    /// text. The printer had no return above a wait and refused such an action, so a flow the
    /// language takes had no text to show (R7, owner 2026-11-20: the plain form, shown as written).
    /// **If it fails:** a shape ts.rs gives the returns changed (`early_answers` names it), or the
    /// printer moved the row away from the wait.
    #[test]
    fn an_action_answering_before_its_wait_prints_back_as_written() {
        let text = |body: &str| {
            let state = if body.contains("state.") { "import state from \"state\"\n" } else { "" };
            let updates = if body.contains("updates.") { "import updates from \"channel:updates\"\n" } else { "" };
            format!("import {{ action, event, flow, route }} from \"holon\"\n{state}{updates}\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nroute.post(\"/start\", (req) => job(req.json).waiting)\n\nroute.post(\"/go/:token\", () => \"ok\", {{ resumes: \"go\" }})\n\nroute.post(\"/again/:token\", () => \"ok\", {{ resumes: \"again\" }})\n\nexport const job = action(async (order) => {{\n{body}}})\n")
        };
        let wait = "  const go = await event(\"go\", { expires: \"1d\" })\n";
        let rows = [
            ("a sure test", "  if (order.skip ?? false) return \"skipped\"\n"),
            ("an unsure test", "  if (order.amount > 100) return \"big\"\n"),
            ("two returns", "  if (order.skip ?? false) return \"skipped\"\n  if (order.amount > 100) return \"big\"\n"),
            ("a return alone", "  if (order.skip ?? false) return\n"),
            ("a record", "  if (order.skip ?? false) return { id: order.id, skipped: true }\n"),
            ("three, one alone", "  if (order.skip ?? false) return\n  if (order.amount > 100) return \"big\"\n  if (order.amount < 0) return { id: order.id, refused: true }\n"),
            ("a named test", "  const big = order.amount > 100\n  if (big) return \"big\"\n"),
        ];
        // How each comes back: as written, as the printer's form of it, or as the same flow.
        #[derive(Clone, Copy)]
        enum Back {
            Written,
            As(&'static str),
            Same,
        }
        let afters = [
            ("a send", "  updates.send({ sent: order.id })\n  return go.method\n", Back::Written),
            ("a write", "  state.last = order.id\n  return go.method\n", Back::Written),
            ("a branch", "  const guard = go.method === \"POST\" ? go : undefined\n  if (guard !== undefined) updates.send({ posted: order.id })\n  return go.method\n", Back::Written),
            ("a branch on two tests", "  const guard = go.method === \"POST\" && order.amount > 1 ? go : undefined\n  if (guard !== undefined) updates.send({ posted: order.id })\n  return go.method\n", Back::Written),
            // A branch past a wait prints as what its value waits for (`const guard = …`); with
            // returns above the wait it is the same flow all the same (ts.rs `trigger`). C11 left
            // it so: a return past the wait ties what follows it the same way, and `if (test)`
            // doesn't read back as that (`Block::branch_tie`).
            (
                "a plain branch",
                "  if (order.loud ?? false) {\n    updates.send({ loud: order.id })\n  }\n  return go.method\n",
                Back::As("  const guard = (order.loud ?? false) ? go : undefined\n  if (guard !== undefined) updates.send({ loud: order.id })\n  return go.method\n"),
            ),
            ("a write in a branch", "  if (order.loud ?? false) {\n    state.loud = order.id\n  }\n  return go.method\n", Back::Same),
            ("a second wait", "  const again = await event(\"again\", { expires: \"1d\" })\n  updates.send({ sent: order.id })\n  return again.method\n", Back::Written),
            ("the answer alone", "  return go.method\n", Back::Written),
        ];
        let aboves = [("nothing above", ""), ("a send above", "  updates.send({ got: order.id })\n"), ("a write above", "  state.first = order.id\n")];
        // Each case, its failures gathered, so one run names them all.
        let check = |case: &str, src: &str, back: Option<&str>| -> Result<(), String> {
            let l = compile(src).map_err(|e| format!("{case}: doesn't compile: {e}"))?;
            let resolve = |doc: &FlowDocument, names: &BTreeMap<String, String>| print(Some("f"), doc, &mut MapResolver::new(), &Names::new(), names);
            // Refused, with what it would have written: a text that reads back as another action.
            let unchecked = |names: &BTreeMap<String, String>| written(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), names).map_or_else(|e| e, |((t, ..), _, _)| t);
            let printed = resolve(&l.doc, &l.names).map_err(|e| format!("{case}: doesn't print: {e}\n{}", unchecked(&l.names)))?;
            // `back`: the text it prints as (the source, or the printer's form of it), or none
            // where any text that reads back as this very flow will do.
            match back {
                Some(back) if printed != back => return Err(format!("{case}: printed as it isn't written:\n{printed}")),
                Some(_) => {}
                None => {
                    let again = compile(&printed).map_err(|e| format!("{case}: prints what doesn't compile: {e}\n{printed}"))?;
                    if hash_of(&again.doc) != hash_of(&l.doc) {
                        return Err(format!("{case}: prints another flow:\n{printed}"));
                    }
                }
            }
            // Each step on a line of the text, but a wait's hold (`wait_holds`), on none.
            let (_, lines) = print_lines(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &l.names).map_err(|e| format!("{case}: {e}"))?;
            let holds = crate::lang::lower::wait_holds(&l.doc, &l.names);
            // And the end an action gives its failure outside a `try` (S2 2f), with the
            // `coalesce`s joining the failures it takes, on no line, as in every sample's
            // (`every_samples_steps_each_have_a_line`): `order.id` fails where `order` is
            // missing (stage 3 step 4).
            let by_id: HashMap<&str, &Node> = l.doc.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
            let uncaught_end = |n: &Node| {
                let mut at = n;
                while at.data.name == "coalesce" {
                    let Some(next) = l.doc.edges.iter().find(|w| w.source == at.id).and_then(|w| by_id.get(w.target.as_str())) else { return false };
                    at = next;
                }
                at.is_template("uncaught")
            };
            let off: Vec<String> = l.doc.nodes.iter().filter(|n| !uncaught_end(n) && lines.contains_key(&n.id) == holds.contains(n.id.as_str())).map(|n| format!("{} ({})", n.id, n.data.name)).collect();
            if !off.is_empty() {
                return Err(format!("{case}: steps off their line, or a hold on one: {off:?}"));
            }
            // The canvas alone, its names gone, prints the same flow.
            let bare = resolve(&l.doc, &BTreeMap::new()).map_err(|e| format!("{case}: without its names, doesn't print: {e}\n{}", unchecked(&BTreeMap::new())))?;
            let back = compile(&bare).map_err(|e| format!("{case}: without its names, prints what doesn't compile: {e}\n{bare}"))?;
            if hash_of(&back.doc) != hash_of(&l.doc) {
                return Err(format!("{case}: without its names, prints another flow:\n{bare}"));
            }
            Ok(())
        };
        let mut wrong = Vec::new();
        for (above_case, above) in aboves {
            for (after_case, after, back) in afters {
                for (row_case, row) in std::iter::once(("without a return", "")).chain(rows) {
                    let src = text(&format!("{above}{row}{wait}{after}"));
                    let back = match back {
                        Back::Written => Some(src.clone()),
                        Back::As(form) => Some(text(&format!("{above}{row}{wait}{form}"))),
                        Back::Same => None,
                    };
                    wrong.extend(check(&format!("{row_case}, {above_case}, then {after_case}"), &src, back.as_deref()).err());
                }
            }
        }
        // A test the text names and reads again, and one written out twice: each as written.
        let own = [
            ("a named test read again past the wait", format!("  const big = order.amount > 100\n  if (big) return \"needs review\"\n{wait}  return {{ big, method: go.method }}\n"), true),
            ("a named test read in a branch past the wait", format!("  const big = order.amount > 100\n  if (big) return \"needs review\"\n{wait}  if (big) {{\n    updates.send({{ big: order.id }})\n  }}\n  return go.method\n"), false),
            ("a named test read above the row too", format!("  const big = order.amount > 100\n  updates.send({{ big }})\n  if (big) return \"big\"\n{wait}  return go.method\n"), true),
            ("the same test written twice", format!("  if (order.amount > 100) return \"big\"\n{wait}  return {{ big: order.amount > 100, method: go.method }}\n"), true),
        ];
        for (case, body, as_written) in &own {
            let src = text(body);
            wrong.extend(check(case, &src, as_written.then_some(src.as_str())).err());
        }
        assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), aboves.len() * afters.len() * (rows.len() + 1) + own.len(), wrong.join("\n\n"));
        // `{ return v }` is the same flow, written in the plain form.
        let plain = text(&format!("  if (order.skip ?? false) return \"skipped\"\n{wait}  return go.method\n"));
        let block = text(&format!("  if (order.skip ?? false) {{\n    return \"skipped\"\n  }}\n{wait}  return go.method\n"));
        let (p, b) = (compile(&plain).unwrap(), compile(&block).unwrap_or_else(|e| panic!("the block: {e}")));
        assert_eq!(hash_of(&b.doc), hash_of(&p.doc), "a block holding the return alone is the same flow");
        assert_eq!(printed(Some("f"), &b.doc, &b.names), plain, "and prints in the plain form");
        // Mutants: the answer's choice turned round, and a test read again past the wait, are
        // shapes the row can't say: refused, naming the form the text writes.
        let src = text(&format!("  if (order.skip ?? false) return \"skipped\"\n{wait}  updates.send({{ sent: order.id }})\n  return go.method\n"));
        let l = compile(&src).unwrap();
        let respond = l.doc.nodes.iter().find(|n| n.is_template("respond") && l.doc.edges.iter().any(|w| w.target == n.id && l.doc.nodes.iter().any(|a| a.id == w.source && a.is_template("action")))).expect("the action's answer");
        let into = |doc: &FlowDocument, to: &str, input: &str| doc.edges.iter().find(|w| w.target == to && w.input() == input).map(|w| w.source.clone()).expect("wired");
        let choice = into(&l.doc, &respond.id, "body");
        let mut turned = l.doc.clone();
        for w in turned.edges.iter_mut().filter(|w| w.target == choice) {
            w.target_handle = Some(if w.input() == "a" { "b".into() } else { "a".into() });
        }
        let test = into(&l.doc, &into(&l.doc, &choice, "a"), "cond");
        let send = l.doc.nodes.iter().find(|n| n.data.name == "channel_send").expect("the send");
        let mut read_again = l.doc.clone();
        // The send's hold to the returns not taken, past the chain's holds on it
        // (`when(has_value(link), …)`): `order.id` in what it sends can fail (stage 3 step 4).
        let mut trigger = into(&l.doc, &send.id, "trigger");
        let leaf_of = |id: &str| l.doc.nodes.iter().find(|n| n.id == id).map(|n| n.data.name.clone()).unwrap_or_default();
        while leaf_of(&trigger) == "guard" && leaf_of(&into(&l.doc, &trigger, "cond")) == "has_value" {
            trigger = into(&l.doc, &trigger, "value");
        }
        for w in read_again.edges.iter_mut().filter(|w| w.target == trigger && w.input() == "cond") {
            w.source = test.clone();
            w.source_handle = Some("out".into());
        }
        for (case, doc) in [("turned round", turned), ("its test read again", read_again)] {
            let why = print(Some("f"), &doc, &mut MapResolver::new(), &Names::new(), &l.names).expect_err(case);
            assert!(why.starts_with("action job answers before its first wait in a shape the text can't write") && why.ends_with("the text writes it as if (test) return value, right above the wait"), "{case}: {why}");
        }
    }

    #[test]
    fn literals_quote_and_duration_as_written() {
        assert_eq!(quote("a \"b\" ${c}\n"), "\"a \\\"b\\\" ${c}\\n\"");
        assert_eq!(template_text("a `b` ${c} $d\n"), "a \\`b\\` \\${c} $d\\n");
        assert_eq!(duration(86400), "1d");
        assert_eq!(duration(300), "5m");
        assert_eq!(duration(45), "45s");
        // Keys sorted, as the lowering writes a literal: that is the text that writes back the same.
        assert_eq!(json_literal("{\"done\":false,\"k\":[1,\"x\"]}"), Some("{ done: false, k: [1, \"x\"] }".into()));
        assert_eq!(json_literal("{\"k\": 1}"), None, "a text that doesn't write back the same stays a const");
        assert_eq!(json_literal("{\"k\":[1,\"x\"],\"done\":false}"), None, "unsorted keys don't either");
        assert_eq!(json_literal("{\"k\":null}"), None, "TypeScript has no null here");
        for (text, number) in [
            ("1", true),
            ("-2.5", true),
            ("1000", true),
            ("0.5", true),
            ("1e+21", true),
            ("1.5e-7", true),
            ("1e3", false),
            (".5", false),
            ("0.10", false),
            ("1.", false),
            ("-0", false),
            ("+1", false),
            ("007", false),
            ("Infinity", false),
            ("x", false),
            ("", false),
        ] {
            assert_eq!(is_number(text), number, "{text}");
        }
        assert_eq!(optional_secret("SecretRead(\"receipt_key\")"), Some("receipt_key"));
        assert_eq!(optional_secret("SecretRead(\"a key\")"), None);
        assert_eq!(optional_secret("HttpRequest(\"h\")"), None);
        // A TypeScript name and the lowering's: `json` is known there as `json_`.
        assert_eq!(local_name("json"), "json_");
        assert_eq!(ts_name("json_"), "json");
        assert_eq!(ts_name("total"), "total");
    }

    /// A match bound to a name prints as a `let` given its value in each case of a `switch`; one
    /// a route answers, as a `switch` whose cases return; the guards it lowers to, written by
    /// hand, print as the switch they are.
    #[test]
    fn a_match_prints_back_as_a_switch() {
        let route = "\n\nroute.post(\"/x\", (req) => pick(req.json.op, req.json.v))\n";
        prints_back(&format!(
            "import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nfunction pick(op, v) {{\n  let r\n  switch (op) {{\n    case \"inv\":\n      r = 1 / v\n      break\n    case \"neg\":\n    case \"minus\":\n      r = 0 - v\n      break\n    default:\n      r = v\n  }}\n  return r\n}}{route}"
        ));
        // A calculation in a case or the default, a step that can fail (stage 3 step 6), is
        // written in its case, made only where the case is taken (ts.rs `place_in_arms`): bound on a
        // line of its own and tied to the case, it was written above the switch in an `if` of
        // its own.
        prints_back(&format!(
            "import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nfunction pick(op, v) {{\n  let r\n  switch (op) {{\n    case \"inv\":\n      r = 1 / v\n      break\n    default:\n      r = v * 2\n  }}\n  return r\n}}{route}"
        ));
        // By hand, the first that arrived (`coalesce`); a chain of `??` reads each through
        // `drop_null`, a null counting as missing, which a switch's case doesn't.
        let text = reprinted(&format!(
            "import {{ coalesce, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nfunction pick(op, v) {{\n  return coalesce(op === \"inv\" ? 1 / v : undefined, op === \"neg\" ? 0 - v : undefined)\n}}{route}"
        ));
        assert!(text.contains("  switch (op) {\n    case \"inv\":\n      picked = 1 / v\n      break\n    case \"neg\":\n      picked = 0 - v\n  }\n  return { out: picked }\n"), "{text}");
        prints_back(
            "import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/x\", (req) => {\n  switch (req.json.op) {\n    case \"a\":\n      return 1 ?? status(400)\n    default:\n      return 2 ?? status(400)\n  }\n})\n",
        );
        // Below a row of returns, cases that return a calculation that can fail, each tied to its
        // case (stage 3 step 6), and `return status(400)` past them: the status is chosen case by
        // case beside the answer, and the switch is written with its own returns
        // (`status_beside`). Written as two switches, one assigning the answer and one its
        // status, the calculations read back tied otherwise, and the compile refused the text.
        let text = reprinted(
            "import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/x\", (req) => {\n  if (req.json === undefined) return status(400)\n  const a = req.json.a\n  const b = req.json.b\n  switch (req.json.op) {\n    case \"add\":\n      return a + b\n    case \"less\":\n      return a < b\n  }\n  return status(400)\n})\n",
        );
        assert!(text.contains("  switch (op) {\n    case \"add\":\n      return a + b\n    case \"less\":\n      return a < b\n    default:\n      return status(400)\n  }\n"), "{text}");
        // A subject the comparisons alone use folds in; one used elsewhere keeps its name.
        prints_back(
            "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/x\", (req) => {\n  const op = req.json.op\n  let n\n  switch (op) {\n    case \"a\":\n      n = 1\n      break\n    case \"b\":\n      n = 2\n  }\n  return { op, n }\n})\n",
        );
    }

    /// What isn't the exact shape prints as the expressions it is, never as a `switch`.
    #[test]
    fn near_misses_of_a_match_print_as_what_they_are() {
        // A guard that falls back to another isn't a ternary either (its else isn't guarded by the
        // first's condition failing): it stays the `??` it is.
        for (body, want) in [
            // Two subjects.
            ("(op === \"a\" ? 1 : undefined) ?? (v === \"b\" ? 2 : undefined)", "(op === \"a\" ? 1 : undefined) ?? (v === \"b\" ? 2 : undefined)"),
            // The pattern on the left.
            ("(\"a\" === op ? v : undefined) ?? (op === \"b\" ? 2 : undefined)", "(\"a\" === op ? v : undefined) ?? (op === \"b\" ? 2 : undefined)"),
            // A ternary, its else not guarded by a pattern.
            ("op === \"a\" ? 1 : v", "op === \"a\" ? 1 : v"),
            // One arm alone.
            ("op === \"a\" ? v : undefined", "op === \"a\" ? v : undefined"),
            // A pattern that isn't a literal.
            ("(op === v ? 1 : undefined) ?? (op === \"b\" ? 2 : undefined)", "(op === v ? 1 : undefined) ?? (op === \"b\" ? 2 : undefined)"),
            // Ternaries chained.
            ("op === \"a\" ? 1 : op === \"b\" ? v : 3", "op === \"a\" ? 1 : op === \"b\" ? v : 3"),
        ] {
            let src = format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nfunction pick(op, v) {{\n  return {body}\n}}\n\nroute.post(\"/x\", (req) => pick(req.json.op, req.json.v))\n");
            let text = reprinted(&src);
            assert!(text.contains(&format!("  return {want}\n}}")), "{body}:\n{text}");
        }
    }

    /// The sample named by HOLON_DUMP, printed: `cargo test dump -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dump() {
        let name = std::env::var("HOLON_DUMP").unwrap_or_default();
        let s = samples::sample(&name).unwrap();
        let first = compile(s.text).unwrap();
        println!("{}", print(Some(&name), &first.doc, &mut MapResolver::new(), &Names::new(), &first.names).unwrap_or_else(|e| e));
    }

    /// What the read-back check costs a canvas's print (S2 2d): the three largest samples printed
    /// as before it (written, and read back only for an action with a row of returns) and with it
    /// (print_lines), the middle of eleven each. A measure, not a check: `--ignored --nocapture`,
    /// in release.
    #[test]
    #[ignore]
    fn what_the_read_back_costs() {
        let mut largest: Vec<&samples::Sample> = samples::samples().iter().collect();
        largest.sort_by_key(|s| std::cmp::Reverse(s.text.len()));
        let middle = |f: &dyn Fn()| {
            let mut ms: Vec<f64> = (0..11)
                .map(|_| {
                    let at = std::time::Instant::now();
                    f();
                    at.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            ms[5]
        };
        for s in largest.iter().take(3) {
            let l = crate::lang::ts::compile(s.text).unwrap();
            let before = middle(&|| {
                let ((text, _, early), _, _) = written(Some(s.name), &l.doc, &mut MapResolver::new(), &Names::new(), &l.names).unwrap();
                if !early.is_empty() {
                    drop(crate::lang::ts::compile(&text));
                }
            });
            let after = middle(&|| drop(print_lines(Some(s.name), &l.doc, &mut MapResolver::new(), &Names::new(), &l.names).unwrap()));
            println!("{} ({} bytes): before {before:.1} ms, with the read-back {after:.1} ms", s.name, s.text.len());
        }
    }

    /// **Guards:** a route's early returns print back as written (stage 3 step 4b): a row of `if
    /// (test) return answer` above the rest, whatever is below it (a read, a write, two calls, a
    /// `switch` whose cases return, a store's read among them, a `?:`, a read in the last
    /// `return`), the answer as each return says it (a status alone, a status and a body, a value);
    /// what is below prints as it does with no return above it. So do two rows with reads between
    /// them, the second's test reading one (alone or beside a read on either side of its `&&`). The
    /// canvas alone (no names) prints the same flow back, with the row but where `ALONE_NO_ROW`
    /// says. **Why:** since stage 3 step 4 every read past a return is tied to the returns not
    /// taken, and the printer wrote such a route as the guards of that branch (`const not =
    /// !has_value(req.json)`, `if (guard !== undefined) { title = req.json.title }`): the same
    /// flow, but no one's text, shown by the canvas, explain and both editors; a switch answering
    /// below it was refused. And since step 6 a calculation can fail: reads between two rows above
    /// a `switch` that calculates were refused (the gap the stage's step 6 found). **If it fails:**
    /// a shape ts.rs gives a route's returns changed (`early_answers` with `rest`), or the
    /// printer's form of a line below them did, or the order it writes the steps above a row in
    /// (`above_the_wait`).
    #[test]
    fn a_routes_early_returns_print_back_as_written() {
        let rows = [
            ("no return", ""),
            ("a status alone", "  if (!has_value(req.json)) return status(400)\n"),
            ("a status and a body", "  if (!has_value(req.json)) return status(400, { error: \"no body\" })\n"),
            ("a value", "  if (req.params.k === \"x\") return \"stopped\"\n"),
            ("two", "  if (!has_value(req.json)) return status(400)\n  if (req.params.k === \"x\") return status(409, { error: \"taken\" })\n"),
            // Its test a read that can fail (no body): what is below it is reached past that read,
            // through the chain's hold.
            ("a test that can fail", "  if (req.json.d) return \"stopped\"\n"),
        ];
        // Each below the row, as written and, where the printer writes it otherwise with no
        // return above it too, as it prints. A switch's subject and a key it reads are bound.
        let rests: [(&str, &str, Option<&str>); 6] = [
            ("a read", "  const title = req.json.title\n  return { title }\n", None),
            ("a write", "  notes[req.params.k] = req.json.v\n  return { saved: req.params.k }\n", None),
            ("two calls", "  notes.put(\"a\", 1)\n  notes.put(\"b\", 2)\n  return 1\n", None),
            (
                "a switch",
                "  switch (req.json.k) {\n    case \"a\":\n      return req.json.v\n    case \"b\":\n      return notes[req.params.k]\n    default:\n      return 3\n  }\n",
                Some("  const k = req.json.k\n  const k_2 = req.params.k\n  switch (k) {\n    case \"a\":\n      return req.json.v\n    case \"b\":\n      return notes[k_2]\n    default:\n      return 3\n  }\n"),
            ),
            ("a ?:", "  const card = req.json.v ? { v: req.json.w } : undefined\n  return card\n", None),
            ("a read in the return", "  return { total: req.json.a + 1 }\n", None),
        ];
        // Printed with no names, a `?:` whose test is a read, below a row, is written in the
        // printer's older form of a route's returns (each line in a branch of `const guard`),
        // the same flow: the read on a line of its own past the row leaves the `?:`'s test no
        // longer written once in place.
        const ALONE_NO_ROW: &[&str] = &["a ?:"];
        let text = |body: &str| {
            let mut holon: Vec<&str> = vec!["flow"];
            if body.contains("has_value(") {
                holon.push("has_value");
            }
            holon.push("route");
            if body.contains("status(") {
                holon.push("status");
            }
            let notes = if body.contains("notes") { "import notes from \"collection:notes\"\n" } else { "" };
            format!("import {{ {} }} from \"holon\"\n{notes}\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nroute.post(\"/r/:k\", (req) => {{\n{body}}})\n", holon.join(", "))
        };
        let mut wrong = Vec::new();
        for (row, above) in rows {
            for (rest, below, printed) in rests {
                let (src, case) = (text(&format!("{above}{below}")), format!("{row}, {rest}"));
                let l = match compile(&src) {
                    Ok(l) => l,
                    Err(e) => {
                        wrong.push(format!("{case}: doesn't compile: {e}\n{src}"));
                        continue;
                    }
                };
                let alone = print(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &BTreeMap::new());
                match print(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &l.names) {
                    // With no return, what is below it prints as the printer writes it.
                    Ok(_) if above.is_empty() => {}
                    Ok(t) if t == text(&format!("{above}{}", printed.unwrap_or(below))) => {}
                    Ok(t) => wrong.push(format!("{case}: printed otherwise:\n{t}\nwritten:\n{src}")),
                    Err(e) => wrong.push(format!("{case}: refused: {e}")),
                }
                match alone {
                    Ok(t) => {
                        let back = compile(&t).map(|b| hash_of(&b.doc));
                        if back.as_ref().ok() != Some(&hash_of(&l.doc)) {
                            wrong.push(format!("{case}: the canvas alone prints another flow ({:?}):\n{t}", back.err()));
                        }
                        let rowed = t.lines().any(|line| line.starts_with("  if (") && line.contains(") return "));
                        if !above.is_empty() && rowed == ALONE_NO_ROW.contains(&rest) {
                            wrong.push(format!("{case}: the canvas alone prints {} row:\n{t}", if rowed { "a" } else { "no" }));
                        }
                    }
                    Err(e) => wrong.push(format!("{case}: the canvas alone is refused: {e}")),
                }
            }
        }
        // Two rows with reads between them, above a `switch` whose cases can fail (stage 3 step
        // 6): the second's test reads one of them, alone or on either side of its `&&`. Each read
        // keeps its place on the chain of the steps that can fail, above the row past it (the
        // printer wrote `b` above `a`, and `a` past the row in a `finally`: another flow); a read
        // on the right of the `&&` is reached where the row is (it dropped the rows).
        let switch = "  const k = req.json.k\n  switch (k) {\n    case \"add\":\n      return a + b\n    case \"div\":\n      return a / b\n    default:\n      return 3\n  }\n";
        let first = "  if (req.json.a === 1) return status(400)\n";
        let wholes = [
            ("reads between two rows, the second's test reading one", format!("{first}  const a = req.json.a\n  const b = req.json.b\n  if (b === 0) return status(409)\n{switch}")),
            ("reads between two rows, one left of the second's &&", format!("{first}  const a = req.json.a\n  const b = req.json.b\n  if (req.json.k === \"div\" && b === 0) return status(409)\n{switch}")),
            ("reads between two rows, a read right of the second's &&", format!("{first}  const a = req.json.a\n  const b = req.json.b\n  if (b === 0 && req.json.k === \"div\") return status(409)\n{switch}")),
            ("a read right of the second row's &&", format!("{first}  const b = req.json.b\n  if (b === 0 && req.json.k === \"div\") return status(409)\n  return b\n")),
        ];
        for (case, body) in &wholes {
            let src = text(body);
            let l = match compile(&src) {
                Ok(l) => l,
                Err(e) => {
                    wrong.push(format!("{case}: doesn't compile: {e}\n{src}"));
                    continue;
                }
            };
            match print(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &l.names) {
                Ok(t) if t == src => {}
                Ok(t) => wrong.push(format!("{case}: printed otherwise:\n{t}\nwritten:\n{src}")),
                Err(e) => wrong.push(format!("{case}: refused: {e}")),
            }
            match print(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &BTreeMap::new()) {
                Ok(t) if compile(&t).map(|b| hash_of(&b.doc)).ok() != Some(hash_of(&l.doc)) => wrong.push(format!("{case}: the canvas alone prints another flow:\n{t}")),
                Ok(t) if !t.lines().any(|line| line.starts_with("  if (") && line.contains(") return ")) => wrong.push(format!("{case}: the canvas alone prints no row:\n{t}")),
                Ok(_) => {}
                Err(e) => wrong.push(format!("{case}: the canvas alone is refused: {e}")),
            }
        }
        assert!(wrong.is_empty(), "{} of {}:\n\n{}", wrong.len(), rows.len() * rests.len() + wholes.len(), wrong.join("\n\n"));
    }

    /// Whether a handler's returns are written as rows is its own: one route whose rows read back
    /// as another flow is written without them, and the others keep theirs. A switch's returns past
    /// a row whose test reads a part that can fail are written by rows alone, so a flow of many
    /// routes, one of them so, isn't refused for another's (the route grid's whole flow, stage 3
    /// step 4b).
    #[test]
    fn a_routes_rows_are_its_own() {
        let src = "import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/a/:k\", (req) => {\n  if (req.params.k === \"x\") return \"stopped\"\n  const card = req.json.v ? { v: req.json.w } : undefined\n  return card\n})\n\nroute.post(\"/b\", (req) => {\n  if (req.json.d) return \"stopped\"\n  switch (req.json.k) {\n    case \"a\":\n      return notes[\"k\"]\n    default:\n      return \"no\"\n  }\n})\n";
        let l = compile(src).expect("it compiles");
        // Printed with no names, the first route's rows read back otherwise (`ALONE_NO_ROW`'s `?:`
        // on a read): it is written as the printer wrote returns before rows.
        let t = print(Some("f"), &l.doc, &mut MapResolver::new(), &Names::new(), &BTreeMap::new()).expect("printed");
        let back = compile(&t).map(|b| hash_of(&b.doc));
        assert!(back.as_ref().ok() == Some(&hash_of(&l.doc)), "another flow ({:?}):\n{t}", back.as_ref().err());
        let (a, b) = t.split_once("route.post(\"/b\"").expect("both routes");
        assert!(!a.lines().any(|line| line.starts_with("  if (") && line.contains(") return ")), "the first route keeps rows that misread:\n{t}");
        assert!(b.lines().any(|line| line.starts_with("  if (") && line.contains(") return ")), "the second route lost its row:\n{t}");
    }
}
