//! Where a flow's step runs on a path its text says the run never takes, or doesn't run where it
//! says it does: the debts of "reached", one smallest flow each.
//!
//! **Marks:** docs/LANGUAGE.md#6.1;
//! docs/engineering/themes/testing.md#What a flow's text says is what it does
//!
//! A flow reads as JavaScript and is run as a graph, where a step not reached is one whose
//! trigger was tied to what skips it. Where the tie is missing, or tied to the wrong thing, the
//! flow does what its text doesn't say. Each such difference is a named debt here, with the
//! smallest flow that shows it, the one request that shows it, what JavaScript does with that
//! request (written as marks: what the run started, sent, wrote, read and answered, and whether
//! it parked) and what the flow does today. The table holds itself:
//! - a row that no longer differs fails until its debt is struck (each step of the reached rule
//!   strikes its rows in its own commit);
//! - a row that differs in another way than recorded fails;
//! - a row whose text the round trip refuses (`lang::compile`) fails: since C3, when a list's
//!   function hands out what it makes, the round trip takes every row.
//!
//! Seven of the debts have a long form: the same flow written so that today's compiler gets it
//! right. It does what JavaScript does with it today, and is the target of its debt's step: once
//! the rule is in, the short form must behave as its long form does.
//!
//! The marks are read from the run's record: `started` the runs of the flow's actions, `sent` a
//! channel's sends and `wrote` the state written (in any of the request's runs), `read` the reads
//! a run asked of a collection, `parks` a run waiting.

use super::*;

/// A named difference between a flow and what its text says, and the one sentence that says it.
pub(super) struct Debt {
    pub(super) name: &'static str,
    pub(super) says: &'static str,
}

// S (a failed try keeps what its functions made) and the started half were struck by C7
// (2026-11-25): a try works as JavaScript's does and keeps what its block did above the line that
// failed, a function's writes and starts with the rest, so neither is a difference any more.
// L (what a list's function makes is dropped) was struck by C3: a list's function hands out
// what it makes, once per item (core's `did`).
// G (a list's function goes on past an item that fails, new in the list grid 2026-11-22) was
// struck by S2 3 (2026-11-27): a list method's function whose line fails outside a `try` gives its
// failure through the method, which applies no item after it, and the line holding the method
// fails as any step that can fail does (core's `Did::failure`, lower.rs `lambda`).
// "a findLast starts and asks in the items' order" was struck by C3: each application asks at
// the order it is made in.
// "a reviver's nothing is null" (new in the list grid 2026-11-22) was struck by S2 3a
// (2026-11-27): a JSON.parse reviver or JSON.stringify replacer whose function fails on an item
// gives that failure through the parse or the stringify, which calls it for no item after, and the
// line fails as step A's list methods do (core's `json_out`, through `Did::failure`).
/// New in the list grid (2026-11-22): a fold stops calling its function once the result so far
/// is nothing.
// Stage 3 step 6 (decision 8): a sum that can't be made fails, so the text and the handle added
// fail at the first item, where they gave nothing; the fold stops there all the same.
pub(super) const A_FOLD_STOPS_AT_NOTHING: Debt = Debt {
    name: "a fold stops at a start's handle",
    says: "a reduce whose function adds a start's handle to a text (a handle is nothing in a flow, and a sum with nothing fails) fails at the first item, after its one start, where JavaScript goes on (its sum is a text)",
};
// R173 (a list's function starts where the run doesn't go) was struck by C3: the list call takes
// a trigger, tied as any step that does something.
// W (a finally forgets the returns above), Z (a call in an arm read only in a branch not taken
// isn't made) and Z's one call deeper were struck by C4: a finally is reached where its try is,
// and a call in a branch is made where the branch is taken, read or not.
/// New in C10 (2026-11-24): a list holding an item that didn't arrive is nothing as a whole, where
/// JavaScript keeps `undefined` there and JSON writes it `null`. Not a reached difference: what a
/// missing value is belongs to the stages that say it (text-means-javascript S3, S5).
pub(super) const A_LIST_WITH_A_MISSING_ITEM_IS_NOTHING: Debt = Debt {
    name: "a list holding a missing item is nothing",
    says: "a list one of whose items is missing (a field the request lacks, or a list function's answer for an item) has no value, so JSON.stringify of it gives nothing and the route answers 404, where JavaScript writes the missing item as null ([null,2])",
};
// P+R (a wait past a return that answered still waits) and its sibling (a wait past a test with
// no value still waits) were struck by C6: a wait is a step that does something, tied to where its
// line is reached, so a run that answered above it, or ended there, isn't parked.
// A (an arm's test is read before its statement is reached), R (a read is asked where its
// statement isn't reached) and R's other side (a read nothing reached goes on to use isn't asked)
// were struck by S2 4 (2026-11-27): a read can fail, so it is a step tied to where its line is
// reached, as a write or a start is, and asked there whether its value is used or not.
/// New in S2 2b (2026-11-26): a write whose value didn't arrive is not made, where JavaScript
/// writes `undefined`. Shown by a `finally` writing what its `try` failed to make (the canvas
/// piece of piece-examples.md's example 2, written back as its text). Not a reached difference:
/// what a missing value is belongs to the stages that say it (text-means-javascript S3, S5).
pub(super) const A_WRITE_OF_A_MISSING_VALUE_IS_NOT_MADE: Debt = Debt {
    name: "a write of a value that isn't there is not made",
    says: "a state write whose value didn't arrive (a finally writing what its try failed to parse) writes nothing, where JavaScript writes undefined there",
};
/// Found in S2 2b (2026-11-26), older than S2: a function's returned names are its outputs, and a
/// caller's `got.p` reads output `p`, so where the function has one output named `p` the field read
/// gives the whole value. Not a reached difference, and no stage of text-means-javascript names it:
/// what a function hands back is the owner's to place.
pub(super) const A_FIELD_OF_A_ONE_OUTPUT_FUNCTION_IS_ITS_WHOLE_VALUE: Debt = Debt {
    name: "a field of a one-output function's value is the whole value",
    says: "a function that returns one name (const p = …; return p) is called as a step with the output p, so got.p is p itself, where JavaScript reads the field p of what the function returned",
};
/// Found in S2 2b (2026-11-26), older than S2: `return { p: x }` names the function's outputs, so
/// a record of one field is returned as that field. Not a reached difference, and no stage of
/// text-means-javascript names it: what a function hands back is the owner's to place.
pub(super) const A_ONE_FIELD_RECORD_RETURNED_IS_ITS_FIELD: Debt = Debt {
    name: "a record of one field returned by a function is that field",
    says: "a function that returns { p: x } has the one output p, so its caller gets x, where JavaScript gets the record { p: x }",
};
// B, "a line after a failure outside a try still runs", struck by S2 (2a, 2026-11-25): in a route,
// a step that can fail outside a `try` ends the route where it fails, as JavaScript's throw does,
// and the route answers 500 (row 11 does as JavaScript does; the grids' 15 site runs and 30 runs
// owed under it before are none). Since 2b (2026-11-26) a function's body, an action's and every
// other handler's too, and a function's failure ends its caller (rows 24 to 27). Since S2 3
// (2026-11-27) a list method's function too, through the method (row 16).

/// Found in stage 3 step 4 (2026-12-19), older than it: a key written above an `if` and again in
/// it is written once, where its value is last settled (ts.rs `update_write`), so that one write
/// is tied past the `if`'s test. A test that fails (`req.json.c` where the body isn't JSON, since
/// stage 3 step 4; a parse before it) ends the run before the write, where JavaScript has made the
/// first write above the `if`. The one write's value is chosen by the test, so where the test fails
/// it has none, and a write of no value is not made: what the joined value is there, not where a
/// step is reached (its sites read as their paths say). Since stage 3 step 5 a comparison that
/// can't be made fails too (`req.json.n > 10` on a text `n`), where JavaScript compares. Where a
/// joined write is tied, and what it holds past a failing test, is the owner's to place.
pub(super) const A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE: Debt = Debt {
    name: "a write above an if whose test fails is not made",
    says: "state.k written above an if and again inside it is one write, tied past the if's test, so a test that fails (req.json.c where the body isn't JSON) ends the run with nothing written, where JavaScript has written the first value",
};

/// Every debt of the table, each to be struck when no row differs under it.
pub(super) const DEBTS: &[&Debt] = &[
    &A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE,
    &A_FOLD_STOPS_AT_NOTHING,
    &A_LIST_WITH_A_MISSING_ITEM_IS_NOTHING,
    &A_WRITE_OF_A_MISSING_VALUE_IS_NOT_MADE,
    &A_FIELD_OF_A_ONE_OUTPUT_FUNCTION_IS_ITS_WHOLE_VALUE,
    &A_ONE_FIELD_RECORD_RETURNED_IS_ITS_FIELD,
];

/// How a row stands today.
enum Today {
    /// The flow does what JavaScript does.
    AsJavascript,
    /// The flow is taken and does these marks instead, under the debt. (Until C3 a row could also
    /// be refused by the round trip and deployed by the reader alone; none is now, and a row the
    /// round trip refuses fails.)
    Differs(&'static Debt, &'static str),
}

// The owner's question asked with C7 (2026-11-25), whether a request written on its own line in a
// `try`, its value not bound, runs the catch when it fails (a host that refuses the connection),
// as JavaScript's `await fetch(…)` throws there, was answered "Yes, run the catch" and built by
// stage 3 step 4c: a request is a step that can fail, and a `try`'s catch runs where a step in it
// failed. (A start and a send fail nowhere: core's `START_FAILS` is empty, and a send isn't a call
// that answers.) Its row does as JavaScript does; while it waited, a row could wait for the owner.

/// One row: a plain name, the short text (its route `POST /go`), the request, whether the answer
/// is compared, what JavaScript does, how it stands today, and the long form with what JavaScript
/// does with it (and so the flow does today).
struct Row {
    name: &'static str,
    text: &'static str,
    request: &'static str,
    answer: bool,
    javascript: &'static str,
    today: Today,
    long: Option<(&'static str, &'static str)>,
}

const PING: &str = "export const ping = action((x) => ++state.pinged)\n";

