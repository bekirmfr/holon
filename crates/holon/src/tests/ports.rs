//! A deployment's port is its own: its record keeps it, every version keeps it, and one port is
//! one deployment's (deploy.rs `port_for`, `port_holder`).
//!
//! One class test, a row for each way a deployment takes or keeps a port: a first deploy, a version
//! with another default, a version that drops its routes and one that takes them on again, a flow
//! of actions taking routes, a restore, two deployments one port, and a start from a deployments
//! file. Each row checks the record's port, the port that answers, and the refusal of a port
//! another holds.
//!
//! If it fails: a deployment moves when its text's default changes, answers on a port another
//! deployment holds, or loses its port to a version, and its callers find nothing where it was.

use super::*;

const ROUTE: &str = "route.get(\"/x\", () => \"x\")\n";
const ACTION: &str = "export const go = action(() => 1)\n";

/// `name`'s text, its block giving `port` as its default, with a route or only an action.
fn text(name: &str, port: u16, routes: bool) -> String {
    let body = if routes { ROUTE } else { ACTION };
    format!("import {{ action, flow, route }} from \"holon\"\n\nflow(\"{name}\", {{ deployment: {{ port: {port} }} }})\n\n{body}")
}

/// A deploy of `text`, as it is answered: its status, and its refusal's words if refused.
fn deployed(state: &AppState, text: &str) -> (u16, String) {
    let plan = holon_author::agent::plan(text).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(route(state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    let preview = body_json(route(state, &req("POST", "/deploy/preview", serde_json::to_vec(&serde_json::json!({ "slug": plan.name, "unit": plan.unit })).unwrap())));
    let asked: Vec<String> = serde_json::from_value(preview["needs_approval"].clone()).unwrap_or_default();
    let r = deploy_json(state, &plan.name, parse_hash(&plan.unit).unwrap(), serde_json::json!({ "acknowledge": asked, "text": text }));
    let code = r.status_code;
    let body: serde_json::Value = serde_json::from_slice(&body_bytes(r)).unwrap_or_default();
    (code, body["error"].as_str().map_or_else(|| body.to_string(), str::to_string))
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
    let (p, q, r) = (free_port(), free_port(), free_port());

    // A first deploy takes its flow's default, and answers on it.
    assert_eq!(deployed(&state, &text("a", p, true)).0, 200);
    sync_listeners(&state);
    assert_eq!(ports(&state, "a"), (Some(p), Some(p)), "a first deploy");
    assert!(answers(p, true), "a first deploy answers on its default");

    // Another first deploy whose default another holds is refused, and takes nothing.
    let (code, said) = deployed(&state, &text("b", p, true));
    assert_eq!(code, 409, "{said}");
    assert!(said.contains(&crate::deploy::port_taken(p, "a")), "{said}");
    assert!(!state.deployments.lock().unwrap().contains_key("b"), "a refused first deploy");

    // A version with another default keeps the deployment's port, and says the default.
    assert_eq!(deployed(&state, &text("a", q, true)).0, 200);
    sync_listeners(&state);
    assert_eq!(ports(&state, "a"), (Some(p), Some(p)), "a version with another default");
    assert!(answers(p, true) && !answers(q, false), "it answers where it was");
    let entry = body_json(route(&state, &req("GET", "/deployments", vec![])))["deployments"].as_array().unwrap().iter().find(|d| d["slug"] == "a").cloned().unwrap();
    assert!(crate::floors::said_in(&entry).contains(&format!("port: the flow says {q}; this deployment answers on {p}")), "{entry}");

    // A version without routes keeps the port, answering nothing on it; no other takes it.
    assert_eq!(deployed(&state, &text("a", q, false)).0, 200);
    sync_listeners(&state);
    assert_eq!(ports(&state, "a"), (Some(p), None), "a version without routes");
    assert!(!answers(p, false), "a version without routes answers nothing");
    assert_eq!(deployed(&state, &text("b", p, true)).0, 409, "the port kept is still its");

    // Its routes back, it answers where it did.
    assert_eq!(deployed(&state, &text("a", r, true)).0, 200);
    sync_listeners(&state);
    assert_eq!(ports(&state, "a"), (Some(p), Some(p)), "a version with routes again");
    assert!(answers(p, true));

    // A flow of actions takes no port; its first version with routes takes its default, refused
    // where another holds it.
    assert_eq!(deployed(&state, &text("c", p, false)).0, 200);
    assert_eq!(ports(&state, "c"), (None, None), "a flow of actions");
    let (code, said) = deployed(&state, &text("c", p, true));
    assert_eq!(code, 409, "routes taken on, on a port another holds: {said}");
    assert_eq!(ports(&state, "c"), (None, None), "refused, it is as it was");
    assert_eq!(deployed(&state, &text("c", q, true)).0, 200);
    sync_listeners(&state);
    assert_eq!(ports(&state, "c"), (Some(q), Some(q)), "routes taken on");
    assert!(answers(q, true));

    // A restore brings back a version's code, never its port.
    let restored = route(&state, &req("POST", "/deployments/a/restore", br#"{"version":2,"code":true}"#.to_vec()));
    let code = restored.status_code;
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&body_bytes(restored)));
    sync_listeners(&state);
    assert_eq!(ports(&state, "a"), (Some(p), Some(p)), "a restore of the version that said {q}");

    // Two deployments on one port, as only a deployments file written so has them: a start
    // answers on it for the first, and says why the other doesn't.
    {
        let mut table = state.deployments.lock().unwrap();
        let c = table.get_mut("c").unwrap();
        c.port = Some(p);
        c.server.as_mut().unwrap().port = Some(p);
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    for slug in ["a", "c"] {
        assert_eq!(route(&state, &req("POST", &format!("/deployments/{slug}/stop"), vec![])).status_code, 200);
    }
    sync_listeners(&state);
    let mut started = test_state();
    started.deployments_path = state.deployments_path.clone();
    // The same storage, as a server started again on its folder has it.
    started.store = state.store.clone();
    started.listeners = Some(Mutex::new(BTreeMap::new()));
    *started.deployments.lock().unwrap() = load_settled(&started.deployments_path, &started.store, &started.policy()).unwrap();
    for slug in ["a", "c"] {
        started.deployments.lock().unwrap().get_mut(slug).unwrap().life.status = crate::lifecycle::Status::Running;
    }
    sync_listeners(&started);
    assert_eq!((ports(&started, "a"), ports(&started, "c")), ((Some(p), Some(p)), (Some(p), Some(p))), "a start keeps each record's port");
    assert!(answers(p, true), "the first answers on it");
    let table = started.deployments.lock().unwrap();
    assert_eq!((table["a"].listen_error.clone(), table["c"].listen_error.clone()), (None, Some(crate::deploy::port_taken(p, "a"))), "the other says why it doesn't");
    drop(table);
    for slug in ["a", "c"] {
        started.deployments.lock().unwrap().get_mut(slug).unwrap().life.status = crate::lifecycle::Status::Stopped;
    }
    sync_listeners(&started);
}
