//! The text and the canvas agree: a text is taken only if the steps it lowers to can be written
//! back as text ([`print`]) and that text lowers to the same steps again.
//!
//! The way in ([`ts`] and [`lower`]) and the way back ([`print`]) are written by hand, each on its
//! own; nothing else holds them to each other. A text the way in takes and the way back can't
//! write would deploy as steps nobody can open on the canvas or read as text again, and in the
//! cases found that way the steps also don't do what the text says (an action started inside a
//! function's `if` starts though the `if` is false; a write in a list's function is dropped).
//! So [`lang::compile`], the one door every reading of a text passes (the editor's mistakes,
//! `holon check` and `deploy`, an agent's plan, the text a version is shown as), refuses it, in
//! the words of the one who wrote the text, at the function the way back stopped at, at the place
//! the text nests deepest when what is written back nests too deep, else at the `flow(…)` line.
//! (The server's deploy checks a document's canvas against its unit, not its text.)
//!
//! The round trip reads the printed text with [`ts::compile`], not [`lang::compile`], so it never
//! comes back here, and reads it once: the printer's `read_back` writes and reads it, checking
//! its actions (`same_actions`), and this compares the units. A canvas's print (`print_lines`)
//! makes the same comparison itself (`same_flow`), in the words of the one who rewired it.
//!
//! [`lang::compile`]: crate::lang::compile
//! [`lower`]: crate::lang::lower

use std::collections::BTreeMap;

use holon_core::{hash_unit, MapResolver, Param, Resolver, UnitBody};

use crate::composites::Names;
use crate::lang::ast::{HeaderKind, Item, Pos, Span};
use crate::lang::lower::{LowerError, Lowered};
use crate::lang::{print, ts};
use crate::text::restore;

/// Where a mistake with no place of its own is said: the text's start.
const START: Span = Span { start: Pos { line: 1, col: 1 }, end: Pos { line: 1, col: 1 } };

/// `lowered`, the text `src` read, refused unless it is written back as a text that reads as the
/// same flow unit (and so the same units under it: a unit's hash is that of all it is made of).
pub(crate) fn written_back(src: &str, lowered: &Lowered) -> Result<(), LowerError> {
    let mut store = MapResolver::new();
    // Written and read back once: the printer's own check of a canvas's text (print_lines'
    // same_flow) is this comparison, said here in the words of the one who wrote the text.
    let (text, lines, back, checked) = match print::read_back(lowered.name.as_deref(), &lowered.doc, &mut store, &Names::new(), &lowered.names) {
        Ok(read) => read,
        // A flow wrong as a whole (two routes on one path, a flow that doesn't build) is refused
        // where it is checked whole, in its own words, which the printer's would only hide.
        Err(_) if !whole(&lowered.doc) => return Ok(()),
        Err(e) => return Err(refused(src, lowered, &e)),
    };
    let back = back.map_err(|e| match too_deep(&e.message) {
        true => deep(src),
        // Said at the handler or function of the text the written one stopped in, when that can
        // be told: its line there is in a text its writer never saw.
        false => match stopped_in(src, lowered, &text, &lines, e.span.start.line) {
            Some(at) => LowerError {
                span: at.span,
                message: format!("written back from its steps, this text doesn't read again at {} ({}), so the canvas couldn't show it: write it another way (and please report it: Holon's two readings of a text should agree)", at.said(), e.message),
            },
            None => LowerError {
                span: flow_span(src),
                message: format!("written back from its steps, this text doesn't read again ({e}), so the canvas couldn't show it: write it another way (and please report it: Holon's two readings of a text should agree)"),
            },
        },
    })?;
    // A document whose flow doesn't build is refused where it is checked whole, with its own
    // reason; only the units of one that builds are compared (once: the printer compared them
    // already where it wrote a handler's returns as rows, `checked`).
    if !checked
        && let Ok(was) = unit_of(&lowered.doc)
        && unit_of(&back.doc).ok().as_ref() != Some(&was)
    {
        // Every handler and function whose steps the written text reads otherwise, at the first;
        // the flow line when none is (what differs is then the flow's own, not a handler's).
        let places = differing(src, lowered, &back);
        let (span, at, them) = match places.as_slice() {
            [] => (flow_span(src), String::new(), "it"),
            [one] => (one.span, format!(" at {}", one.said()), "it"),
            [first, ..] => (first.span, format!(" at {}", said_all(&places)), "each"),
        };
        return Err(LowerError {
            span,
            message: format!("written back from its steps, this text reads as another flow{at}, so the canvas would show something other than what runs: write {them} another way (and please report it: Holon's two readings of a text should agree)"),
        });
    }
    Ok(())
}

/// A handler or a function of a text, as its writer calls it (`GET /a`, `action reset`,
/// `every("5s")`, `on.queue(jobs)`, `function total`), and where it is written: its first line.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    called: String,
    span: Span,
}

impl Place {
    fn said(&self) -> String {
        format!("{} (line {})", self.called, self.span.start.line)
    }
}

/// `places` said in a row: `a, b and c`.
fn said_all(places: &[Place]) -> String {
    let said: Vec<String> = places.iter().map(Place::said).collect();
    match said.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => said.concat(),
    }
}

/// Each handler of the text `src` by its label in the derived server (`GET /a`, `action reset`),
/// as its writer calls it and where; and that server's handlers' units, by label.
struct Handlers {
    places: BTreeMap<String, Place>,
    units: BTreeMap<String, String>,
    trace: BTreeMap<String, Vec<String>>,
}

/// The handlers' units of `server`, each by its label.
pub(super) fn units_by_label(server: &crate::flow::DerivedServer) -> BTreeMap<String, String> {
    let mut units: BTreeMap<String, String> = server.endpoints.iter().map(|e| (format!("{} {}", e.method, e.path), e.hash.clone())).collect();
    let labelled = server.clocks.iter().map(|c| (&c.label, &c.hash)).chain(server.files.iter().map(|f| (&f.label, &f.hash))).chain(server.mails.iter().map(|m| (&m.label, &m.hash)));
    let labelled = labelled.chain(server.feeds.iter().map(|f| (&f.label, &f.hash))).chain(server.queues.iter().map(|q| (&q.label, &q.hash)));
    let labelled = labelled.chain(server.websockets.iter().map(|w| (&w.label, &w.hash))).chain(server.actions.iter().map(|a| (&a.label, &a.hash)));
    units.extend(labelled.map(|(l, h)| (l.clone(), h.clone())));
    units
}

