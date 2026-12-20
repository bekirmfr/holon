//! The printer ends on any graph a canvas can hold: given a flow whose steps a person rewired, it
//! gives a text or a refusal, in bounded time, never a print without end.
//!
//! **Marks:** docs/LANGUAGE.md#11; docs/LANGUAGE.md#10
//!
//! **Guards:** every sample, and the canvas pieces of S2's examples, each rewired as a person
//! moves wires beside a step that can fail: each step tied past something (a step that can fail,
//! an `if`) moved onto what its handler starts with, one at a time and two at a time. Each print
//! returns within its bound; a text it gives reads back as the canvas's own flow, never another
//! (one that would is refused, by the printer's own read-back, and counted).
//!
//! **Why:** S2 2b's printer wrapped two independent pieces (a parse and its send, twice, side by
//! side) in a `try` again and again until memory ran out (piece-examples, example 3, 2026-11-26),
//! and the editor prints a canvas through the same printer: one rewired canvas would hang it.
//!
//! **If it fails:** "didn't end" names a sample and the steps moved: the printer loops on that
//! shape; "another flow" names a text the printer wrote that reads as a flow other than the
//! canvas's, a wrong text past the printer's read-back (print.rs same_flow).

use std::sync::mpsc;
use std::time::Duration;

use holon_author::builder::FlowDocument;
use holon_author::canvas::PlacedBody;
use holon_author::lang::{compile, print, ts};

/// How long one print may take: a minute, as every test's wait for what is to come (the sweep in
/// holon's tests holds it), far above what any print takes (a few milliseconds). A print without
/// end fails here, or by exhausting memory before it.
const BOUND: Duration = Duration::from_secs(60);

/// How many times each canvas is printed: each print seeds its maps afresh, so a print that
/// depends on a map's order differs across them (S2 2h: one in 20 prints of the canvas of
/// `STEADY`'s first text gave its text, the rest a refusal).
const TIMES: usize = 8;

/// Texts whose canvas one print walked in a map's order (S2 2h), printed `TIMES` times with the
/// others. A `?:` whose arm awaits another flow's action, its test a step that can fail: the
/// call's value and its failure are both read, and which read the printer took for its one use
/// (print.rs `lands_in_a_branch`) was the map's to say.
const STEADY: &[(&str, &str)] = &[(
    "an arm awaiting a call, its test a step that can fail",
    "import { flow, route } from \"holon\"\nimport { pay } from \"flow:payments\"\n\nflow(\"till\", { deployment: { port: 19701 } })\n\nroute.post(\"/d\", async (req) => {\n  const got = (JSON.parse(req.body) ?? true) ? await pay({ text: \"3\" }) : \"no\"\n  return \"d\"\n})\n",
)];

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

/// A step that can fail in each place a text can put one below another line or another such
/// step, `S(…)` standing for the step: in an `if` with a line below it, inside the `if` and after;
/// second, under an `if`, past a first; in a branch of `?:` past a first; past a wait, in a
/// branch, with a wait after; in a function called under an `if`, with a line below the call; in
/// a list method's function (S2 3), with a line below the method, inside a `try`, by a function
/// of the flow's under an `if`, and in a clock's handler. Each is written with every step of [`STEPS`] in `S`'s place, and each must print back as
/// written, rewired or not.
const PLACED: &[&str] = &[
    "route.post(\"/go\", (req) => {\n  if (req.json.c !== undefined) {\n    const r = S(req.json.t)\n    state.f = r.status\n  }\n  state.after = 1\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  let fresh\n  if (req.json.c !== undefined) {\n    const r = S(req.json.t)\n    fresh = { saw: JSON.parse(r.body).json }\n  }\n  state.f = fresh\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  const r = S(req.json.t)\n  if (r.status === 200) {\n    state.o = { id: JSON.parse(r.body).id }\n    state.w = 1\n  }\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  const r = req.json.gap > 0 ? S(req.json.t) : undefined\n  const got = (r.status === 200 ? JSON.parse(r.body) : undefined) ?? []\n  state.n = { n: got.map((t) => t.size).length }\n  return \"end\"\n})\n",
    "route.post(\"/go/:token\", () => \"ok\", { resumes: \"go\" })\n\nroute.post(\"/next/:token\", () => \"ok\", { resumes: \"next\" })\n\nexport const job = action(async (asked) => {\n  const go = await event(\"go\", { expires: \"1d\" })\n  const sent = S(asked.a)\n  const checked = asked.check ? S(asked.b) : undefined\n  const next = await event(\"next\", { expires: \"1d\" })\n  audit.send({ checked, next: next.method })\n  return { done: asked.id }\n})\n",
    "function ask(x) {\n  const r = S(x)\n  state.asked = r.status\n  return r.status\n}\n\nroute.post(\"/go\", (req) => {\n  let got = 0\n  if (req.json.c) {\n    got = ask(req.body)\n  }\n  state.got = got\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  const got = req.json.items.map((t) => S(t).k)\n  state.got = got\n  return \"end\"\n})\n",
    "route.post(\"/go\", (req) => {\n  try {\n    const got = req.json.items.map((t) => S(t).k)\n    state.got = got\n  } catch {\n    state.bad = 1\n  }\n  return \"end\"\n})\n",
    "function read(t) {\n  const p = S(t)\n  return p.k\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.c) {\n    state.got = req.json.items.map(read)\n  }\n  state.after = 1\n  return \"end\"\n})\n",
    "every(\"1h\", () => {\n  const got = state.items.filter((t) => S(t).ok)\n  audit.send({ got })\n  state.ticked = 1\n})\n",
];

