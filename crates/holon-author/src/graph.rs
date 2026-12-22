//! A flow as a graph a terminal can draw (`holon editor`'s Graph): not its nodes, which are many
//! and mostly plumbing (a `field`, a `const`, a `with_field`), but its statements, each a row,
//! with the wires between them; the nodes a statement is made of are its detail. Each trigger (a
//! route, a clock, an action, a file handler) is a band of its own, headed by its trigger, as the
//! canvas stacks them. [`lanes`] draws a band's wires as `git log --graph` draws history: a lane
//! from each row down to the last row it feeds. The editor draws the same graph (`holon_graph`, in
//! holon-wasm), so the terminal and the web can't draw a flow differently.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::lang::ast::{Item, Pos, Span, Stmt, StmtKind};
use crate::lang::{lower, ts};
use crate::wire::WParam;

/// A placed node, as a statement's detail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Its name in the text, else its id.
    pub name: String,
    /// What it is: a leaf's name, a template's (`request`, `respond`), a holon's.
    pub leaf: String,
    /// Its params as set: name and value.
    pub params: Vec<(String, String)>,
    /// What feeds each input: the port, then the node and its output (`account.out`).
    pub inputs: Vec<(String, String)>,
}

/// What a statement does, as its colour says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// It only computes.
    Compute,
    /// It reads or writes the flow's data: its state, a collection, a database.
    Data,
    /// It calls outside: a request, a file, a channel, another flow.
    Outside,
    /// It answers the request.
    Answer,
    /// It waits: for people to approve it, or for an event.
    Waits,
}

impl Kind {
    /// A leaf's kind, by its name.
    pub fn of_leaf(leaf: &str) -> Kind {
        if leaf == "approval" || leaf == "await" {
            Kind::Waits
        } else if ["db_", "store_", "collection_"].iter().any(|p| leaf.starts_with(p)) {
            Kind::Data
        } else if ["http_", "file_", "channel_", "flow_"].iter().any(|p| leaf.starts_with(p)) || leaf == "egress" {
            Kind::Outside
        } else if leaf == "respond" {
            Kind::Answer
        } else {
            Kind::Compute
        }
    }

    /// A row's kind: a wait if it waits, else a call outside if it makes one, else its data if it
    /// touches it, else its answer, else it computes.
    pub fn of_row(row: &Row) -> Kind {
        Kind::of_parts(&row.parts)
    }

    fn of_parts(parts: &[Part]) -> Kind {
        let kinds: Vec<Kind> = parts.iter().map(|p| Kind::of_leaf(&p.leaf)).collect();
        [Kind::Waits, Kind::Outside, Kind::Data, Kind::Answer].into_iter().find(|k| kinds.contains(k)).unwrap_or(Kind::Compute)
    }

    /// Each line's kind in a text, by its statement: what a run's timeline colours its bars by.
    pub fn by_line(text: &str) -> HashMap<u32, Kind> {
        let Ok(g) = graph(text, false) else { return Default::default() };
        g.bands.iter().flat_map(|b| &b.rows).filter(|r| !r.head).flat_map(|r| (r.line..=r.last).map(move |n| (n, r.kind))).collect()
    }
}

/// A row: a statement (or, with every node shown, a node), or a band's trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Its first and last line in the text, 1-based.
    pub line: u32,
    pub last: u32,
    /// What it is called: its binding, `state.n`, `respond`, what it calls.
    pub name: String,
    /// What its outermost nodes are (`db_one`, `respond`), or the trigger's.
    pub does: String,
    /// Its first line, trimmed.
    pub text: String,
    /// Where the text says it, to mark when the row is picked: a statement's name (its
    /// binding, the state or collection it writes, what it calls), a node's own code, the
    /// trigger as its line writes it.
    pub mark: Span,
    /// The band's trigger: it heads the band.
    pub head: bool,
    /// It acts on the world (writes, answers, calls out, waits), not only computes.
    pub effect: bool,
    /// What it does, as its colour says ([`Kind::of_row`]).
    pub kind: Kind,
    /// The answer when its value is absent, where the text says one (`?? status(404)`,
    /// `missing: 404`): the status.
    pub fallback: Option<String>,
    /// The rows of this band it takes from, by index (only earlier rows, as the text writes).
    pub from: Vec<usize>,
    /// What it takes from outside its band, by name.
    pub outside: Vec<String>,
    pub parts: Vec<Part>,
}

/// One trigger and the statements it runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    /// The trigger as the text writes it: `route POST /notes/:id (req)`, `every 5s`.
    pub title: String,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Graph {
    pub bands: Vec<Band>,
    /// How many nodes it has in all.
    pub nodes: usize,
}

fn inside(p: Pos, s: Span) -> bool {
    (p.line, p.col) >= (s.start.line, s.start.col) && (p.line, p.col) < (s.end.line, s.end.col)
}

