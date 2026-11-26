//! The printer ends on any graph a canvas can hold: given a flow whose steps a person rewired, it
//! gives a text or a refusal, in bounded time, never a print without end.
//!
//! **Guards:** every sample, and the canvas pieces of S2's examples, each rewired as a person
//! moves wires beside a step that can fail: each step tied past something (a step that can fail,
//! an `if`) moved onto what its handler starts with, one at a time and two at a time. Each print
//! returns within its bound; a text it gives reads back as the canvas's own flow, never another.
//!
//! **Why:** S2 2b's printer wrapped two independent pieces (a parse and its send, twice, side by
//! side) in a `try` again and again until memory ran out (piece-examples, example 3, 2026-11-26),
//! and the editor prints a canvas through the same printer: one rewired canvas would hang it.
//!
//! **If it fails:** "didn't end" names a sample and the steps moved: the printer loops on that
//! shape; "another flow" names a text the printer wrote that reads as a flow other than the
//! canvas's, a wrong text, to be written as the canvas's flow or refused.

use std::sync::mpsc;
use std::time::Duration;

use holon_author::builder::FlowDocument;
use holon_author::canvas::PlacedBody;
use holon_author::lang::{compile, print, ts};

/// How long one print may take: a minute, as every test's wait for what is to come (the sweep in
/// holon's tests holds it), far above what any print takes (a few milliseconds). A print without
/// end fails here, or by exhausting memory before it.
const BOUND: Duration = Duration::from_secs(60);

/// A step a person moves, with what it moves onto: the trigger's source node and output.
type Move = (String, (String, Option<String>));

fn unit_of(doc: &FlowDocument) -> Option<String> {
    let mut store = holon_core::MapResolver::new();
    holon_author::text::restore(doc, &mut store, &holon_author::composites::Names::new());
    let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
    holon_author::flow::flow_unit(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).ok().map(|h| format!("{h:?}"))
}

/// The steps a person can move beside a step that can fail: each with a trigger tied past
/// something (a guard), with what its handler starts with, the guards' first value followed down.
fn movable(doc: &FlowDocument) -> Vec<Move> {
    let into = |to: &str, input: &str| doc.edges.iter().find(|w| w.target == to && w.input() == input);
    let guard = |id: &str| doc.nodes.iter().any(|n| n.id == id && n.data.body == PlacedBody::Primitive && n.data.name == "guard");
    let mut out = Vec::new();
    // A link past a step that can fail: `guard(!has_value(failed), reach)`.
    let leaf = |id: &str, name: &str| doc.nodes.iter().any(|n| n.id == id && n.data.body == PlacedBody::Primitive && n.data.name == name);
    let links: Vec<&str> = doc
        .nodes
        .iter()
        .filter(|g| guard(&g.id) && into(&g.id, "cond").is_some_and(|c| leaf(&c.source, "not") && into(&c.source, "v").is_some_and(|h| leaf(&h.source, "has_value") && into(&h.source, "value").is_some_and(|v| v.output() == holon_core::FAILED))))
        .map(|g| g.id.as_str())
        .collect();
    for n in &doc.nodes {
        let Some(w) = into(&n.id, "trigger") else { continue };
        if !guard(&w.source) {
            // And the other way: a step its handler's start triggers moved past each link.
            // Not onto one past the step itself, which would make a loop no canvas runs.
            if doc.nodes.iter().any(|h| h.id == w.source && h.data.body == PlacedBody::Template) {
                let (mut below, mut todo) = (std::collections::HashSet::new(), vec![n.id.as_str()]);
                while let Some(at) = todo.pop() {
                    for e in doc.edges.iter().filter(|e| e.source == at) {
                        if below.insert(e.target.as_str()) {
                            todo.push(e.target.as_str());
                        }
                    }
                }
                out.extend(links.iter().filter(|l| !below.contains(*l)).map(|l| (n.id.clone(), (l.to_string(), Some("out".to_string())))));
            }
            continue;
        }
        let (mut at, mut handle) = (w.source.clone(), w.source_handle.clone());
        let mut hops = 0;
        while guard(&at) && hops < 64 {
            let Some(v) = into(&at, "value") else { break };
            (at, handle) = (v.source.clone(), v.source_handle.clone());
            hops += 1;
        }
        if !guard(&at) {
            out.push((n.id.clone(), (at, handle)));
        }
    }
    out
}

fn moved(doc: &FlowDocument, moves: &[&Move]) -> FlowDocument {
    let mut canvas = doc.clone();
    for (id, (to, handle)) in moves {
        for w in canvas.edges.iter_mut().filter(|w| w.target == *id && w.input() == "trigger") {
            w.source = to.clone();
            w.source_handle = handle.clone();
        }
    }
    canvas
}