fn rows() -> Vec<Row> {
    vec![
        Row {
            name: "a function that starts something, called under an if that doesn't hold",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-01\", { deployment: { port: 19601 } })\n\n@PING@\nfunction ask(x) {\n  if (x) {\n    ping(x)\n  }\n  return 1\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const asked = ask(req.json.a)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"a":"x"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: Some((
                "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-01-long\", { deployment: { port: 19621 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    if (req.json.a) {\n      ping(req.json.a)\n    }\n  }\n  return \"end\"\n})\n",
                "answers \"end\"",
            )),
        },
        Row {
            name: "a function that writes, in a try that then fails",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-02\", { deployment: { port: 19602 } })\n\nfunction bump(x) {\n  ++state.n\n  return x + \"!\"\n}\n\nroute.post(\"/go\", (req) => {\n  try {\n    const n = bump(req.json.a)\n    const parsed = JSON.parse(req.json.text)\n  } catch {\n    return \"bad\"\n  }\n  return \"end\"\n})\n",
            request: r#"{"a":"x","text":"{bad"}"#,
            answer: true,
            javascript: "answers \"bad\"; writes n = 1",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-02-long\", { deployment: { port: 19622 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    ++state.n\n    const parsed = JSON.parse(req.json.text)\n  } catch {\n    return \"bad\"\n  }\n  return \"end\"\n})\n",
                "answers \"bad\"; writes n = 1",
            )),
        },
        Row {
            name: "a function that writes, given to a list's map",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-03\", { deployment: { port: 19603 } })\n\nfunction keep(x) {\n  ++state.n\n  return x + \"!\"\n}\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a].map((x) => keep(x))\n  return \"end\"\n})\n",
            request: r#"{"a":"x"}"#,
            answer: true,
            javascript: "answers \"end\"; writes n = 1",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a list's function that starts something, below a return that answered",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-04\", { deployment: { port: 19604 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"early\"\n  const got = [req.json.a].map((x) => ping(x))\n  return \"end\"\n})\n",
            request: r#"{"stop":true,"a":"x"}"#,
            answer: true,
            javascript: "answers \"early\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function whose start is in a choice, called under an if that doesn't hold",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-05\", { deployment: { port: 19605 } })\n\n@PING@\nfunction maybe(x) {\n  return x ? ping(x) : 0\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const made = maybe(req.json.a)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"a":"x"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: Some((
                "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-05-long\", { deployment: { port: 19625 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const made = req.json.a ? ping(req.json.a) : 0\n  }\n  return \"end\"\n})\n",
                "answers \"end\"",
            )),
        },
        Row {
            name: "a write in a finally, below a return that answered",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-06\", { deployment: { port: 19606 } })\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  try {\n    const parsed = JSON.parse(req.json.text)\n  } catch {\n    return \"bad\"\n  } finally {\n    ++state.fin\n  }\n  return \"end\"\n})\n",
            request: r#"{"stop":true,"text":"{}"}"#,
            answer: true,
            javascript: "answers \"stopped\"",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-06-long\", { deployment: { port: 19626 } })\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  if (!req.json.stop) {\n    try {\n      const parsed = JSON.parse(req.json.text)\n    } catch {\n      return \"bad\"\n    } finally {\n      ++state.fin\n    }\n  }\n  return \"end\"\n})\n",
                "answers \"stopped\"",
            )),
        },
        Row {
            name: "an action that answers above its wait",
            text: "import { action, event, flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-07\", { deployment: { port: 19607 } })\n\nexport const pay = action(async (input) => {\n  if (input.stop) return \"stopped\"\n  const ok = await event(\"approved\", { expires: \"1h\" })\n  updates.send({ status: \"paid\", by: ok.by })\n  return \"done\"\n})\n\nroute.post(\"/go\", (req) => {\n  const started = pay(req.json)\n  return started\n})\n",
            request: r#"{"stop":true}"#,
            // What a start answers is the starter's: `{answer, run}` for a run that answered,
            // Holon's own (§5.4), where JavaScript's is a promise; the waits grid holds it. So only
            // what it does is compared: it starts pay, which answers and doesn't park.
            answer: false,
            javascript: "starts pay",
            today: Today::AsJavascript,
            long: Some((
                "import { action, event, flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-07-long\", { deployment: { port: 19627 } })\n\nexport const pay = action(async (input) => {\n  const ok = await event(\"approved\", { expires: \"1h\" })\n  updates.send({ status: \"paid\", by: ok.by })\n  return \"done\"\n})\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  const started = pay(req.json)\n  return started\n})\n",
                "answers \"stopped\"",
            )),
        },
        Row {
            name: "an action whose test above its wait has no value",
            text: "import { action, event, flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-20\", { deployment: { port: 19620 } })\n\nexport const pay = action(async (input) => {\n  if (input.stop) return \"stopped\"\n  const ok = await event(\"approved\", { expires: \"1h\" })\n  updates.send({ status: \"paid\", by: ok.by })\n  return \"done\"\n})\n\nroute.post(\"/go\", (req) => {\n  const started = pay(req.json)\n  return started\n})\n",
            request: r#"{}"#,
            // Holon's promise, not JavaScript's (§5.4): the test with no value ends the run, where
            // JavaScript reads it as false and waits. What a start answers for a run that answered
            // nothing is the starter's, so only what it does is compared.
            answer: false,
            javascript: "starts pay",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a choice whose test reads a collection, below a return that answered",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport notes from \"collection:notes\"\n\nflow(\"reached-08\", { deployment: { port: 19608 } })\n\nfunction rec(x) {\n  ++state.f\n  return x + \"!\"\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  const got = notes[req.json.k] === \"v\" ? rec(req.json.k) : 0\n  return \"end\"\n})\n",
            request: r#"{"stop":true,"k":"a"}"#,
            answer: true,
            javascript: "answers \"stopped\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a start in a choice that is taken, its value read only in a branch that isn't",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-09\", { deployment: { port: 19609 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  const got = req.json.c ? ping(req.json) : 0\n  return req.json.d ? got : \"no\"\n})\n",
            request: r#"{"c":true,"d":false}"#,
            answer: true,
            javascript: "answers \"no\"; starts ping; writes pinged = 1",
            today: Today::AsJavascript,
            long: Some((
                "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-09-long\", { deployment: { port: 19629 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  if (req.json.c) {\n    ping(req.json)\n  }\n  return req.json.d ? \"yes\" : \"no\"\n})\n",
                "answers \"no\"; starts ping; writes pinged = 1",
            )),
        },
        Row {
            name: "a send whose content reads a collection, below a return that answered",
            text: "import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-10\", { deployment: { port: 19610 } })\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  updates.send({ text: notes[\"k\"] })\n  return \"end\"\n})\n",
            request: r#"{"stop":true}"#,
            answer: true,
            javascript: "answers \"stopped\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a write on the line after one that fails, with no try",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-11\", { deployment: { port: 19611 } })\n\nroute.post(\"/go\", (req) => {\n  const parsed = JSON.parse(req.json.text)\n  ++state.n\n  return \"end\"\n})\n",
            request: r#"{"text":"{bad"}"#,
            // JavaScript throws here, and nothing below runs. Since S2 (2a, 2026-11-25) the route
            // does the same, and answers the failure's 500; only what it does is compared.
            answer: false,
            javascript: "does nothing",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-11-long\", { deployment: { port: 19631 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const parsed = JSON.parse(req.json.text)\n    ++state.n\n  } catch {\n    return \"failed\"\n  }\n  return \"end\"\n})\n",
                "answers \"failed\"",
            )),
        },
        Row {
            name: "a function that fails, its own line below and its caller's",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-24\", { deployment: { port: 19645 } })\n\nfunction read(t) {\n  const parsed = JSON.parse(t)\n  ++state.inner\n  return parsed\n}\n\nroute.post(\"/go\", (req) => {\n  const got = read(req.json.text)\n  ++state.n\n  return \"end\"\n})\n",
            request: r#"{"text":"{bad"}"#,
            // JavaScript throws in the function, and nothing below runs in it or in its caller.
            // Since S2 (2b, 2026-11-26) the function's failure ends its caller as a throw does,
            // and the route answers the failure's 500; only what it does is compared.
            answer: false,
            javascript: "does nothing",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-24-long\", { deployment: { port: 19646 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const parsed = JSON.parse(req.json.text)\n    ++state.inner\n    ++state.n\n  } catch {\n    return \"failed\"\n  }\n  return \"end\"\n})\n",
                "answers \"failed\"",
            )),
        },
        Row {
            name: "a function whose step that can fail is under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-27\", { deployment: { port: 19649 } })\n\nfunction maybe(go, t) {\n  if (go) {\n    const p = JSON.parse(t)\n    state.p = p\n  }\n  state.fn = \"ran\"\n  return 1\n}\n\nroute.post(\"/go\", (req) => {\n  const got = maybe(req.json.go, req.json.text)\n  return \"end\"\n})\n",
            request: r#"{"go":false,"text":"{bad"}"#,
            // Not reached, the parse doesn't run, so it doesn't fail (S2 2b: a function's, as a
            // route's since 2a).
            answer: true,
            javascript: "answers \"end\"; writes fn = \"ran\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "an action whose step fails, with a line below it",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-25\", { deployment: { port: 19647 } })\n\nexport const pay = action((input) => {\n  const parsed = JSON.parse(input.text)\n  ++state.n\n  return \"done\"\n})\n\nroute.post(\"/go\", (req) => {\n  const started = pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"text":"{bad"}"#,
            // JavaScript throws in pay, and its line below doesn't run (S2 2b). What a starter
            // sees of a run that failed is Holon's own (§8.4), so only what it does is compared.
            answer: false,
            javascript: "starts pay",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a try with a finally and no catch, its step failing",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-26\", { deployment: { port: 19648 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const parsed = JSON.parse(req.json.text)\n    ++state.n\n  } finally {\n    ++state.fin\n  }\n  ++state.after\n  return \"end\"\n})\n",
            request: r#"{"text":"{bad"}"#,
            // JavaScript doesn't catch the failure: the finally's line runs, then the route ends,
            // the line below the try not run. The route answers the failure's 500 (S2 2b); only
            // what it does is compared.
            answer: false,
            javascript: "writes fin = 1",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a list's function that starts something, the list read only in a branch not taken",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-13\", { deployment: { port: 19613 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a].map((x) => ping(x))\n  return req.json.c ? got : \"no\"\n})\n",
            request: r#"{"a":"x","c":false}"#,
            answer: true,
            javascript: "answers \"no\"; starts ping; writes pinged = 1",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function whose start is in a choice, its value read only in a branch not taken",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-14\", { deployment: { port: 19614 } })\n\n@PING@\nfunction maybe(x) {\n  return x ? ping(x) : 0\n}\n\nroute.post(\"/go\", (req) => {\n  const got = maybe(req.json.a)\n  return req.json.c ? got : \"no\"\n})\n",
            request: r#"{"a":"x","c":false}"#,
            answer: true,
            javascript: "answers \"no\"; starts ping; writes pinged = 1",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a collection read bound to a name, read only in a branch not taken",
            text: "import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\n\nflow(\"reached-15\", { deployment: { port: 19615 } })\n\nroute.post(\"/go\", (req) => {\n  const got = notes[\"k\"]\n  return req.json.c ? got : \"no\"\n})\n",
            request: r#"{"c":false}"#,
            answer: true,
            javascript: "answers \"no\"; reads notes",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a list's function that starts something and then fails, on the first item",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-16\", { deployment: { port: 19616 } })\n\n@PING@\nfunction go(x) {\n  ping(x)\n  const parsed = JSON.parse(x === \"a\" ? \"{\" : \"1\")\n  return parsed\n}\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b].map((x) => go(x))\n  return \"end\"\n})\n",
            request: r#"{"a":"a","b":"b"}"#,
            // JavaScript throws at the first item; what the route answers is the owner's open
            // question (B), so only what it does is compared.
            answer: false,
            javascript: "starts ping; writes pinged = 1",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a findLast whose function starts something",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-17\", { deployment: { port: 19617 } })\n\nexport const ping = action((x) => {\n  state.seen = (state.seen ?? \"\") + x\n  return x\n})\n\nfunction go(x) {\n  ping(x)\n  return false\n}\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b].findLast((x) => go(x))\n  return \"end\"\n})\n",
            request: r#"{"a":"a","b":"b"}"#,
            answer: true,
            javascript: "answers \"end\"; starts ping, ping; writes seen = \"b\", seen = \"ba\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a reviver that fails on an item, in a try",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-18\", { deployment: { port: 19618 } })\n\nfunction check(x) {\n  const parsed = JSON.parse(x === \"a\" ? \"{\" : \"1\")\n  return parsed\n}\n\nroute.post(\"/go\", (req) => {\n  try {\n    const got = JSON.parse(req.json.text, (k, x) => Array.isArray(x) || k === \"\" ? x : check(x))\n    return got\n  } catch {\n    return \"bad\"\n  }\n})\n",
            request: r#"{"text":"[\"a\",\"b\"]"}"#,
            answer: true,
            javascript: "answers \"bad\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a reduce that adds a start's handle to a text",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-19\", { deployment: { port: 19619 } })\n\n@PING@\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b].reduce((acc, x) => acc + ping(x), \"\")\n  return \"end\"\n})\n",
            request: r#"{"a":"a","b":"b"}"#,
            answer: true,
            javascript: "answers \"end\"; starts ping, ping; writes pinged = 1, pinged = 2",
            today: Today::Differs(&A_FOLD_STOPS_AT_NOTHING, "answers 500; starts ping; writes pinged = 1"),
            long: None,
        },
        Row {
            name: "a list's function that starts something, an item's answer missing",
            text: "import { action, flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-21\", { deployment: { port: 19632 } })\n\n@PING@\nfunction go(x) {\n  ping(x)\n  return x.maybe\n}\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b].map((x) => go(x))\n  return \"end\"\n})\n",
            request: r#"{"a":{"n":1},"b":{"maybe":2}}"#,
            answer: true,
            javascript: "answers \"end\"; starts ping, ping; writes pinged = 1, pinged = 2",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a list holding a field that's missing, written as JSON",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-22\", { deployment: { port: 19633 } })\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b]\n  return JSON.stringify(got)\n})\n",
            request: r#"{"b":2}"#,
            answer: true,
            javascript: "answers \"[null,2]\"",
            today: Today::Differs(&A_LIST_WITH_A_MISSING_ITEM_IS_NOTHING, "answers 404"),
            long: None,
        },
        Row {
            name: "a key written, then written again in an if on a field that's missing",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-12\", { deployment: { port: 19612 } })\n\nroute.post(\"/go\", (req) => {\n  state.k = \"two\"\n  if (req.json.missing) {\n    state.k = \"one\"\n  }\n  return \"end\"\n})\n",
            request: r#"{}"#,
            answer: true,
            javascript: "answers \"end\"; writes k = \"two\"",
            today: Today::AsJavascript,
            long: None,
        },
        // The body read with `?.`, so that the request is the line that fails: a `try`'s catch
        // runs where a step in it failed, the request's too (stage 3 step 4c).
        Row {
            name: "a request on its own line, in a try, to a host that refuses it",
            text: "import { flow, route } from \"holon\"\nimport api from \"host:@REFUSED@\"\n\nflow(\"reached-23\", { deployment: { port: 19634 } })\n\nroute.post(\"/go\", async (req) => {\n  try {\n    await api.post(\"/hit\", { body: req.json?.a })\n    const parsed = JSON.parse(req.json?.text)\n  } catch {\n    return \"bad\"\n  }\n  return \"end\"\n})\n",
            request: r#"{"a":"x","text":"{}"}"#,
            answer: true,
            javascript: "answers \"bad\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a finally that writes what its try failed to make",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-28\", { deployment: { port: 19650 } })\n\nroute.post(\"/go\", (req) => {\n  let p\n  try {\n    p = JSON.parse(req.json.text)\n  } finally {\n    state.got = p\n  }\n  return \"end\"\n})\n",
            request: r#"{"text":"{bad"}"#,
            answer: true,
            javascript: "answers 500; writes got = undefined",
            today: Today::Differs(&A_WRITE_OF_A_MISSING_VALUE_IS_NOT_MADE, "answers 500"),
            long: None,
        },
        Row {
            name: "a function's try with a finally and no catch, its parse under an if failing",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-31\", { deployment: { port: 19653 } })\n\nfunction read(x) {\n  try {\n    if (x.go) {\n      const p = JSON.parse(x.text)\n      return p\n    }\n  } finally {\n    ++state.f\n  }\n  return \"skipped\"\n}\n\nroute.post(\"/go\", (req) => {\n  const got = read(req.json)\n  return got\n})\n",
            request: r#"{"go":true,"text":"{bad"}"#,
            answer: true,
            javascript: "answers 500; writes f = 1",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-31-long\", { deployment: { port: 19654 } })\n\nfunction read(x) {\n  try {\n    if (x.go) {\n      const p = JSON.parse(x.text)\n      return p\n    }\n  } finally {\n    ++state.f\n  }\n  return \"skipped\"\n}\n\nroute.post(\"/go\", (req) => {\n  const got = read({ go: false, text: req.json.text })\n  return got\n})\n",
                "answers \"skipped\"; writes f = 1",
            )),
        },
        Row {
            name: "a field read of what a function returned, the function returning one name",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-29\", { deployment: { port: 19651 } })\n\nfunction read(t) {\n  const p = JSON.parse(t)\n  return p\n}\n\nroute.post(\"/go\", (req) => {\n  const got = read(req.json.text)\n  return got.p\n})\n",
            request: r#"{"text":"{\"p\":5}"}"#,
            answer: true,
            javascript: "answers \"5\"",
            today: Today::Differs(&A_FIELD_OF_A_ONE_OUTPUT_FUNCTION_IS_ITS_WHOLE_VALUE, "answers \"{\\\"p\\\":5}\""),
            long: None,
        },
        Row {
            name: "a function returning a record of one field",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-30\", { deployment: { port: 19652 } })\n\nfunction plain(t) {\n  const n = t + \"!\"\n  return { p: n }\n}\n\nroute.post(\"/go\", (req) => {\n  const got = plain(req.json.text)\n  return got\n})\n",
            request: r#"{"text":"a"}"#,
            answer: true,
            javascript: "answers \"{\\\"p\\\":\\\"a!\\\"}\"",
            today: Today::Differs(&A_ONE_FIELD_RECORD_RETURNED_IS_ITS_FIELD, "answers \"a!\""),
            long: None,
        },
        // S2 2e: `catch (e)` gives what failed, and a try's catch runs where a step in it failed,
        // whether or not what the try returns says so.
        Row {
            name: "catch (e) answering the name of what failed",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-32\", { deployment: { port: 19655 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const p = JSON.parse(req.json.text)\n    return p\n  } catch (e) {\n    return e.name\n  }\n})\n",
            request: r#"{"text":"{bad"}"#,
            answer: true,
            javascript: "answers \"SyntaxError\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "typeof of a parse that fails, in a try",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-33\", { deployment: { port: 19656 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    return typeof JSON.parse(req.json.text)\n  } catch {\n    return \"caught\"\n  }\n})\n",
            request: r#"{"text":"{bad"}"#,
            answer: true,
            javascript: "answers \"caught\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "catch (e) of a parse in a branch of a choice",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-34\", { deployment: { port: 19657 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const p = req.json.raw ? JSON.parse(req.json.text) : req.json.text\n    return p\n  } catch (e) {\n    return e.name\n  }\n})\n",
            request: r#"{"raw":true,"text":"{bad"}"#,
            answer: true,
            javascript: "answers \"SyntaxError\"",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\n\nflow(\"reached-34-long\", { deployment: { port: 19658 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const p = !req.json.raw ? JSON.parse(req.json.text) : req.json.text\n    return p\n  } catch (e) {\n    return e.name\n  }\n})\n",
                "answers \"{bad\"",
            )),
        },
        Row {
            name: "the second of two parses failing, the catch writing the name of what failed",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-35\", { deployment: { port: 19659 } })\n\nroute.post(\"/go\", (req) => {\n  try {\n    const a = JSON.parse(req.json.a)\n    state.a = a\n    const b = JSON.parse(req.json.b)\n    return \"both\"\n  } catch (e) {\n    state.err = e.name\n    return \"bad\"\n  }\n})\n",
            request: r#"{"a":"1","b":"{bad"}"#,
            answer: true,
            javascript: "answers \"bad\"; writes a = 1, err = \"SyntaxError\"",
            today: Today::AsJavascript,
            long: None,
        },
        // S2 2e: a throw is a step that fails where it is reached.
        Row {
            name: "a throw nothing catches, in a route",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-36\", { deployment: { port: 19660 } })\n\nroute.post(\"/go\", (req) => {\n  ++state.before\n  if (req.json.bad) throw new Error(\"too much\")\n  ++state.after\n  return \"fine\"\n})\n",
            request: r#"{"bad":true}"#,
            answer: true,
            javascript: "answers 500; writes before = 1",
            today: Today::AsJavascript,
            long: Some((
                "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-36-long\", { deployment: { port: 19661 } })\n\nroute.post(\"/go\", (req) => {\n  ++state.before\n  if (!req.json.bad) throw new Error(\"too much\")\n  ++state.after\n  return \"fine\"\n})\n",
                "answers \"fine\"; writes after = 1, before = 1",
            )),
        },
        Row {
            name: "a function's throw, caught by its caller with catch (e)",
            text: "import { flow, route } from \"holon\"\n\nflow(\"reached-37\", { deployment: { port: 19662 } })\n\nfunction check(n) {\n  if (n > 3) throw new Error(\"over \" + n)\n  return n\n}\n\nroute.post(\"/go\", (req) => {\n  try {\n    return check(req.json.n)\n  } catch (e) {\n    return e.name + \": \" + e.message\n  }\n})\n",
            request: r#"{"n":5}"#,
            answer: true,
            javascript: "answers \"Error: over 5\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function's throw nothing catches, a write below its call",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-38\", { deployment: { port: 19663 } })\n\nfunction check(n) {\n  if (n > 3) throw new Error(\"over \" + n)\n  return n\n}\n\nroute.post(\"/go\", (req) => {\n  const n = check(req.json.n)\n  ++state.c\n  return n\n})\n",
            request: r#"{"n":5}"#,
            answer: true,
            javascript: "answers 500",
            today: Today::AsJavascript,
            long: None,
        },
        // A function with a try of its own: what the try and its catch send is tied to the function
        // being entered, so a call the run doesn't reach sends nothing (the last row: a call it
        // reaches does, so the rows before it can tell).
        Row {
            name: "a function with a try of its own that sends, called under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-39\", { deployment: { port: 19680 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const paid = pay(req.json)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function whose catch sends, called under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-40\", { deployment: { port: 19681 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const paid = pay(req.json)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{bad"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called after a return that answered",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-41\", { deployment: { port: 19682 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.stop) return \"end\"\n  const paid = pay(req.json)\n  return \"paid\"\n})\n",
            request: r#"{"stop":true,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called on the side of a ternary not taken",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-42\", { deployment: { port: 19683 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  const paid = req.json.go ? pay(req.json) : \"none\"\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called after an and that decided",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-43\", { deployment: { port: 19684 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  const paid = req.json.go && pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called in a switch case not taken",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-44\", { deployment: { port: 19685 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  switch (req.json.kind) {\n    case \"pay\":\n      const paid = pay(req.json)\n      return \"paid\"\n    default:\n      return \"end\"\n  }\n})\n",
            request: r#"{"kind":"hold","id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called under an if that holds",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-45\", { deployment: { port: 19686 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const paid = pay(req.json)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":true,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"; sends updates",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called after an or that decided",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-46\", { deployment: { port: 19687 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  const paid = req.json.go || pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"go":true,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called after a ?? whose left side is there",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-47\", { deployment: { port: 19688 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  const paid = req.json.paid ?? pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"paid":"x","id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called through another function under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-48\", { deployment: { port: 19689 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nfunction settle(o) {\n  const p = pay(o)\n  return p\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const s = settle(req.json)\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called as a statement under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-49\", { deployment: { port: 19690 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called in a list's function under an if that doesn't hold",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-50\", { deployment: { port: 19691 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.go) {\n    const paid = req.json.items.map((i) => pay(i))\n  }\n  return \"end\"\n})\n",
            request: r#"{"go":false,"items":[{"id":"a","note":"{}"}]}"#,
            answer: true,
            javascript: "answers \"end\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, called after a throw nothing catches",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-51\", { deployment: { port: 19692 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  if (req.json.bad) throw new Error(\"too much\")\n  const paid = pay(req.json)\n  return \"end\"\n})\n",
            request: r#"{"bad":true,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers 500",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a function with a try of its own that sends, on a ternary's side not taken, its value returned",
            text: "import { flow, route } from \"holon\"\nimport updates from \"channel:updates\"\n\nflow(\"reached-52\", { deployment: { port: 19693 } })\n\nfunction pay(o) {\n  try {\n    const note = JSON.parse(o.note)\n    updates.send({ paid: o.id })\n  } catch {\n    updates.send({ failed: o.id })\n  }\n  return o.id\n}\n\nroute.post(\"/go\", (req) => {\n  const paid = req.json.go ? pay(req.json) : \"none\"\n  return paid\n})\n",
            request: r#"{"go":false,"id":"a","note":"{}"}"#,
            answer: true,
            javascript: "answers \"none\"",
            today: Today::AsJavascript,
            long: None,
        },
        Row {
            name: "a key written above an if whose test fails",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-53\", { deployment: { port: 19694 } })\n\nroute.post(\"/go\", (req) => {\n  state.k = \"two\"\n  if (req.json.c) {\n    state.k = \"one\"\n  }\n  return \"end\"\n})\n",
            request: "not json",
            answer: true,
            javascript: "answers 500; writes k = \"two\"",
            today: Today::Differs(&A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE, "answers 500"),
            long: None,
        },
        // Stage 3 step 7: before it, an item whose function gave nothing stopped the method there,
        // as if JavaScript's callback had thrown, so `w = 2` wasn't written. Where JavaScript
        // throws the step fails now, and nothing is its `undefined`, past which it goes on.
        Row {
            name: "a list's function that writes, an item's answer missing",
            text: "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"reached-54\", { deployment: { port: 19696 } })\n\nfunction keep(x) {\n  state.w = x.n\n  return x.maybe\n}\n\nroute.post(\"/go\", (req) => {\n  const got = [req.json.a, req.json.b].map((x) => keep(x))\n  return \"end\"\n})\n",
            request: r#"{"a":{"n":1},"b":{"n":2,"maybe":2}}"#,
            answer: true,
            javascript: "answers \"end\"; writes w = 1, w = 2",
            today: Today::AsJavascript,
            long: None,
        },
    ]
}