/// The handlers `lowered`, the text `src` read, derives, each placed at the handler of the text
/// its steps are written in: the one holding the first of them.
fn handlers(src: &str, lowered: &Lowered, store: &mut MapResolver) -> Handlers {
    let port = lowered.doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
    let server = crate::flow::derive_server(&lowered.doc.nodes, &lowered.doc.edges, store, port, lowered.doc.unit_settings());
    let written = written_handlers(src);
    let places = server.trace.iter().filter_map(|(label, ids)| Some((label.clone(), holding(&written, lowered, ids)?))).collect();
    Handlers { places, units: units_by_label(&server), trace: server.trace }
}

/// Every handler `src` writes, as its writer calls it and where.
fn written_handlers(src: &str) -> Vec<Place> {
    ts::parse(src).map(|f| f.items.iter().flat_map(handler_places).collect()).unwrap_or_default()
}

/// The handler of `written` that holds the first of the steps `ids` with a place in the text.
fn holding(written: &[Place], lowered: &Lowered, ids: &[String]) -> Option<Place> {
    let mut at: Vec<Span> = ids.iter().filter_map(|id| lowered.spans.get(id).copied()).collect();
    at.sort_by_key(|s| (s.start.line, s.start.col));
    at.iter().find_map(|s| written.iter().find(|p| within(s.start, &p.span))).cloned()
}

/// The printer's own words before what it couldn't write, in [`refusal`]'s fallback.
const CANT_WRITE: &str = "this flow's steps can't be written back as text, so the canvas couldn't show it: ";

/// Why the steps of `src` can't be written back (`said`, the printer's first mistake), at every
/// handler or function the printer can't write, each by what its writer calls it and its line,
/// and said at the first ([`print::refused_handlers`] asks the printer handler by handler). A
/// mistake in a function is said at the function, else at the handler; one of the flow as a whole
/// ([`refusal`]'s own) where it is said.
fn refused(src: &str, lowered: &Lowered, said: &str) -> LowerError {
    let written = written_handlers(src);
    let flow = flow_span(src);
    let mut each: Vec<(Place, String, LowerError)> = Vec::new();
    for (ids, why) in print::refused_handlers(lowered.name.as_deref(), &lowered.doc, &Names::new(), &lowered.names) {
        let e = refusal(src, lowered, &why);
        let place = match e.span != flow {
            // A function's mistake, at the function its words name.
            true => Place { called: function_called(lowered, &why), span: e.span },
            false => match holding(&written, lowered, &ids) {
                Some(p) => p,
                None => continue,
            },
        };
        let detail = e.message.strip_prefix(CANT_WRITE).unwrap_or(&e.message).to_string();
        if !each.iter().any(|(p, d, _)| *p == place && *d == detail) {
            each.push((place, detail, e));
        }
    }
    each.sort_by_key(|(p, ..)| (p.span.start.line, p.span.start.col));
    match each.as_slice() {
        [] => refusal(src, lowered, said),
        // A function's, already said at it in its own words.
        [(_, _, e)] if e.span != flow => e.clone(),
        [(place, detail, _)] => LowerError { span: place.span, message: format!("this flow's steps can't be written back as text at {}, so the canvas couldn't show it: {detail}", place.said()) },
        [(first, ..), ..] => {
            let all: Vec<String> = each.iter().map(|(p, d, _)| format!("at {}: {d}", p.said())).collect();
            LowerError { span: first.span, message: format!("this flow's steps can't be written back as text in {} places, so the canvas couldn't show it: {}", each.len(), all.join("; ")) }
        }
    }
}

/// How the function a printer's mistake names (`the function "total" …`) is called: by its name,
/// or, written in place, by the leaf it is given to.
fn function_called(lowered: &Lowered, why: &str) -> String {
    let name = why.strip_prefix("the function \"").and_then(|r| r.split_once('"')).map_or("", |(n, _)| n);
    match placed_in(lowered, name) {
        Some((leaf, _)) => format!("the function given to {leaf}"),
        None => format!("function {name}"),
    }
}

/// The handlers `item` writes, as its writer calls each (a websocket's each block).
fn handler_places(item: &Item) -> Vec<Place> {
    let one = |called: String, span: Span| vec![Place { called, span }];
    match item {
        Item::Route(r) => one(format!("{} {}", r.method.text.to_uppercase(), r.path.text), r.span),
        Item::Action(a) => one(format!("action {}", a.name.text), a.span),
        Item::Every(e) => one(format!("every({:?})", e.text), e.span),
        Item::OnFile(f) => one(format!("on.file.{}({})", if f.on.deleted { "deleted" } else { "created" }, f.on.folder), f.span),
        Item::OnMail(m) => one(format!("on.mail({})", m.mail), m.span),
        Item::OnFeed(f) => one(format!("on.feed({})", f.feed), f.span),
        Item::OnQueue(q) => one(format!("on.queue({})", q.queue), q.span),
        Item::WebSocket(w) => w.blocks.iter().map(|b| Place { called: format!("route.websocket({:?}) {}", w.path.text, b.on.text), span: b.span }).collect(),
        Item::Holon(_) | Item::Js(_) | Item::Stmt(_) => vec![],
    }
}

/// Whether `at` is within `span`.
fn within(at: Pos, span: &Span) -> bool {
    let at = (at.line, at.col);
    (span.start.line, span.start.col) <= at && at < (span.end.line, span.end.col)
}

