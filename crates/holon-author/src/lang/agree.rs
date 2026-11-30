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

use holon_core::MapResolver;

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
    let back = match print::read_back(lowered.name.as_deref(), &lowered.doc, &mut store, &Names::new(), &lowered.names) {
        Ok((_, _, back)) => back,
        // A flow wrong as a whole (two routes on one path, a flow that doesn't build) is refused
        // where it is checked whole, in its own words, which the printer's would only hide.
        Err(_) if !whole(&lowered.doc) => return Ok(()),
        Err(e) => return Err(refusal(src, lowered, &e)),
    };
    let back = back.map_err(|e| match too_deep(&e.message) {
        true => deep(src),
        false => LowerError {
            span: flow_span(src),
            message: format!("written back from its steps, this text doesn't read again ({e}), so the canvas couldn't show it: write it another way (and please report it: Holon's two readings of a text should agree)"),
        },
    })?;
    // A document whose flow doesn't build is refused where it is checked whole, with its own
    // reason; only the units of one that builds are compared.
    if let Ok(was) = unit_of(&lowered.doc)
        && unit_of(&back.doc).ok().as_ref() != Some(&was)
    {
        return Err(LowerError {
            span: flow_span(src),
            message: "written back from its steps, this text reads as another flow, so the canvas would show something other than what runs: write it another way (and please report it: Holon's two readings of a text should agree)".into(),
        });
    }
    Ok(())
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
        return LowerError { span: flow_span(src), message: format!("this flow's steps can't be written back as text, so the canvas couldn't show it: {said}") };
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
/// the text writes in a row (early returns, writes under an `if`, a try's statements) or in each
/// other (calls, templates, sums, powers), several levels for one of the text's.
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