/// A value of the run's record as a mark shows it: a whole number without its point, a text in
/// quotes.
fn shown(v: &serde_json::Value) -> String {
    match (v["type"].as_str(), &v["value"]) {
        (Some("Number"), serde_json::Value::Number(n)) => {
            let f = n.as_f64().unwrap();
            if f.fract() == 0.0 { format!("{}", f as i64) } else { format!("{f}") }
        }
        (Some("Text"), serde_json::Value::String(s)) => format!("{s:?}"),
        _ => v.to_string(),
    }
}

/// What `body` sent to `POST <url>` of `slug` did, as marks read from the run's record (every
/// entry the request made: its own run and the runs of the actions it started). `answer` says
/// whether the answer is a mark.
pub(super) fn marks_of(state: &AppState, slug: &str, url: &str, body: &str, answer: bool) -> String {
    let before = log_entries(state, slug).iter().filter_map(|e| e["seq"].as_u64()).max();
    let (status, said, _) = data_call(state, slug, "POST", url, body);
    let entries: Vec<serde_json::Value> = log_entries(state, slug).into_iter().filter(|e| before.is_none_or(|b| e["seq"].as_u64().is_some_and(|s| s > b))).collect();
    let (mut started, mut sent, mut wrote, mut read) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut parks = false;
    for e in &entries {
        if let Some(action) = e["route"].as_str().and_then(|r| r.strip_prefix("action ")) {
            started.push(action.to_string());
        }
        for p in e["performed"].as_array().into_iter().flatten() {
            let capability = p["capability"].as_str().unwrap_or("");
            if let Some(key) = capability.strip_prefix("StateWrite(\"").and_then(|k| k.strip_suffix("\")")) {
                wrote.push(format!("{key} = {}", shown(&p["payload"])));
            } else if let Some(channel) = capability.strip_prefix("ChannelSend(\"").and_then(|k| k.strip_suffix("\")")) {
                sent.push(channel.to_string());
            } else {
                panic!("an effect the table doesn't know: {capability}");
            }
        }
        for r in e["reads"].as_array().into_iter().flatten() {
            read.push(r["request"]["value"].as_array().and_then(|f| f.iter().find(|p| p[0] == "collection")).map(|p| p[1]["value"].as_str().unwrap_or("").to_string()).unwrap_or_else(|| r["request"].to_string()));
        }
        parks |= e["parked"].as_array().is_some_and(|p| !p.is_empty());
    }
    let mut marks = Vec::new();
    if answer {
        marks.push(if status != 200 {
            format!("answers {status}")
        } else if said.contains("\"waiting\"") {
            "answers a waiting link".to_string()
        } else {
            format!("answers {:?}", said.trim_matches('"'))
        });
    }
    for (word, mut list) in [("starts", started), ("sends", sent), ("writes", wrote), ("reads", read)] {
        list.sort();
        if !list.is_empty() {
            marks.push(format!("{word} {}", list.join(", ")));
        }
    }
    if parks {
        marks.push("parks".to_string());
    }
    if marks.is_empty() { "does nothing".to_string() } else { marks.join("; ") }
}

