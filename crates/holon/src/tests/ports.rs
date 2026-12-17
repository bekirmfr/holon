//! A deployment's port is its own: its record keeps it, every version keeps it, and one port is
//! one deployment's (deploy.rs `port_for`, `port_holder`).
//!
//! One class test, a row for each way a deployment takes or keeps a port: a first deploy, a version
//! with another default, a version that drops its routes and one that takes them on again, a flow
//! of actions taking routes, a restore, a change of its settings on every path (`holon settings`,
//! the terminal's Settings and the agents' tool go through `settingscmd::change`; the browser's
//! pane, and a proposal approved, send the settings route the port), two deployments one port, and
//! a start from a deployments file. Each row checks the record's port, the port that answers, and
//! the refusal of a port another holds.
//!
//! If it fails: a deployment moves when its text's default changes, answers on a port another
//! deployment holds, or loses its port to a version, and its callers find nothing where it was.
//!
//! And a second: a deployment that answers nothing says why, as it is (its `listen_error`: the
//! flow, the plain cause, what to do), on every place a person or an agent reads a deployment: the
//! server's list the editor reads, `holon deployments` and its one deployment, the agents'
//! `deployments` tool, and the terminal's Flows, flow and Approvals pages; and no place adds a
//! cause of its own (a port taken, where there is no port). If it fails: someone looks at a flow
//! that answers nothing and is told nothing, or told to free a port it doesn't have.
//!
//! And a third: a port that can't be opened is refused, whoever holds it (another program, here a
//! socket the test holds), on every way a deployment takes a port: a first deploy (nothing left
//! of it: no record, no history, no socket), a settings change on every path, an agent's proposal
//! approved later, a stopped deployment given a port, a redeploy and a restore of one that would
//! answer on a port it doesn't answer on now. The port is tried where its listener binds
//! (`--data-host`), and the listener is the socket the try opened. A server's start refuses
//! nothing: it says why one doesn't answer, as before. If it fails: a deploy or a settings change
//! says done for a flow that can't answer.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings; docs/manual/reference/cli.md#`holon settings`

use super::*;
use crate::mcp::{Api, Body};
use crate::settingscmd::{Op, Outcome};
use serde_json::{json, Value};

const ROUTE: &str = "route.get(\"/x\", () => \"x\")\n";
const ACTION: &str = "export const go = action(() => 1)\n";

/// `name`'s text, its block giving `port` as its default, with a route or only an action.
fn text(name: &str, port: u16, routes: bool) -> String {
    let body = if routes { ROUTE } else { ACTION };
    format!("import {{ action, flow, route }} from \"holon\"\n\nflow(\"{name}\", {{ deployment: {{ port: {port} }} }})\n\n{body}")
}

/// `who`'s request, as it is answered: its status, and its refusal's words if refused (else the
/// answer, as JSON).
fn sent(who: &Signed, method: &str, path: &str, body: Value) -> (u16, String) {
    let (code, bytes) = who.send(method, path, (!body.is_null()).then_some(Body::Json(body))).unwrap();
    let body = crate::wire::answer(&bytes).unwrap_or_else(|e| panic!("{method} {path}: {e}"));
    (code, body["error"].as_str().map_or_else(|| body.to_string(), str::to_string))
}

/// A deploy of `text` by `who`, as it is answered.
fn deployed(who: &Signed, text: &str) -> (u16, String) {
    let plan = holon_author::agent::plan(text).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        let (code, bytes) = who.send("POST", "/unit", Some(Body::Bytes(u.clone()))).unwrap();
        assert_eq!(code, 200, "{}", String::from_utf8_lossy(&bytes));
    }
    let (_, preview) = sent(who, "POST", "/deploy/preview", json!({ "slug": plan.name, "unit": plan.unit }));
    let asked = serde_json::from_str::<Value>(&preview).unwrap()["needs_approval"].clone();
    sent(who, "POST", "/deploy", json!({ "slug": plan.name, "unit": plan.unit, "acknowledge": asked, "text": text }))
}