/// The steps that can fail [`PLACED`] is written with: `S(x)` becomes each. A request fails where
/// it gets no answer (S2 3a), as `fetch` rejects: `api.get(x)`, its path `x`.
const STEPS: &[(&str, &str)] = &[("JSON.parse", "JSON.parse("), ("a request", "api.get(")];

#[test]
fn the_printer_ends_on_every_rewired_canvas() {
    let head = "import { action, event, every, flow, route } from \"holon\"\nimport state from \"state\"\nimport audit from \"channel:audit\"\nimport other from \"channel:other\"\nimport api from \"host:httpbin.org\"\n\nflow(\"pieces\", { deployment: { port: 19700 } })\n\n";
    let mut texts: Vec<(String, String)> = holon_author::samples::samples().iter().map(|s| (s.name.to_string(), s.text.to_string())).collect();
    texts.extend(PIECES.iter().enumerate().map(|(i, p)| (format!("piece {}", i + 1), format!("{head}{p}"))));
    for (i, p) in PLACED.iter().enumerate() {
        for (name, call) in STEPS {
            texts.push((format!("placed {} with {name}", i + 1), format!("{head}{}", p.replace("S(", call))));
        }
    }
    // And the round trip's own cases (tests/agree).
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agree");
    let mut files: Vec<_> = std::fs::read_dir(&dir).expect("tests/agree").filter_map(|e| e.ok()).map(|e| e.path()).collect();
    files.sort();
    texts.extend(files.iter().map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(p).expect("a case").replace("\r\n", "\n"))));
    texts.extend(STEADY.iter().map(|(name, text)| (name.to_string(), text.to_string())));
    let (mut prints, mut written, mut refused) = (0, 0, 0);
    let (mut wrong, mut texts_of): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    // Those refused because their text would read as another flow (print.rs same_flow).
    let mut read_back: Vec<String> = Vec::new();
    // Canvases printed differently in the same process (`TIMES` prints each).
    let mut unsteady: Vec<String> = Vec::new();
    // Texts whose own canvas, not rewired, the printer refused.
    let mut as_written: Vec<String> = Vec::new();
    for (name, text) in &texts {
        let l = ts::compile(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        // The way in, too: the same text gives the same steps every time it is read.
        let doc = serde_json::to_string(&l.doc).expect("a document");
        let differ = (1..TIMES).filter(|_| ts::compile(text).ok().map(|again| serde_json::to_string(&again.doc).expect("a document")) != Some(doc.clone())).count();
        if differ > 0 {
            unsteady.push(format!("{name}: read {TIMES} times, {differ} gave other steps than the first"));
        }
        let steps = movable(&l.doc);
        // The canvas as the text made it, and each rewired.
        let mut shapes: Vec<Vec<&Move>> = vec![vec![]];
        shapes.extend(steps.iter().map(|s| vec![s]));
        for i in 0..steps.len() {
            for j in [i + 1, i + 2] {
                if j < steps.len() {
                    shapes.push(vec![&steps[i], &steps[j]]);
                }
            }
        }
        for shape in shapes {
            let canvas = moved(&l.doc, &shape);
            let what = if shape.is_empty() { "nothing".to_string() } else { shape.iter().map(|(id, (to, _))| format!("{id} (onto {to})")).collect::<Vec<_>>().join(" and ") };
            let (tx, rx) = mpsc::channel();
            let (doc, names, flow) = (canvas.clone(), l.names.clone(), l.name.clone());
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn(move || {
                    // Each print's maps are seeded afresh (std's `RandomState`), so a print that
                    // walks one in its own order gives another text or refusal across these.
                    let all: Vec<Result<String, String>> = (0..TIMES).map(|_| print(flow.as_deref(), &doc, &mut holon_core::MapResolver::new(), &Default::default(), &names)).collect();
                    let _ = tx.send(all);
                })
                .expect("a thread");
            prints += 1;
            let first = match rx.recv_timeout(BOUND * TIMES as u32) {
                Err(_) => panic!("{name}, {what} moved: the print didn't end within {BOUND:?}"),
                Ok(all) => {
                    let differ = all.iter().filter(|r| **r != all[0]).count();
                    if differ > 0 {
                        unsteady.push(format!("{name}, {what} moved: {differ} of {TIMES} prints differ from the first ({:.160})", format!("{:?}", all[0])));
                    }
                    all.into_iter().next().expect("TIMES > 0")
                }
            };
            match first {
                // The canvas as its text made it prints: a text the reader takes, the printer
                // writes back (lang::compile refuses the rest, so a sample or a case here that
                // compiles and is refused is the printer's to fix).
                Err(e) if what == "nothing" => as_written.push(format!("{name}: {e}")),
                Err(e) => {
                    refused += 1;
                    if print::reads_as_another_flow(&e) {
                        read_back.push(format!("{name}, {what}"));
                    }
                }
                Ok(out) => {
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
    println!("{prints} prints of rewired canvases: {written} written, {refused} refused ({} as reading back as another flow), {} another flow, {} unsteady", read_back.len(), wrong.len(), unsteady.len());
    assert!(prints > 100, "too few shapes to hold anything: {prints}");
    assert!(as_written.is_empty(), "{} texts' own canvases refused by the printer:\n{}", as_written.len(), as_written.join("\n"));
    // The same canvas gives the same text, or the same refusal, every time it is printed.
    assert!(unsteady.is_empty(), "{} canvases print differently each time:\n{}", unsteady.len(), unsteady.join("\n"));
    // No text is another flow: the printer refuses one that would read back so.
    assert!(wrong.is_empty(), "{}\n\n{} texts read as another flow", texts_of.join("\n\n"), wrong.len());
    // The refusals for it are counted by name: a new one is a print the printer used to write
    // right, or a shape it should write; one no longer refused so is struck here.
    let new: Vec<&String> = read_back.iter().filter(|w| !READ_BACK_AS_ANOTHER.contains(&w.as_str())).collect();
    let struck: Vec<&&str> = READ_BACK_AS_ANOTHER.iter().filter(|k| !read_back.iter().any(|w| w == *k)).collect();
    // Both said at once: a change that renumbers a sample's steps moves names both ways.
    assert!(new.is_empty() && struck.is_empty(), "newly refused as reading back as another flow: {new:#?}\nno longer refused so, struck from READ_BACK_AS_ANOTHER: {struck:#?}");
}

/// Canvases rewired here whose text would read as another flow, refused for it (S2 2d,
/// 2026-11-26): until 2d each was printed as that other flow's text (2b2's owed list). Each moves
/// a step that the canvas held in a branch or past a wait out of it, or a step onto the chain
/// past a step that can fail in a branch, where no line of text can say it. All but the two
/// marked were printed so before S2 2b too (at fe033277); the two came with 2b, which puts a
/// chain in actions and calls. The two moved past a wait leave a canvas that doesn't build (a
/// value made twice), whose text would. One the printer comes to write as the canvas's flow is
/// struck.
const READ_BACK_AS_ANOTHER: &[&str] = &[
    // (2d's "cache-aside, http_request-4 (onto request-0)" struck by S2 4: since a read can fail,
    // no move by that name is refused as another flow.)
    // (2d's "cache-aside, json_parse-6 (onto request-0)" struck by S2 3a: since a request can fail, no move by that name is refused as another flow.)
    // (2d's "client-credentials, json_parse-29 (onto request-0)" struck by S2 3a: since a request can fail, no move by that name is refused as another flow.)
    // (2b's "http_request-19 (onto guard-22) and json_parse-29 (onto request-0)" struck by S2 3:
    // its steps renumbered by the new links, that move is no longer refused as another flow.)
    // 2e: its sample, a call of `quantity` moved onto its route's start.
    // (2b's "trading-bot, collection_put-157 (onto guard-164)" struck by S2 3, as client-credentials' was.)
    // S2 3: a line's doing is past the line's own steps that can fail (lower.rs `stmt`), so a
    // call or a write moved off that chain onto its handler's start is a piece beside a failure,
    // which no line of text says.
    "basic-auth, http_request-12 (onto request-0)",
    // (S2 3's "client-credentials, http_request-19 (onto request-0)", alone and with
    // json_parse-29, struck by S2 3a: since a request can fail, no move by that name is refused as another flow.)
    // (S2 3's "loyalty, collection_put-37 (onto request-10)" struck by S2 4, as cache-aside's
    // was.)
    // (S2 3's "trading-bot, collection_put-162 (onto action-101)" struck by S2 3a: since a request can fail, no move by that name is refused as another flow.)
    // S2 3, a list method's function that can fail (`csv_parse` in remittance-mail's flatMap, the
    // parse in placed 9's `read`): the method is a step that can fail, so the lines below it are
    // on its chain. A write moved off it onto the handler's start is a piece beside a failure,
    // and the other branch's write moved onto it (guard-125, remittance-mail's link past its
    // flatMap) is tied past a step its branch never reaches: no line of text says either.
    // (S2 3's "… collection_put-41 (onto guard-125) and collection_put-94 (onto on_mail-24)" struck
    // by S2 4, as cache-aside's was.)
    // S2 3a, a request is a step that can fail (it got no answer, as `fetch` rejects): a parse of
    // its answer, or a write below it, moved off its chain onto the route's start is a piece
    // beside its failure, which no line of text says.
    "proposal, json_parse-8 (onto request-0)",
    "fetch-json, json_parse-7 (onto request-0)",
    "shared-key, json_parse-16 (onto request-0)",
    // S2 4, a read is a step that can fail, tied where its line is reached: a read moved out of
    // its branch, off the chain or past a return onto the route's start (or onto a constant), or
    // a step moved beside a read's failure, is a piece no line of text says.
    // `page(games["current"] ?? …, games["chat"] ?? [])`: the second read moved off the first's
    // link onto the route's start is read where the first failed, which JavaScript, reading the
    // line left to right, never does; no order of lines says it (both reads independent of each
    // other's failure is the piece rule's, S2 step 7), as tidewheel's two reads below.
    // (Renumbered by S2 5's js steps: was "chess, collection_get-22 (onto request-0)".)
    "payout-totals, csv_parse-4 (onto on_file-0)",
    // S2 5, a js() call is a step that can fail (its body threw, or ran out of fuel or memory),
    // tied where its line is reached: a js call moved off its chain onto the route's start, or a
    // step moved beside a js call's failure, is a piece no line of text says.
    "nearest, closest-23 (onto request-8)",
    "guestbook, page-12 (onto request-0)",
    // (inbox-report's summarize-14, alone and with file_write-24, struck when its route read the
    // call in a try: its catch answers, so no move by that name is refused as another flow.)
    "live-board, page-12 (onto request-0)",
    "chat-proxy, page-12 (onto request-0)",
    "gemini-chat, page-12 (onto request-0)",
    // (chess's rules-343, alone and with collection_put-351 or -358, struck when /new read the
    // call in a try, as inbox-report's was.)
    // chess's /move, its move checked in a try whose catch answers 400: the Sphinx's call (and the
    // prompt it sends) moved onto a constant past it is beside the check's failure.
    // Renumbered by stage 3's `drop_null`, the step `??` reads its left side through (each step
    // after one placed moves up): the same 21 shapes, their old numbers struck from the lines above.
    "chess, collection_get-43 (onto request-0)",
    "chess, page-46 (onto request-0)",
    "chess, collection_get-43 (onto request-0) and page-46 (onto request-0)",
    // (Stage 3's "choice-test-read-after-return.holon.ts, collection_get-4 (onto const-24) and
    // rec-16 (onto const-24)" struck by stage 3, step 2: its test `notes[k] === "v"` is false
    // where the read found nothing, so its steps are renumbered by the hold to the read, and no
    // move by that name is refused as another flow.)
    "card-check, field-10 (onto request-0)",
    "card-check, field-14 (onto request-0)",
    "card-check, field-10 (onto request-0) and field-14 (onto request-0)",
    "cache-aside, collection_put-53 (onto request-50)",
    "cache-aside, field-57 (onto request-50)",
    "cache-aside, collection_put-53 (onto request-50) and field-57 (onto request-50)",
    "proposal, field-7 (onto request-0)",
    "proposal, field-9 (onto request-0)",
    "proposal, field-7 (onto request-0) and json_parse-8 (onto request-0)",
    "proposal, field-7 (onto request-0) and field-9 (onto request-0)",
    "proposal, json_parse-8 (onto request-0) and field-9 (onto request-0)",
    "fetch-json, field-6 (onto request-0)",
    "fetch-json, field-8 (onto request-0)",
    "fetch-json, field-9 (onto request-0)",
    "fetch-json, field-6 (onto request-0) and json_parse-7 (onto request-0)",
    "fetch-json, field-6 (onto request-0) and field-8 (onto request-0)",
    "fetch-json, json_parse-7 (onto request-0) and field-8 (onto request-0)",
    "fetch-json, json_parse-7 (onto request-0) and field-9 (onto request-0)",
    "fetch-json, field-8 (onto request-0) and field-9 (onto request-0)",
    "echoed-key, field-57 (onto request-0)",
    "echoed-key, field-84 (onto request-66)",
    "echoed-key, field-86 (onto request-66)",
    "echoed-key, field-89 (onto request-66)",
    "echoed-key, field-124 (onto request-106)",
    "echoed-key, field-84 (onto request-66) and field-86 (onto request-66)",
    "echoed-key, field-84 (onto request-66) and field-89 (onto request-66)",
    "echoed-key, field-86 (onto request-66) and field-89 (onto request-66)",
    "client-credentials, field-36 (onto request-0)",
    "client-credentials, field-38 (onto request-0)",
    "client-credentials, field-40 (onto request-0)",
    "client-credentials, json_parse-41 (onto request-0)",
    "client-credentials, field-42 (onto request-0)",
    "client-credentials, field-36 (onto request-0) and field-38 (onto request-0)",
    "client-credentials, field-36 (onto request-0) and field-40 (onto request-0)",
    "client-credentials, field-38 (onto request-0) and field-40 (onto request-0)",
    "client-credentials, field-38 (onto request-0) and json_parse-41 (onto request-0)",
    "client-credentials, field-40 (onto request-0) and json_parse-41 (onto request-0)",
    "client-credentials, field-40 (onto request-0) and field-42 (onto request-0)",
    "client-credentials, json_parse-41 (onto request-0) and field-42 (onto request-0)",
    "shared-key, field-13 (onto request-0)",
    "shared-key, field-15 (onto request-0)",
    "shared-key, field-17 (onto request-0)",
    "shared-key, field-13 (onto request-0) and field-15 (onto request-0)",
    "shared-key, field-13 (onto request-0) and json_parse-16 (onto request-0)",
    "shared-key, field-15 (onto request-0) and json_parse-16 (onto request-0)",
    "shared-key, field-15 (onto request-0) and field-17 (onto request-0)",
    "shared-key, json_parse-16 (onto request-0) and field-17 (onto request-0)",
    "basic-auth, field-20 (onto request-0)",
    "basic-auth, field-41 (onto request-28)",
    "basic-auth, http_request-12 (onto request-0) and field-20 (onto request-0)",
    "nearest, field-31 (onto request-8)",
    "nearest, field-20 (onto guard-26) and closest-23 (onto request-8)",
    "nearest, field-20 (onto guard-26) and field-31 (onto request-8)",
    "nearest, closest-23 (onto request-8) and field-31 (onto request-8)",
    "log-archive, file_handle-34 (onto request-32)",
    "log-archive, field-55 (onto request-32)",
    "log-archive, field-58 (onto request-32)",
    "log-archive, field-62 (onto request-32)",
    "log-archive, field-55 (onto request-32) and field-58 (onto request-32)",
    "log-archive, field-55 (onto request-32) and field-62 (onto request-32)",
    "log-archive, field-58 (onto request-32) and field-62 (onto request-32)",
    "chat-proxy, field-88 (onto request-24)",
    "room, channel_send-23 (onto websocket-16)",
    "gemini-chat, field-70 (onto request-24)",
    "chess, player-164 (onto const-170)",
    "chess, rules-165 (onto const-170)",
    "chess, move_prompt-209 (onto const-214)",
    "chess, http_request-210 (onto const-214)",
    "chess, hear-523 (onto const-530)",
    "chess, remember-525 (onto const-530)",
    "chess, rules-165 (onto const-170) and move_prompt-209 (onto const-214)",
    "orders-api, field-2 (onto request-0)",
    "orders-api, db_exec-4 (onto request-0)",
    "orders-api, field-12 (onto request-0)",
    "orders-api, field-2 (onto request-0) and db_exec-4 (onto request-0)",
    "orders-api, field-2 (onto request-0) and field-12 (onto request-0)",
    "orders-api, db_exec-4 (onto request-0) and field-12 (onto request-0)",
    "ticket-numbers, field-30 (onto request-0)",
    "approved-payout, field-23 (onto request-0)",
    "approved-payout, db_one-36 (onto action-32)",
    "approved-payout, field-263 (onto request-239)",
    "approved-payout, field-264 (onto request-239)",
    "approved-payout, field-263 (onto request-239) and field-264 (onto request-239)",
    "reviewed-draft, field-4 (onto action-0)",
    "reviewed-draft, approval-6 (onto action-0)",
    "reviewed-draft, field-4 (onto action-0) and approval-6 (onto action-0)",
    "atlas-notes, field-3 (onto request-0)",
    "atlas-notes, field-4 (onto request-0)",
    "atlas-notes, db_insert-8 (onto request-0)",
    "atlas-notes, field-19 (onto request-0)",
    "atlas-notes, db_update-51 (onto request-46)",
    "atlas-notes, field-56 (onto request-46)",
    "atlas-notes, field-75 (onto request-59)",
    "atlas-notes, field-77 (onto request-59)",
    "atlas-notes, field-2 (onto request-0) and field-3 (onto request-0)",
    "atlas-notes, field-2 (onto request-0) and field-4 (onto request-0)",
    "atlas-notes, field-3 (onto request-0) and field-4 (onto request-0)",
    "atlas-notes, field-3 (onto request-0) and db_insert-8 (onto request-0)",
    "atlas-notes, field-4 (onto request-0) and db_insert-8 (onto request-0)",
    "atlas-notes, field-4 (onto request-0) and field-19 (onto request-0)",
    "atlas-notes, db_insert-8 (onto request-0) and field-19 (onto request-0)",
    "atlas-notes, db_update-51 (onto request-46) and field-56 (onto request-46)",
    "atlas-notes, field-75 (onto request-59) and field-77 (onto request-59)",
    "payout-totals, group_by-5 (onto on_file-0)",
    "payout-totals, csv_parse-4 (onto on_file-0) and group_by-5 (onto on_file-0)",
    "jwt-api, field-2 (onto action-0)",
    "approval-mail, field-4 (onto request-0)",
    "approval-mail, field-6 (onto request-0)",
    "approval-mail, field-8 (onto request-0)",
    "approval-mail, field-80 (onto request-0)",
    "approval-mail, field-4 (onto request-0) and field-6 (onto request-0)",
    "approval-mail, field-4 (onto request-0) and field-8 (onto request-0)",
    "approval-mail, field-6 (onto request-0) and field-8 (onto request-0)",
    "remittance-mail, field-6 (onto request-0)",
    "remittance-mail, field-8 (onto request-0)",
    "remittance-mail, store_write-11 (onto request-0)",
    "remittance-mail, field-22 (onto request-0)",
    "remittance-mail, field-84 (onto const-90)",
    "remittance-mail, map-87 (onto const-90)",
    "remittance-mail, field-6 (onto request-0) and field-8 (onto request-0)",
    "remittance-mail, field-6 (onto request-0) and store_write-11 (onto request-0)",
    "remittance-mail, field-8 (onto request-0) and store_write-11 (onto request-0)",
    "remittance-mail, field-8 (onto request-0) and field-22 (onto request-0)",
    "remittance-mail, store_write-11 (onto request-0) and field-22 (onto request-0)",
    "remittance-mail, field-62 (onto const-69) and field-84 (onto const-90)",
    "remittance-mail, get-66 (onto const-69) and field-84 (onto const-90)",
    "remittance-mail, get-66 (onto const-69) and map-87 (onto const-90)",
    "support-inbox, field-23 (onto const-38)",
    "support-inbox, field-28 (onto const-38)",
    "support-inbox, field-23 (onto const-38) and field-28 (onto const-38)",
    "price-feed, page-42 (onto request-30)",
    "trading-bot, field-225 (onto action-217)",
    "trading-bot, field-227 (onto action-217)",
    "trading-bot, field-229 (onto action-217)",
    "trading-bot, field-342 (onto action-217)",
    "trading-bot, field-402 (onto action-391)",
    "trading-bot, field-449 (onto request-414)",
    "trading-bot, collection_put-452 (onto request-414)",
    "trading-bot, field-460 (onto request-414)",
    "trading-bot, field-462 (onto request-414)",
    "trading-bot, field-464 (onto request-414)",
    "trading-bot, collection_list-487 (onto request-483)",
    "trading-bot, field-225 (onto action-217) and field-227 (onto action-217)",
    "trading-bot, field-225 (onto action-217) and field-229 (onto action-217)",
    "trading-bot, field-227 (onto action-217) and field-229 (onto action-217)",
    "trading-bot, field-449 (onto request-414) and collection_put-452 (onto request-414)",
    "trading-bot, field-449 (onto request-414) and field-460 (onto request-414)",
    "trading-bot, collection_put-452 (onto request-414) and field-460 (onto request-414)",
    "trading-bot, collection_put-452 (onto request-414) and field-462 (onto request-414)",
    "trading-bot, field-460 (onto request-414) and field-462 (onto request-414)",
    "trading-bot, field-460 (onto request-414) and field-464 (onto request-414)",
    "trading-bot, field-462 (onto request-414) and field-464 (onto request-414)",
    "ledger-watch, collection_get-3 (onto on_feed-0)",
    "ticker, store_write-15 (onto action-11)",
    "ticker, field-21 (onto action-11)",
    "billing, field-3 (onto action-0)",
    "billing, collection_put-7 (onto action-0)",
    "billing, field-9 (onto action-0)",
    "billing, field-3 (onto action-0) and collection_put-7 (onto action-0)",
    "billing, field-3 (onto action-0) and field-9 (onto action-0)",
    "billing, collection_put-7 (onto action-0) and field-9 (onto action-0)",
    "shop, field-4 (onto request-0)",
    "shop, flow_call-6 (onto request-0)",
    "shop, field-36 (onto request-0)",
    "shop, field-4 (onto request-0) and flow_call-6 (onto request-0)",
    "stock-sheet, collection_put-3 (onto request-0)",
    "stock-sheet, field-27 (onto request-0)",
    "stock-sheet, field-29 (onto request-0)",
    "stock-sheet, field-40 (onto guard-48)",
    "stock-sheet, field-27 (onto request-0) and field-29 (onto request-0)",
    "stock-sheet, field-40 (onto guard-25) and field-40 (onto guard-48)",
    "stock-sheet, field-40 (onto guard-37) and field-40 (onto guard-48)",
    "dexpaprika, field-69 (onto request-0)",
    "dexpaprika, field-70 (onto request-0)",
    "dexpaprika, field-125 (onto request-80)",
    "dexpaprika, field-126 (onto request-80)",
    "dexpaprika, field-143 (onto request-136)",
    "dexpaprika, field-144 (onto request-136)",
    "dexpaprika, field-182 (onto request-154)",
    "dexpaprika, field-183 (onto request-154)",
    "dexpaprika, field-216 (onto request-193)",
    "dexpaprika, field-217 (onto request-193)",
    "dexpaprika, field-242 (onto request-227)",
    "dexpaprika, field-243 (onto request-227)",
    "dexpaprika, field-276 (onto request-253)",
    "dexpaprika, field-277 (onto request-253)",
    "dexpaprika, field-382 (onto request-287)",
    "dexpaprika, field-383 (onto request-287)",
    "dexpaprika, field-440 (onto request-393)",
    "dexpaprika, field-441 (onto request-393)",
    "dexpaprika, field-474 (onto request-451)",
    "dexpaprika, field-475 (onto request-451)",
    "dexpaprika, field-500 (onto request-485)",
    "dexpaprika, field-501 (onto request-485)",
    "dexpaprika, field-542 (onto request-511)",
    "dexpaprika, field-543 (onto request-511)",
    "dexpaprika, field-600 (onto request-553)",
    "dexpaprika, field-601 (onto request-553)",
    "dexpaprika, field-69 (onto request-0) and field-70 (onto request-0)",
    "dexpaprika, field-125 (onto request-80) and field-126 (onto request-80)",
    "dexpaprika, field-143 (onto request-136) and field-144 (onto request-136)",
    "dexpaprika, field-182 (onto request-154) and field-183 (onto request-154)",
    "dexpaprika, field-216 (onto request-193) and field-217 (onto request-193)",
    "dexpaprika, field-242 (onto request-227) and field-243 (onto request-227)",
    "dexpaprika, field-276 (onto request-253) and field-277 (onto request-253)",
    "dexpaprika, field-382 (onto request-287) and field-383 (onto request-287)",
    "dexpaprika, field-440 (onto request-393) and field-441 (onto request-393)",
    "dexpaprika, field-474 (onto request-451) and field-475 (onto request-451)",
    "dexpaprika, field-500 (onto request-485) and field-501 (onto request-485)",
    "dexpaprika, field-542 (onto request-511) and field-543 (onto request-511)",
    "dexpaprika, field-600 (onto request-553) and field-601 (onto request-553)",
    "error-reasons, field-107 (onto request-101)",
    "error-reasons, field-109 (onto request-101)",
    "error-reasons, quantity-110 (onto request-101)",
    "error-reasons, field-107 (onto request-101) and field-109 (onto request-101)",
    "error-reasons, field-107 (onto request-101) and quantity-110 (onto request-101)",
    "error-reasons, field-109 (onto request-101) and quantity-110 (onto request-101)",
    "restock, map-37 (onto request-0)",
    "piece 1, json_parse-2 (onto request-0)",
    "piece 1, json_parse-2 (onto request-0) and channel_send-11 (onto request-0)",
    "piece 3, json_parse-2 (onto request-0)",
    "piece 3, json_parse-2 (onto request-0) and store_write-9 (onto request-0)",
    "piece 3, json_parse-2 (onto request-0) and channel_send-13 (onto request-0)",
    "piece 4, json_parse-2 (onto request-0)",
    "piece 6, json_parse-2 (onto action-0)",
    "piece 6, json_parse-2 (onto action-0) and channel_send-6 (onto action-0)",
    "piece 6, json_parse-2 (onto action-0) and store_write-7 (onto action-0)",
    "piece 7, read-3 (onto request-0)",
    "piece 7, read-3 (onto request-0) and channel_send-13 (onto request-0)",
    "placed 3 with JSON.parse, json_parse-2 (onto request-0)",
    "placed 3 with a request, http_request-2 (onto request-0)",
    "placed 7 with JSON.parse, map-7 (onto request-0)",
    "placed 7 with JSON.parse, map-7 (onto request-0) and store_write-14 (onto request-0)",
    "placed 7 with a request, map-7 (onto request-0)",
    "placed 7 with a request, map-7 (onto request-0) and store_write-14 (onto request-0)",
    "placed 9 with JSON.parse, store_write-16 (onto request-0)",
    "placed 9 with JSON.parse, store_write-16 (onto request-0) and store_write-27 (onto request-0)",
    "placed 9 with a request, store_write-16 (onto request-0)",
    "placed 9 with a request, store_write-16 (onto request-0) and store_write-27 (onto request-0)",
    "finally-after-return.holon.ts, field-6 (onto const-9)",
    "finally-after-return.holon.ts, json_parse-7 (onto const-9)",
    "finally-after-return.holon.ts, field-6 (onto const-9) and store_write-23 (onto request-0)",
    "finally-after-return.holon.ts, json_parse-7 (onto const-9) and store_write-23 (onto request-0)",
    "line-after-failure-no-try.holon.ts, json_parse-2 (onto request-0)",
    "line-after-failure-no-try.holon.ts, json_parse-2 (onto request-0) and store_write-14 (onto request-0)",
    "list-function-write-dropped.holon.ts, map-13 (onto request-0)",
    "basket, collection_put-10 (onto request-0)",
    "basket, field-22 (onto request-0)",
    "basket, collection_put-10 (onto request-0) and field-22 (onto request-0)",
    "basket, field-22 (onto request-0) and field-67 (onto const-70)",
    "leaderboard, field-62 (onto const-77)",
    "approval, channel_send-53 (onto action-47)",
    "approval, store_write-59 (onto await-54)",
    "approval, field-71 (onto await-54)",
    "live-board, page-12 (onto request-0) and field-27 (onto const-29)",
    "live-board, page-12 (onto request-0) and collection_put-51 (onto request-24)",
    "refund-once, db_exec-35 (onto db_one-4)",
    "refund-once, field-43 (onto db_one-4)",
    "refund-once, db_exec-47 (onto db_one-4)",
    "refund-once, field-64 (onto db_one-4)",
    "tidewheel, field-115 (onto request-72)",
    "tidewheel, collection_get-121 (onto request-72)",
    "tidewheel, collection_get-129 (onto request-72)",
    "tidewheel, collection_list-141 (onto request-72)",
    "tidewheel, collection_get-384 (onto request-367)",
    "tidewheel, collection_get-386 (onto request-367)",
    "tidewheel, filter-396 (onto request-367)",
    "tidewheel, filter-406 (onto request-367)",
    "tidewheel, filter-450 (onto request-427)",
    "tidewheel, field-115 (onto request-72) and collection_get-121 (onto request-72)",
    "tidewheel, field-115 (onto request-72) and collection_get-129 (onto request-72)",
    "tidewheel, collection_get-121 (onto request-72) and collection_get-129 (onto request-72)",
    "tidewheel, collection_get-121 (onto request-72) and collection_list-141 (onto request-72)",
    "tidewheel, collection_get-129 (onto request-72) and collection_list-141 (onto request-72)",
    "tidewheel, collection_get-384 (onto request-367) and collection_get-386 (onto request-367)",
    "tidewheel, collection_get-384 (onto request-367) and filter-396 (onto request-367)",
    "tidewheel, collection_get-386 (onto request-367) and filter-396 (onto request-367)",
    "tidewheel, collection_get-386 (onto request-367) and filter-406 (onto request-367)",
    "tidewheel, filter-396 (onto request-367) and filter-406 (onto request-367)",
    "price-rollback, collection_put-10 (onto request-0)",
    "price-rollback, field-22 (onto request-0)",
    "price-rollback, field-52 (onto guard-66)",
    "price-rollback, field-52 (onto guard-69)",
    "price-rollback, collection_get-59 (onto request-49)",
    "price-rollback, collection_put-10 (onto request-0) and field-22 (onto request-0)",
    "price-rollback, field-52 (onto guard-13) and field-52 (onto guard-66)",
    "price-rollback, field-52 (onto guard-44) and field-52 (onto guard-66)",
    "price-rollback, field-52 (onto guard-44) and field-52 (onto guard-69)",
    "price-rollback, field-52 (onto guard-66) and field-52 (onto guard-69)",
    "price-rollback, field-58 (onto request-49) and collection_get-59 (onto request-49)",
    "balance-trail, field-42 (onto request-0)",
    "balance-trail, field-61 (onto guard-71)",
    "balance-trail, store_write-33 (onto request-0) and field-42 (onto request-0)",
    "balance-trail, field-61 (onto guard-14) and field-61 (onto guard-71)",
    "balance-trail, field-61 (onto guard-19) and field-61 (onto guard-71)",
    "status-board, collection_put-20 (onto request-9)",
    "status-board, collection_put-63 (onto request-53)",
    "status-board, field-57 (onto guard-66) and collection_put-63 (onto request-53)",
    "traced-payout, field-6 (onto const-14)",
    "loyalty, collection_put-14 (onto request-0)",
    // Stage 3 step 4c: lines newly written into samples, a read moved (the kind planned, owner
    // 2026-12-20: "plan the 216"): chess's checks of the move and the chat line (`typeof
    // req.json.move !== "string"`, `typeof req.json.line`), tally's catch reading `e.message`.
    "tally, store_write-33 (onto guard-47) and field-39 (onto request-0)",
    "chess, field-555 (onto const-562)",
    "chess, field-556 (onto const-562)",
];