/// **Guards:** each debt of reached is one named difference, held exactly: a row that no longer
/// differs fails until its debt is struck, a row that differs otherwise fails, and every long form
/// does what JavaScript does with it.
///
/// **Why:** the reached rule is built one kind of step at a time; each step strikes the rows it
/// cures, in its own commit, and nothing else may move.
///
/// **If it fails:** "strike it" means a step cured its case: remove the debt and turn its row to
/// `AsJavascript`. "Differs another way" means a change moved what the flow does here without
/// curing it: read the two lines it prints.
#[test]
fn the_debts_of_reached_each_differ_as_recorded() {
    let state = claims_state("");
    let (host, _hits) = counting_server();
    let refused = refusing_host();
    let mut wrong = Vec::new();
    let mut owing: BTreeSet<&str> = BTreeSet::new();
    for row in rows() {
        let text = row.text.replace("@PING@", PING).replace("@REFUSED@", &refused);
        if let Err(e) = holon_author::lang::compile(&text) {
            wrong.push(format!("{}: the round trip refuses it: {e}", row.name));
            continue;
        }
        let slug = deploy_text(&state, &text, if text.contains(&refused) { &refused } else { &host });
        let did = marks_of(&state, &slug, "/go", row.request, row.answer);
        match row.today {
            Today::AsJavascript => {
                if did != row.javascript {
                    wrong.push(format!("{}: JavaScript {:?}, the flow {did:?}", row.name, row.javascript));
                }
            }
            Today::Differs(debt, recorded) => {
                owing.insert(debt.name);
                if did == row.javascript {
                    wrong.push(format!("\"{}\" no longer differs on {:?}: strike it ({})", debt.name, row.name, debt.says));
                } else if did != recorded {
                    wrong.push(format!("{}: differs another way than \"{}\" records: recorded {recorded:?}, the flow {did:?}, JavaScript {:?}", row.name, debt.name, row.javascript));
                }
            }
        }
        if let Some((long, javascript)) = row.long {
            let long = long.replace("@PING@", PING);
            assert!(holon_author::lang::compile(&long).is_ok(), "{}, the long form: {:?}", row.name, holon_author::lang::compile(&long).err());
            let slug = deploy_text(&state, &long, &host);
            let did = marks_of(&state, &slug, "/go", row.request, true);
            if did != javascript {
                wrong.push(format!("{}, the long form: JavaScript {javascript:?}, the flow {did:?}", row.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for debt in DEBTS {
        assert!(owing.contains(debt.name), "\"{}\" has no row: strike it or give it one", debt.name);
    }
}

/// What `state.k` holds after a route that writes it, then writes it again in an `if` on each
/// condition of the grid, for each of the grid's requests: as JavaScript leaves it, and as a flow
/// reads it (the grid's rule for a condition that isn't there: neither branch). Per condition, per
/// request: (JavaScript's, as a flow reads it). A handler that threw says so, and what it wrote
/// before it threw (`threw "two"`): that stands, as JavaScript's does (S2 2f).
fn one_key_in_javascript() -> Vec<Vec<(String, String)>> {
    use super::semantics::{neither, AS_A_FLOW_READS, CONDITIONS, REQUESTS};
    let names = "state, notes, check";
    let made: Vec<String> = CONDITIONS
        .iter()
        .map(|(written, read)| {
            let read = neither(&format!("state.k = \"two\"\nif ({read}) {{\nstate.k = \"one\"\n}}"));
            format!("[({{ {names} }}) => (req) => {{\nstate.k = \"two\"\nif ({written}) {{\nstate.k = \"one\"\n}}\n}}, ({{ {names} }}) => (req) => {{\nconst J = req.json;\nlet IFC;\n{read}\n}}]")
        })
        .collect();
    let source = format!(
        r#"(requests) => {{
  {AS_A_FLOW_READS}
  const handlers = [
{}
  ];
  const run = (make, req) => {{
    const state = {{}};
    const env = {{ state, notes: new Proxy({{}}, {{ get: () => undefined }}), check: (x) => x === "a" }};
    try {{ make(env)(req) }} catch (e) {{ return "threw " + (state.k === undefined ? "none" : JSON.stringify(state.k)) }}
    return state.k === undefined ? "none" : JSON.stringify(state.k);
  }};
  return handlers.map(([written, read]) => requests.map((req) => [run(written, req), run(read, req)]));
}}"#,
        made.join(",\n")
    );
    let requests: Vec<Value> = REQUESTS
        .iter()
        .map(|body| {
            let mut req = BTreeMap::from([("body".to_string(), Value::Text(body.to_string()))]);
            if let Some(json) = holon_core::parse_json(body) {
                req.insert("json".to_string(), json);
            }
            Value::Record(req)
        })
        .collect();
    let limits = holon_core::ModuleLimits { fuel: 1_000_000_000, memory: 64 << 20 };
    let outs = holon_module::shared().run(holon_module::JS_ENGINE, &limits, &[Some(Value::Text(source)), Some(Value::List(vec![Value::List(requests)]))]).unwrap();
    let Some(Value::Record(answer)) = outs.into_iter().next().flatten() else { panic!("the engine answers a record") };
    let Some(Value::List(per_condition)) = answer.get("value") else { panic!("JavaScript failed: {answer:?}") };
    let text = |v: &Value| match v {
        Value::Text(t) => t.clone(),
        other => panic!("{other:?}"),
    };
    let list = |v: &Value| match v {
        Value::List(items) => items.clone(),
        other => panic!("{other:?}"),
    };
    per_condition.iter().map(|per_request| list(per_request).iter().map(|both| (text(&list(both)[0]), text(&list(both)[1]))).collect()).collect()
}

/// **Guards:** one state key written before an `if` and again inside it (`state.k = "two"`, then
/// `state.k = "one"` in the `if`) holds what JavaScript leaves in it, or what the flow's own rule
/// for a condition that isn't there leaves (neither branch, so "two"), for every condition form of
/// the grid and every request of it. The reading that the `if` undoes the write above it (K) was
/// run on 0.1.0-rc.37 and didn't hold. Where the test fails (a body that isn't JSON, since stage 3
/// step 4, as JavaScript's throws; a comparison that can't be made, since step 5, by the flow's
/// own rule, `"50" > 10`), the run fails, but nothing is written: owed under
/// [`A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE`].
///
/// **Why:** a state write's condition lives in its value; the two writes are one key, joined after
/// the `if`. A join that took "not entered" for "nothing" would lose the "two".
///
/// **If it fails:** the line says the condition, the request, and what JavaScript, the rule and
/// the flow left in `k`.
#[test]
fn one_key_written_before_an_if_and_inside_it_holds_its_value() {
    use super::semantics::{CONDITIONS, REQUESTS};
    let state = claims_state("");
    let mut text = "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport notes from \"collection:notes\"\n\nflow(\"one-key\", { deployment: { port: 19640 } })\n\nfunction check(x) {\n  return x === \"a\"\n}\n".to_string();
    for (i, (condition, _)) in CONDITIONS.iter().enumerate() {
        text.push_str(&format!("\nroute.post(\"/k{i}\", (req) => {{\n  state.k = \"two\"\n  if ({condition}) {{\n    state.k = \"one\"\n  }}\n  return \"end\"\n}})\n"));
    }
    let slug = deploy_plain_text(&state, &text);
    let javascript = one_key_in_javascript();
    let (mut as_javascript, mut by_rule, mut owed, mut wrong) = (0, 0, 0, Vec::new());
    for (i, ((condition, _), said)) in CONDITIONS.iter().zip(&javascript).enumerate() {
        for (request, (written, read)) in REQUESTS.iter().zip(said) {
            let before = log_entries(&state, &slug).iter().filter_map(|e| e["seq"].as_u64()).max();
            data_call(&state, &slug, "POST", &format!("/k{i}"), request);
            let entries = log_entries(&state, &slug);
            let ran = entries.iter().find(|e| before.is_none_or(|b| e["seq"].as_u64().is_some_and(|s| s > b))).expect("the run's entry");
            let wrote: Vec<String> = ran["performed"].as_array().into_iter().flatten().filter(|p| p["capability"] == "StateWrite(\"k\")").map(|p| shown(&p["payload"])).collect();
            let did = wrote.last().cloned().unwrap_or_else(|| "none".to_string());
            // A run that threw is a failed one, and keeps what it wrote before it threw.
            let failed = ran["uncaught"].is_string() || ran["error"].is_string() || ran["status"].as_u64() == Some(500);
            let alike = |m: &str| match m.strip_prefix("threw ") {
                Some(kept) => failed && did == kept,
                None => !failed && did == m,
            };
            if alike(written) {
                as_javascript += 1;
            } else if alike(read) {
                by_rule += 1;
            } else if failed && did == "none" && (written.starts_with("threw ") || read.starts_with("threw ")) {
                owed += 1;
            } else {
                let did = if failed { format!("threw {did}") } else { did };
                wrong.push(format!("{condition} | {request} | JavaScript {written}, as a flow reads it {read}, the flow {did}"));
            }
        }
    }
    println!("one key: {as_javascript} as JavaScript, {by_rule} by the flow's own rule, {owed} owed under \"{}\"", A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE.name);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(as_javascript > by_rule, "{as_javascript} as JavaScript, {by_rule} by rule");
}

/// A local address nothing listens on: a request to it is refused at once.
fn refusing_host() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    drop(listener);
    host
}

/// The kinds of thing a `try` block changes, for the join sweep: a name, the statement that
/// changes it to the request's `one`, what reads it (`{R}`, what a catch or the code after the
/// try answers), and what sets it before the try, if anything.
const JOIN_KINDS: &[(&str, &str, &str, &str)] = &[
    ("a local name", "v = req.json.one", "v", "let v = req.json.zero\n  "),
    ("a state key", "state.k = req.json.one", "\"end\"", ""),
    ("a state key written twice", "state.k = req.json.one", "\"end\"", "@IN@state.k = req.json.zero\n    "),
    ("a collection item", "notes[req.json.key] = req.json.one", "\"end\"", ""),
    ("a delete", "delete gone[req.json.key]", "\"end\"", ""),
];

/// The ways a line of a `try` block fails, each failing on the sweep's second request and not on
/// its first.
const JOIN_FAILURES: &[&str] = &["const p = JSON.parse(req.json.text)", "const p = req.json.a.b", "if (req.json.bad) throw new Error(\"no\")"];

/// The sweep's requests: one on which no line fails, one on which each does.
const JOIN_REQUESTS: &[&str] = &[r#"{"zero":"zero","one":"one","key":"k","text":"{}","a":{"b":1},"bad":false}"#, r#"{"zero":"zero","one":"one","key":"k","text":"{bad","bad":true}"#];

/// The sweep's handlers: each kind, changed before or after the failing line (a key written twice:
/// before and after), read by the catch or by the code after the try, for each way to fail.
fn join_handlers() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (kind, change, read, before) in JOIN_KINDS {
        let (outside, inside) = match before.strip_prefix("@IN@") {
            Some(inside) => ("", inside),
            None => (*before, ""),
        };
        let places: &[&str] = if inside.is_empty() { &["before", "after"] } else { &["around"] };
        for place in places {
            for reader in ["the catch", "after the try"] {
                for failure in JOIN_FAILURES {
                    let block = match *place {
                        "before" => format!("{change}\n    {failure}"),
                        "after" => format!("{failure}\n    {change}"),
                        _ => format!("{inside}{failure}\n    {change}"),
                    };
                    let (caught, after) = if reader == "the catch" { (format!("\n    return {read}\n  "), "\"done\"".to_string()) } else { ("\n  ".to_string(), read.to_string()) };
                    let body = format!("{outside}try {{\n    {block}\n  }} catch {{{caught}}}\n  return {after}");
                    out.push((format!("{kind}, changed {place} the failing line, read by {reader}, failing by {failure}"), body));
                }
            }
        }
    }
    out
}

/// What JavaScript does with each handler on each request: its answer, then what it left in
/// `state.k`, which items of `notes` it put and of `gone` it deleted.
fn join_in_javascript(handlers: &[(String, String)]) -> Vec<Vec<String>> {
    let made: Vec<String> = handlers.iter().map(|(_, body)| format!("({{ state, notes, gone }}) => (req) => {{\n{body}\n}}")).collect();
    let source = format!(
        r#"(requests) => {{
  const handlers = [
{}
  ];
  const run = (make, req) => {{
    const fx = [];
    const state = {{}};
    const notes = new Proxy({{}}, {{ set: (t, k, v) => {{ fx.push("puts notes " + k + " = " + v); return true }} }});
    const gone = new Proxy({{}}, {{ deleteProperty: (t, k) => {{ fx.push("deletes gone " + k); return true }} }});
    const answer = make({{ state, notes, gone }})(req);
    if (state.k !== undefined) fx.push("writes k = " + state.k);
    return ["answers " + answer, ...fx].join("; ");
  }};
  return handlers.map((make) => requests.map((req) => run(make, req)));
}}"#,
        made.join(",\n")
    );
    let requests: Vec<Value> = JOIN_REQUESTS
        .iter()
        .map(|body| Value::Record(BTreeMap::from([("body".to_string(), Value::Text(body.to_string())), ("json".to_string(), holon_core::parse_json(body).unwrap())])))
        .collect();
    let limits = holon_core::ModuleLimits { fuel: 1_000_000_000, memory: 64 << 20 };
    let outs = holon_module::shared().run(holon_module::JS_ENGINE, &limits, &[Some(Value::Text(source)), Some(Value::List(vec![Value::List(requests)]))]).unwrap();
    let Some(Value::Record(answer)) = outs.into_iter().next().flatten() else { panic!("the engine answers a record") };
    let Some(Value::List(per_handler)) = answer.get("value") else { panic!("JavaScript failed: {answer:?}") };
    let list = |v: &Value| match v {
        Value::List(items) => items.clone(),
        other => panic!("{other:?}"),
    };
    per_handler.iter().map(|per| list(per).iter().map(|v| if let Value::Text(t) = v { t.clone() } else { panic!("{v:?}") }).collect()).collect()
}