/// Every handler and function of `src` whose steps `back`, its steps written as text and read
/// again, has otherwise, in the order they are written. A handler that differs only by a function
/// it calls isn't one: each function the two have by one name is taken as the same when their
/// units are compared, so a function written wrong is named once, not at each of its callers.
/// Named by the handler or function, not the line in it: steps aren't kept by their place through
/// a reading, only units are.
fn differing(src: &str, lowered: &Lowered, back: &Lowered) -> Vec<Place> {
    let (mut was_store, mut is_store) = (MapResolver::new(), MapResolver::new());
    let was_names = restore(&lowered.doc, &mut was_store, &Names::new());
    let is_names = restore(&back.doc, &mut is_store, &Names::new());
    let was = handlers(src, lowered, &mut was_store);
    let is = handlers("", back, &mut is_store);
    // Each function by its name, written by its writer (one made up for a function written in
    // place has no name to match by), in each.
    let by_name = |names: &Names| -> BTreeMap<String, String> { names.iter().filter(|(_, n)| !anonymous(n)).map(|(h, n)| (n.clone(), h.clone())).collect() };
    let (was_fns, is_fns) = (by_name(&was_names), by_name(&is_names));
    let same: BTreeMap<String, String> = is_fns.iter().filter_map(|(n, h)| was_fns.get(n).map(|w| (h.clone(), w.clone()))).collect();
    let mut memo = BTreeMap::new();
    let mut places = Vec::new();
    for (name, w) in &was_fns {
        let differs = match is_fns.get(name) {
            Some(i) => &own(i, &is_store, &same, &mut memo) != w,
            None => true,
        };
        if differs && let Some(span) = function_span(src, name) {
            places.push(Place { called: format!("function {name}"), span });
        }
    }
    let flow = Place { called: String::new(), span: flow_span(src) };
    for label in was.units.keys().chain(is.units.keys().filter(|l| !was.units.contains_key(*l))) {
        let differs = match (was.units.get(label), is.units.get(label)) {
            (Some(w), Some(i)) => &own(i, &is_store, &same, &mut memo) != w,
            _ => true,
        };
        if differs {
            // One the text doesn't write (the written text's own) is said by its label, on the flow line.
            let place = was.places.get(label).cloned().unwrap_or_else(|| Place { called: label.clone(), ..flow.clone() });
            if !places.contains(&place) {
                places.push(place);
            }
        }
    }
    places.sort_by_key(|p| (p.span.start.line, p.span.start.col));
    places
}

/// The unit `hex` of `store` hashed again with each unit under it that `same` maps (a function of
/// the written text) taken for the one it maps to (the same function of the text): what it would
/// be were its functions the text's, to compare with the text's own.
fn own(hex: &str, store: &MapResolver, same: &BTreeMap<String, String>, memo: &mut BTreeMap<String, String>) -> String {
    fn under(hex: &str, store: &MapResolver, same: &BTreeMap<String, String>, memo: &mut BTreeMap<String, String>) -> String {
        match same.get(hex) {
            Some(to) => to.clone(),
            None => own(hex, store, same, memo),
        }
    }
    if let Some(done) = memo.get(hex) {
        return done.clone();
    }
    let Some(mut unit) = holon_core::parse_hash(hex).and_then(|h| store.resolve(&h)).cloned() else { return hex.to_string() };
    if let UnitBody::Composite { children, .. } = &mut unit.body {
        for child in children.iter_mut() {
            if let Some(h) = holon_core::parse_hash(&under(&crate::to_hex(child), store, same, memo)) {
                *child = h;
            }
        }
    }
    for p in &mut unit.params {
        if let Param::Frozen { value, .. } = p
            && let Some(h) = holon_core::parse_hash(value)
            && (same.contains_key(value.as_str()) || store.resolve(&h).is_some())
        {
            *value = under(value, store, same, memo);
        }
    }
    let out = hash_unit(&unit).map(|h| crate::to_hex(&h)).unwrap_or_else(|_| hex.to_string());
    memo.insert(hex.to_string(), out.clone());
    out
}

/// The handler or function of `src` that the line `line` of `text`, its steps written as text,
/// is in: a function by its name; a handler by the steps on its lines (`lines`, each step's line
/// in `text`). `None` when it can't be told (a line before every handler and function).
fn stopped_in(src: &str, lowered: &Lowered, text: &str, lines: &BTreeMap<String, u32>, line: u32) -> Option<Place> {
    let starts: Vec<(u32, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i as u32 + 1, l))
        .filter(|(_, l)| l.starts_with(|c: char| c.is_ascii_alphabetic()) && !l.starts_with("import ") && !l.starts_with("flow("))
        .collect();
    let at = starts.iter().rposition(|(n, _)| *n <= line)?;
    let (from, head) = starts[at];
    let to = starts.get(at + 1).map_or(u32::MAX, |(n, _)| *n);
    let function = head.strip_prefix("async ").unwrap_or(head).strip_prefix("function ").and_then(|r| r.split_once('(')).map(|(n, _)| n);
    let js = head.strip_prefix("const ").and_then(|r| r.split_once(" = js(")).map(|(n, _)| n);
    if let Some(name) = function.or(js) {
        return function_span(src, name.trim()).map(|span| Place { called: format!("function {}", name.trim()), span });
    }
    let was = handlers(src, lowered, &mut {
        let mut store = MapResolver::new();
        restore(&lowered.doc, &mut store, &Names::new());
        store
    });
    // The handler written last before the line, of those written there (a websocket's blocks are
    // written under one call).
    let firsts = was.trace.iter().filter_map(|(label, ids)| Some((*ids.iter().filter_map(|id| lines.get(id)).min()?, label)));
    let (_, label) = firsts.filter(|(first, _)| (from..to).contains(first) && *first <= line).max()?;
    was.places.get(label).cloned()
}

/// Whether `doc` is a flow with no mistake of its own as a whole: its handlers derive with no
/// error ([`derive_server`]) and its unit builds. One that has one is refused by those who check
/// the flow whole (`holon check`, an agent's plan), saying it.
///
/// [`derive_server`]: crate::flow::derive_server
fn whole(doc: &crate::builder::FlowDocument) -> bool {
    let mut store = MapResolver::new();
    restore(doc, &mut store, &Names::new());
    let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
    crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).errors.is_empty() && unit_of(doc).is_ok()
}

/// The flow unit `doc` deploys as, in hex.
fn unit_of(doc: &crate::builder::FlowDocument) -> Result<String, String> {
    print::unit_of(doc, &Names::new())
}

