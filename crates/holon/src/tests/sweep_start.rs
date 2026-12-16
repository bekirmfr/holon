//! The store's sweep never removes what a deployment needs to start as it is. A start reads each
//! deployment's state head, the snapshot it names, and every value that names (persist.rs,
//! `load_deployments`); the sweep keeps what the deployments name (sweep.rs, `named`). The two are
//! held together here: however a state came to be in place, and whatever else still names it, a
//! sweep at any age leaves the server able to start every deployment with the state it had.
//!
//! Found on 2026-12-04: a head was the only name of its snapshot (a state put in place outside a
//! run), the sweep removed the snapshot an hour later, and the next start refused.
//!
//! **Marks:** docs/engineering/capabilities/storage.md#The sweeps

use super::*;
use crate::recorder::{Log, LogCell};

/// A flow whose state is two cells and a collection, written by a recorded route, by one kept out
/// of the log, and by one that puts an item.
fn flow(name: &str, port: u16) -> String {
    format!(
        "import {{ flow, route }} from \"holon\"\nimport state from \"state\"\nimport visits from \"collection:visits\"\n\nflow(\"{name}\", {{ deployment: {{ port: {port} }} }})\n\nroute.get(\"/hit\", () => `hit ${{++state.hits}}`)\n\nroute.get(\"/quiet\", () => `hit ${{++state.hits}}`, {{ log: \"unrecorded\" }})\n\nroute.post(\"/visits/:id\", (req) => {{\n  const id = req.params.id\n  const saved = visits.put(id, id)\n  if (saved !== undefined) state.last = id\n  return `visited ${{id}}`\n}})\n"
    )
}

/// A server on an on-disk store, its deployments file and state heads on disk too.
fn on_disk(label: &str) -> (AppState, String) {
    let dir = unique_temp_path(label);
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    (state, dir)
}

