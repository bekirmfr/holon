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
        let now = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok_and(|_| raw_http(port, b"GET /x HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 200"));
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
    assert_eq!((table["a"].listen_error.clone(), table["c"].listen_error.clone()), (None, Some(crate::deploy::port_taken(p, "a"))), "the other says why it doesn't");
    assert_eq!((table["e"].port, table["e"].listen_error.clone()), (None, Some(crate::deploy::no_port_kept("e"))), "one from before says why it answers nothing");
    drop(table);
    assert!(!answers(t, false), "it answers nothing");
    for slug in ["a", "c", "e"] {
        started.deployments.lock().unwrap().get_mut(slug).unwrap().life.status = crate::lifecycle::Status::Stopped;
    }
    sync_listeners(&started);
}