/// Why the steps of `src` can't be written back (`said`, the printer's words for the canvas), in
/// the words of the one who wrote the text, at the function it names when it names one.
fn refusal(src: &str, lowered: &Lowered, said: &str) -> LowerError {
    // The printer's own text not reading again: its reason, at a place in that text, not this.
    if let Some(why) = said.strip_prefix("the TypeScript written for this flow doesn't read back (").and_then(|r| r.split_once("), which is the printer's mistake")).map(|(why, _)| why) {
        if too_deep(why) {
            return deep(src);
        }
        let why = why.split_once(": ").filter(|(at, _)| at.split(':').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))).map_or(why, |(_, why)| why);
        return LowerError { span: flow_span(src), message: format!("written back as text from its steps, this flow doesn't read again: {why}") };
    }
    let named = said.strip_prefix("the function \"").and_then(|rest| rest.split_once('"'));
    let Some((name, rest)) = named else {
        return LowerError { span: flow_span(src), message: format!("{CANT_WRITE}{said}") };
    };
    let (what, span, caller) = match placed_in(lowered, name) {
        Some((leaf, span)) => (format!("the function given to {leaf}"), span, "move it out of the function, into the route or action itself".to_string()),
        None if anonymous(name) => ("a function written in place".to_string(), flow_span(src), "move it out of the function, into the route or action itself".to_string()),
        None => (format!("the function \"{name}\""), function_span(src, name).unwrap_or_else(|| flow_span(src)), format!("move it into the route or action that calls \"{name}\"")),
    };
    let message = if rest.contains("tied to nothing") {
        format!("{what} has a write, a request or a start (its own, or one in a function it calls) that the place calling it can't hold back: {caller}")
    } else if let Some(doing) = rest.strip_prefix(" computes: ").and_then(|r| r.split_once(" another flow's action")).map(|(doing, _)| doing) {
        let (does, verb) = if doing == "calling" { ("calls", "call") } else { ("starts", "start") };
        let where_ = match anonymous(name) {
            true => "in the route or action itself".to_string(),
            false => format!("in the route or action that calls \"{name}\""),
        };
        format!("{what} {does} another flow's action: a function only computes, so {verb} it {where_}")
    } else if rest.starts_with(" computes: ") {
        let reason = rest.trim_start_matches(" computes: ");
        format!("{what} doesn't only compute ({reason}): a function only computes, so {caller}")
    } else {
        format!("{what} can't be written back as text, so the canvas couldn't show it:{rest}")
    };
    LowerError { span, message }
}

/// What the way back writes nests too deep for the reader, or for fmt's layout: each nests what
/// the text writes in a row (writes under an `if`; early returns and a try's lines no longer,
/// since stage 3 steps 4b and 4c) or in each other (calls, templates, sums, powers), several
/// levels for one of the text's.
pub(crate) const TOO_DEEP: &str = "this flow is too long or too deeply nested to be shown back as text: split the handler, or name parts of it with a const or a function";

/// Whether a reading's or a layout's mistake says it nests too deep.
fn too_deep(message: &str) -> bool {
    message.contains("levels deep") || message.contains("fmt can't lay this out in time")
}

/// [`TOO_DEEP`], said where `src` nests deepest.
fn deep(src: &str) -> LowerError {
    let at = crate::lang::nesting::deepest_at(src);
    LowerError { span: Span { start: at, end: at }, message: TOO_DEEP.into() }
}

/// Whether `name` is one the reader made up for a function written in place (`fn_1`, and the
/// printer's `fn_1_` when that is taken).
fn anonymous(name: &str) -> bool {
    name.strip_prefix("fn_").map(|k| k.trim_end_matches('_')).is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
}

/// For a function written in place, `name` (`fn_1`): the leaf it is given to (`map`) and that
/// leaf's place in the text, when the leaf is a handler's own step.
fn placed_in(lowered: &Lowered, name: &str) -> Option<(String, Span)> {
    if !anonymous(name) {
        return None;
    }
    let mut store = MapResolver::new();
    let names = restore(&lowered.doc, &mut store, &Names::new());
    let base = name.trim_end_matches('_');
    let hashes: Vec<&String> = names.iter().filter(|(_, n)| n.as_str() == base).map(|(h, _)| h).collect();
    let given: BTreeMap<&str, &str> = lowered
        .doc
        .nodes
        .iter()
        .flat_map(|n| n.data.params.iter().map(move |p| (n, p)))
        .filter_map(|(n, p)| match p {
            crate::wire::WParam::Frozen { value, .. } if hashes.contains(&value) => Some((n.id.as_str(), n.data.name.as_str())),
            _ => None,
        })
        .collect();
    given.iter().find_map(|(id, leaf)| lowered.spans.get(*id).map(|s| (leaf.to_string(), *s)))
}

/// The span of `function name(…)`'s name in `src` (or of `const name = js(…)`'s).
fn function_span(src: &str, name: &str) -> Option<Span> {
    ts::parse(src).ok()?.items.iter().find_map(|i| match i {
        Item::Holon(h) if h.name.text == name => Some(h.name.span),
        Item::Js(j) if j.name.text == name => Some(j.name.span),
        _ => None,
    })
}

/// The span of the `flow(…)` call, where a mistake about the whole flow is said; else the start.
fn flow_span(src: &str) -> Span {
    let at = ts::parse(src).ok().and_then(|f| f.headers.iter().find(|h| matches!(h.kind, HeaderKind::Flow(_))).map(|h| h.span));
    at.unwrap_or(START)
}

#[cfg(test)]
mod tests {
    use crate::lang::compile;
    use crate::samples;