/// A handler's statements, with the trigger's label and the handler's span.
struct Block<'a> {
    title: String,
    span: Span,
    body: Vec<&'a Stmt>,
}

/// The text's graph: by statement, or with `every` node a row of its own.
pub fn graph(source: &str, every: bool) -> Result<Graph, String> {
    let file = ts::parse(source).map_err(|e| e.to_string())?;
    // Lowered on a stack with room for what the count lets through, as `lang::compile` is.
    let lowered = crate::lang::nesting::on_deep_stack(|| lower(&file)).map_err(|e| e.to_string())?;
    let lines: Vec<&str> = source.lines().collect();
    let line_text = |n: u32| lines.get(n as usize - 1).map(|l| l.trim()).unwrap_or_default().to_string();
    // `len` characters from `from` on its line.
    let run = |from: Pos, len: usize| Span { start: from, end: Pos { line: from.line, col: from.col + len as u32 } };
    // A line's text, its indent left out.
    let whole = |n: u32| {
        let l = lines.get(n as usize - 1).copied().unwrap_or_default();
        let indent = l.chars().count() - l.trim_start().chars().count();
        run(Pos { line: n, col: indent as u32 + 1 }, l.trim().chars().count())
    };
    // Each handler is titled as the server labels its trigger.
    let mut all: Vec<Block> = vec![];
    for item in &file.items {
        // A websocket's blocks are handlers each, as the server labels them.
        if let Item::WebSocket(w) = item {
            for b in &w.blocks {
                all.push(Block { title: holon_core::socket_label(&w.path.text, &b.on.text), span: b.span, body: b.body.iter().collect() });
            }
            continue;
        }
        let (title, span, body) = match item {
            Item::Route(r) => (format!("{} {}", r.method.text, r.path.text), r.span, &r.body),
            Item::Every(e) => (holon_core::clock_label(e.seconds as u64), e.span, &e.body),
            Item::OnFile(o) => (holon_core::FileTrigger { folder: o.on.folder.clone(), deleted: o.on.deleted, matching: o.on.matching.clone().unwrap_or_default() }.label(), o.span, &o.body),
            Item::OnMail(o) => (holon_core::mail_label(&o.mail), o.span, &o.body),
            Item::OnFeed(o) => (holon_core::feed_label(&o.feed), o.span, &o.body),
            Item::OnQueue(o) => (holon_core::queue_label(&o.queue), o.span, &o.body),
            Item::Action(a) => (format!("action {}", a.name.text), a.span, &a.body),
            Item::WebSocket(_) | Item::Stmt(_) | Item::Holon(_) | Item::Js(_) => continue,
        };
        all.push(Block { title, span, body: body.iter().collect() });
    }

    // Each node to its block and statement (none: the block's trigger).
    let doc = &lowered.doc;
    // The nodes by id, and the wires into and out of each node in the wires' order, gathered
    // once: looked for in every node and wire per row and per part, a large flow's graph took time
    // that grew with its nodes times its wires. A node's id is its own (the builder's `next_id`),
    // so the first node of an id, which `find` gave, is also the one `any` tested.
    let mut node_of: HashMap<&str, &crate::canvas::Node> = HashMap::new();
    for n in &doc.nodes {
        node_of.entry(n.id.as_str()).or_insert(n);
    }
    let mut wires_into: HashMap<&str, Vec<&crate::canvas::Wire>> = HashMap::new();
    let mut wires_from: HashMap<&str, Vec<&crate::canvas::Wire>> = HashMap::new();
    for w in &doc.edges {
        wires_into.entry(w.target.as_str()).or_default().push(w);
        wires_from.entry(w.source.as_str()).or_default().push(w);
    }
    let mut place: HashMap<&str, (usize, Option<usize>)> = HashMap::new();
    let into = |id: &str, input: Option<&str>| wires_into.get(id).and_then(|ws| ws.iter().find(|w| input.is_none_or(|i| w.input() == i))).map(|w| w.source.as_str());
    let is_coalesce = |id: &str| node_of.get(id).is_some_and(|m| m.data.body == crate::canvas::PlacedBody::Primitive && m.data.name == "coalesce");
    // Each `uncaught` end, with the `coalesce`s that join the failures it takes, and the first.
    let ends: Vec<(&str, Vec<&str>, Option<&str>)> = doc
        .nodes
        .iter()
        .filter(|n| n.is_template("uncaught"))
        .map(|n| {
            // The first failure is down the `b` side; the joins are every `coalesce` of the tree
            // (lower.rs `uncaught_failure` takes the last first, `a`, and nests those before it
            // on `b`: three or more steps that can fail, such as a read below two others, S2 4).
            let first = into(&n.id, None);
            let mut from = first;
            while let Some(id) = from.filter(|id| is_coalesce(id)) {
                from = into(id, Some("b"));
            }
            let (mut joins, mut todo) = (Vec::new(), first.into_iter().collect::<Vec<_>>());
            while let Some(id) = todo.pop() {
                if is_coalesce(id) && !joins.contains(&id) {
                    joins.push(id);
                    todo.extend(["a", "b"].iter().filter_map(|i| into(id, Some(i))));
                }
            }
            (n.id.as_str(), joins, from)
        })
        .collect();
    // Every join of every end, and those with the ends themselves, as sets: asked of each node.
    let joined: HashSet<&str> = ends.iter().flat_map(|(_, joins, _)| joins.iter().copied()).collect();
    let moved_ids: HashSet<&str> = ends.iter().map(|(end, _, _)| *end).chain(joined.iter().copied()).collect();
    // Whether each block's statements start in the text's order, so that a position lies in at
    // most one statement's stretch: the last that starts at or before it.
    let ordered: Vec<bool> = all.iter().map(|block| block.body.windows(2).all(|w| (w[0].span.start.line, w[0].span.start.col) <= (w[1].span.start.line, w[1].span.start.col))).collect();
    for n in &doc.nodes {
        // The end a handler gives its failure outside a `try` (S2 2f) is no statement's, and not
        // what starts its runs: it is placed below, with the failing line, and so are the joins
        // of its failures where several steps can fail (their span is the handler's).
        if n.is_template("uncaught") || joined.contains(n.id.as_str()) {
            continue;
        }
        let Some(span) = lowered.spans.get(&n.id) else { continue };
        let p = span.start;
        let found = all.iter().enumerate().find_map(|(b, block)| {
            // A statement is its stretch of the text, up to the next one: a `const`'s span is
            // its name alone.
            let stretch = |s: usize| Span { start: block.body[s].span.start, end: block.body.get(s + 1).map_or(block.span.end, |n| n.span.start) };
            // The first stretch holding `p`. Where the statements start in order, the stretches
            // before the last one starting at or before `p` end at or before it, and those after
            // start past it, so that one is the only one that can: found by halving, not by
            // trying each statement of each block for each node. Out of order, each is tried.
            let s = if ordered[b] {
                let k = block.body.partition_point(|st| (st.span.start.line, st.span.start.col) <= (p.line, p.col));
                k.checked_sub(1).filter(|&s| inside(p, stretch(s)))
            } else {
                (0..block.body.len()).find(|&s| inside(p, stretch(s)))
            };
            if let Some(s) = s {
                return Some((b, Some(s)));
            }
            inside(p, block.span).then_some((b, None))
        });
        if let Some(at) = found {
            place.insert(n.id.as_str(), at);
        }
    }
    // The trigger's row holds what starts the handler's runs alone, its trigger, made at the
    // handler's head, before any of its text: another step in no statement's stretch is a
    // statement's. The reader folds an early `if (…) return …` into the handler's one answer,
    // whose span starts at what the `if` returns, past its test (ts.rs `finish`, `settle`), and
    // keeps a `const` below it a statement of its own, placed before the answer: the test, at the
    // `if`, lay before every statement's stretch (`if (!isFinite(req.params.n)) return
    // status(503)` above `const n = …`, stage 3 step 5a). Such a step goes on the row its value
    // goes to, the first statement's down its wires.
    let mut first: HashMap<usize, (u32, u32)> = HashMap::new();
    for (id, &(b, s)) in &place {
        if s.is_none()
            && let Some(at) = lowered.spans.get(*id)
        {
            let at = (at.start.line, at.start.col);
            first.entry(b).and_modify(|f| *f = (*f).min(at)).or_insert(at);
        }
    }
    let strays: Vec<(&str, usize)> = doc
        .nodes
        .iter()
        .filter_map(|n| match (place.get(n.id.as_str()), lowered.spans.get(&n.id)) {
            (Some(&(b, None)), Some(at)) if first.get(&b).is_some_and(|f| *f < (at.start.line, at.start.col)) => Some((n.id.as_str(), b)),
            _ => None,
        })
        .collect();
    for (id, b) in strays {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut todo: std::collections::VecDeque<&str> = wires_from.get(id).into_iter().flatten().map(|w| w.target.as_str()).collect();
        while let Some(n) = todo.pop_front() {
            if !seen.insert(n) {
                continue;
            }
            match place.get(n) {
                Some(&(nb, Some(s))) if nb == b => {
                    place.insert(id, (b, Some(s)));
                    break;
                }
                _ => todo.extend(wires_from.get(n).into_iter().flatten().map(|w| w.target.as_str())),
            }
        }
    }
    // The end a handler gives its failure outside a `try` is on the row of the line whose failure
    // it is: the first that can fail, where several can (innermost in their `coalesce`s).
    for (end, joins, from) in &ends {
        if let Some(at) = from.and_then(|id| place.get(id).copied()) {
            place.insert(end, at);
            for join in joins {
                place.insert(join, at);
            }
        }
    }
    // The nodes of each place (a block's trigger, or one of its statements), in the nodes' order:
    // gathered once, not by a walk of every node per block and per statement.
    let mut at_place: HashMap<(usize, Option<usize>), Vec<&str>> = HashMap::new();
    for n in &doc.nodes {
        if let Some(&at) = place.get(n.id.as_str()) {
            at_place.entry(at).or_default().push(n.id.as_str());
        }
    }
    let name_of = |id: &str| lowered.names.get(id).cloned().unwrap_or_else(|| id.to_string());
    let part_of = |id: &str| -> Option<Part> {
        let n = *node_of.get(id)?;
        let params = n.data.params.iter().filter_map(|p| match p {
            WParam::Frozen { name, value } if !value.is_empty() => Some((name.clone(), value.clone())),
            _ => None,
        });
        let inputs = wires_into.get(id).into_iter().flatten().map(|w| (w.input().to_string(), format!("{}.{}", name_of(&w.source), w.output())));
        Some(Part { name: name_of(id), leaf: n.data.name.clone(), params: params.collect(), inputs: inputs.collect() })
    };
    let effectful = |leaf: &str| leaf.starts_with("http") || leaf.starts_with("db_") || leaf == "await" || leaf == "approval" || leaf == "respond";
    let holds = lower::wait_holds(doc, &lowered.names);
    let chain = lower::chain_steps(doc);

    let mut bands = vec![];
    for (b, block) in all.iter().enumerate() {
        // The rows' keys: the trigger, then each statement (or each node of it).
        let mut rows: Vec<Row> = vec![];
        let mut row_of: HashMap<&str, usize> = HashMap::new();
        let trigger: Vec<&str> = at_place.get(&(b, None)).cloned().unwrap_or_default();
        let head_line = block.span.start.line;
        let parts: Vec<Part> = trigger.iter().filter_map(|id| part_of(id)).collect();
        rows.push(Row {
            line: head_line,
            last: head_line,
            name: block.title.clone(),
            does: trigger.iter().filter_map(|id| node_of.get(id)).map(|n| n.data.name.clone()).collect::<Vec<_>>().join(", "),
            text: block.title.clone(),
            mark: whole(head_line),
            head: true,
            effect: false,
            kind: Kind::of_parts(&parts),
            fallback: None,
            from: vec![],
            outside: vec![],
            parts,
        });
        for id in &trigger {
            row_of.insert(id, 0);
        }
        for (s, stmt) in block.body.iter().enumerate() {
            let ids: Vec<&str> = at_place.get(&(b, Some(s))).cloned().unwrap_or_default();
            if ids.is_empty() {
                continue;
            }
            let text = line_text(stmt.span.start.line);
            // The failure's end and its joins, placed on the row from elsewhere, are written at
            // the handler's span: they don't stretch the row to the handler's end (where the
            // cursor on a line below would select this row).
            let moved = |id: &&str| moved_ids.contains(*id);
            let end = ids.iter().filter(|id| !moved(id)).filter_map(|id| lowered.spans.get(*id)).map(|s| s.end).chain([stmt.span.end]).max_by_key(|p| (p.line, p.col)).unwrap_or(stmt.span.end);
            let last = if end.col == 1 && end.line > stmt.span.start.line { end.line - 1 } else { end.line };
            let name = match &stmt.kind {
                StmtKind::Bind { name, .. } => name.text.clone(),
                StmtKind::StateWrite { key, .. } => format!("state.{}", key.text),
                StmtKind::CollectionWrite { collection, .. } => format!("{}[…]", collection.text),
                StmtKind::Delete { collection, .. } => format!("delete {}", collection.text),
                StmtKind::Respond(_) => "return".into(),
                StmtKind::Expr(_) => text.trim_start_matches("await ").split(['(', ' ']).next().unwrap_or_default().to_string(),
            };
            let start = stmt.span.start;
            // Where the statement's own words begin on its line: an arrow's answer has no
            // `return`, and an effect may be awaited.
            let said_at = |word: &str| lines.get(start.line as usize - 1).and_then(|l| l.find(word).map(|i| l[..i].chars().count() as u32));
            let mark = match &stmt.kind {
                StmtKind::Bind { name, .. } => name.span,
                StmtKind::StateWrite { key, .. } => Span { start, end: key.span.end },
                StmtKind::CollectionWrite { collection, .. } => collection.span,
                StmtKind::Delete { collection, .. } => Span { start, end: collection.span.end },
                StmtKind::Respond(_) | StmtKind::Expr(_) => match said_at(&name) {
                    Some(i) => run(Pos { line: start.line, col: i + 1 }, name.chars().count()),
                    None => whole(start.line),
                },
            };
            let bind = matches!(stmt.kind, StmtKind::Bind { .. });
            let leaves = |of: &[&str]| -> Vec<String> { of.iter().filter_map(|id| node_of.get(id)).map(|n| n.data.name.clone()).collect() };
            let effect = !bind || leaves(&ids).iter().any(|l| effectful(l));
            // A route's answer when its value is absent, where the statement says one: unsaid, it
            // is the 404 every answer has.
            let said = (stmt.span.start.line..=last).any(|n| lines.get(n as usize - 1).is_some_and(|l| l.contains("?? status(") || l.contains("missing:")));
            let fallback = |parts: &[Part]| -> Option<String> {
                let answer = parts.iter().find(|p| p.leaf == "respond" && p.inputs.iter().any(|(port, _)| port == "body"))?;
                said.then(|| answer.params.iter().find(|(k, _)| k == "missing").map(|(_, v)| v.clone())).flatten()
            };
            if every {
                for id in &ids {
                    let part = part_of(id).unwrap_or_else(|| Part { name: id.to_string(), leaf: String::new(), params: vec![], inputs: vec![] });
                    let said: Vec<String> = part.params.iter().map(|(k, v)| format!("{k}={}", serde_json::to_string(v).unwrap_or_default())).collect();
                    row_of.insert(id, rows.len());
                    rows.push(Row {
                        line: stmt.span.start.line,
                        last,
                        name: part.name.clone(),
                        does: part.leaf.clone(),
                        text: if said.is_empty() { text.clone() } else { said.join(" ") },
                        // The failure's end and its joins are written at the handler's span:
                        // marked at the statement whose row they are on.
                        mark: if moved(id) { mark } else { lowered.spans.get(*id).copied().unwrap_or(mark) },
                        head: false,
                        effect: effectful(&part.leaf),
                        kind: Kind::of_leaf(&part.leaf),
                        fallback: fallback(std::slice::from_ref(&part)),
                        from: vec![],
                        outside: vec![],
                        parts: vec![part],
                    });
                }
                continue;
            }
            // Its outermost nodes: those feeding nothing else of the statement, a wait's hold
            // left out (`wait_holds`: it is what follows the wait, not what the wait does), and a
            // route's chain past a step that can fail (`chain_steps`: what follows the step).
            let shown: Vec<&str> = ids.iter().copied().filter(|id| !holds.contains(id) && !chain.contains(id)).collect();
            let shown_set: HashSet<&str> = shown.iter().copied().collect();
            let roots: Vec<&str> = shown.iter().copied().filter(|id| !wires_from.get(id).is_some_and(|ws| ws.iter().any(|w| shown_set.contains(w.target.as_str())))).collect();
            for id in &ids {
                row_of.insert(id, rows.len());
            }
            let parts: Vec<Part> = ids.iter().filter_map(|id| part_of(id)).collect();
            rows.push(Row {
                line: stmt.span.start.line,
                last,
                name,
                does: leaves(&roots).join(", "),
                text,
                mark,
                head: false,
                effect,
                kind: Kind::of_parts(&parts),
                fallback: fallback(&parts),
                from: vec![],
                outside: vec![],
                parts,
            });
        }
        // The wires between rows, each once, in the order the rows come.
        let mut from: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut outside: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        // A wait's hold reads the action's input, or the hold before: its wires are no row's. Only
        // the wires into this band's nodes are looked at (`wires_into`), not every wire of the flow
        // per band; the order they come in doesn't matter, each row's lists are sorted below.
        let into_band = row_of.iter().flat_map(|(&id, &t)| wires_into.get(id).into_iter().flatten().map(move |w| (w, t)));
        for (w, t) in into_band.filter(|(w, _)| !holds.contains(w.source.as_str()) && !holds.contains(w.target.as_str())) {
            match row_of.get(w.source.as_str()) {
                Some(&s) if s != t => from.entry(t).or_default().push(s),
                Some(_) => {}
                None => outside.entry(t).or_default().push(name_of(&w.source)),
            }
        }
        for (t, mut f) in from {
            f.sort();
            f.dedup();
            rows[t].from = f;
        }
        for (t, mut o) in outside {
            o.sort();
            o.dedup();
            rows[t].outside = o;
        }
        bands.push(Band { title: block.title.clone(), rows });
    }
    Ok(Graph { bands, nodes: doc.nodes.len() })
}