/// The port `slug`'s record keeps, and the one its routes answer on.
fn ports(state: &AppState, slug: &str) -> (Option<u16>, Option<u16>) {
    let table = state.deployments.lock().unwrap();
    let d = &table[slug];
    (d.port, d.server.as_ref().and_then(|s| s.port))
}

/// Whether something answers `GET /x` on `port` with 200, once the listeners are what the table
/// says (a stopped listener lets go of its port a moment later).
fn answers(port: u16, want: bool) -> bool {
    let deadline = std::time::Instant::now() + EVENTUALLY;
    loop {
        // One exchange on one connection: a listener let go between a connect and the request
        // reads as not answering, never as a panic (seen under a whole-workspace run's load).
        let now = (|| {
            use std::io::{Read, Write};
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
            stream.set_read_timeout(Some(EVENTUALLY)).ok()?;
            stream.write_all(b"GET /x HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").ok()?;
            let mut got = Vec::new();
            stream.read_to_end(&mut got).ok()?;
            Some(got.starts_with(b"HTTP/1.1 200"))
        })()
        .unwrap_or(false);
        if now == want || std::time::Instant::now() > deadline {
            return now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_deployments_port_is_its_own_on_every_way_it_takes_or_keeps_one() {
    let mut state = test_state();
    state.deployments_path = unique_temp_path("ports").into();
    state.listeners = Some(Mutex::new(BTreeMap::new()));
    let people = with_people(&mut state);
    let state = &state;
    let (ada, claude) = (Signed { state, token: &people.ada }, Signed { state, token: &people.claude });
    let (p, q, r, s, t) = (free_port(), free_port(), free_port(), free_port(), free_port());

    // A first deploy takes its flow's default, and answers on it.
    assert_eq!(deployed(&ada, &text("a", p, true)).0, 200);
    sync_listeners(state);
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "a first deploy");
    assert!(answers(p, true), "a first deploy answers on its default");

    // Another first deploy whose default another holds is refused, and takes nothing.
    let (code, said) = deployed(&ada, &text("b", p, true));
    assert_eq!(code, 409, "{said}");
    assert!(said.contains(&crate::deploy::port_taken(p, "a")), "{said}");
    assert!(!state.deployments.lock().unwrap().contains_key("b"), "a refused first deploy");

    // A version with another default keeps the deployment's port, and says the default.
    assert_eq!(deployed(&ada, &text("a", q, true)).0, 200);
    sync_listeners(state);
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "a version with another default");
    assert!(answers(p, true) && !answers(q, false), "it answers where it was");
    let entry = crate::settingscmd::entry(&ada, "a").unwrap();
    assert!(crate::floors::said_in(&entry).contains(&format!("port: the flow says {q}; this deployment answers on {p}")), "{entry}");

    // A version without routes keeps the port, answering nothing on it; no other takes it.
    assert_eq!(deployed(&ada, &text("a", q, false)).0, 200);
    sync_listeners(state);
    assert_eq!(ports(state, "a"), (Some(p), None), "a version without routes");
    assert!(!answers(p, false), "a version without routes answers nothing");
    assert_eq!(deployed(&ada, &text("b", p, true)).0, 409, "the port kept is still its");

    // Its routes back, it answers where it did.
    assert_eq!(deployed(&ada, &text("a", r, true)).0, 200);
    sync_listeners(state);
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "a version with routes again");
    assert!(answers(p, true));

    // A flow of actions takes no port; its first version with routes takes its default, refused
    // where another holds it.
    assert_eq!(deployed(&ada, &text("c", p, false)).0, 200);
    assert_eq!(ports(state, "c"), (None, None), "a flow of actions");
    let (code, said) = deployed(&ada, &text("c", p, true));
    assert_eq!(code, 409, "routes taken on, on a port another holds: {said}");
    assert_eq!(ports(state, "c"), (None, None), "refused, it is as it was");
    assert_eq!(deployed(&ada, &text("c", q, true)).0, 200);
    sync_listeners(state);
    assert_eq!(ports(state, "c"), (Some(q), Some(q)), "routes taken on");
    assert!(answers(q, true));

    // A restore brings back a version's code, never its port.
    let (code, said) = sent(&ada, "POST", "/deployments/a/restore", json!({ "version": 2, "code": true }));
    assert_eq!(code, 200, "{said}");
    sync_listeners(state);
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "a restore of the version that said {q}");

    // Its settings changed by a person, as `holon settings --port`, the terminal's Settings and
    // the agents' tool change them: it moves, and answers there, from the route alone.
    match crate::settingscmd::change(&ada, "a", &[Op::Port(r)], false, None) {
        Ok(Outcome::Changed { lines, .. }) => assert!(lines.contains(&format!("port: {p} → {r}")), "{lines:?}"),
        other => panic!("a person's port change: {other:?}"),
    }
    assert_eq!(ports(state, "a"), (Some(r), Some(r)), "a person's settings change");
    assert!(answers(r, true) && !answers(p, false), "it answers where it moved, and only there");
    let timeline = sent(&ada, "GET", "/deployments/a/events", Value::Null).1;
    assert!(timeline.contains(&format!("settings: answers on port {r}; no longer answers on port {p}")), "{timeline}");
    // To a port another holds: refused, on every path, and nothing moves.
    let refused = crate::settingscmd::change(&ada, "a", &[Op::Port(q)], false, None).unwrap_err();
    assert!(refused.contains(&crate::deploy::port_taken(q, "c")), "{refused}");
    assert_eq!(ports(state, "a"), (Some(r), Some(r)), "refused, it is as it was");
    // Port 0 is none, and a flow without routes has none to change.
    let (code, said) = sent(&ada, "POST", "/deployments/a/settings", json!({ "port": 0 }));
    assert_eq!((code, said.as_str()), (400, crate::deploy::PORT_ZERO));
    assert_eq!(deployed(&ada, &text("d", s, false)).0, 200);
    let (code, said) = sent(&ada, "POST", "/deployments/d/settings", json!({ "port": s }));
    assert_eq!(code, 400, "{said}");
    assert_eq!(ports(state, "d"), (None, None), "a flow of actions takes no port");

    // An agent's change waits for a person, as a proposal carrying the port; approved as the
    // editor approves it (its settings sent to the settings route), it moves.
    let proposed = crate::mcp::call_tool("settings", &json!({ "slug": "a", "port": p, "why": "back where it was" }), &|| Ok(Box::new(Signed { state, token: claude.token }) as Box<dyn Api>), &crate::mcp::Ctx::default()).unwrap();
    assert!(proposed.contains("proposed a change"), "{proposed}");
    assert_eq!(ports(state, "a"), (Some(r), Some(r)), "an agent's change waits");
    let (_, listed) = sent(&ada, "GET", "/proposals", Value::Null);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let asked = listed["waiting"].as_array().or(listed["proposals"].as_array()).into_iter().flatten().find(|x| x["slug"] == "a" && !x["settings"].is_null()).map(|x| x["settings"].clone());
    let mut asked = asked.unwrap_or_else(|| panic!("no settings proposal: {listed}"));
    assert_eq!(asked["port"], json!(p), "the proposal carries the port: {asked}");
    asked["acknowledge"] = json!([]);
    let (code, said) = sent(&ada, "POST", "/deployments/a/settings", asked);
    assert_eq!(code, 200, "{said}");
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "approved, it moves");
    assert!(answers(p, true) && !answers(r, false));

    // Two deployments on one port, as only a deployments file written so has them: a start
    // answers on it for the first, and says why the other doesn't. And one with routes and no
    // port, as a file from before a deployment kept its port has it: a start says why it answers
    // nothing, and what to do.
    assert_eq!(deployed(&ada, &text("e", t, true)).0, 200);
    {
        let mut table = state.deployments.lock().unwrap();
        let c = table.get_mut("c").unwrap();
        c.port = Some(p);
        c.server.as_mut().unwrap().port = Some(p);
        let e = table.get_mut("e").unwrap();
        e.port = None;
        e.server.as_mut().unwrap().port = None;
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    for slug in ["a", "c", "e"] {
        assert_eq!(sent(&ada, "POST", &format!("/deployments/{slug}/stop"), Value::Null).0, 200);
    }
    sync_listeners(state);
    let mut started = test_state();
    started.deployments_path = state.deployments_path.clone();
    // The same storage, as a server started again on its folder has it.
    started.store = state.store.clone();
    started.listeners = Some(Mutex::new(BTreeMap::new()));
    *started.deployments.lock().unwrap() = load_settled(&started.deployments_path, &started.store, &started.policy()).unwrap();
    for slug in ["a", "c", "e"] {
        started.deployments.lock().unwrap().get_mut(slug).unwrap().life.status = crate::lifecycle::Status::Running;
    }
    sync_listeners(&started);
    assert_eq!((ports(&started, "a"), ports(&started, "c")), ((Some(p), Some(p)), (Some(p), Some(p))), "a start keeps each record's port");
    assert!(answers(p, true), "the first answers on it");
    let table = started.deployments.lock().unwrap();
    assert_eq!((table["a"].listen_error.clone(), table["c"].listen_error.clone()), (None, Some(crate::deploy::not_listening("c", &crate::deploy::port_taken(p, "a")))), "the other says why it doesn't");
    assert_eq!((table["e"].port, table["e"].listen_error.clone()), (None, Some(crate::deploy::no_port_kept("e"))), "one from before says why it answers nothing");
    drop(table);
    assert!(!answers(t, false), "it answers nothing");
    for slug in ["a", "c", "e"] {
        started.deployments.lock().unwrap().get_mut(slug).unwrap().life.status = crate::lifecycle::Status::Stopped;
    }
    sync_listeners(&started);
}