    /// What the round trip costs: the largest sample read alone, and read with its steps written
    /// back and read again, five times each. A measure, not a check: run it with `--ignored
    /// --nocapture`, in release.
    #[test]
    #[ignore]
    fn what_the_round_trip_costs() {
        let largest = samples::samples().iter().max_by_key(|s| s.text.len()).expect("a sample");
        let time = |f: &dyn Fn()| {
            let mut ms: Vec<f64> = (0..5)
                .map(|_| {
                    let at = std::time::Instant::now();
                    f();
                    at.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            ms
        };
        let read = time(&|| drop(crate::lang::ts::compile(largest.text).unwrap()));
        let both = time(&|| drop(compile(largest.text).unwrap()));
        println!("{} ({} bytes): read alone {read:.1?} ms, written back too {both:.1?} ms", largest.name, largest.text.len());
    }

    /// A flow with a handler of each kind and a function, each holding a text of its own the
    /// tests below write wrong on purpose (`"a1"` is `GET /a`'s), to see the refusal name it.
    const PLACES: &str = r#"import { action, every, flow, on, route } from "holon"
import state from "state"
import notes from "collection:notes"
import jobs from "queue:jobs"
import drop from "folder:drop"
import remit from "mail:remit"
import prices from "feed:prices"

flow("places", { deployment: { port: 8301 } })

function tag(x) {
  return x + "-t1"
}

route.get("/a", () => "a1")

route.post("/b", (req) => tag(req.json.v) + "b1")

route.get("/c/:id", (req) => notes[req.params.id] ?? "c1")

export const reset = action((input) => {
  state.n = input.to ?? "r1"
  return "r2"
})

every("5s", () => {
  state.k = "k1"
})

on.queue(jobs, (m) => {
  notes[m.id] = "q1"
})

on.file.created(drop, (f) => {
  notes[f.name] = "f1"
})

on.mail(remit, (m) => {
  notes[m.id] = "m1"
})

on.feed(prices, (e) => {
  notes["p"] = "p1"
})

route.websocket("/room/:name", {
  message: (m) => {
    notes[m.conn] = "w1"
  },
  close: (c) => {
    notes[c.conn] = "w2"
  },
})
"#;

    /// Each place of [`PLACES`] by the text only it holds: how the refusal calls it, and the start
    /// of its first line in the text.
    const WRITTEN: &[(&str, &str, &str)] = &[
        ("\"-t1\"", "function tag", "function tag"),
        ("\"a1\"", "GET /a", "route.get(\"/a\""),
        ("\"b1\"", "POST /b", "route.post(\"/b\""),
        ("\"c1\"", "GET /c/:id", "route.get(\"/c/"),
        ("\"r2\"", "action reset", "export const reset"),
        ("\"k1\"", "every(\"5s\")", "every("),
        ("\"q1\"", "on.queue(jobs)", "on.queue("),
        ("\"f1\"", "on.file.created(drop)", "on.file.created("),
        ("\"m1\"", "on.mail(remit)", "on.mail("),
        ("\"p1\"", "on.feed(prices)", "on.feed("),
        ("\"w1\"", "route.websocket(\"/room/:name\") message", "  message:"),
        ("\"w2\"", "route.websocket(\"/room/:name\") close", "  close:"),
    ];

    /// [`PLACES`] compiled with the printer writing back each of `wrong` (a text of [`WRITTEN`])
    /// as `change` makes it. On this thread, as the seam is this thread's (`compile` writes back on
    /// a deeper stack's).
    fn compiled_with(wrong: &[&'static str], change: fn(&str) -> String) -> Result<(), crate::lang::lower::LowerError> {
        let wrong: Vec<&'static str> = wrong.to_vec();
        super::print::MISWRITE.with(|m| *m.borrow_mut() = Some(Box::new(move |text: &str| wrong.iter().fold(text.to_string(), |t, w| t.replace(w, &change(w))))));
        let got = crate::lang::ts::compile(PLACES).and_then(|lowered| super::written_back(PLACES, &lowered));
        super::print::MISWRITE.with(|m| *m.borrow_mut() = None);
        got
    }

    /// The place in [`WRITTEN`] with `text`: how it is called, and its line in [`PLACES`].
    fn place(text: &str) -> (&'static str, u32) {
        let (_, called, head) = WRITTEN.iter().find(|(t, ..)| *t == text).expect("a place");
        let line = PLACES.lines().position(|l| l.starts_with(head)).expect("its line") as u32 + 1;
        (called, line)
    }

    /// **Guards:** a text whose steps are written back as another flow is refused naming every
    /// handler and function written otherwise, each as its writer calls it and at its line, and
    /// at the first of them (R197); a function written otherwise is named once, not at each
    /// handler calling it; and a written text that doesn't read again is refused at the handler
    /// it stops in. Over each kind of handler and a function, alone, two at a time and all at once,
    /// by the printer writing them wrong on purpose (`print::MISWRITE`).
    ///
    /// **Why:** the refusal said only "reads as another flow", at the `flow(…)` line: a text
    /// written wrong in six places took some 220 checks to find them.
    ///
    /// **If it fails:** the places written wrong, and the refusal given for them.
    #[test]
    fn a_text_read_as_another_flow_is_refused_naming_each_place() {
        assert_eq!(compiled_with(&[], |w| w.into()), Ok(()), "the flow is taken as written");
        let texts: Vec<&'static str> = WRITTEN.iter().map(|(t, ..)| *t).collect();
        let mut sets: Vec<Vec<&'static str>> = texts.iter().map(|t| vec![*t]).collect();
        for (i, a) in texts.iter().enumerate() {
            sets.extend(texts[i + 1..].iter().map(|b| vec![*a, *b]));
        }
        sets.push(vec!["\"r2\"", "\"a1\"", "\"q1\""]);
        sets.push(texts.clone());
        let mut wrong = Vec::new();
        for set in &sets {
            let mut want: Vec<(&str, u32)> = set.iter().map(|t| place(t)).collect();
            want.sort_by_key(|(_, line)| *line);
            let said: Vec<String> = want.iter().map(|(called, line)| format!("{called} (line {line})")).collect();
            let at = match said.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
                _ => said.concat(),
            };
            let them = if want.len() == 1 { "it" } else { "each" };
            let message = format!("written back from its steps, this text reads as another flow at {at}, so the canvas would show something other than what runs: write {them} another way (and please report it: Holon's two readings of a text should agree)");
            match compiled_with(set, |w| format!("{}x\"", &w[..w.len() - 1])) {
                Err(e) if e.message == message && e.span.start.line == want[0].1 => {}
                got => wrong.push(format!("{set:?} written otherwise: {got:?}\n  wanted at line {}: {message}", want[0].1)),
            }
        }
        // Written so it doesn't read again: refused at the handler (or function) it stops in.
        for (text, ..) in WRITTEN {
            let (called, line) = place(text);
            match compiled_with(&[text], |w| format!("{w} + ")) {
                Err(e) if e.span.start.line == line && e.message.starts_with(&format!("written back from its steps, this text doesn't read again at {called} (line {line}) (")) => {}
                got => wrong.push(format!("{text} written so it doesn't read again: {got:?}\n  wanted at {called} (line {line})")),
            }
        }
        assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), sets.len() + WRITTEN.len(), wrong.join("\n"));
    }

    /// [`PLACES`] compiled with the printer refusing to write each handler `refuse` gives a reason
    /// for, by its label (`print::MISPRINT`), on this thread.
    fn printed_with(refuse: impl Fn(&str) -> Option<String> + 'static) -> Result<(), crate::lang::lower::LowerError> {
        super::print::MISPRINT.with(|m| *m.borrow_mut() = Some(Box::new(refuse)));
        let got = crate::lang::ts::compile(PLACES).and_then(|lowered| super::written_back(PLACES, &lowered));
        super::print::MISPRINT.with(|m| *m.borrow_mut() = None);
        got
    }