/// The canvas pieces of S2's examples (piece-examples, 2026-11-26), as texts to rewire.
const PIECES: &[&str] = &[
    "route.post(\"/go\", (req) => {\n  const a = JSON.parse(req.json.a)\n  audit.send({ a })\n  const b = JSON.parse(req.json.b)\n  other.send({ b })\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const p = JSON.parse(req.json.text)\n    audit.send({ after: 1 })\n  }\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  const p = JSON.parse(req.json.text)\n  state.got = p\n  audit.send({ after: 1 })\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  const a = JSON.parse(req.json.a)\n  const b = JSON.parse(req.json.b)\n  audit.send({ after: 1 })\n  return \"end\"\n})\n",
    "every(\"1h\", () => {\n  const p = JSON.parse(state.text)\n  state.got = p\n  state.ticked = 1\n})\n",
    "export const pay = action((input) => {\n  const p = JSON.parse(input.text)\n  audit.send({ after: 1 })\n  state.paid = p\n  return \"done\"\n})\n",
    "function read(t) {\n  const p = JSON.parse(t)\n  return p\n}\n\nroute.post(\"/go\", (req) => {\n  const got = read(req.json.text)\n  audit.send({ after: 1 })\n  const again = read(req.json.more)\n  other.send({ again })\n  return got\n})\n",
];

#[test]
fn the_printer_ends_on_every_rewired_canvas() {
    let head = "import { action, every, flow, route } from \"holon\"\nimport state from \"state\"\nimport audit from \"channel:audit\"\nimport other from \"channel:other\"\n\nflow(\"pieces\", { port: 19700 })\n\n";
    let mut texts: Vec<(String, String)> = holon_author::samples::samples().iter().map(|s| (s.name.to_string(), s.text.to_string())).collect();
    texts.extend(PIECES.iter().enumerate().map(|(i, p)| (format!("piece {}", i + 1), format!("{head}{p}"))));
    // And the round trip's own cases (tests/agree).
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agree");
    let mut files: Vec<_> = std::fs::read_dir(&dir).expect("tests/agree").filter_map(|e| e.ok()).map(|e| e.path()).collect();
    files.sort();
    texts.extend(files.iter().map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(p).expect("a case").replace("\r\n", "\n"))));
    let (mut prints, mut written, mut refused) = (0, 0, 0);
    let (mut wrong, mut texts_of): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (name, text) in &texts {
        let l = ts::compile(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let steps = movable(&l.doc);
        let mut shapes: Vec<Vec<&Move>> = steps.iter().map(|s| vec![s]).collect();
        for i in 0..steps.len() {
            for j in [i + 1, i + 2] {
                if j < steps.len() {
                    shapes.push(vec![&steps[i], &steps[j]]);
                }
            }
        }
        for shape in shapes {
            let canvas = moved(&l.doc, &shape);
            let what = shape.iter().map(|(id, (to, _))| format!("{id} (onto {to})")).collect::<Vec<_>>().join(" and ");
            let (tx, rx) = mpsc::channel();
            let (doc, names, flow) = (canvas.clone(), l.names.clone(), l.name.clone());
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn(move || {
                    let _ = tx.send(print(flow.as_deref(), &doc, &mut holon_core::MapResolver::new(), &Default::default(), &names));
                })
                .expect("a thread");
            prints += 1;
            match rx.recv_timeout(BOUND) {
                Err(_) => panic!("{name}, {what} moved: the print didn't end within {BOUND:?}"),
                Ok(Err(_)) => refused += 1,
                Ok(Ok(out)) => {
                    written += 1;
                    // A text it gives is the canvas's flow: read back, the same unit.
                    let back = compile(&out).ok().map(|b| unit_of(&b.doc));
                    if back != Some(unit_of(&canvas)) {
                        wrong.push(format!("{name}, {what}"));
                        texts_of.push(format!("{name}, {what}: another flow:\n{out}"));
                    }
                }
            }
        }
    }
    println!("{prints} prints of rewired canvases: {written} written, {refused} refused, {} another flow", wrong.len());
    assert!(prints > 100, "too few shapes to hold anything: {prints}");
    // The texts that read as another flow are owed by name, each to be struck when it reads as
    // the canvas's flow or is refused: a new one fails, as does one no longer written so.
    let new: Vec<&String> = texts_of.iter().zip(&wrong).filter(|(_, w)| !ANOTHER_FLOW.contains(&w.as_str())).map(|(t, _)| t).collect();
    let struck: Vec<&&str> = ANOTHER_FLOW.iter().filter(|k| !wrong.iter().any(|w| w == *k)).collect();
    assert!(new.is_empty(), "{}\n\n{} new texts read as another flow", new.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n\n"), new.len());
    assert!(struck.is_empty(), "no longer written as another flow: strike them from ANOTHER_FLOW: {struck:?}");
}

/// Canvases rewired here whose printed text reads as another flow: owed (2b2, 2026-11-26). Each
/// moves a step that the canvas held in a branch or past a wait out of it, or a step onto the
/// chain past a step that can fail in a branch, and the text writes the step where the canvas's
/// graph isn't: a wrong text, to be written as the canvas's flow or refused. All but the two
/// marked were written so before S2 2b too (at fe033277, by the same sweep); the two came with
/// 2b, which puts a chain in actions and calls.
const ANOTHER_FLOW: &[&str] = &[
    "cache-aside, http_request-4 (onto request-0)",
    "cache-aside, json_parse-6 (onto request-0)",
    "client-credentials, json_parse-29 (onto request-0)",
    // 2b.
    "client-credentials, http_request-19 (onto guard-22) and json_parse-29 (onto request-0)",
    "early-answer-above-wait.holon.ts, channel_send-16 (onto await-3)",
    "refund-review, store_write-38 (onto await-20)",
    // 2b.
    "trading-bot, collection_put-156 (onto guard-163)",
];