fn clean_up(state: &AppState, dir: &str) {
    let at = state.deployments_path.at().unwrap();
    let _ = std::fs::remove_file(at);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(at.with_extension(folder));
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn post(state: &AppState, url: &str, body: serde_json::Value) {
    let r = route(state, &req("POST", url, serde_json::to_vec(&body).unwrap()));
    let status = r.status_code;
    assert_eq!(status, 200, "POST {url}: {}", String::from_utf8_lossy(&body_bytes(r)));
}

/// The ways a state comes to be the one in place, each on a deployment of its own, each leaving a
/// state no other deployment has (so no other's run names its snapshot): its name, and what is
/// done to it after its first recorded run and visit.
type Way = (&'static str, fn(&AppState, &str));

const WAYS: &[Way] = &[
    ("a recorded run", |state, slug| {
        assert_eq!(data_call(state, slug, "GET", "/hit", "").0, 200);
    }),
    ("a run kept out of the log", |state, slug| {
        assert_eq!(data_call(state, slug, "GET", "/quiet", "").0, 200);
    }),
    ("stopped, and run afresh", |state, slug| {
        post(state, &format!("/deployments/{slug}/stop"), serde_json::json!({}));
        post(state, &format!("/deployments/{slug}/run"), serde_json::json!({ "from": "fresh" }));
    }),
    ("stopped, and run from its first session", |state, slug| {
        post(state, &format!("/deployments/{slug}/stop"), serde_json::json!({}));
        post(state, &format!("/deployments/{slug}/run"), serde_json::json!({ "from": "fresh" }));
        assert_eq!(data_call(state, slug, "GET", "/quiet", "").0, 200);
        post(state, &format!("/deployments/{slug}/stop"), serde_json::json!({}));
        post(state, &format!("/deployments/{slug}/run"), serde_json::json!({ "from": 1 }));
    }),
    ("its first run's state put back", |state, slug| {
        assert_eq!(data_call(state, slug, "GET", "/hit", "").0, 200);
        post(state, &format!("/deployments/{slug}/restore"), serde_json::json!({ "run": 0, "state": true }));
    }),
    // Whatever cut them (its log's keep, its age, a removal by hand): no line, event, version or
    // session of it names anything any more. Its head is all that says what it starts from.
    ("everything else that named its state gone", |state, slug| {
        let mut table = state.deployments.lock().unwrap();
        let dep = table.get_mut(slug).unwrap();
        dep.log.with(|log| log.delete_file());
        dep.log = Arc::new(LogCell::new(Log::open(None)));
        dep.events.delete_file();
        dep.events = Default::default();
        dep.versions.clear();
        dep.history.clear();
        dep.life.sessions.truncate(1);
    }),
];

/// **Guards:** `sweep::named` names what a start reads: each deployment's state head, as it is on
/// disk, beside everything else it keeps.
///
/// **Why:** `load_deployments` reads a deployment's head, then the snapshot it names from the
/// store. The sweep counted the live state's values and every kept line, version and event, but
/// not the head, so a snapshot only the head named went an hour after it was put, and the server
/// then didn't start: a stop and a run afresh with no run after, a write by a handler kept out of
/// the log, or a state whose last line retention cut.
///
/// **Break:** leave the head out of `named` again (drop `head_names` from it): the ways whose
/// snapshot no line names fail here, their deployment not starting.
#[test]
fn a_sweep_at_any_age_leaves_every_deployment_able_to_start_with_its_state() {
    let (state, dir) = on_disk("sweep-start");
    let mut slugs = Vec::new();
    for (i, (what, then)) in WAYS.iter().enumerate() {
        let slug = deploy_plain_text(&state, &flow(&format!("way{i}"), 8200 + i as u16));
        assert_eq!(data_call(&state, &slug, "GET", "/hit", "").0, 200, "{what}");
        // What makes its state its own: no other deployment's line names its snapshot.
        assert_eq!(data_call(&state, &slug, "POST", &format!("/visits/{slug}"), "").0, 200, "{what}");
        then(&state, &slug);
        slugs.push((slug, *what));
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    let live = |slug: &str| {
        let table = state.deployments.lock().unwrap();
        let cell = table[slug].state.as_ref().unwrap();
        let live = cell.state.lock().unwrap();
        crate::restore::snapshot_hash(&live).unwrap()
    };
    let visits = |slug: &str| body_json(route(&state, &req("GET", &format!("/deployments/{slug}/collections/visits"), vec![])))["items"].clone();
    let before: Vec<(String, serde_json::Value)> = slugs.iter().map(|(slug, _)| (live(slug), visits(slug))).collect();

    // Every value past its hour, by the sweep's clock and by the files' own dates' lack of say:
    // the server's own sweep, then an admin's that spares nothing.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let later = now + 2 * sweep::SPARES_MS;
    let swept = sweep::Scheduled::default().sweep(&state.store, &state.deployments, later).unwrap().unwrap();
    assert_eq!(swept.spared, 0, "nothing was spared for being new: {swept:?}");
    sweep::sweep(&state.store, &state.deployments, later, 0, false, false).unwrap().unwrap();

    let started = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap_or_else(|e| panic!("after a sweep, the server doesn't start: {e}"));
    for ((slug, what), (hash, items)) in slugs.iter().zip(&before) {
        let dep = &started[slug];
        let cell = dep.state.as_ref().unwrap_or_else(|| panic!("{what}: started with no state"));
        assert_eq!(&crate::restore::snapshot_hash(&cell.state.lock().unwrap()).unwrap(), hash, "{what}: started with another state");
        // And what its state names in turn is still there: its collection's items.
        assert_eq!(&visits(slug), items, "{what}: its collection");
    }
    clean_up(&state, &dir);
}

/// **Guards:** a deployment starts from its own state, never from a state head left under its
/// name: a removal retires the head (`StateCell::retire`), and a deploy that carries no state
/// clears one left there (deploy.rs).
///
/// **Why:** a head is found by its deployment's name alone. One left after a removal (a delete
/// that failed, or a run of the removed deployment landing its head late) was read by the next
/// start as the state of whatever was deployed under that name since.
///
/// **Break:** deploy without clearing a head left there: the new deployment starts with the old
/// one's hits. Or clear it after the deployment it replaces gave up its versions and events (as
/// first written): the refused deploy leaves it with none.
#[test]
fn a_state_head_left_after_a_removal_is_never_the_next_deployments_state() {
    let (state, dir) = on_disk("head-left");
    let text = flow("left", 8230);
    let slug = deploy_plain_text(&state, &text);
    for _ in 0..3 {
        assert_eq!(data_call(&state, &slug, "GET", "/hit", "").0, 200);
    }
    let head = state_head_for(&state.deployments_path, &slug).unwrap();
    let old = Arc::clone(state.deployments.lock().unwrap()[&slug].state.as_ref().unwrap());
    let named = persist::read_state_head(&head).unwrap().unwrap();
    let left = std::fs::read(&head).unwrap();
    post(&state, &format!("/deployments/{slug}/stop"), serde_json::json!({}));
    assert_eq!(route(&state, &req("DELETE", &format!("/deployments/{slug}"), vec![])).status_code, 200);
    assert!(!head.exists(), "the head goes with its deployment");
    // A run of the removed deployment still going writes no head.
    assert!(old.write_head(&named, 1, &state.store).is_err() && !head.exists(), "a removed deployment's run wrote its head");

    // One left all the same (a delete the disk refused), and the name deployed again.
    std::fs::write(&head, &left).unwrap();
    assert_eq!(deploy_plain_text(&state, &text), slug);
    let started = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap();
    let hits = started[&slug].state.as_ref().unwrap().state.lock().unwrap().get("hits").cloned();
    assert_eq!(hits, None, "it started from the state left under its name");
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");

    // One it can't clear, under a deployment that keeps no state: the deploy over it is refused
    // with the deployment it would replace whole, its versions and its timeline still its own.
    let plain = "import { flow, route } from \"holon\"

flow(\"plain\", { deployment: { port: 8231 } })

route.get(\"/hi\", () => \"hi\")
";
    assert_eq!(deploy_plain_text(&state, plain), "plain");
    let of = |what: &str| body_json(route(&state, &req("GET", &format!("/deployments/plain/{what}"), vec![]))).to_string();
    let (versions, events) = (of("versions"), of("events"));
    let left = state_head_for(&state.deployments_path, "plain").unwrap();
    std::fs::create_dir_all(left.join("not-a-head")).unwrap();
    let plan = holon_author::agent::plan(plain).unwrap();
    let again = deploy_json(&state, "plain", parse_hash(&plan.unit).unwrap(), serde_json::json!({ "acknowledge": ["NetworkIngress"], "text": plain }));
    assert_eq!(again.status_code, 500, "deployed over a state file it couldn't clear");
    assert_eq!((of("versions"), of("events")), (versions, events), "the refused deploy took from the one deployed");
    clean_up(&state, &dir);
}