    /// **Guards:** a text whose steps the printer can't write is refused naming every handler it
    /// can't write, each as its writer calls it and at its line, and at the first of them; a
    /// mistake of a function at the function, once, however many handlers call it (R197). Over
    /// each kind of handler and a function, alone, two at a time and all at once, by the printer
    /// refusing them on purpose (`print::MISPRINT`).
    ///
    /// **Why:** such a refusal was said at the `flow(…)` line, naming no place: the Workroom's text
    /// refused this way took some 220 checks to find its six places.
    ///
    /// **If it fails:** the places refused, and the refusal given for them.
    #[test]
    fn a_text_the_printer_cant_write_is_refused_naming_each_place() {
        let lowered = crate::lang::ts::compile(PLACES).expect("PLACES reads");
        let mut store = holon_core::MapResolver::new();
        crate::text::restore(&lowered.doc, &mut store, &crate::composites::Names::new());
        let labels: std::collections::BTreeMap<String, String> = super::handlers(PLACES, &lowered, &mut store).places.into_iter().map(|(label, p)| (p.called, label)).collect();
        // The function's mistake, as the printer says it while writing the route that calls it.
        let tag = "the function \"tag\" computes: a test's mistake";
        let tag_said = "the function \"tag\" doesn't only compute (a test's mistake): a function only computes, so move it into the route or action that calls \"tag\"";
        let called: Vec<&'static str> = WRITTEN.iter().map(|(_, c, _)| *c).collect();
        let mut sets: Vec<Vec<&'static str>> = called.iter().map(|c| vec![*c]).collect();
        for (i, a) in called.iter().enumerate() {
            sets.extend(called[i + 1..].iter().map(|b| vec![*a, *b]));
        }
        sets.push(called.clone());
        let mut wrong = Vec::new();
        for set in &sets {
            // Each handler refused by its label; the function by the route calling it.
            let mut refuse: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
            for c in set {
                let (label, why) = match *c {
                    "function tag" => (&labels["POST /b"], tag.to_string()),
                    c => (labels.get(c).unwrap_or_else(|| panic!("{c} has a label: {labels:?}")), format!("{c} is written wrong on purpose")),
                };
                refuse.entry(label.clone()).or_insert(why);
            }
            // POST /b stops at the function it calls first (the set names the function first):
            // only the function's mistake is said.
            let both = set.contains(&"function tag") && set.contains(&"POST /b");
            let mut want: Vec<(&str, u32, String)> = set
                .iter()
                .filter(|c| !(both && **c == "POST /b"))
                .map(|c| {
                    let text = WRITTEN.iter().find(|(_, called, _)| called == c).map(|(t, ..)| *t).unwrap();
                    let (_, line) = place(text);
                    let detail = if *c == "function tag" { tag_said.to_string() } else { format!("{c} is written wrong on purpose") };
                    (*c, line, detail)
                })
                .collect();
            want.sort_by_key(|(_, line, _)| *line);
            let message = match want.as_slice() {
                [("function tag", _, d)] => d.clone(),
                [(c, line, d)] => format!("this flow's steps can't be written back as text at {c} (line {line}), so the canvas couldn't show it: {d}"),
                _ => {
                    let all: Vec<String> = want.iter().map(|(c, line, d)| format!("at {c} (line {line}): {d}")).collect();
                    format!("this flow's steps can't be written back as text in {} places, so the canvas couldn't show it: {}", want.len(), all.join("; "))
                }
            };
            let refuse = refuse.clone();
            match printed_with(move |label| refuse.get(label).cloned()) {
                Err(e) if e.message == message && e.span.start.line == want[0].1 => {}
                got => wrong.push(format!("{set:?} refused: {got:?}\n  wanted at line {}: {message}", want[0].1)),
            }
        }
        assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), sets.len(), wrong.join("\n"));
    }

    /// **Guards:** a text's line endings say nothing (R198): each sample with its lines ended by
    /// `\r\n`, and by a lone `\r`, is taken and is the same steps as its text ended by `\n`, as
    /// JavaScript reads the three alike (a template's text too).
    ///
    /// **Why:** a js() body kept its `\r`s, so a CRLF copy (a Windows editor's, git's autocrlf)
    /// was another flow than its LF text, and refused: written back, its body had `\n`s.
    ///
    /// **If it fails:** the sample and the ending name the copy that reads as other steps.
    #[test]
    fn a_texts_line_endings_say_nothing() {
        let mut wrong = Vec::new();
        for s in samples::samples() {
            let lf = s.text.replace("\r\n", "\n");
            let unit = |text: &str| compile(text).map_err(|e| e.message).and_then(|l| super::unit_of(&l.doc));
            let want = unit(&lf);
            assert!(want.is_ok(), "{} is taken: {want:?}", s.name);
            for (ending, copy) in [("\\r\\n", lf.replace('\n', "\r\n")), ("\\r", lf.replace('\n', "\r"))] {
                let got = unit(&copy);
                if got != want {
                    wrong.push(format!("{} with its lines ended by {ending}: {got:?}", s.name));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Small flows at the edges of what a function, a list's function, a branch and a return can
    /// hold: taken when the way back writes them as the same steps, refused (with the mistake, at
    /// its line) when it can't.
    #[test]
    fn a_text_is_taken_only_when_written_back() {
        let refused = |line: u32, said: &str| Some((line, said.to_string()));
        // Each row: what it is, its text, and the line and mistake it is refused with (none: taken).
        type Row<'a> = (&'a str, &'a str, Option<(u32, String)>);
        let rows: &[Row] = &[
            (
                "a function that starts an action inside its if, called under an if",
                include_str!("../../tests/agree/function-under-if.holon.ts"),
                None,
            ),
            ("a function that writes, called in a try that fails", include_str!("../../tests/agree/failed-try-keeps-function-write.holon.ts"), None),
            (
                "a function that writes, called by the function given to map (C3: the list hands it out)",
                include_str!("../../tests/agree/list-function-write-dropped.holon.ts"),
                None,
            ),
            (
                "the function given to map starts an action, below a return",
                include_str!("../../tests/agree/list-start-after-return.holon.ts"),
                None,
            ),
            (
                "a function whose start is one side of a choice",
                include_str!("../../tests/agree/choice-inside-function.holon.ts"),
                None,
            ),
            // Owed by the way back until the reached rule tied a function's steps to its call
            // (on_par.rs's table, struck then).
            ("a function of the flow starting its flow's action", "import { action, flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nexport const ping = action((x) => x)\n\nfunction ask(x) {\n  ping(x)\n  return 1\n}\n\nroute.post(\"/\", (req) => ask(req.json))\n", None),
            ("a request on one side of a ?: in a function", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nasync function ask(x) {\n  return x === \"a\" ? (await api.post(\"/in\", { body: x })).status : 0\n}\n\nroute.post(\"/\", async (req) => await ask(req.json))\n", None),
            // Owed by the way back until a list's function handed out what it makes (C3).
            ("a write in a list method's function", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction keep(x) {\n  ++state.n\n  return `${x}!`\n}\n\nroute.post(\"/\", (req) => req.json.map((x) => keep(x)))\n", None),
            ("a request for each item of a list", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => req.json.map((x) => api.get(`/a/${x}`).status))\n", None),
            // Owed by the way back until && and || tied a function on the truth of what comes before (C3).
            ("&& around an awaited function of the flow", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nasync function ask(x) {\n  const sent = await api.post(\"/in\", { body: x })\n  return sent.status\n}\n\nroute.post(\"/\", async (req) => {\n  const got = req.json.c && await ask(\"a\")\n  return \"end\"\n})\n", None),
            ("|| around an awaited function of the flow", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nasync function ask(x) {\n  const sent = await api.post(\"/in\", { body: x })\n  return sent.status\n}\n\nroute.post(\"/\", async (req) => {\n  const got = req.json.c || await ask(\"a\")\n  return \"end\"\n})\n", None),
            // Written back since C3: the call in the branch, by its place there.
            ("a function's call in a ?? branch of a list's function", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction keep(x) {\n  state.w = x\n  return `did ${x}`\n}\n\nroute.post(\"/\", (req) => req.json.map((x) => ({ a: \"did a\" })[x] ?? keep(x)))\n", None),
            ("a function whose request's answer is unread, under its own if", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nasync function ask(x) {\n  if (x) {\n    const sent = await api.post(\"/in\", { body: x })\n  }\n  return 1\n}\n\nroute.post(\"/\", async (req) => await ask(req.json.a))\n", None),
            // JavaScript keeps `undefined` for each item; the flow has no such value.
            (
                "a list's function answering a write",
                "import { flow, route } from \"holon\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => req.json.map((x) => marks.put(x, x)))\n",
                refused(6, "a write, a send or a log answers nothing a list can keep: put it in a function of the flow's, as a statement of its own, and return a value"),
            ),
            ("a write in a finally, below a return", include_str!("../../tests/agree/finally-after-return.holon.ts"), None),
            ("an action answering early, above its wait", include_str!("../../tests/agree/early-answer-above-wait.holon.ts"), None),
            ("a choice whose test reads a collection, below a return", include_str!("../../tests/agree/choice-test-read-after-return.holon.ts"), None),
            ("a start in a choice, its result read in a branch not taken", include_str!("../../tests/agree/call-read-only-in-untaken-branch.holon.ts"), None),
            ("a send reading a collection, below a return", include_str!("../../tests/agree/read-after-return.holon.ts"), None),
            ("a write on the line after one that fails", include_str!("../../tests/agree/line-after-failure-no-try.holon.ts"), None),
            ("a key written again in an if on nothing", include_str!("../../tests/agree/if-on-nothing-undoes-write.holon.ts"), None),
            // C4: a finally and a try without a catch held to the returns above the try, and a
            // call in a branch made where the branch is taken, read or not.
            ("a try without a catch, below a return", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  try {\n    ++state.fin\n  } finally {\n    state.done = 1\n  }\n  return \"end\"\n})\n", None),
            ("a function whose start is in a choice, its value read in a branch not taken", "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nexport const ping = action((x) => ++state.pinged)\n\nfunction maybe(x) {\n  return x ? ping(x) : 0\n}\n\nroute.post(\"/\", (req) => {\n  const got = maybe(req.json.a)\n  return req.json.c ? got : \"no\"\n})\n", None),
            ("a request in a choice past an action's wait", "import { action, event, flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/go/:token\", () => \"ok\", { resumes: \"go\" })\n\nexport const job = action(async (asked) => {\n  const go = await event(\"go\", { expires: \"1d\" })\n  const checked = asked.check ? await api.get(\"/check\") : undefined\n  return { done: checked.status }\n})\n", None),
            // S2 2b: a function's failure ends its caller, the lines below a failure in any
            // handler aren't reached, and a try with a finally and no catch keeps the failure.
            ("a function that fails, a line below its call", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction read(t) {\n  const parsed = JSON.parse(t)\n  ++state.inner\n  return parsed\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json.text)\n  ++state.n\n  return \"end\"\n})\n", None),
            ("an action whose step fails, a line below it", "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nexport const pay = action((input) => {\n  const parsed = JSON.parse(input.text)\n  ++state.n\n  return \"done\"\n})\n\nroute.post(\"/\", (req) => pay(req.json))\n", None),
            ("a clock whose step fails, a line below it", "import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nevery(\"1m\", () => {\n  const parsed = JSON.parse(state.text)\n  state.got = parsed\n})\n", None),
            ("a function whose effect that can fail comes before its other lines", "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction both(x) {\n  ++state.f\n  const put = marks.put(\"k\", x)\n  const did = `did ${x}`\n  return { put, did }\n}\n\nfunction parsed(x) {\n  state.p = JSON.parse(x)\n  const put = marks.put(\"p\", x)\n  return put\n}\n\nroute.post(\"/\", (req) => {\n  both(req.text)\n  parsed(req.text)\n  return \"end\"\n})\n", None),
            ("a switch whose cases return a calculation, below a return", "import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  const a = req.json?.a\n  const b = req.json?.b\n  if (typeof a !== \"number\" || typeof b !== \"number\") return status(400)\n  switch (req.json.op) {\n    case \"add\":\n      return a + b\n    case \"div\":\n      return a / b\n    case \"less\":\n      return a < b\n  }\n  return status(400)\n})\n", None),
            ("a function with a doing line above a step that can fail", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction read(t) {\n  ++state.inner\n  const parsed = JSON.parse(t)\n  return parsed\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json.text)\n  return \"end\"\n})\n", None),
            ("a try with a finally and no catch, its step failing", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  try {\n    const parsed = JSON.parse(req.json.text)\n    ++state.n\n  } finally {\n    ++state.fin\n  }\n  ++state.after\n  return \"end\"\n})\n", None),
            // Stage 3 step 4f: a step that can fail in a `finally`, past which its lines below
            // are (lower.rs `Aside`), its failure the one that goes on.
            ("a try with a finally whose step can fail", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  let p\n  let q\n  try {\n    p = JSON.parse(req.body)\n    ++state.n\n  } finally {\n    ++state.fin\n    q = decodeURIComponent(req.query.q)\n  }\n  return { p, q }\n})\n", None),
            // A step that can fail in a `switch` case (a comparison, stage 3 step 5; a calculation,
            // step 6), the function returning what the cases give: tied to its case, not to the
            // value the cases join, which `return r` renames it from (ts.rs `Reader::rename`).
            ("a switch case's comparison and calculation, returned", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction pick(op, v) {\n  let r\n  switch (op) {\n    case \"lt\":\n      r = v < 1\n      break\n    case \"inv\":\n      r = 1 / v\n      break\n    default:\n      r = v\n  }\n  return r\n}\n\nroute.post(\"/\", (req) => pick(req.json.op, req.json.v))\n", None),
            // S2 2c: in a function, a step that can fail in a branch of a `try` with a finally (its
            // failure answered by the function's, no line tied below it) was off the chain, and the
            // finally's line read back past it.
            ("a function's try with a finally and no catch, its step that can fail under an if", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction read(x) {\n  try {\n    if (x.go) {\n      const p = JSON.parse(x.text)\n      return p\n    }\n  } finally {\n    ++state.f\n  }\n  return \"skipped\"\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json)\n  return got\n})\n", None),
            // S2 2e: what `catch (e)` gives, written back as a catch that names it.
            ("catch (e) of a parse in a branch of a choice", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  try {\n    const p = req.json.raw ? JSON.parse(req.json.text) : req.json.text\n    return p\n  } catch (e) {\n    return e.message\n  }\n})\n", None),
            ("catch (e) of two parses, the second under the first", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  try {\n    const a = JSON.parse(req.json.a)\n    const b = JSON.parse(req.json.b)\n    return [a, b]\n  } catch (e) {\n    return e.name + \": \" + e.message\n  }\n})\n", None),
            ("catch (e) writing what failed, in a file handler, its parses in both branches", "import { flow, gunzip, on, unzip } from \"holon\"\nimport inbox from \"folder:inbox\"\nimport seen from \"collection:seen\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\non.file.created(inbox, (f) => {\n  try {\n    const got = f.name.endsWith(\".gz\") ? { [f.name]: gunzip(inbox.bytes(f.name)) } : unzip(inbox.bytes(f.name))\n    seen[f.name] = { files: Object.keys(got) }\n  } catch (e) {\n    seen[f.name] = { refused: e.message }\n  }\n})\n", None),
            ("catch (e) in a function, its caller reading what it returns", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction read(t) {\n  try {\n    return JSON.parse(t)\n  } catch (e) {\n    return e.name\n  }\n}\n\nroute.post(\"/\", (req) => read(req.json.text))\n", None),
            ("typeof of a parse in a try", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  try {\n    return typeof JSON.parse(req.json.text)\n  } catch {\n    return \"caught\"\n  }\n})\n", None),
            ("a function that puts, in a choice of a handler, its field read", "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction both(x) {\n  ++state.f\n  const put = marks.put(\"k\", x)\n  const did = `did ${x}`\n  return { put, did }\n}\n\nroute.post(\"/\", (req) => {\n  const got = req.json.c ? both(\"a\").did : undefined\n  return \"end\"\n})\n", None),
            // Stage 3 step 4: `e.message` is a read that can fail, so the answer's `c ? a : b`
            // (the catch's message or the `?.` read below the try) is written in two parts, the
            // second on a line of its own: the condition, written in each, read back as two steps.
            ("catch (e) answering with its message, a ?. read below the try", "import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  let mine\n  try {\n    mine = JSON.parse(req.body)\n  } catch (e) {\n    return status(400, e.message)\n  }\n  return mine?.status\n})\n", None),
            // Stage 3's step of four refusals (hq's piles, 2026-12-19): each taken, its steps written
            // back as the same. A parameter passed on through the guard the lowering shares it by
            // (print.rs `prepare`'s captures); a piece holding a step tied to a branch of its own,
            // above a choice that doesn't choose it (`Block::lift_out_of_branches`: `?.`, `&&`, `?:`
            // and `??`, and one written in the branch, kept there); a function whose every value
            // answers a call (`one_value`); a function written in place, one expression
            // (`read_past_itself`); a function's lines in the chain's order (`chain_in_order`'s
            // `ahead`).
            ("a function's parameter read in an arrow and beside it", "import { flow, range, route, text_length } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction codes(nm) {\n  return range(text_length(nm)).map((i) => nm.charCodeAt(i))\n}\n\nroute.post(\"/\", (req) => codes(req.json.name))\n", None),
            ("a value made before a choice, a step in it in a branch of its own", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction chained(x, s, t) {\n  const v = x?.b.c\n  return t === 1 ? v : s\n}\n\nfunction both(x, s, t) {\n  const v = x && s.n\n  return t === 1 ? v : 0\n}\n\nfunction chosen(x, s, t) {\n  const v = x ? s.n : 0\n  return t === 1 ? v : 1\n}\n\nfunction fallen(x, s) {\n  const sid = x.id ?? `S${s.n + 1}`\n  return x.t === \"\" ? { bad: 1 } : { id: sid }\n}\n\nfunction twice(x, s, t) {\n  const v = x ?? s.n\n  const w = v ?? t.k\n  return t === 1 ? w : 0\n}\n\nfunction inside(x, s, t) {\n  return t === 1 ? (x.id ?? s.n) : 0\n}\n\nroute.post(\"/\", (req) => {\n  const j = req.json\n  return { a: chained(j.x, j.s, j.t), b: both(j.x, j.s, j.t), c: chosen(j.x, j.s, j.t), d: fallen(j.x, j.s), e: twice(j.x, j.s, j.t), f: inside(j.x, j.s, j.t) }\n})\n", None),
            ("an arrow calling a function whose last list method can fail", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction waits(t) {\n  return (t.plan ?? []).filter((x) => x.state === \"waiting\").map((x) => x.waits.task)\n}\n\nroute.post(\"/\", (req) => req.json.map((t) => waits(t)))\n", None),
            ("an arrow reading what it uses from around it past a ?? whose fallback can fail", "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/\", (req) => {\n  const j = req.json\n  return (j.keys ?? []).map((k) => [k, (j.whole ?? {})[k] ?? JSON.parse(\"null\")])\n})\n", None),
            ("a function's outputs each on a line, in the unit's order and not the chain's", "import { flow, json_stringify, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nfunction misc(a, b) {\n  return { x: (a / 2).toFixed(1), y: json_stringify([1]) === json_stringify([1]), z: b + 1 }\n}\n\nroute.post(\"/\", (req) => misc(req.json.a, req.json.b))\n", None),
        ];
        let mut wrong = Vec::new();
        for (what, src, want) in rows {
            let got = compile(src).err().map(|e| (e.span.start.line, e.message));
            if got != *want {
                wrong.push(format!("{what}:\n  want {want:?}\n  got  {got:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
