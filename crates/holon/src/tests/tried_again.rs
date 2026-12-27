//! A run tried again sends no call twice (R115, the release's R4): a try after the first holds
//! back a call its earlier tries' record doesn't answer, from a node one of them called out from,
//! and the run fails, keeping nothing. A run that goes on after a wait and runs again holds back
//! a call from a node its part before the wait called out from too.
//!
//! **Marks:** docs/engineering/capabilities/durable-runs.md#Resume;
//! docs/engineering/capabilities/outbound-requests.md#2

use super::*;

const SCHEMA: &str = "create table prices (id integer primary key, price integer not null); insert into prices values (1, 5); \
     create table items (id integer primary key); insert into items values (1), (2); \
     create table sales (price integer not null)";

/// A flow that reads the database `shop`, calls `/slow` once or for each item, and writes a sale.
fn reader(host: &str, body: &str) -> String {
    format!(
        "import {{ flow, route }} from \"holon\"\nimport shop from \"database:shop\"\nimport host from \"host:{host}\"\n\nflow(\"reader\", {{ deployment: {{ port: {} }} }})\n\nroute.post(\"/sell\", async () => {{\n{body}\n}})\n",
        free_port()
    )
}

/// A flow that changes the database `shop` once, by `exec`.
fn writer(exec: &str) -> String {
    format!("import {{ flow, route }} from \"holon\"\nimport shop from \"database:shop\"\n\nflow(\"writer\", {{ deployment: {{ port: {} }} }})\n\nroute.post(\"/change\", () => {{\n  {exec}\n  return \"set\"\n}})\n", free_port())
}

/// The price read, sent in the call's header.
const PRICE_SENT: &str = "  const row = shop.one(\"select price from prices where id = $1\", 1)\n  const sent = (await host.get(\"/slow\", { headers: { \"x-price\": `${row.price}` } })).body\n  shop.exec(\"insert into sales (price) values ($1)\", row.price)\n  return sent";
/// The price read, the call sent without it.
const PRICE_KEPT: &str = "  const row = shop.one(\"select price from prices where id = $1\", 1)\n  const sent = (await host.get(\"/slow\", { headers: { \"x-price\": \"fixed\" } })).body\n  shop.exec(\"insert into sales (price) values ($1)\", row.price)\n  return sent";
/// A call for each item read, in order.
const EACH_ITEM: &str = "  const items = shop.query(\"select id from items order by id\")\n  const sent = items.map((item) => host.get(`/slow?id=${item.id}`).status)\n  shop.exec(\"insert into sales (price) values ($1)\", sent.length)\n  return sent";