/// **Guards:** a `try` block keeps what it did above the line that failed, and the catch and the
/// code after the try see the last value each thing it changed was given, as JavaScript's do: for
/// a local name, a state key (and one written on both sides of the failing line, which keeps the
/// first), a collection item put and one deleted; changed before or after the failing line; read
/// by the catch or by what follows the try; for each way a line fails (a text that isn't JSON, a
/// field read through one that's missing, a throw), on a request where it fails and one where it
/// doesn't.
///
/// **Why:** C7 (2026-11-25) made a try JavaScript's: each line that may fail is a branch on what
/// it made arriving, joined where the block ends as an `if`'s branches are (ts.rs
/// `join_arrivals`). One join for every kind, so one sweep holds them all.
///
/// **If it fails:** the line names the handler, the request, and what JavaScript and the flow did.
#[test]
fn a_try_keeps_the_last_value_reached_as_javascript_does() {
    let handlers = join_handlers();
    let javascript = join_in_javascript(&handlers);
    let state = claims_state("");
    let mut text = "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport notes from \"collection:notes\"\nimport gone from \"collection:gone\"\n\nflow(\"try-join\", { deployment: { port: 19643 } })\n".to_string();
    for (i, (_, body)) in handlers.iter().enumerate() {
        text.push_str(&format!("\nroute.post(\"/j{i}\", (req) => {{\n  {body}\n}})\n"));
    }
    if let Err(e) = holon_author::lang::compile(&text) {
        panic!("the sweep's flow is refused: {e}\n{text}");
    }
    let slug = deploy_plain_text(&state, &text);
    let (mut same, mut wrong) = (0, Vec::new());
    for (i, ((name, _), said)) in handlers.iter().zip(&javascript).enumerate() {
        for (request, js) in JOIN_REQUESTS.iter().zip(said) {
            let before = log_entries(&state, &slug).iter().filter_map(|e| e["seq"].as_u64()).max();
            let (status, answer, _) = data_call(&state, &slug, "POST", &format!("/j{i}"), request);
            let entries = log_entries(&state, &slug);
            let ran = entries.iter().find(|e| before.is_none_or(|b| e["seq"].as_u64().is_some_and(|s| s > b))).expect("the run's entry");
            let mut did = vec![if status == 200 { format!("answers {}", answer.trim_matches('"')) } else { format!("answers {status}") }];
            let mut wrote = None;
            for p in ran["performed"].as_array().into_iter().flatten() {
                match p["capability"].as_str().unwrap_or("") {
                    "StateWrite(\"k\")" => wrote = Some(format!("writes k = {}", shown(&p["payload"]).trim_matches('"'))),
                    "CollectionWrite(\"notes\")" => did.push("puts notes k = one".to_string()),
                    "CollectionWrite(\"gone\")" => did.push("deletes gone k".to_string()),
                    other => panic!("an effect the sweep doesn't know: {other}"),
                }
            }
            did.extend(wrote);
            let did = did.join("; ");
            if did == *js {
                same += 1;
            } else {
                wrong.push(format!("{name} | {request} | JavaScript {js:?}, the flow {did:?}"));
            }
        }
    }
    println!("try join: {same} runs as JavaScript, {} not", wrong.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The `try`s with a `finally` and no catch whose `finally` holds a step that can fail, each the
/// body of a route, by name: a parse of the body in the block, a decoding of the query's `q` in the
/// `finally`; the second with a write past the block's parse, one above the `finally`'s decoding,
/// and one below the `try`.
const FINALLY_FORMS: &[(&str, &str)] = &[
    ("the finally's step alone", "let p\n  let q\n  try {\n    p = JSON.parse(req.body)\n  } finally {\n    q = decodeURIComponent(req.query.q)\n  }\n  return { p, q }"),
    (
        "writes in the block, in the finally and below the try",
        "let p\n  let q\n  try {\n    p = JSON.parse(req.body)\n    state.k = \"block\"\n  } finally {\n    state.fin = \"ran\"\n    q = decodeURIComponent(req.query.q)\n  }\n  state.after = q\n  return { p, q }",
    ),
];

/// Each request: its body and its query's `q` as the handler reads it (sent encoded). Neither step
/// fails, the block's, the `finally`'s, and both.
const FINALLY_REQUESTS: &[(&str, &str)] = &[(r#"{"a":1}"#, "x%20y"), ("{bad", "x%20y"), (r#"{"a":1}"#, "%E0%A4%A"), ("{bad", "%E0%A4%A")];

/// What JavaScript does with each form on each request: its answer (500 and which step failed,
/// `parse` or `decode`, where it throws), then each write it made, in order of keys.
fn finally_in_javascript() -> Vec<Vec<String>> {
    let made: Vec<String> = FINALLY_FORMS.iter().map(|(_, body)| format!("({{ state }}) => (req) => {{\n  {body}\n}}")).collect();
    let source = format!(
        r#"(requests) => {{
  const forms = [
{}
  ];
  const run = (make, req) => {{
    const fx = [];
    const state = new Proxy({{}}, {{ set: (t, k, v) => {{ fx.push("writes " + k + " = " + (typeof v === "string" ? JSON.stringify(v) : String(v))); t[k] = v; return true }} }});
    let said;
    try {{
      said = "answers " + JSON.stringify(make({{ state }})(req));
    }} catch (e) {{
      said = "answers 500 " + (e instanceof SyntaxError ? "parse" : e instanceof URIError ? "decode" : e.name);
    }}
    return [said, ...fx.sort()].join("; ");
  }};
  return forms.map((make) => requests.map((req) => run(make, req)));
}}"#,
        made.join(",\n")
    );
    let requests: Vec<Value> = FINALLY_REQUESTS
        .iter()
        .map(|(body, q)| {
            let decoded = Value::Text(q.to_string());
            Value::Record(BTreeMap::from([("body".to_string(), Value::Text(body.to_string())), ("query".to_string(), Value::Record(BTreeMap::from([("q".to_string(), decoded)])))]))
        })
        .collect();
    let limits = holon_core::ModuleLimits { fuel: 1_000_000_000, memory: 64 << 20 };
    let outs = holon_module::shared().run(holon_module::JS_ENGINE, &limits, &[Some(Value::Text(source)), Some(Value::List(vec![Value::List(requests)]))]).unwrap();
    let Some(Value::Record(answer)) = outs.into_iter().next().flatten() else { panic!("the engine answers a record") };
    let Some(Value::List(per_form)) = answer.get("value") else { panic!("JavaScript failed: {answer:?}") };
    let list = |v: &Value| match v {
        Value::List(items) => items.clone(),
        other => panic!("{other:?}"),
    };
    per_form.iter().map(|per| list(per).iter().map(|v| if let Value::Text(t) = v { t.clone() } else { panic!("{v:?}") }).collect()).collect()
}

/// **Guards:** a `try` with a `finally` and no catch whose `finally` holds a step that can fail
/// runs as JavaScript runs it: the `finally` runs whether or not the block failed, its lines in
/// order, and where both failed the `finally`'s failure is the one that goes on (a route answers
/// 500 with its words); what each did above its failing line is kept, and nothing below the `try`
/// runs. For a step alone in the `finally` and for writes in the block, the `finally` and below,
/// on a request where neither fails, the block's step, the `finally`'s, and both.
///
/// **Why:** stage 3 step 4f (2026-12-21). Before it a step that can fail in a `finally` read as
/// another flow (its lines past the steps above the `try` alone, the block's failure the one that
/// went on), and its text was refused as written back; a canvas whose step a person moved onto
/// what stands above a failure (remittance-mail's map) is written as such a `try`.
///
/// **If it fails:** the line names the form, the request, and what JavaScript and the flow did.
#[test]
fn a_finally_that_fails_runs_as_javascript() {
    let javascript = finally_in_javascript();
    let state = claims_state("");
    let mut text = "import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"finally-fails\", { deployment: { port: 19695 } })\n".to_string();
    for (i, (_, body)) in FINALLY_FORMS.iter().enumerate() {
        text.push_str(&format!("\nroute.post(\"/f{i}\", (req) => {{\n  {body}\n}})\n"));
    }
    if let Err(e) = holon_author::lang::compile(&text) {
        panic!("the forms' flow is refused: {e}\n{text}");
    }
    let slug = deploy_plain_text(&state, &text);
    let mut wrong = Vec::new();
    for (i, ((name, _), said)) in FINALLY_FORMS.iter().zip(&javascript).enumerate() {
        for ((body, q), js) in FINALLY_REQUESTS.iter().zip(said) {
            let before = log_entries(&state, &slug).iter().filter_map(|e| e["seq"].as_u64()).max();
            let (status, answer, _) = data_call(&state, &slug, "POST", &format!("/f{i}?q={}", q.replace('%', "%25")), body);
            let entries = log_entries(&state, &slug);
            let ran = entries.iter().find(|e| before.is_none_or(|b| e["seq"].as_u64().is_some_and(|s| s > b))).expect("the run's entry");
            let said = if status == 200 {
                format!("answers {}", serde_json::from_str::<serde_json::Value>(&answer).map_or(answer.clone(), |v| v.to_string()))
            } else if answer.contains("JSON.parse") {
                format!("answers {status} parse")
            } else if answer.contains("URI malformed") {
                format!("answers {status} decode")
            } else {
                format!("answers {status} {answer}")
            };
            let mut wrote: Vec<String> = Vec::new();
            for p in ran["performed"].as_array().into_iter().flatten() {
                let capability = p["capability"].as_str().unwrap_or("");
                let Some(key) = capability.strip_prefix("StateWrite(\"").and_then(|k| k.strip_suffix("\")")) else { panic!("an effect the forms don't make: {capability}") };
                wrote.push(format!("writes {key} = {}", shown(&p["payload"])));
            }
            wrote.sort();
            let did = std::iter::once(said).chain(wrote).collect::<Vec<_>>().join("; ");
            if did != *js {
                wrong.push(format!("{name} | {body} ?q={q} | JavaScript {js:?}, the flow {did:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A canvas's shape the text can't write, owed by name (S2 step 2a, 2026-11-25): past a step that
/// can fail outside a `try`, the lines below are reached only where it didn't fail, and the text
/// says that by line order alone. A doing step the canvas ties beside such a step (made whether or
/// not it fails) has no line to go on, and waits for the piece rule of S2 step 7, which the owner
/// decides on examples first. Two such shapes are not pieces but texts, whose graph the printer
/// writes back as they are written (2b2, 2026-11-26): a `try` with a `finally` and no catch, the
/// `finally`'s lines beside the failure; and in a function a doing line above a step that can fail.
pub(super) const INDEPENDENT_PIECES_WAIT: &str = "independent pieces wait for the piece rule (S2 step 7, Promise.allSettled)";

/// The flow unit a document deploys as.
fn unit_of(doc: &holon_author::builder::FlowDocument) -> String {
    let mut store = holon_core::MapResolver::new();
    holon_author::text::restore(doc, &mut store, &holon_author::composites::Names::new());
    let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
    holon_author::flow::flow_unit(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).map(|h| format!("{h:?}")).expect("the flow builds")
}

/// A wire a person moves: `(to, i, from, j)` moves the trigger of the `i`-th node named `to` onto
/// what the `j`-th named `from` is triggered by.
type Rewire<'a> = (&'a str, usize, &'a str, usize);

/// `text` read, then rewired as a person moves a wire, by each of `moves` ([`Rewire`]).
fn rewired(text: &str, moves: &[Rewire]) -> (holon_author::lang::Lowered, holon_author::builder::FlowDocument) {
    let l = holon_author::lang::ts::compile(text).expect("read");
    let mut canvas = l.doc.clone();
    for (to, i, from, j) in moves {
        let nth = |name: &str, k: usize| canvas.nodes.iter().filter(|n| n.data.name == name).nth(k).unwrap_or_else(|| panic!("no {name} #{k}")).id.clone();
        let (t, f) = (nth(to, *i), nth(from, *j));
        let (src, handle) = canvas.edges.iter().find(|w| w.target == f && w.input() == "trigger").map(|w| (w.source.clone(), w.source_handle.clone())).expect("its trigger");
        for w in canvas.edges.iter_mut().filter(|w| w.target == t && w.input() == "trigger") {
            w.source = src.clone();
            w.source_handle = handle.clone();
        }
    }
    (l, canvas)
}

/// **Guards:** a doing step the canvas wires beside a step that can fail, where no JavaScript text
/// makes that graph, is refused in the piece rule's words ([`INDEPENDENT_PIECES_WAIT`]), never
/// written as another flow nor printed without end: two independent pieces (a parse and its send,
/// twice, side by side), a piece beside a parse inside an `if` (its hold past the parse left read
/// by nothing), and an action's send moved beside its parse (the link it was tied to left read by
/// nothing). And the one shape that is a text an author writes, a send beside a parse in a route,
/// is written as that text, `try { … } finally { send }`, which is the canvas's own flow, prints
/// the same twice and runs as JavaScript runs it.
///
/// **Why:** the owner decides the piece rule on examples first (piece-examples, 2026-11-26): the
/// printer writes a piece only where the text forces it. Before 2b2 the second shape looped the
/// printer until memory ran out, and the third was refused as "the input value of has_value
/// isn't wired".
///
/// **If it fails:** a refusal in other words means a shape lost its sentence; a text for a refused
/// shape means a piece is written that no text makes (read whether it is the canvas's flow); a text
/// other than the `finally` for the first means the forced writing changed.
#[test]
fn a_canvas_piece_beside_a_failure_waits_for_the_piece_rule() {
    use holon_author::lang::print;
    let head = "import { action, flow, route } from \"holon\"\nimport audit from \"channel:audit\"\nimport other from \"channel:other\"\n\nflow(\"pieces\", { deployment: { port: 19644 } })\n\n";
    let refused: [(&str, String, &[Rewire]); 3] = [
        (
            "two independent pieces",
            format!("{head}route.post(\"/go\", (req) => {{\n  const a = JSON.parse(req.json.a)\n  audit.send({{ a }})\n  const b = JSON.parse(req.json.b)\n  other.send({{ b }})\n  return \"end\"\n}})\n"),
            &[("json_parse", 1, "json_parse", 0), ("channel_send", 0, "json_parse", 0), ("channel_send", 1, "json_parse", 0)],
        ),
        (
            "a piece beside a parse inside an if",
            format!("{head}route.post(\"/go\", (req) => {{\n  if (req.json.go) {{\n    const p = JSON.parse(req.json.text)\n    audit.send({{ after: 1 }})\n  }}\n  return \"end\"\n}})\n"),
            &[("channel_send", 0, "json_parse", 0)],
        ),
        (
            "an action's send beside its parse",
            format!("{head}export const pay = action((input) => {{\n  const p = JSON.parse(input.text)\n  audit.send({{ after: 1 }})\n  return \"done\"\n}})\n"),
            &[("channel_send", 0, "json_parse", 0)],
        ),
    ];
    for (name, text, moves) in &refused {
        assert!(holon_author::lang::compile(text).is_ok(), "{name}: the text's own graph writes back");
        let (l, canvas) = rewired(text, moves);
        match print(Some("pieces"), &canvas, &mut holon_core::MapResolver::new(), &Default::default(), &l.names) {
            Err(e) => assert!(e.contains(INDEPENDENT_PIECES_WAIT), "{name}: refused in other words: {e}"),
            Ok(written) => panic!("{name}: written, where no text makes it:\n{written}"),
        }
    }
    // The parse reads the body itself, no read of a part before it: `JSON.parse(req.json.text)`
    // holds a read that can fail too (stage 3 step 4), and its send moved beside the parse alone
    // is the text `const t = req.json.text` above the `try`, which the printer, writing the read
    // inline, doesn't find yet (refused, as printer_ends lists such canvases).
    let text = format!("{head}route.post(\"/go\", (req) => {{\n  const p = JSON.parse(req.body)\n  audit.send({{ after: 1 }})\n  return \"end\"\n}})\n");
    // The send tied where the parse is, the request: made whether or not the parse fails.
    let (l, canvas) = rewired(&text, &[("channel_send", 0, "json_parse", 0)]);
    let written = print(Some("pieces"), &canvas, &mut holon_core::MapResolver::new(), &Default::default(), &l.names).unwrap_or_else(|e| panic!("refused: {e}"));
    assert!(written.contains("} finally {\n    audit.send({ after: 1 })"), "{written}");
    assert!(holon_author::lang::compile(&written).is_ok(), "the finally writes back: {:?}", holon_author::lang::compile(&written).err());
    // Read again, it is the canvas's flow, and written again, the same text.
    let again = holon_author::lang::ts::compile(&written).expect("read again");
    assert_eq!(unit_of(&again.doc), unit_of(&canvas), "the text is another flow than the canvas's:\n{written}");
    let rewritten = print(Some("pieces"), &again.doc, &mut holon_core::MapResolver::new(), &Default::default(), &again.names).expect("written again");
    assert_eq!(written, rewritten);
    // And it runs as JavaScript runs it.
    let state = claims_state("");
    let (host, _hits) = counting_server();
    let slug = deploy_text(&state, &written, &host);
    assert_eq!(marks_of(&state, &slug, "/go", "{bad", true), "answers 500; sends audit");
    assert_eq!(marks_of(&state, &slug, "/go", "{}", true), "answers \"end\"; sends audit");
}

/// The ways a text places a value in a branch, the step there written `@A@` and what the other
/// side gives `@B@`, the branch taken where the request's `go` is true: `?:`, what `??` falls back
/// to (taken where `have` is missing; its other side is `have`, so only for a `@B@` of "no"), the
/// lines after an early return, and an `if`/`else`. Each returning the value at once, or bound
/// first, `const r = …` and `return r`.
const BRANCH_FORMS: &[(&str, &str, &str)] = &[
    ("?:", "return req.json.go ? @A@ : @B@", "const r = req.json.go ? @A@ : @B@\n  return r"),
    ("??", "return req.json.have ?? @A@", "const r = req.json.have ?? @A@\n  return r"),
    ("after an early return", "if (!req.json.go) return @B@\n  return @A@", "if (!req.json.go) return @B@\n  const r = @A@\n  return r"),
    ("if/else", "if (req.json.go) {\n    return @A@\n  } else {\n    return @B@\n  }", "if (req.json.go) {\n    const r = @A@\n    return r\n  } else {\n    return @B@\n  }"),
];

/// What sits in the branch taken (`@A@`) and on the other side (`@B@`): a `js()` call fed a
/// collection's read, a read in one branch beside a `js()` call in the other (either way round),
/// a `js()` call fed the input alone, one `js()` call fed another fed a read, and two steps that
/// can fail fed one call (`h`): a `js()` call and a read, two reads, two `js()` calls, which
/// JavaScript makes left to right. Each `f` call throws where the request's `boom` is true.
const IN_THE_BRANCH: &[(&str, &str, &str)] = &[
    ("js() of a read", "f(areas.list({ limit: 10 }), req.json.boom)", "\"no\""),
    ("a read, js() in the other branch", "areas.list({ limit: 10 })", "f(req.json.x, req.json.boom)"),
    ("js(), a read in the other branch", "f(req.json.x, req.json.boom)", "areas.list({ limit: 10 })"),
    ("js() of the input", "f(req.json.x, req.json.boom)", "\"no\""),
    ("js() of js() of a read", "f(f(areas.list({ limit: 10 }), false), req.json.boom)", "\"no\""),
    ("js() and a read fed one call", "h(f(req.json.x, req.json.boom), areas.list({ limit: 10 }))", "\"no\""),
    ("two reads fed one call", "h(areas.list({ limit: 10 }), areas.list({ limit: 5 }))", "\"no\""),
    ("two js() fed one call", "h(f(req.json.x, false), f(req.json.x, req.json.boom))", "\"no\""),
];

/// The sweep's requests: the branch taken, its `js()` call giving its value; taken, the call
/// throwing; and not taken, where a call there would throw.
const BRANCH_REQUESTS: &[&str] = &[r#"{"go":true,"boom":false,"x":"x"}"#, r#"{"go":true,"boom":true,"x":"x"}"#, r#"{"go":false,"have":"no","boom":true,"x":"x"}"#];

/// The `js()` functions the sweep's handlers call.
const BRANCH_JS: &str = "const f = js(function g(all, boom) {\n  if (boom) throw new Error(\"boom\")\n  return { got: Array.isArray(all) ? \"list\" : typeof all }\n})\n\nconst h = js(function both(a, b) {\n  return { a: typeof a, b: typeof b }\n})\n";

/// The sweep's handler bodies: each form × what sits in the branch × at once or bound, but `??`
/// with a step on its other side, which is `have`.
fn branch_handlers() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (form, at_once, bound) in BRANCH_FORMS {
        for (what, a, b) in IN_THE_BRANCH {
            if *form == "??" && *b != "\"no\"" {
                continue;
            }
            for (how, body) in [("at once", at_once), ("bound", bound)] {
                out.push((format!("{form}, {what}, returned {how}"), body.replace("@A@", a).replace("@B@", b)));
            }
        }
    }
    out
}

/// What JavaScript does with each handler on each request: its answer as JSON (500 where it
/// throws), and the collections it read.
fn branches_in_javascript(handlers: &[(String, String)]) -> Vec<Vec<String>> {
    let made: Vec<String> = handlers.iter().map(|(_, body)| format!("({{ areas, f, h }}) => (req) => {{\n{body}\n}}")).collect();
    let source = format!(
        r#"(requests) => {{
  const handlers = [
{}
  ];
  const run = (make, req) => {{
    const read = [];
    const areas = {{ list: () => {{ read.push("areas"); return {{}} }} }};
    const f = (all, boom) => {{ if (boom) throw new Error("boom"); return {{ got: Array.isArray(all) ? "list" : typeof all }} }};
    const h = (a, b) => ({{ a: typeof a, b: typeof b }});
    let answer;
    try {{ answer = "answers " + JSON.stringify(make({{ areas, f, h }})(req)) }} catch (e) {{ answer = "answers 500" }}
    return [answer, ...read.map((c) => "reads " + c)].join("; ");
  }};
  return handlers.map((make) => requests.map((req) => run(make, req)));
}}"#,
        made.join(",\n")
    );
    let requests: Vec<Value> = BRANCH_REQUESTS
        .iter()
        .map(|body| Value::Record(BTreeMap::from([("body".to_string(), Value::Text(body.to_string())), ("json".to_string(), holon_core::parse_json(body).unwrap())])))
        .collect();
    let limits = holon_core::ModuleLimits { fuel: 1_000_000_000, memory: 64 << 20 };
    let outs = holon_module::shared().run(holon_module::JS_ENGINE, &limits, &[Some(Value::Text(source)), Some(Value::List(vec![Value::List(requests)]))]).unwrap();
    let Some(Value::Record(answer)) = outs.into_iter().next().flatten() else { panic!("the engine answers a record") };
    let Some(Value::List(per_handler)) = answer.get("value") else { panic!("JavaScript failed: {answer:?}") };
    let list = |v: &Value| match v {
        Value::List(items) => items.clone(),
        other => panic!("{other:?}"),
    };
    per_handler.iter().map(|per| list(per).iter().map(|v| if let Value::Text(t) = v { t.clone() } else { panic!("{v:?}") }).collect()).collect()
}

/// **Guards:** a step placed in a branch (R194): a `js()` call fed a collection's read, a read
/// beside a `js()` call in the other branch, a `js()` call fed the input, one fed another, two
/// steps that can fail fed one call, in each way a text places a value in a branch (`?:`, `??`, after an early return, `if`/`else`),
/// returned at once or bound first, is taken by every reading of a text (`lang::compile`, which
/// writes its steps back as text and reads them as the same flow), in a route and in an action;
/// and runs as JavaScript does, as a route and as an action: the branch taken makes its read and
/// its call, a call that throws fails the line (the route answers 500, the action's run fails),
/// and the branch not taken makes neither.
///
/// **Why:** rc.38 refused texts of this shape ("reads as another flow", or "collection_get runs
/// whether or not collection_list before it fails"): the printer wrote a `js()` call in a branch
/// in an `if` of its own and the read it was fed on a line above it, so the read back made the
/// read whether the branch was taken or not (print.rs `without_block_ties`, R194). A text's own
/// graph always writes back; the piece rule's refusal is a canvas's alone
/// ([`a_canvas_piece_beside_a_failure_waits_for_the_piece_rule`]). And a `js()` call fed nothing
/// that can fail, bound in an `if` branch or below an early return, was tied to the handler alone,
/// so it threw where the branch wasn't taken (R199, ts.rs `calls_function`).
///
/// **If it fails:** a refused row names the shape whose steps the printer writes elsewhere than
/// their branch; a run row names the handler, the request, and what JavaScript and the flow did.
#[test]
fn a_step_placed_in_a_branch_is_taken_and_runs_as_javascript() {
    let handlers = branch_handlers();
    let javascript = branches_in_javascript(&handlers);
    let head = |leaf: &str| format!("import {{ {leaf}, flow, js }} from \"holon\"\nimport areas from \"collection:areas\"\n\n");
    let mut refused = Vec::new();
    for (name, body) in &handlers {
        for (kind, leaf, handler) in [("a route", "route", format!("route.post(\"/go\", (req) => {{\n  {body}\n}})\n")), ("an action", "action", format!("export const go = action((req) => {{\n  {body}\n}})\n"))] {
            let one = format!("{}flow(\"branch-one\", {{ deployment: {{ port: 19670 }} }})\n\n{BRANCH_JS}\n{handler}", head(leaf));
            if let Err(e) = holon_author::lang::compile(&one) {
                refused.push(format!("{name}, in {kind}: {e}\n{one}"));
            }
        }
    }
    assert!(refused.is_empty(), "{} of {} refused:\n{}", refused.len(), handlers.len() * 2, refused.join("\n"));
    // Run, as a route and as an action: the action is sent the request's JSON as its input.
    let mut routes = format!("{}flow(\"branches\", {{ deployment: {{ port: 19671 }} }})\n\n{BRANCH_JS}", head("route"));
    let mut actions = format!("{}flow(\"branch-actions\")\n\n{BRANCH_JS}", head("action"));
    for (i, (_, body)) in handlers.iter().enumerate() {
        routes.push_str(&format!("\nroute.post(\"/b{i}\", (req) => {{\n  {body}\n}})\n"));
        actions.push_str(&format!("\nexport const b{i} = action((req) => {{\n  {}\n}})\n", body.replace("req.json.", "req.")));
    }
    let state = claims_state("");
    let (route_slug, action_slug) = (deploy_plain_text(&state, &routes), deploy_plain_text(&state, &actions));
    let (mut same, mut wrong) = (0, Vec::new());
    for (i, ((name, _), said)) in handlers.iter().zip(&javascript).enumerate() {
        for (request, js) in BRANCH_REQUESTS.iter().zip(said) {
            for kind in ["route", "action"] {
                let slug = if kind == "route" { &route_slug } else { &action_slug };
                let before = log_entries(&state, slug).iter().filter_map(|e| e["seq"].as_u64()).max();
                let (status, answer) = match kind {
                    "route" => {
                        let (status, answer, _) = data_call(&state, slug, "POST", &format!("/b{i}"), request);
                        (status, answer)
                    }
                    _ => {
                        let r = run_action_named(&state, slug, &format!("b{i}"), serde_json::from_str(request).unwrap());
                        // Its caller gets `{ answer, seq }`.
                        let status = r.status_code;
                        let body: serde_json::Value = serde_json::from_slice(&body_bytes(r)).unwrap_or_default();
                        (status, body["answer"].to_string())
                    }
                };
                let entries: Vec<serde_json::Value> = log_entries(&state, slug).into_iter().filter(|e| before.is_none_or(|b| e["seq"].as_u64().is_some_and(|s| s > b))).collect();
                // A route answers a text as itself, anything else as JSON; a throw nothing catches
                // fails the run, which a route answers 500 and an action's caller gets as a failure.
                let mut did = vec![match status {
                    200 => format!("answers {}", serde_json::from_str::<serde_json::Value>(&answer).unwrap_or(serde_json::Value::String(answer))),
                    _ => "fails".to_string(),
                }];
                for e in &entries {
                    for r in e["reads"].as_array().into_iter().flatten() {
                        did.push(format!("reads {}", r["request"]["value"].as_array().and_then(|f| f.iter().find(|p| p[0] == "collection")).map(|p| p[1]["value"].as_str().unwrap_or("").to_string()).unwrap_or_else(|| r["request"].to_string())));
                    }
                }
                let did = did.join("; ");
                let js = js.replace("answers 500", "fails");
                if did == js {
                    same += 1;
                } else {
                    wrong.push(format!("{name}, as {kind} | {request} | JavaScript {js:?}, the flow {did:?}"));
                }
            }
        }
    }
    println!("branches: {} handlers taken in a route and an action, {same} runs as JavaScript, {} not", handlers.len(), wrong.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// **Guards:** a loop is refused, in plain words, as the language says (docs/LANGUAGE.md: until
/// the L4's slice 6 a loop is refused): the reached rule has no loop to reach into.
#[test]
fn a_loop_is_refused_in_plain_words() {
    for body in ["for (const x of [1, 2]) {\n    ++state.n\n  }", "let i = 0\n  while (i < 2) {\n    i = i + 1\n  }"] {
        let text = format!("import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"looping\", {{ deployment: {{ port: 19641 }} }})\n\nroute.post(\"/go\", (req) => {{\n  {body}\n  return \"end\"\n}})\n");
        let refused = holon_author::lang::ts::compile(&text).map(|_| ()).expect_err("a loop is refused").to_string();
        println!("{refused}");
        assert!(refused.contains("loop") || refused.contains("map"), "{refused}");
    }
}

/// The columns a difference of reached is shown on (step C1). `Reached` is read off a site's run: a
/// step made where its path says it isn't reached (or where a test of its path was never looked
/// at), missed where it is, or run past a line that gave nothing. (`Kept`, what a failed `try`
/// kept, went with C7: a try keeps what it did, as JavaScript's does.) `ListOrder` (what a function a list method calls per item does, and in which order) is
/// its own column, not read by site runs. `Value` is what a
/// value is, not where a step is reached: its rows show no site difference at all.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Column {
    Reached,
    ListOrder,
    Value,
}

/// Each debt's column.
const COLUMNS: &[(&str, Column)] = &[
    (A_FOLD_STOPS_AT_NOTHING.name, Column::ListOrder),
    (A_LIST_WITH_A_MISSING_ITEM_IS_NOTHING.name, Column::Value),
    (A_WRITE_OF_A_MISSING_VALUE_IS_NOT_MADE.name, Column::Value),
    (A_FIELD_OF_A_ONE_OUTPUT_FUNCTION_IS_ITS_WHOLE_VALUE.name, Column::Value),
    (A_ONE_FIELD_RECORD_RETURNED_IS_ITS_FIELD.name, Column::Value),
    (A_WRITE_ABOVE_A_FAILING_TEST_IS_NOT_MADE.name, Column::Value),
];

/// The rows whose difference site runs don't read yet, by name, and why. The list only shrinks:
/// a row on it that shows its difference fails, to be taken off.
const NOT_READ_YET: &[(&str, &str)] = &[
    ("a list's function that starts something and then fails, on the first item", "list order"),
    ("a reduce that adds a start's handle to a text", "list order"),
];

/// What a text's sites do on a body sent to each route (or socket message) handler, beside where
/// their paths say they are reached: per column, each site run that differs, as `<what it does>
/// at line <n>: <verdict>`.
pub(super) fn site_differences(text: &str, body: &str) -> Result<Vec<String>, String> {
    use holon_author::reached_runs::{answer_ok, given_on, site_runs, Handler, Watched};
    let w = Watched::of(text)?;
    let given = |h: &Handler, u: &holon_core::Unit| if matches!(h.kind, "route" | "websocket") { given_on(h, u, &[body.to_string()]) } else { Vec::new() };
    let mut reached = Vec::new();
    for r in site_runs(&w, &given, answer_ok) {
        let site = &w.lowered.sites[r.site];
        let verdict = r.verdict(site);
        let at = format!("{} at line {}", site.does, site.at.start.line);
        if is_owed(verdict) {
            reached.push(format!("{at}: {verdict:?}"));
        }
    }
    Ok(reached)
}

/// Whether a site run's verdict is a difference owed: made where not reached or not looked at,
/// missed where reached, or run past a line that gave nothing while that is owed (the one switch,
/// `PAST_NOTHING`).
pub(super) fn is_owed(verdict: holon_author::reached_runs::Verdict) -> bool {
    use holon_author::reached_runs::{PastNothing, Verdict};
    matches!(verdict, Verdict::MadeUnreached | Verdict::MissedReached | Verdict::MadeUnlooked | Verdict::PastNothing(PastNothing::Owed))
}

/// **Guards:** reached (step C1) is read off every site of every sample and every row of the
/// table, beside what the flow does today: a site that differs from its path is owed under a named
/// debt, in that debt's column, and nowhere else.
/// - A sample's site run that differs fails, but one past a line that gave nothing, owed under
///   its debt while the switch says owed.
/// - A row as JavaScript shows nothing; a debt's row shows its difference in its column, and none
///   in another; a row whose column site runs don't read yet is listed (`NOT_READ_YET`), and
///   fails once it shows, to be taken off.
///
/// **If it fails:** read the line it names. A path the Reader got wrong is fixed in `lang/ts.rs`;
/// a graph doing other than its text is a new hole, a named row here, never a patch.
#[test]
fn every_site_is_reached_as_its_row_says() {
    use holon_author::reached_runs::{given, site_runs, answer_ok, Verdict, Watched};
    let mut wrong = Vec::new();
    // Every sample, on golden's bodies.
    let mut past_nothing = 0;
    for s in holon_author::samples::samples() {
        let w = Watched::of(s.text).unwrap_or_else(|e| panic!("{}: {e}", s.name));
        for r in site_runs(&w, &given, answer_ok) {
            let site = &w.lowered.sites[r.site];
            match r.verdict(site) {
                Verdict::PastNothing(_) => past_nothing += 1,
                v if is_owed(v) => wrong.push(format!("sample {} | {} | {} at line {}: {v:?}, under no row", s.name, r.handler, site.does, site.at.start.line)),
                _ => {}
            }
        }
    }
    println!("samples: {past_nothing} site runs past a line that gave nothing (`PAST_NOTHING`)");
    // Every row of the table, on its request.
    let names: Vec<&str> = rows().iter().map(|r| r.name).collect();
    for (name, _) in NOT_READ_YET {
        assert!(names.contains(name), "NOT_READ_YET names {name:?}, which is no row");
    }
    for (debt, _) in COLUMNS {
        assert!(DEBTS.iter().any(|d| d.name == *debt), "COLUMNS names {debt:?}, which is no debt");
    }
    for debt in DEBTS {
        assert!(COLUMNS.iter().any(|(d, _)| *d == debt.name), "{:?} has no column", debt.name);
    }
    for row in rows() {
        let text = row.text.replace("@PING@", PING).replace("@REFUSED@", "127.0.0.1:9");
        let reached = match site_differences(&text, row.request) {
            Ok(d) => d,
            Err(e) => {
                wrong.push(format!("{}: not read: {e}", row.name));
                continue;
            }
        };
        let shown = |c: Column| match c {
            Column::Reached => reached.clone(),
            Column::ListOrder | Column::Value => Vec::new(),
        };
        let all: Vec<String> = reached.clone();
        let not_yet = NOT_READ_YET.iter().find(|(n, _)| *n == row.name);
        match (&row.today, not_yet) {
            (Today::AsJavascript, _) => {
                if !all.is_empty() {
                    wrong.push(format!("{} reads as JavaScript, its sites differ: {}", row.name, all.join("; ")));
                }
            }
            (_, Some((_, why))) => {
                if !all.is_empty() {
                    wrong.push(format!("{} shows now ({}): take it off NOT_READ_YET ({why})", row.name, all.join("; ")));
                }
            }
            (Today::Differs(debt, _), None) => {
                let column = COLUMNS.iter().find(|(d, _)| *d == debt.name).map(|(_, c)| *c).expect("a column");
                // A value's difference is no reached one: its sites read as their paths say.
                if column == Column::Value {
                    if !all.is_empty() {
                        wrong.push(format!("{} differs in what a value is, its sites too: {}", row.name, all.join("; ")));
                    }
                    continue;
                }
                if shown(column).is_empty() {
                    wrong.push(format!("{} shows nothing in its column, {column:?} (\"{}\")", row.name, debt.name));
                }
                let elsewhere: Vec<String> = [Column::Reached].into_iter().filter(|c| *c != column).flat_map(shown).collect();
                if !elsewhere.is_empty() {
                    wrong.push(format!("{} differs outside its column {column:?}: {}", row.name, elsewhere.join("; ")));
                }
                println!("{} [{}]: {}", row.name, debt.name, shown(column).join("; "));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