/// The span of `function name(…)`'s name in `src`.
fn function_span(src: &str, name: &str) -> Option<Span> {
    ts::parse(src).ok()?.items.iter().find_map(|i| match i {
        Item::Holon(h) if h.name.text == name => Some(h.name.span),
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
            ("a function of the flow starting its flow's action", "import { action, flow, route } from \"holon\"\n\nflow(\"f\", { port: 8080 })\n\nexport const ping = action((x) => x)\n\nfunction ask(x) {\n  ping(x)\n  return 1\n}\n\nroute.post(\"/\", (req) => ask(req.json))\n", None),
            ("a request on one side of a ?: in a function", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nasync function ask(x) {\n  return x === \"a\" ? (await api.post(\"/in\", { body: x })).status : 0\n}\n\nroute.post(\"/\", async (req) => await ask(req.json))\n", None),
            // Owed by the way back until a list's function handed out what it makes (C3).
            ("a write in a list method's function", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nfunction keep(x) {\n  ++state.n\n  return `${x}!`\n}\n\nroute.post(\"/\", (req) => req.json.map((x) => keep(x)))\n", None),
            ("a request for each item of a list", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => req.json.map((x) => api.get(`/a/${x}`).status))\n", None),
            // Owed by the way back until && and || tied a function on the truth of what comes before (C3).
            ("&& around an awaited function of the flow", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nasync function ask(x) {\n  const sent = await api.post(\"/in\", { body: x })\n  return sent.status\n}\n\nroute.post(\"/\", async (req) => {\n  const got = req.json.c && await ask(\"a\")\n  return \"end\"\n})\n", None),
            ("|| around an awaited function of the flow", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nasync function ask(x) {\n  const sent = await api.post(\"/in\", { body: x })\n  return sent.status\n}\n\nroute.post(\"/\", async (req) => {\n  const got = req.json.c || await ask(\"a\")\n  return \"end\"\n})\n", None),
            // Written back since C3: the call in the branch, by its place there.
            ("a function's call in a ?? branch of a list's function", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nfunction keep(x) {\n  state.w = x\n  return `did ${x}`\n}\n\nroute.post(\"/\", (req) => req.json.map((x) => ({ a: \"did a\" })[x] ?? keep(x)))\n", None),
            ("a function whose request's answer is unread, under its own if", "import { flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nasync function ask(x) {\n  if (x) {\n    const sent = await api.post(\"/in\", { body: x })\n  }\n  return 1\n}\n\nroute.post(\"/\", async (req) => await ask(req.json.a))\n", None),
            // JavaScript keeps `undefined` for each item; the flow has no such value.
            (
                "a list's function answering a write",
                "import { flow, route } from \"holon\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => req.json.map((x) => marks.put(x, x)))\n",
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
            ("a try without a catch, below a return", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  try {\n    ++state.fin\n  } finally {\n    state.done = 1\n  }\n  return \"end\"\n})\n", None),
            ("a function whose start is in a choice, its value read in a branch not taken", "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nexport const ping = action((x) => ++state.pinged)\n\nfunction maybe(x) {\n  return x ? ping(x) : 0\n}\n\nroute.post(\"/\", (req) => {\n  const got = maybe(req.json.a)\n  return req.json.c ? got : \"no\"\n})\n", None),
            ("a request in a choice past an action's wait", "import { action, event, flow, route } from \"holon\"\nimport api from \"host:api.example.com\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/go/:token\", () => \"ok\", { resumes: \"go\" })\n\nexport const job = action(async (asked) => {\n  const go = await event(\"go\", { expires: \"1d\" })\n  const checked = asked.check ? await api.get(\"/check\") : undefined\n  return { done: checked.status }\n})\n", None),
            // S2 2b: a function's failure ends its caller, the lines below a failure in any
            // handler aren't reached, and a try with a finally and no catch keeps the failure.
            ("a function that fails, a line below its call", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nfunction read(t) {\n  const parsed = JSON.parse(t)\n  ++state.inner\n  return parsed\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json.text)\n  ++state.n\n  return \"end\"\n})\n", None),
            ("an action whose step fails, a line below it", "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nexport const pay = action((input) => {\n  const parsed = JSON.parse(input.text)\n  ++state.n\n  return \"done\"\n})\n\nroute.post(\"/\", (req) => pay(req.json))\n", None),
            ("a clock whose step fails, a line below it", "import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nevery(\"1m\", () => {\n  const parsed = JSON.parse(state.text)\n  state.got = parsed\n})\n", None),
            ("a function with a doing line above a step that can fail", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nfunction read(t) {\n  ++state.inner\n  const parsed = JSON.parse(t)\n  return parsed\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json.text)\n  return \"end\"\n})\n", None),
            ("a try with a finally and no catch, its step failing", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => {\n  try {\n    const parsed = JSON.parse(req.json.text)\n    ++state.n\n  } finally {\n    ++state.fin\n  }\n  ++state.after\n  return \"end\"\n})\n", None),
            // S2 2c: in a function, a step that can fail in a branch of a `try` with a finally (its
            // failure answered by the function's, no line tied below it) was off the chain, and the
            // finally's line read back past it.
            ("a function's try with a finally and no catch, its step that can fail under an if", "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { port: 8080 })\n\nfunction read(x) {\n  try {\n    if (x.go) {\n      const p = JSON.parse(x.text)\n      return p\n    }\n  } finally {\n    ++state.f\n  }\n  return \"skipped\"\n}\n\nroute.post(\"/\", (req) => {\n  const got = read(req.json)\n  return got\n})\n", None),
            // S2 2e: what `catch (e)` gives, written back as a catch that names it.
            ("catch (e) of a parse in a branch of a choice", "import { flow, route } from \"holon\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => {\n  try {\n    const p = req.json.raw ? JSON.parse(req.json.text) : req.json.text\n    return p\n  } catch (e) {\n    return e.message\n  }\n})\n", None),
            ("catch (e) of two parses, the second under the first", "import { flow, route } from \"holon\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => {\n  try {\n    const a = JSON.parse(req.json.a)\n    const b = JSON.parse(req.json.b)\n    return [a, b]\n  } catch (e) {\n    return e.name + \": \" + e.message\n  }\n})\n", None),
            ("catch (e) writing what failed, in a file handler, its parses in both branches", "import { flow, gunzip, on, unzip } from \"holon\"\nimport inbox from \"folder:inbox\"\nimport seen from \"collection:seen\"\n\nflow(\"f\", { port: 8080 })\n\non.file.created(inbox, (f) => {\n  try {\n    const got = f.name.endsWith(\".gz\") ? { [f.name]: gunzip(inbox.bytes(f.name)) } : unzip(inbox.bytes(f.name))\n    seen[f.name] = { files: Object.keys(got) }\n  } catch (e) {\n    seen[f.name] = { refused: e.message }\n  }\n})\n", None),
            ("catch (e) in a function, its caller reading what it returns", "import { flow, route } from \"holon\"\n\nflow(\"f\", { port: 8080 })\n\nfunction read(t) {\n  try {\n    return JSON.parse(t)\n  } catch (e) {\n    return e.name\n  }\n}\n\nroute.post(\"/\", (req) => read(req.json.text))\n", None),
            ("typeof of a parse in a try", "import { flow, route } from \"holon\"\n\nflow(\"f\", { port: 8080 })\n\nroute.post(\"/\", (req) => {\n  try {\n    return typeof JSON.parse(req.json.text)\n  } catch {\n    return \"caught\"\n  }\n})\n", None),
            ("a function that puts, in a choice of a handler, its field read", "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { port: 8080 })\n\nfunction both(x) {\n  ++state.f\n  const put = marks.put(\"k\", x)\n  const did = `did ${x}`\n  return { put, did }\n}\n\nroute.post(\"/\", (req) => {\n  const got = req.json.c ? both(\"a\").did : undefined\n  return \"end\"\n})\n", None),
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