/// What a place says of a deployment that answers nothing must not add: a cause of its own, true
/// only of a port another holds.
const NOT_ITS_CAUSE: [&str; 5] = ["free its port", "port in use", "Stop what holds it", "stop what holds it", "Its port is taken"];

/// A terminal screen's right-hand pane, its wrapped lines joined again: each line's text after its
/// last border, the spaces between words made one.
fn side_pane(screen: &str) -> String {
    let parts: Vec<&str> = screen.lines().filter_map(|l| l.trim_end().trim_end_matches(['│', '┃']).rsplit_once('│').map(|(_, r)| r.trim())).collect();
    parts.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_deployment_that_answers_nothing_says_why_on_every_place_it_is_read() {
    let mut state = test_state();
    state.deployments_path = unique_temp_path("no-port").into();
    state.listeners = Some(Mutex::new(BTreeMap::new()));
    let people = with_people(&mut state);
    let state: &'static AppState = Box::leak(Box::new(state));
    let (ada, claude): (&'static str, &'static str) = (Box::leak(people.ada.clone().into_boxed_str()), Box::leak(people.claude.clone().into_boxed_str()));
    let admin = Signed { state, token: ada };
    // A deployment with routes and no port, as one deployed by a Holon from before a deployment
    // kept its port is loaded.
    assert_eq!(deployed(&admin, &text("e", free_port(), true)).0, 200);
    {
        let mut table = state.deployments.lock().unwrap();
        let e = table.get_mut("e").unwrap();
        e.port = None;
        e.server.as_mut().unwrap().port = None;
    }
    sync_listeners(state);
    let line = crate::deploy::no_port_kept("e");

    let (_, listed) = sent(&admin, "GET", "/deployments", Value::Null);
    let all: Vec<Value> = serde_json::from_str::<Value>(&listed).unwrap()["deployments"].as_array().unwrap().clone();
    let entry = all.iter().find(|d| d["slug"] == "e").unwrap().clone();
    let agent = |args: Value| crate::mcp::call_tool("deployments", &args, &|| Ok(Box::new(Signed { state, token: claude }) as Box<dyn Api>), &crate::mcp::Ctx::default()).unwrap();
    let list = crate::opscmd::list_lines(&all).join("\n");
    let mut places: Vec<(&str, String, bool)> = vec![
        // (where, what it shows, whether it shows the line whole: a list marks the row instead)
        ("the server's list, which the editor reads", entry["listen_error"].as_str().unwrap_or_default().to_string(), true),
        ("holon deployments", list.clone(), false),
        ("holon deployments e", crate::opscmd::detail_lines(&entry, &[]).join("\n"), true),
        ("the agents' deployments tool", agent(json!({})), true),
        ("the agents' deployments tool, for e", agent(json!({ "slug": "e" })), true),
    ];
    for (place, shown) in crate::workbench::tests::pages_of(Box::new(Signed { state, token: ada }), "e") {
        let whole = place != "the terminal's Flows page";
        places.push((place, shown, whole));
    }
    assert!(list.lines().any(|l| l.starts_with("e ") && l.contains('!')), "holon deployments marks it: {list}");
    for (place, shown, whole) in &places {
        if *whole {
            assert!(shown.contains(&line) || side_pane(shown).contains(&line), "{place} says why it answers nothing, whole: {shown}");
        } else {
            assert!(shown.contains("e") && (shown.contains('!') || shown.contains("needs you")), "{place} marks it: {shown}");
        }
        for cause in NOT_ITS_CAUSE {
            assert!(!shown.contains(cause), "{place} adds a cause of its own ({cause:?}): {shown}");
        }
    }
    state.deployments.lock().unwrap().get_mut("e").unwrap().life.status = crate::lifecycle::Status::Stopped;
    sync_listeners(state);
}

#[test]
fn a_port_that_cant_be_opened_is_refused_on_every_way_a_deployment_takes_one() {
    let mut state = test_state();
    state.deployments_path = unique_temp_path("refused-port").into();
    state.listeners = Some(Mutex::new(BTreeMap::new()));
    let people = with_people(&mut state);
    let state: &'static AppState = Box::leak(Box::new(state));
    let (ada, claude): (&'static str, &'static str) = (Box::leak(people.ada.clone().into_boxed_str()), Box::leak(people.claude.clone().into_boxed_str()));
    let ada = Signed { state, token: ada };
    let (p, q, r, s) = (free_port(), free_port(), free_port(), free_port());
    // Another program on the port, on the address this server's listeners bind.
    let hold = |port: u16| std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let in_use = |port: u16| crate::deploy::port_cant_open(port, &std::io::Error::from(std::io::ErrorKind::AddrInUse));
    let bound_here = |port: u16| crate::dataplane::BOUND_HERE.lock().unwrap().contains(&("a".to_string(), port));

    // A first deploy: refused, and nothing left of it: no record, no history, no socket.
    let holder = hold(p);
    assert_eq!(deployed(&ada, &text("a", p, true)), (409, in_use(p)), "a first deploy");
    assert!(!state.deployments.lock().unwrap().contains_key("a"), "no record");
    assert_eq!(sent(&ada, "GET", "/deployments/a/events", Value::Null).0, 404, "no history");
    drop(holder);
    drop(hold(p));
    assert!(state.bound.lock().unwrap().is_empty(), "no socket kept");

    // Free, it deploys, and its listener is the socket the try opened: no second bind.
    assert_eq!(deployed(&ada, &text("a", p, true)).0, 200);
    assert!(answers(p, true) && !bound_here(p), "it answers on the socket tried");
    // A redeploy on the port it answers on: nothing to try.
    assert_eq!(deployed(&ada, &format!("{}route.get(\"/y\", () => \"y\")\n", text("a", p, true))).0, 200, "a redeploy where it answers");
    assert!(answers(p, true));

    // A settings change to a port another program holds: refused on every path, and it still
    // answers where it was.
    let holder = hold(q);
    let refused = crate::settingscmd::change(&ada, "a", &[Op::Port(q)], true, None).unwrap_err();
    assert!(refused.ends_with(&in_use(q)), "holon settings, the terminal, the agents' tool: {refused}");
    assert_eq!(sent(&ada, "POST", "/deployments/a/settings", json!({ "port": q, "acknowledge": [] })), (409, in_use(q)), "the browser's pane");
    assert_eq!(ports(state, "a"), (Some(p), Some(p)), "refused, it is as it was");
    assert!(answers(p, true), "and still answers");
    drop(holder);

    // Tried where its listener binds: a socket on another loopback address doesn't hold it.
    let elsewhere = std::net::TcpListener::bind(("127.0.0.2", q)).unwrap();
    assert!(matches!(crate::settingscmd::change(&ada, "a", &[Op::Port(q)], true, None).unwrap(), Outcome::Changed { .. }));
    assert!(answers(q, true) && !bound_here(q), "it moved, on the socket tried");
    drop(elsewhere);

    // An agent's proposal, approved after its port was taken: refused, and it still waits.
    let proposed = crate::mcp::call_tool("settings", &json!({ "slug": "a", "port": r, "why": "r is ours" }), &|| Ok(Box::new(Signed { state, token: claude }) as Box<dyn Api>), &crate::mcp::Ctx::default()).unwrap();
    assert!(proposed.contains("proposed a change"), "{proposed}");
    let holder = hold(r);
    let (_, listed) = sent(&ada, "GET", "/proposals", Value::Null);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let waiting = |listed: &Value| listed["waiting"].as_array().or(listed["proposals"].as_array()).into_iter().flatten().find(|x| x["slug"] == "a" && !x["settings"].is_null()).map(|x| x["settings"].clone());
    let mut asked = waiting(&listed).unwrap_or_else(|| panic!("no settings proposal: {listed}"));
    asked["acknowledge"] = json!([]);
    assert_eq!(sent(&ada, "POST", "/deployments/a/settings", asked), (409, in_use(r)), "approved after its port was taken");
    let (_, listed) = sent(&ada, "GET", "/proposals", Value::Null);
    assert!(waiting(&serde_json::from_str(&listed).unwrap()).is_some(), "it still waits");
    assert_eq!(ports(state, "a"), (Some(q), Some(q)));
    drop(holder);

    // Stopped: given a port another holds, refused; given one free, it holds none while stopped.
    assert_eq!(sent(&ada, "POST", "/deployments/a/stop", Value::Null).0, 200);
    assert!(!answers(q, false), "stopped, it answers nothing");
    let holder = hold(s);
    assert!(crate::settingscmd::change(&ada, "a", &[Op::Port(s)], true, None).unwrap_err().ends_with(&in_use(s)), "a stopped deployment given a port held");
    drop(holder);
    // A redeploy and a restore of it would answer on its port again: one another program holds
    // is refused, and it stays stopped.
    let holder = hold(q);
    assert_eq!(deployed(&ada, &text("a", p, true)), (409, in_use(q)), "a redeploy of a stopped one");
    assert_eq!(sent(&ada, "POST", "/deployments/a/restore", json!({ "version": 1, "code": true, "acknowledge": [] })), (409, in_use(q)), "a restore of it");
    assert_eq!(state.deployments.lock().unwrap()["a"].life.status, crate::lifecycle::Status::Stopped, "still stopped");
    // A server's start refuses nothing: it says why it doesn't answer.
    state.deployments.lock().unwrap().get_mut("a").unwrap().life.status = crate::lifecycle::Status::Running;
    sync_listeners(state);
    let said = state.deployments.lock().unwrap()["a"].listen_error.clone().unwrap_or_default();
    assert!(said.starts_with(&format!("could not listen on port {q}")), "a start says why: {said}");
    state.deployments.lock().unwrap().get_mut("a").unwrap().life.status = crate::lifecycle::Status::Stopped;
    sync_listeners(state);
    drop(holder);
}