/// A box-drawing joint with lines going up, down, left and right of it.
fn joint(up: bool, down: bool, left: bool, right: bool) -> char {
    match (up, down, left, right) {
        (true, true, true, true) => '┼',
        (true, true, false, true) => '├',
        (true, true, true, false) => '┤',
        (true, false, true, true) => '┴',
        (false, true, true, true) => '┬',
        (true, false, false, true) => '╰',
        (true, false, true, false) => '╯',
        (false, true, false, true) => '╭',
        (false, true, true, false) => '╮',
        (true, _, false, false) | (false, true, false, false) => '│',
        (false, false, true, _) | (false, false, _, true) => '─',
        (false, false, false, false) => ' ',
    }
}

/// Each row's wires, drawn as lanes: a row that feeds later rows has a lane down to the last of
/// them; a row is a dot on the lowest lane free there, joined across to the lanes of the rows it
/// takes from. All the same width, in characters.
pub fn lanes(rows: &[Row]) -> Vec<String> {
    let n = rows.len();
    let mut last: Vec<Option<usize>> = vec![None; n];
    let mut into: Vec<Vec<usize>> = vec![vec![]; n];
    for (t, r) in rows.iter().enumerate() {
        for &s in r.from.iter().filter(|&&s| s < t) {
            into[t].push(s);
            last[s] = Some(last[s].map_or(t, |l| l.max(t)));
        }
    }
    // Which row holds each lane, as each row is reached, and where each row's dot is.
    let mut held: Vec<Option<usize>> = vec![];
    let mut seen: Vec<Vec<(usize, usize)>> = vec![];
    let mut dot = vec![0; n];
    for r in 0..n {
        seen.push(held.iter().enumerate().filter_map(|(l, o)| o.map(|o| (l, o))).collect());
        // Not on a lane that ends here: a wire joins its dot from the side, so it shows (a row
        // straight under the one it takes from would otherwise look unjoined).
        let d = held.iter().position(Option::is_none).unwrap_or(held.len());
        dot[r] = d;
        for o in held.iter_mut() {
            if o.is_some_and(|o| last[o] == Some(r)) {
                *o = None;
            }
        }
        if d == held.len() {
            held.push(None);
        }
        if last[r].is_some() {
            held[d] = Some(r);
        }
    }
    let width = held.len().max(1) * 2 - 1;
    (0..n)
        .map(|r| {
            let mut cells = vec![' '; width];
            let d = dot[r] * 2;
            let joins: Vec<usize> = seen[r].iter().filter(|(_, o)| into[r].contains(o)).map(|(l, _)| l * 2).collect();
            let lo = joins.iter().copied().chain([d]).min().unwrap_or(d);
            let hi = joins.iter().copied().chain([d]).max().unwrap_or(d);
            cells[lo..=hi].fill('─');
            for &(l, o) in &seen[r] {
                let x = l * 2;
                let across = x > lo && x <= hi || x < hi && x >= lo;
                cells[x] = joint(true, last[o].is_some_and(|e| e > r), across && x > lo, across && x < hi);
            }
            cells[d] = '●';
            cells.into_iter().collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{graph, lanes, Graph, Kind};

    const PAYOUT: &str = include_str!("../samples/approved-payout.holon.ts");

    #[test]
    fn a_flow_is_its_statements_by_trigger_with_the_nodes_under_them() {
        let g = graph(PAYOUT, false).unwrap();
        let titles: Vec<&str> = g.bands.iter().map(|b| b.title.as_str()).collect();
        assert_eq!(titles, ["POST /payout/:account", "action payout", "POST /deposit/:account", "GET /accounts/:account"]);
        let route = &g.bands[0];
        let names: Vec<&str> = route.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["POST /payout/:account", "account", "payout", "return"]);
        assert_eq!(route.rows[0].does, "request");
        assert_eq!(route.rows[2].does, "flow_start");
        let payout = &g.bands[1];
        let names: Vec<&str> = payout.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["action payout", "account", "decision", "cond_1", "sent", "bank.exec", "bank.exec", "return"]);
        // The database read can fail (S2 4): the end the action gives its failure outside a `try`
        // is on the read's row.
        assert_eq!(payout.rows[1].does, "db_one, uncaught");
        // ... and stays the read's lines: the end is written at the action's, which would stretch
        // the row over every line below it (the cursor there selected the read's row).
        assert!(payout.rows[1].last < payout.rows[2].line, "{} .. {} past {}", payout.rows[1].line, payout.rows[1].last, payout.rows[2].line);
        assert_eq!(payout.rows[2].does, "approval");
        // `sent` takes from what was asked, the account, the decision and the condition it is made
        // under (after the return that declines); not from the plumbing.
        assert_eq!(payout.rows[4].from, [0, 1, 2, 3]);
        assert!(payout.rows[1].parts.iter().any(|p| p.leaf == "field"), "its plumbing is its detail");
        assert!(payout.rows.iter().all(|r| r.line > 0 && r.last >= r.line));
        assert!(g.nodes > payout.rows.len() * 3, "far fewer rows than nodes");

        let every = graph(PAYOUT, true).unwrap();
        assert_eq!(every.bands[1].rows.len(), every.bands[1].rows.iter().skip(1).map(|r| r.parts.len()).sum::<usize>() + 1);
    }

    #[test]
    fn a_row_marks_where_the_text_says_it() {
        let text = "import { action, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"bump\")\n\nexport const bump = action(() => {\n  const n = (state.n ?? 0) + 1\n  state.n = n\n  return n\n})\n";
        let lines: Vec<&str> = text.lines().collect();
        let said = |s: crate::lang::ast::Span| -> String {
            assert_eq!(s.start.line, s.end.line, "{s:?}");
            lines[s.start.line as usize - 1].chars().skip(s.start.col as usize - 1).take((s.end.col - s.start.col) as usize).collect()
        };
        let g = graph(text, false).unwrap();
        let marks: Vec<String> = g.bands[0].rows.iter().map(|r| said(r.mark)).collect();
        assert_eq!(marks, ["export const bump = action(() => {", "n", "state.n", "return"]);
        // Every node: each its own code, on its statement's line.
        let every = graph(text, true).unwrap();
        for r in every.bands[0].rows.iter().skip(1) {
            assert!((r.line..=r.last).contains(&r.mark.start.line) && !said(r.mark).is_empty(), "{r:?}");
        }
        assert!(every.bands[0].rows.iter().any(|r| said(r.mark) == "state.n"), "{:?}", every.bands[0].rows.iter().map(|r| said(r.mark)).collect::<Vec<_>>());
    }

    #[test]
    fn lanes_run_from_a_row_down_to_the_last_row_it_feeds() {
        let g = graph(PAYOUT, false).unwrap();
        let drawn = lanes(&g.bands[0].rows);
        let width = drawn[0].chars().count();
        assert!(drawn.iter().all(|l| l.chars().count() == width), "{drawn:#?}");
        assert!(drawn.iter().all(|l| l.contains('●')), "{drawn:#?}");
        assert_eq!(drawn[0].trim_end(), "●");
        assert!(drawn[1].starts_with("├─●"), "{drawn:#?}");
        // The last row takes the lanes still open into it: none goes on below.
        assert!(!drawn.last().unwrap().contains(['│', '├', '┼']), "{drawn:#?}");
    }

    #[test]
    fn a_clock_is_a_band() {
        let g = graph("import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"beats\")\n\nevery(\"5s\", () => {\n  state.beats = (state.beats ?? 0) + 1\n})\n", false).unwrap();
        assert_eq!(g.bands.len(), 1);
        assert_eq!(g.bands[0].title, "every 5s");
        assert_eq!(g.bands[0].rows[1].name, "state.beats");
        assert!(g.bands[0].rows[1].effect);
    }

    /// An early `if (…) return …` as a handler's first line, with a `const` below it kept a
    /// statement of its own: the reader folds the test into the handler's one answer, whose span
    /// starts at what the `if` returns, so the test lay in no statement's stretch, and its steps
    /// were drawn on the trigger's row (stage 3 step 5a, pulse's check). Each shape: the trigger's
    /// row the trigger alone, and the test on the `if`'s line, the row of the answer it decides.
    #[test]
    fn an_early_returns_test_is_drawn_on_its_line_never_the_triggers() {
        let head = "import { every, flow, route, status } from \"holon\"\nimport state from \"state\"\n\nflow(\"early\")\n\n";
        // (The handler, the test's leaf, the line of its `if`.)
        let shapes = [
            ("route.get(\"/b/:n\", (req) => {\n  if (!isFinite(req.params.n)) return status(503)\n  const n = Number(req.params.n)\n  const beats = state.beats ?? 0\n  return (n >= 1 && n <= beats ? { beat: n } : undefined) ?? status(503)\n})\n", "number_test", 7),
            ("route.post(\"/t\", (req) => {\n  if (typeof req.json?.x !== \"number\") return status(400, { error: \"an x\" })\n  const x = Math.floor(req.json.x)\n  const k = (state.n ?? 0) + 2\n  return { x, k }\n})\n", "strict_equals", 7),
            ("route.post(\"/p\", (req) => {\n  if (req.json?.a === \"none\") return status(400)\n  const a = req.json.a\n  const b = state.b ?? 0\n  return (a > b ? { a } : undefined) ?? status(409)\n})\n", "strict_equals", 7),
            ("route.get(\"/q/:n\", (req) => {\n  if (req.params.n === \"0\") return status(404)\n  if (!isFinite(req.params.n)) return status(400)\n  const n = Number(req.params.n)\n  const m = state.m ?? 1\n  return { n, m }\n})\n", "number_test", 8),
        ];
        let mut wrong = vec![];
        for (handler, leaf, line) in shapes {
            let text = format!("{head}{handler}");
            let g = graph(&text, false).unwrap_or_else(|e| panic!("{handler}: {e}"));
            let band = &g.bands[0];
            let parts: Vec<&str> = band.rows[0].parts.iter().map(|p| p.leaf.as_str()).collect();
            if parts.len() != 1 {
                wrong.push(format!("{handler}: the trigger's row holds {parts:?}"));
            }
            let on: Vec<u32> = band.rows.iter().filter(|r| r.parts.iter().any(|p| p.leaf == leaf)).map(|r| r.line).collect();
            let rows: Vec<(u32, Vec<&str>)> = band.rows.iter().map(|r| (r.line, r.parts.iter().map(|p| p.leaf.as_str()).collect())).collect();
            if on != [line] {
                wrong.push(format!("{handler}: {leaf} drawn on the rows of lines {on:?}: {rows:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Every sample: its handlers named as the log names their runs, each trigger's row its
    /// trigger alone, every other node under a statement.
    #[test]
    fn every_samples_handlers_are_named_as_their_runs_are() {
        for s in crate::samples::samples() {
            let g = graph(s.text, false).unwrap_or_else(|e| panic!("{}: {e}", s.name));
            let heads: Vec<(&str, usize)> = g.bands.iter().map(|b| (b.title.as_str(), b.rows[0].parts.len())).collect();
            let leaves: Vec<Vec<&str>> = g.bands.iter().map(|b| b.rows[0].parts.iter().map(|p| p.leaf.as_str()).collect()).collect();
            assert!(heads.iter().all(|(title, parts)| *parts == 1 && !title.contains("=>")), "{}: {heads:?} {leaves:?}", s.name);
            assert!(g.bands.iter().flat_map(|b| &b.rows).all(|r| r.line > 0 && r.last >= r.line), "{}", s.name);
        }
        let titles: Vec<String> = graph(crate::samples::sample("file-audit").unwrap().text, false).unwrap().bands.into_iter().map(|b| b.title).collect();
        assert_eq!(titles, ["on file inbox matching \"*.csv\"", "on file inbox deleted", "on file outbox"]);
    }

    /// What the editor draws (holon-wasm's `holon_graph`) is the graph as JSON, whole: read back,
    /// it is the same graph, for every sample, by statement and by node.
    #[test]
    fn every_samples_graph_round_trips_as_json() {
        for s in crate::samples::samples() {
            for every in [false, true] {
                let g = graph(s.text, every).unwrap();
                let json = serde_json::to_value(&g).unwrap();
                assert_eq!(serde_json::from_value::<Graph>(json.clone()).unwrap(), g, "{} (every: {every})", s.name);
                let row = &json["bands"][0]["rows"][0];
                assert!(row["kind"].is_string() && row["mark"]["start"]["line"].is_number() && row.get("fallback").is_some(), "{}: {row}", s.name);
            }
        }
    }

    /// A row's kind is its colour: a wait (an approval, an event) before a call outside, before
    /// its data, before its answer. A fallback answer is the status the text says for a value
    /// that is absent.
    #[test]
    fn a_row_says_its_kind_and_its_fallback() {
        let g = graph(PAYOUT, false).unwrap();
        let kinds: Vec<Kind> = g.bands[1].rows.iter().map(|r| r.kind).collect();
        assert_eq!(kinds[1..3], [Kind::Data, Kind::Waits], "{kinds:?}");
        assert_eq!(g.bands[0].rows[2].kind, Kind::Outside, "flow_start");
        assert_eq!(g.bands[0].rows.last().unwrap().kind, Kind::Answer);
        assert_eq!(Kind::of_leaf("await"), Kind::Waits);
        let every = graph(PAYOUT, true).unwrap();
        assert!(every.bands[1].rows.iter().any(|r| r.does == "approval" && r.kind == Kind::Waits));

        let once = graph(crate::samples::sample("idempotent").unwrap().text, false).unwrap();
        let answers: Vec<(&str, Option<&str>)> = once.bands.iter().flat_map(|b| &b.rows).filter(|r| r.kind == Kind::Answer).map(|r| (r.text.as_str(), r.fallback.as_deref())).collect();
        assert!(answers.contains(&("return { ...result, replayed } ?? status(409)", Some("409"))), "{answers:?}");
        let hello = graph(crate::samples::sample("hello-api").unwrap().text, false).unwrap();
        assert!(hello.bands.iter().flat_map(|b| &b.rows).all(|r| r.fallback.is_none()), "an answer that says none has none");
        let invoice = graph(crate::samples::sample("invoice").unwrap().text, false).unwrap();
        assert!(invoice.bands.iter().flat_map(|b| &b.rows).any(|r| r.fallback.as_deref() == Some("400")), "invoice's ?? status(400)");
    }
}