/// **Guards:** a run that runs again because what it read changed while its call was out sends
/// no call twice. Where the new try would call out from a node an earlier try called from, with a
/// request the record doesn't answer (the price it sends changed), the call is held back and the
/// run fails, keeping nothing; where the record answers it (the call carries none of what
/// changed), the run goes on and commits, the far side asked once. By node, item numbers out: a
/// list read that grew at its front or its end between the tries fails the run too, its items'
/// calls each sent once. The error names the step, never what it would have sent: two runs whose
/// new prices differ fail with the same words. `holon verify` runs each again to the same end.
///
/// **Why:** R115: a run tried again on a row it only reads sent its call again with the new price
/// (the far side asked with 5, then with 7): the far side asked twice to act, by one run.
///
/// **If it fails:** the row names the case: a far side asked more than once is the double send
/// back; a run failing where the record answered its calls is the rule held too wide.
#[test]
fn a_run_tried_again_sends_no_call_twice() {
    // (why, the reader's body, the writer's change while the call is out, held back, calls sent, sales)
    type Row<'a> = (&'a str, &'a str, &'a str, bool, usize, Vec<i64>);
    let rows: [Row; 5] = [
        ("R115: the call sends the price that changed", PRICE_SENT, "shop.exec(\"update prices set price = $1 where id = $2\", 7, 1, { expect: 1 })", true, 1, vec![]),
        ("the same, changed to another price", PRICE_SENT, "shop.exec(\"update prices set price = $1 where id = $2\", 8, 1, { expect: 1 })", true, 1, vec![]),
        ("the call sends none of what changed: answered from the record", PRICE_KEPT, "shop.exec(\"update prices set price = $1 where id = $2\", 7, 1, { expect: 1 })", false, 1, vec![7]),
        ("a list read grew at its end: its new item's call is held back", EACH_ITEM, "shop.exec(\"insert into items (id) values ($1)\", 3, { expect: 1 })", true, 2, vec![]),
        ("a list read grew at its front: each item's call moved", EACH_ITEM, "shop.exec(\"insert into items (id) values ($1)\", 0, { expect: 1 })", true, 2, vec![]),
    ];
    let mut errors = Vec::new();
    for (why, body, change, held, calls, sales) in rows {
        let (host, hits, gate) = gated_counting_server();
        let state = claims_state("");
        let dir = std::env::temp_dir().join(format!("holon-tried-again-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shop.db");
        let bound = serde_json::json!({ "name": "shop", "path": file.display().to_string(), "access": "read-write", "schema": SCHEMA });
        assert_eq!(route(&state, &req("POST", "/admin/databases", serde_json::to_vec(&bound).unwrap())).status_code, 200, "{why}");
        let text = reader(&host, body);
        // A request for each item of a list is taken since C3 (the list hands out what its
        // function does), so every reader is deployed by its text.
        let reader = deploy_text(&state, &text, &host);
        let writer = deploy_text(&state, &writer(change), &host);
        let (sold, set) = second_while_first_is_out(&gate, || data_call(&state, &reader, "POST", "/sell", ""), || data_call(&state, &writer, "POST", "/change", ""));
        assert_eq!(set.0, 200, "{why}: the writer: {}", set.1);
        let entries = log_entries(&state, &reader);
        let ran = entries.last().unwrap();
        let error = ran["error"].as_str().unwrap_or("").to_string();
        assert_eq!(ran["retries"].as_u64(), Some(1), "{why}: it ran again: {ran}");
        assert_eq!(hits_of(&hits, "/slow"), calls, "{why}: each call sent once: {ran}");
        let kept: Vec<i64> = rusqlite::Connection::open(&file).unwrap().prepare("select price from sales").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(kept, sales, "{why}: what it kept");
        match held {
            true => {
                assert!(sold.0 >= 500, "{why}: the run failed: {sold:?}");
                assert!(error.starts_with(holon_host::HELD_BACK), "{why}: {error}");
                assert!(!error.contains("slow") && !error.contains("x-price") && !error.contains("id="), "{why}: no part of the call in its words: {error}");
                errors.push(error);
            }
            false => assert_eq!((sold.0, error.as_str()), (200, ""), "{why}: {ran}"),
        }
        let export = body_json(route(&state, &req("GET", &format!("/deployments/{reader}/export"), vec![])));
        let report = verify::check(&serde_json::from_value(export).unwrap(), None, &BTreeMap::new());
        let said = verify::describe(&report, None);
        assert!(!said.contains("DIFFERS") && !said.contains("FAILED"), "{why}: {said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    // Each row deploys its own reader, on its own port and calling its own far side, both in the
    // flow's nodes: the step's path (where the request's node sorts among them) may differ
    // between rows, though it is one for every run of a deployment. Past it, two new prices give
    // the same words.
    let words = |error: &str| {
        let (head, rest) = error.split_once(" from step [").expect("the error names the step");
        format!("{head} from step [..]{}", &rest[rest.find(']').expect("the step's path ends") + 1..])
    };
    assert_eq!(words(&errors[0]), words(&errors[1]), "two new prices, the same words");
    assert!(errors[2].contains("growing at its end"), "the author is told why a list that grew fails it: {}", errors[2]);
}

/// A worker whose action `touch` marks the row `k` of `notes` once per run it makes, and a starter
/// whose route reads that row and starts `touch` with `input` (a record's fields, `row.v` read).
fn starter_and_worker(input: &str) -> (String, String) {
    let worker = format!(
        "import {{ action, flow }} from \"holon\"\nimport shared from \"database:shared\"\n\nflow(\"worker\", {{ deployment: {{ port: {} }} }})\n\nexport const touch = action((asked) => {{\n  shared.exec(\"update notes set v = v || '+' where k = $1\", asked.k)\n  return \"touched\"\n}})\n",
        free_port()
    );
    let starter = format!(
        "import {{ flow, route }} from \"holon\"\nimport shared from \"database:shared\"\nimport {{ touch }} from \"flow:worker\"\n\nflow(\"starter\", {{ deployment: {{ port: {} }} }})\n\nroute.post(\"/go/:k\", (req) => {{\n  const row = shared.one(\"select v from notes where k = $1\", req.params.k)\n  const started = touch({{ {input} }})\n  return {{ saw: row.v ?? \"none\", started: started.run }}\n}})\n",
        free_port()
    );
    (worker, starter)
}

/// **Guards:** a run that starts another flow's action which changes the row the run read runs
/// again (its read no longer holds at its commit) and starts that action once. Its start's input
/// not read from the row: the second try's start is answered from the record and the run commits.
/// Made from the row: the second try's start is held back and the run fails, keeping nothing; the
/// action ran once.
///
/// **Why:** shown on main 32b7f29c (CR, wait-resume-design 88aaf95b, `twice-*`): with the input
/// made from the row, each try started the action again, the row changed by each start, so every
/// try found it changed: five started runs from one request, the request failing after 110 s.
///
/// **If it fails:** more than one started run in the worker's log (or more than one "+") is the
/// repeated start back. Each started run waits out the starter's hold on the row (the claim wait)
/// before it writes; a write that lost to it leaves "x" and no second try, which "ran again once"
/// says first: that is the hold, not a missing start.
#[test]
fn a_run_that_changes_what_it_read_starts_its_action_once() {
    // (why, the start's input, held back, the starter's status)
    for (why, input, held, status) in [
        ("the start's input not read from the row: answered from the record", "k: req.params.k", false, 200u16),
        ("the start's input made from the row: held back, the run fails", "k: req.params.k, was: row.v", true, 500),
    ] {
        let state = claims_state("");
        let dir = std::env::temp_dir().join(format!("holon-starts-once-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shared.db");
        let schema = "create table notes (k text primary key, v text not null); insert into notes values ('a', 'x')";
        let bound = serde_json::json!({ "name": "shared", "path": file.display().to_string(), "access": "read-write", "schema": schema });
        assert_eq!(route(&state, &req("POST", "/admin/databases", serde_json::to_vec(&bound).unwrap())).status_code, 200, "{why}");
        let (worker, starter) = starter_and_worker(input);
        let worker = deploy_text_to(&state, &worker, &[]);
        let starter = deploy_text_to(&state, &starter, &[]);
        let (code, body, _) = data_call(&state, &starter, "POST", "/go/a", "");
        let entries = log_entries(&state, &starter);
        let ran = entries.last().unwrap();
        let error = ran["error"].as_str().unwrap_or("").to_string();
        assert_eq!(ran["retries"].as_u64(), Some(1), "{why}: it ran again once: {ran}");
        assert_eq!(code >= 500, status >= 500, "{why}: {code} {body}");
        assert_eq!(error.starts_with(holon_host::HELD_BACK), held, "{why}: {error}");
        let v: String = rusqlite::Connection::open(&file).unwrap().query_row("select v from notes where k = 'a'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "x+", "{why}: the action made once");
        assert!(soon(|| log_entries(&state, &worker).len() == 1), "{why}: one started run: {:?}", log_entries(&state, &worker).len());
        let export = body_json(route(&state, &req("GET", &format!("/deployments/{starter}/export"), vec![])));
        let report = verify::check(&serde_json::from_value(export).unwrap(), None, &BTreeMap::new());
        let said = verify::describe(&report, None);
        assert!(!said.contains("DIFFERS") && !said.contains("FAILED"), "{why}: {said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// How a run's wait ends: its event's link opened; its approval decided by a person; or its
/// event's link opened after a restart, the run read back from the deployments file. Each goes on
/// through the record of what the run did before it (`durable::Waiting::resume`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    Event,
    Approval,
    Restart,
}

/// A flow whose action reads the price, calls `/before` with it, waits (`ends`: for the event
/// "paid", or the approval "ok"), then calls `/slow` with it and what the wait gave, and writes a
/// sale. `needs_before`: `/slow` also carries `/before`'s status.
fn waiter(host: &str, needs_before: bool, ends: Ends) -> String {
    let before = if needs_before { ", \"x-before\": `${before}`" } else { "" };
    let (kind, wait, gave, link) = match ends {
        Ends::Approval => ("approval", "approval(\"ok\", { expires: \"1h\" })", "JSON.stringify(paid.by)", ""),
        Ends::Event | Ends::Restart => ("event", "event(\"paid\", { expires: \"1h\" })", "JSON.stringify(paid.body)", "\nroute.get(\"/paid/:token\", () => \"ok\", { resumes: \"paid\" })\n"),
    };
    format!(
        r#"import {{ action, {kind}, flow, route }} from "holon"
import shop from "database:shop"
import host from "host:{host}"

flow("waiter", {{ deployment: {{ port: {} }} }})

route.post("/sell", () => {{
  sell()
  return "started"
}})

export const sell = action(async () => {{
  const row = shop.one("select price from prices where id = $1", 1)
  const before = (await host.get("/before", {{ headers: {{ "x-price": `${{row.price}}` }} }})).status
  const paid = await {wait}
  const after = (await host.get("/slow", {{ headers: {{ "x-price": `${{row.price}}`, "x-paid": {gave}{before} }} }})).body
  shop.exec("insert into sales (price) values ($1)", row.price)
  return [before, after]
}})
{link}"#,
        free_port()
    )
}

/// `run` of `slug`, waiting at the approval `ok`, approved by one person and resumed, as the
/// decide route does (`durable::decide`, then `durable::resume_parked`): what the resumed part
/// says, an error where it failed.
fn approve(state: &AppState, slug: &str, run: &str) -> Result<(), String> {
    let holds = |_: Option<&str>| -> Option<crate::bindings::Bound> { Some(crate::bindings::Bound { binding: 0, access: 0 }) };
    let by = durable::Decider { who: "bob", kind: crate::accounts::Kind::Person, holds: &holds, via: None };
    let decision = durable::Decision { approve: true, slot: None, reason: None, note: None, at: epoch_now() };
    match durable::decide(&state.deployments, slug, run, "ok", &by, decision, &durable::Rules::of(state)) {
        Ok(durable::Outcome::Decides { claimed, event, .. }) => durable::resume_parked(&state.store, &state.deployments, &state.deployments_path, slug, claimed, "ok", event).map(|_| ()),
        Ok(durable::Outcome::Waits { .. }) => panic!("{slug} {run}: one approval doesn't decide it"),
        Err((code, why)) => panic!("{slug} {run}: {code} {why}"),
    }
}

/// A restart: every deployment read back from the deployments file, its waiting runs opened with
/// its vault, and its folders and databases its own again, as a server starting does (main.rs).
fn restart(state: &AppState) {
    let mut reloaded = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap();
    for (slug, dep) in reloaded.iter_mut() {
        dep.secrets = state.secrets.vault(slug);
        let keys = dep.secrets.lock().unwrap().keys.clone();
        for run in dep.parked.values_mut() {
            run.open(slug, keys.as_deref()).unwrap();
        }
        persist::seal_opened(slug, dep);
        dep.folders = Arc::new(folders::Scoped::new(Arc::clone(&state.folders), slug));
    }
    *state.deployments.lock().unwrap() = reloaded;
}

/// **Guards:** what the databases guide says of a run that waits and runs again, for every way a
/// wait ends (an event, an approval, an event after a restart). A call it made before its wait,
/// built from a row that changed while it waited, is made again with the new value: the run's
/// first try after the wait isn't a retry (the resume design's stage 1 takes that one). A row
/// changed after it went on makes it run again, and the retry sends again from no place the run
/// already sent from, before the wait or after it: the call before the wait and the one after it
/// are each held back, the run fails, nothing kept, each far side asked once. Whether or not
/// `/slow` reads `/before`'s answer: since S2 3a every line after a request waits for its answer,
/// so the retry asks `/before` first.
///
/// **Why:** the owner's rule (2026-11-27), "when a run goes on after a wait and has to retry, it
/// never sends again from a place it already sent from": before it, the retry held back only its
/// own part's calls and sent `/before` a second time, with the new price, before it failed.
///
/// **If it fails:** a `/before` count of 2 in a row run again is that double send back (firing.rs
/// passes only the part's own tries as what holds back); a `/before` count of 1 in the first row
/// means a first try after the wait holds back its earlier part's calls, which stage 1 of the
/// resume design builds (the guide's sentence goes with it). A `/slow` count of 2 is R115's
/// double send back for a resumed part's own tries.
#[test]
fn a_run_that_waits_and_runs_again_sends_from_no_place_twice() {
    // (why, the price changed while the run waits, or while its call after the wait is out;
    //  /slow needs /before's answer; /before's calls, held back, sales)
    let rows = [
        ("changed while it waits: its call before the wait made again", false, false, 2, false, vec![7i64]),
        ("changed while its call after the wait is out: held back, the call before the wait not sent again", true, false, 1, true, vec![]),
        ("the same, the call after needing the one before: that one isn't sent again either", true, true, 1, true, vec![]),
    ];
    for ends in [Ends::Event, Ends::Approval, Ends::Restart] {
        for (why, while_out, needs_before, before, held, sales) in rows.clone() {
            let why = format!("{ends:?}: {why}");
            let (host, hits, gate) = gated_counting_server();
            let state = match ends {
                Ends::Restart => test_state_at(unique_temp_path("waits-again").into()),
                _ => test_state(),
            };
            *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
            let dir = std::env::temp_dir().join(format!("holon-waits-again-{}-{}", std::process::id(), rand::random::<u32>()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("shop.db");
            let bound = serde_json::json!({ "name": "shop", "path": file.display().to_string(), "access": "read-write", "schema": SCHEMA });
            assert_eq!(route(&state, &req("POST", "/admin/databases", serde_json::to_vec(&bound).unwrap())).status_code, 200, "{why}");
            let reader = deploy_text(&state, &waiter(&host, needs_before, ends), &host);
            let writer = deploy_text(&state, &writer("shop.exec(\"update prices set price = $1 where id = $2\", 7, 1, { expect: 1 })"), &host);
            let (status, held_body, _) = data_call(&state, &reader, "POST", "/sell", "");
            assert_eq!(status, 200, "{why}: {held_body}");
            let run = state.deployments.lock().unwrap()[&reader].parked.keys().next().cloned().unwrap_or_else(|| panic!("{why}: it waits: {held_body}"));
            assert_eq!((hits_of(&hits, "/before"), hits_of(&hits, "/slow")), (1, 0), "{why}: it called out and waits");
            let go_on = || match ends {
                // Held back or not, the resumed part's failure is the run's, read from its log
                // below; the link that resumed it answers as its route does.
                Ends::Approval => {
                    let resumed = approve(&state, &reader, &run);
                    assert_eq!(resumed.as_ref().err().is_some_and(|e| e.contains(holon_host::HELD_BACK)), held, "{why}: {resumed:?}");
                }
                Ends::Event | Ends::Restart => {
                    let (code, said, _) = data_call(&state, &reader, "GET", &format!("/paid/{}", durable::token_for(&run, "paid")), "");
                    assert_eq!(code, 200, "{why}: {said}");
                }
            };
            let change = || data_call(&state, &writer, "POST", "/change", "");
            match while_out {
                false => {
                    assert_eq!(change().0, 200, "{why}");
                    if ends == Ends::Restart {
                        restart(&state);
                    }
                    go_on();
                }
                true => {
                    if ends == Ends::Restart {
                        restart(&state);
                    }
                    let ((), set) = second_while_first_is_out(&gate, go_on, change);
                    assert_eq!(set.0, 200, "{why}: {set:?}");
                }
            }
            assert!(soon(|| log_entries(&state, &reader).iter().any(|e| e["kind"] == "resume")), "{why}: it went on");
            let entries = log_entries(&state, &reader);
            let resumed = entries.iter().find(|e| e["kind"] == "resume").unwrap();
            let error = resumed["error"].as_str().unwrap_or("").to_string();
            assert_eq!((hits_of(&hits, "/before"), hits_of(&hits, "/slow")), (before, 1), "{why}: {resumed}");
            assert_eq!(error.starts_with(holon_host::HELD_BACK), held, "{why}: {error}");
            assert_eq!(resumed["retries"].as_u64().unwrap_or(0), u64::from(while_out), "{why}: {resumed}");
            assert!(state.deployments.lock().unwrap()[&reader].parked.is_empty(), "{why}: it waits no more");
            let kept: Vec<i64> = rusqlite::Connection::open(&file).unwrap().prepare("select price from sales").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            assert_eq!(kept, sales, "{why}: what it kept");
            let export = body_json(route(&state, &req("GET", &format!("/deployments/{reader}/export"), vec![])));
            let report = verify::check(&serde_json::from_value(export).unwrap(), None, &BTreeMap::new());
            let said = verify::describe(&report, None);
            assert!(!said.contains("DIFFERS") && !said.contains("FAILED"), "{why}: {said}");
            let _ = std::fs::remove_dir_all(&dir);
            if ends == Ends::Restart {
                let _ = std::fs::remove_file(state.deployments_path.at().unwrap());
                let _ = std::fs::remove_dir_all(state.deployments_path.beside("logs").unwrap());
            }
        }
    }
}

/// **Guards:** a run that went on after two waits, whose last part runs again and is held back
/// before its first wait point, reads as checked, and its line holds what its earlier parts were
/// delivered as they took it. Its line holds both events, and its last try reaches neither: each
/// is held to the point a part before it settled waiting at, run again (verify's `waited`), and
/// the event its earlier part took, changed in its line or taken out, reads as forged.
///
/// **Why:** verify held a part's events to the points its own last try reached, so a part held
/// back before them read FAILED once a failed run that names no place does (owner 2026-12-27,
/// "Yes, in stage 3"); and the events an earlier part took weren't held to that part's line, so a
/// later line could say its run was delivered other there.
///
/// **If it fails:** "honest" means a part held back before its points isn't held to its earlier
/// parts' waiting (`Given::waited`); "passes" that a later part's events aren't held to its
/// earlier part's line.
#[test]
fn a_part_held_back_before_its_waits_checks_and_keeps_what_its_earlier_parts_took() {
    let (host, hits, gate) = gated_counting_server();
    let state = test_state();
    *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
    let dir = std::env::temp_dir().join(format!("holon-twice-held-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shop.db");
    let bound = serde_json::json!({ "name": "shop", "path": file.display().to_string(), "access": "read-write", "schema": SCHEMA });
    assert_eq!(route(&state, &req("POST", "/admin/databases", serde_json::to_vec(&bound).unwrap())).status_code, 200);
    let text = format!(
        r#"import {{ action, event, flow, route }} from "holon"
import shop from "database:shop"
import host from "host:{host}"

flow("twice", {{ deployment: {{ port: {} }} }})

route.post("/sell", () => {{
  sell()
  return "started"
}})

export const sell = action(async () => {{
  const row = shop.one("select price from prices where id = $1", 1)
  const before = (await host.get("/before", {{ headers: {{ "x-price": `${{row.price}}` }} }})).status
  const paid = await event("paid", {{ expires: "1h" }})
  const shipped = await event("shipped", {{ expires: "1h" }})
  const after = (await host.get("/slow", {{ headers: {{ "x-price": `${{row.price}}`, "x-paid": JSON.stringify(paid.body), "x-shipped": JSON.stringify(shipped.body) }} }})).body
  shop.exec("insert into sales (price) values ($1)", row.price)
  return [before, after]
}})

route.get("/paid/:token", () => "ok", {{ resumes: "paid" }})
route.get("/shipped/:token", () => "ok", {{ resumes: "shipped" }})
"#,
        free_port()
    );
    let reader = deploy_text(&state, &text, &host);
    let writer = deploy_text(&state, &writer("shop.exec(\"update prices set price = $1 where id = $2\", 7, 1, { expect: 1 })"), &host);
    let (status, said, _) = data_call(&state, &reader, "POST", "/sell", "");
    assert_eq!(status, 200, "{said}");
    let run = state.deployments.lock().unwrap()[&reader].parked.keys().next().cloned().expect("it waits");
    let resumes = || log_entries(&state, &reader).iter().filter(|e| e["kind"] == "resume").count();
    let (code, said, _) = data_call(&state, &reader, "GET", &format!("/paid/{}", durable::token_for(&run, "paid")), "");
    assert_eq!(code, 200, "{said}");
    assert!(soon(|| resumes() == 1), "it went on to its second wait");
    // Its second event while its call after it is out, the price changed meanwhile: it runs again,
    // and its call before the first wait, made with the new price, is held back.
    let go_on = || {
        let (code, said, _) = data_call(&state, &reader, "GET", &format!("/shipped/{}", durable::token_for(&run, "shipped")), "");
        assert_eq!(code, 200, "{said}");
    };
    let ((), set) = second_while_first_is_out(&gate, go_on, || data_call(&state, &writer, "POST", "/change", ""));
    assert_eq!(set.0, 200, "{set:?}");
    assert!(soon(|| resumes() == 2), "it went on again");
    let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{reader}/export"), vec![])))).unwrap();
    let values: Vec<serde_json::Value> = export.lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    let at = values.iter().rposition(|v| v["kind"] == "resume").unwrap();
    let last = &values[at];
    assert!(last["error"].as_str().is_some_and(|e| e.starts_with(holon_host::HELD_BACK)), "{last}");
    assert_eq!((last["retries"].as_u64(), hits_of(&hits, "/before"), hits_of(&hits, "/slow")), (Some(1), 1, 1), "{last}");
    assert!(last["events"].get("paid").is_some() && last["events"].get("shipped").is_some(), "both events in its line: {last}");
    let honest = verify::check(&export, None, &BTreeMap::new());
    let said = verify::describe(&honest, None);
    assert!(honest.ok() && honest.reruns.iter().all(|(_, r)| matches!(r, verify::Rerun::Matched)), "honest: {said}");

    // What its earlier part took, changed in its line: forged, whatever its own try reached.
    let mut tried = 0;
    for (where_, changed) in changes_of(last).into_iter().filter(|(w, _)| w.starts_with("events/paid")) {
        tried += 1;
        let mut lines: Vec<String> = Vec::new();
        for (j, v) in values.iter().enumerate() {
            let mut v = if j == at { changed.clone() } else { v.clone() };
            if let Some(before) = lines.last() {
                v["prev"] = recorder::line_hash(before).into();
            }
            lines.push(serde_json::to_string(&v).unwrap());
        }
        let head = recorder::line_hash(lines.last().unwrap());
        let copy = verify::Export { lines, head, ..serde_json::from_value(serde_json::to_value(&export).unwrap()).unwrap() };
        let report = verify::check(&copy, None, &BTreeMap::new());
        assert!(!report.ok(), "{where_}: passes: {}", verify::describe(&report, None));
    }
    assert!(tried > 2, "too few changes of its first event: {tried}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** what a run received at a wait that it could not have received there is said with
/// its why in brackets right after that reason, wherever the reason stands in the line, and the
/// why stays when the record says the run failed: a reason after it follows the bracket, and the
/// bracket about the whole run (`verify::SAYS_NO_PLACE`, `verify::SAYS_OTHER`) stays last. The
/// run waits at "paid", then "shipped"; its last part's record, chained again, is given an event
/// at "bogus" (where the run never waits), with "paid" other than its earlier part took (a reason
/// that follows), with the error "boom", or both.
///
/// **Why:** the owner's answer 5 (2026-12-27, "Yes, beside it"): the why was put after the whole
/// list of reasons, so it read as explaining the last one, and a record that said the run failed
/// lost it, its own bracket about the whole run put there instead.
///
/// **If it fails:** "beside" means the why no longer stands right after its reason (verify.rs
/// `rerun`, where `delivered` is pushed); "kept" that a record that says the run failed drops it
/// or puts it after the bracket about the whole run.
#[test]
fn a_waits_why_stands_beside_its_reason_and_stays_when_the_record_says_the_run_failed() {
    let state = test_state();
    let text = format!(
        r#"import {{ action, event, flow, route }} from "holon"

flow("beside", {{ deployment: {{ port: {} }} }})

route.post("/go", () => {{
  job()
  return "started"
}})

export const job = action(async () => {{
  const paid = await event("paid", {{ expires: "1h" }})
  const shipped = await event("shipped", {{ expires: "1h" }})
  return `${{paid.method}} ${{shipped.method}}`
}})

route.get("/paid/:token", () => "ok", {{ resumes: "paid" }})
route.get("/shipped/:token", () => "ok", {{ resumes: "shipped" }})
"#,
        free_port()
    );
    let slug = deploy_plain_text(&state, &text);
    let (status, said, _) = data_call(&state, &slug, "POST", "/go", "");
    assert_eq!(status, 200, "{said}");
    let run = state.deployments.lock().unwrap()[&slug].parked.keys().next().cloned().expect("it waits");
    let resumes = || log_entries(&state, &slug).iter().filter(|e| e["kind"] == "resume").count();
    for (n, name) in [(1, "paid"), (2, "shipped")] {
        let (code, said, _) = data_call(&state, &slug, "GET", &format!("/{name}/{}", durable::token_for(&run, name)), "");
        assert_eq!(code, 200, "{name}: {said}");
        assert!(soon(|| resumes() == n), "it went on past {name}");
    }
    let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
    let values: Vec<serde_json::Value> = export.lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    let at = values.iter().rposition(|v| v["kind"] == "resume").unwrap();
    let seq = values[at]["seq"].as_u64().unwrap();
    assert!(values[at]["events"].get("paid").is_some() && values[at]["events"].get("shipped").is_some(), "both events in its record: {}", values[at]);
    let honest = verify::check(&export, None, &BTreeMap::new());
    assert!(honest.ok() && honest.reruns.iter().all(|(_, r)| matches!(r, verify::Rerun::Matched)), "honest: {}", verify::describe(&honest, None));

    // The last part's record changed by each of `changes`, the lines chained again: why it differs,
    // as its line in the report says it.
    let differs = |changes: &[&dyn Fn(&mut serde_json::Value)]| -> String {
        let mut lines: Vec<String> = Vec::new();
        for (j, v) in values.iter().enumerate() {
            let mut v = v.clone();
            if j == at {
                changes.iter().for_each(|change| change(&mut v));
            }
            if let Some(before) = lines.last() {
                v["prev"] = recorder::line_hash(before).into();
            }
            lines.push(serde_json::to_string(&v).unwrap());
        }
        let head = recorder::line_hash(lines.last().unwrap());
        let copy = verify::Export { lines, head, ..serde_json::from_value(serde_json::to_value(&export).unwrap()).unwrap() };
        let report = verify::check(&copy, None, &BTreeMap::new());
        let said = verify::describe(&report, None);
        match report.reruns.iter().find(|(s, _)| *s == seq) {
            Some((_, verify::Rerun::Differs(why))) => {
                assert!(said.contains(&format!("  run {seq} DIFFERS: {why}\n")), "its line: {said}");
                why.clone()
            }
            other => panic!("run {seq} differs: {other:?}\n{said}"),
        }
    };
    let bogus = |v: &mut serde_json::Value| v["events"]["bogus"] = v["events"]["shipped"].clone();
    let paid_other = |v: &mut serde_json::Value| v["events"]["paid"] = v["events"]["shipped"].clone();
    let failed = |v: &mut serde_json::Value| v["error"] = "boom".into();
    let wait = "its record says the run received something at a wait that it could not have received there (when run again, the run does not wait at \"bogus\")";
    let later = "a later part of this run says it received something other than its earlier part recorded";
    // The bracket about the whole run a line ends with, if it ends with one.
    let whole = |why: &str| [verify::SAYS_NO_PLACE, verify::SAYS_OTHER].into_iter().find(|end| why.ends_with(&format!(" ({end})")));

    // Beside: a reason after it follows its bracket.
    let why = differs(&[&bogus, &paid_other]);
    assert!(why.contains(&format!("{wait}; ")) && why.ends_with(later), "beside, a reason after it: {why}");
    // Kept, the record saying the run failed: the bracket about the whole run stays last.
    let why = differs(&[&bogus, &paid_other, &failed]);
    assert!(why.contains(&format!("{wait}; ")) && whole(&why).is_some_and(|end| why.ends_with(&format!("{later} ({end})"))), "kept, a reason after it: {why}");
    // Kept as the last reason too, the bracket about the whole run right after it.
    let why = differs(&[&bogus, &failed]);
    assert!(whole(&why).is_some_and(|end| why.ends_with(&format!("{wait} ({end})"))), "kept, the last reason: {why}");
}
