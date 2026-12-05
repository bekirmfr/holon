//! One deployment whose own files can't be loaded never stops the others (persist.rs, `Held`). A
//! table: each kind of damage to what is one deployment's own (its record, its unit, its state
//! head, the state it names, a value of it, its events, its run log), done to one deployment beside
//! a healthy one. For every row the server starts, the healthy one serves with its state, and the
//! damaged one is held: paused, saying what is wrong and naming the file to fix or move aside;
//! nothing of it is written (its files byte for byte, its record as the file had it) whatever is
//! asked of it or of the server meanwhile; and a person gets out of it by removing it, which moves
//! its files aside and frees its name.
//!
//! Found on 2026-12-04: a scratch deployment's state head named a snapshot the store no longer
//! had, the server refused to start, and a live deployment was down with it.
//!
//! **Marks:** docs/engineering/capabilities/durable-runs.md#What survives a restart

use super::*;
use std::path::{Path, PathBuf};

/// Each on a port of its own: two deployments never share one.
fn flow(name: &str) -> String {
    let port = 8100 + name.bytes().map(u16::from).sum::<u16>() % 90;
    format!("import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"{name}\", {{ port: {port} }})\n\nroute.get(\"/hit\", () => `hit ${{++state.hits}}`)\n")
}

/// The store at `dir`, opened anew as a server starting opens it: nothing read before is held.
fn store_at(dir: &str) -> SharedStore {
    let disk = FileStore::new(dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    SharedStore::on_disk(Box::new(disk), values)
}

/// The deployments file's records, and written back.
fn records(state: &AppState) -> Vec<serde_json::Value> {
    serde_json::from_str(&crate::at_rest::opened(state.deployments_path.at().unwrap(), crate::at_rest::role::DEPLOYMENTS)).unwrap()
}

fn record(state: &AppState, slug: &str) -> serde_json::Value {
    records(state).into_iter().find(|r| r["slug"] == slug).unwrap_or_else(|| panic!("no record of {slug}"))
}

fn change_record(state: &AppState, slug: &str, change: impl Fn(&mut serde_json::Value)) {
    let mut all = records(state);
    change(all.iter_mut().find(|r| r["slug"] == slug).unwrap());
    crate::at_rest::write_table(state.deployments_path.at().unwrap(), crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&all).unwrap()).unwrap();
}

fn log_file(state: &AppState, slug: &str) -> PathBuf {
    crate::recorder::file_for(&state.deployments_path, slug).unwrap()
}

fn head_file(state: &AppState, slug: &str) -> PathBuf {
    state_head_for(&state.deployments_path, slug).unwrap()
}

/// A file there replaced by a folder of its name: what is there can't be read as a file.
fn unreadable(file: &Path) {
    std::fs::remove_file(file).unwrap();
    std::fs::create_dir(file).unwrap();
    std::fs::write(file.join("not-a-log"), b"x").unwrap();
}

/// Every file that is one deployment's own beside the deployments file, with its bytes: its run
/// log, its sealed segments, its events, its state head.
fn its_files(state: &AppState, slug: &str) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(p: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if p.is_dir() {
            out.insert(p.to_path_buf(), Vec::new());
            for e in std::fs::read_dir(p).unwrap().flatten() {
                walk(&e.path(), out);
            }
        } else if p.exists() {
            out.insert(p.to_path_buf(), std::fs::read(p).unwrap());
        }
    }
    let log = log_file(state, slug);
    let mut out = BTreeMap::new();
    for p in [log.clone(), log.with_extension("sealed"), log.with_extension("events.jsonl"), head_file(state, slug)] {
        walk(&p, &mut out);
    }
    out
}

/// A kind of damage to what is one deployment's own: what it is, how it is done (the server's
/// folder, the deployment's name), the file or folder its message must name, and whether its name
/// deploys again once it is removed (not while the store's own file of its unit is damaged: that
/// file is the store's to repair, whoever is deployed).
type Damage = (&'static str, fn(&AppState, &str, &str) -> String, bool);

fn deployments_file(state: &AppState) -> String {
    state.deployments_path.at().unwrap().display().to_string()
}

fn unit_file(dir: &str, state: &AppState, slug: &str) -> PathBuf {
    let unit = parse_hash(record(state, slug)["unit"].as_str().unwrap()).unwrap();
    Path::new(dir).join(crate::at_rest::keys().name(&unit))
}

fn store_folder(state: &AppState) -> String {
    state.store.2.dir().unwrap().parent().unwrap().display().to_string()
}

const DAMAGES: &[Damage] = &[
    ("its record isn't one the server reads", |state, _, slug| {
        change_record(state, slug, |r| r["sessions"] = "not a list".into());
        deployments_file(state)
    }, true),
    ("its record names its unit by no hash", |state, _, slug| {
        change_record(state, slug, |r| r["unit"] = "not-hex".into());
        deployments_file(state)
    }, true),
    ("its record names a unit the store doesn't have", |state, _, slug| {
        change_record(state, slug, |r| r["unit"] = "ab".repeat(32).into());
        store_folder(state)
    }, true),
    ("its unit's file is gone from the store", |state, dir, slug| {
        std::fs::remove_file(unit_file(dir, state, slug)).unwrap();
        store_folder(state)
    }, true),
    ("its unit's file is damaged", |state, dir, slug| {
        std::fs::write(unit_file(dir, state, slug), b"damaged").unwrap();
        store_folder(state)
    }, false),
    ("its state head doesn't open", |state, _, slug| {
        std::fs::write(head_file(state, slug), b"damaged").unwrap();
        head_file(state, slug).display().to_string()
    }, true),
    // The one found: the snapshot swept, the head left naming it.
    ("its state head names a state the store doesn't have", |state, _, slug| {
        persist::write_state_head(&head_file(state, slug), &"cd".repeat(32)).unwrap();
        head_file(state, slug).display().to_string()
    }, true),
    ("a value of its state is gone from the store", |state, _, slug| {
        let hash = {
            let table = state.deployments.lock().unwrap();
            let live = table[slug].state.as_ref().unwrap().state.lock().unwrap();
            *live.hash_of("hits").unwrap()
        };
        std::fs::remove_file(state.store.2.dir().unwrap().join(crate::at_rest::keys().name(&hash))).unwrap();
        head_file(state, slug).display().to_string()
    }, true),
    ("its events can't be read", |state, _, slug| {
        let events = log_file(state, slug).with_extension("events.jsonl");
        unreadable(&events);
        events.display().to_string()
    }, true),
    ("its run log can't be read", |state, _, slug| {
        unreadable(&log_file(state, slug));
        log_file(state, slug).display().to_string()
    }, true),
];

/// **Guards:** `persist::load_deployments` loads each deployment on its own (`load_one`) and holds
/// the one whose own files don't load (`Held`); `persist_deployments` writes a held one's record
/// back as read; `Deployment::held_refusal`, `grants::recheck` and `persist::none_held` keep
/// everything else off it; `deploy::remove_held` is the way out.
///
/// **Why:** each of these ended the start of every deployment ("refusing to start rather than
/// overwrite it"). What the refusal was for is kept another way: the damaged one is never
/// overwritten because nothing of it is opened, and the others run.
///
/// **Break:** have `load_deployments` return a `load_one` error as it used to (every row fails:
/// the server doesn't start); or let `grants::recheck` run on a held deployment (a policy reload
/// resumes it); or leave `none_held` out of the sweep (it removes what the held one's log names).
#[test]
fn one_deployments_damaged_files_hold_it_and_no_other() {
    for (what, damage, deploys_again) in DAMAGES {
        let dir = unique_temp_path("held");
        let mut state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
        let text = flow("broken");
        let unit = parse_hash(&holon_author::agent::plan(&text).unwrap().unit).unwrap();
        for name in ["other", "broken"] {
            let slug = deploy_plain_text(&state, &flow(name));
            assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1", "{what}");
        }
        // The healthy one's state is its own: no line of the damaged one names it.
        assert_eq!(data_call(&state, "other", "GET", "/hit", "").1, "hit 2", "{what}");
        persist_deployments(&state.deployments_path, &state.deployments).unwrap();
        for dep in state.deployments.lock().unwrap().values() {
            dep.log.sync().unwrap();
        }

        let names = damage(&state, &dir, "broken");
        let (files, kept) = (its_files(&state, "broken"), record(&state, "broken"));

        // The server starts: the healthy one as it was, the damaged one held, saying why and where.
        let start = |state: &mut AppState| {
            state.store = store_at(&dir);
            let loaded = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap_or_else(|e| panic!("{what}: the server doesn't start: {e}"));
            *state.deployments.lock().unwrap() = loaded;
        };
        start(&mut state);
        let held = |state: &AppState| {
            let table = state.deployments.lock().unwrap();
            let (other, broken) = (&table["other"], &table["broken"]);
            assert!(other.held.is_none() && other.attention.is_none() && other.life.status == Status::Running, "{what}: the other is {:?}, {:?}", other.life.status, other.attention);
            let why = broken.attention.clone().unwrap_or_default();
            assert!(broken.held.is_some() && broken.life.status == Status::Paused && broken.server.is_none() && broken.state.is_none(), "{what}: not held: {:?} {why}", broken.life.status);
            assert!(why.contains(&names), "{what}: its message doesn't name {names}: {why}");
            assert!(why.contains("holon remove broken") && why.contains("start the server again"), "{what}: its message doesn't say the ways out: {why}");
        };
        held(&state);
        assert_eq!(data_call(&state, "other", "GET", "/hit", "").1, "hit 3", "{what}: the other serves, from its state");
        assert_ne!(data_call(&state, "broken", "GET", "/hit", "").0, 200, "{what}: the held one runs nothing");

        // Whatever is asked of it is refused, saying why; a reload of the policy doesn't resume it;
        // no sweep removes anything while what it names can't be told.
        let refused = |r: Response, asked: &str| {
            let (status, body) = (r.status_code, String::from_utf8_lossy(&body_bytes(r)).into_owned());
            assert!(status == 409 && body.contains("held, not started"), "{what}: {asked} answered {status} {body}");
        };
        for action in ["run", "pause", "stop"] {
            refused(route(&state, &req("POST", &format!("/deployments/broken/{action}"), vec![])), action);
        }
        refused(deploy_json(&state, "broken", unit, serde_json::json!({ "acknowledge": ["NetworkIngress", "StateRead(\"hits\")", "StateWrite(\"hits\")"], "text": text })), "a deploy over it");
        refused(route(&state, &req("POST", "/deployments/broken/restore", br#"{"run":0,"state":true}"#.to_vec())), "a restore");
        {
            let policy = state.policy();
            let mut table = state.deployments.lock().unwrap();
            let caps = holon_core::Capabilities::default();
            crate::grants::recheck(table.get_mut("broken").unwrap(), &caps, &policy, crate::deploy::epoch_now());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        let swept = sweep::sweep(&state.store, &state.deployments, now + 2 * sweep::SPARES_MS, 0, false, false);
        assert!(swept.as_ref().is_err_and(|e| e.contains("held")), "{what}: a sweep went on beside it: {swept:?}");
        persist_deployments(&state.deployments_path, &state.deployments).unwrap();
        crate::sync_to_disk(&state.deployments, &state.deployments_path).unwrap();
        held(&state);

        // Nothing of it was written: its files byte for byte, its record as the file had it. And
        // a second start finds it as the first did.
        assert_eq!(its_files(&state, "broken"), files, "{what}: a file of the held one changed");
        assert_eq!(record(&state, "broken"), kept, "{what}: its record was written over");
        start(&mut state);
        held(&state);
        assert_eq!(its_files(&state, "broken"), files, "{what}: a file of the held one changed at the second start");

        // The way out that needs no repair: removed, its files moved aside as they are, its name
        // free for a deployment that starts on none of them.
        let removed = route(&state, &req("DELETE", "/deployments/broken", vec![]));
        assert_eq!(removed.status_code, 200, "{what}: it can't be removed");
        let aside = body_json(removed)["moved_aside"].as_str().map(PathBuf::from);
        assert!(its_files(&state, "broken").is_empty(), "{what}: files of it are left under its name: {:?}", its_files(&state, "broken").keys());
        if !files.is_empty() {
            let aside = aside.unwrap_or_else(|| panic!("{what}: nothing says where its files went"));
            let aside = if aside.is_absolute() { aside } else { PathBuf::from(state.deployments_path.at().unwrap().parent().unwrap().join(aside)) };
            let moved = std::fs::read_dir(&aside).unwrap_or_else(|e| panic!("{what}: {}: {e}", aside.display())).count();
            assert!(moved > 0, "{what}: nothing was moved aside");
        }
        assert!(records(&state).iter().all(|r| r["slug"] != "broken"), "{what}: its record stayed");
        if *deploys_again {
            assert_eq!(deploy_plain_text(&state, &text), "broken", "{what}");
            assert_eq!(data_call(&state, "broken", "GET", "/hit", "").1, "hit 1", "{what}: deployed again, it starts afresh");
        }
        persist_deployments(&state.deployments_path, &state.deployments).unwrap();
        start(&mut state);
        assert!(state.deployments.lock().unwrap().values().all(|dep| dep.held.is_none()), "{what}: held after it was removed and deployed again");

        let at = state.deployments_path.at().unwrap();
        let _ = std::fs::remove_file(at);
        for folder in ["logs", "state", "arrivals"] {
            let _ = std::fs::remove_dir_all(at.with_extension(folder));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **Guards:** the other way out of a hold: the file fixed or moved aside, and the server started
/// again (`load_one` finds nothing wrong, and it runs as its record says).
///
/// **Why:** this is what was done by hand on 2026-12-04: the head naming a lost state moved
/// aside, and the deployment started with an empty state.
///
/// **Break:** keep a deployment held by what its record says (a pause written into it): it stays
/// paused after the file is moved aside.
#[test]
fn a_held_deployment_runs_again_once_its_file_is_moved_aside_and_the_server_started() {
    let dir = unique_temp_path("held-out");
    let mut state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow("lost"));
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");
    persist_deployments(&state.deployments_path, &state.deployments).unwrap();
    let head = head_file(&state, &slug);
    persist::write_state_head(&head, &"cd".repeat(32)).unwrap();
    let start = |state: &mut AppState| {
        state.store = store_at(&dir);
        *state.deployments.lock().unwrap() = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap();
    };
    start(&mut state);
    assert!(state.deployments.lock().unwrap()[&slug].held.is_some());
    persist_deployments(&state.deployments_path, &state.deployments).unwrap();

    std::fs::rename(&head, head.with_extension("aside")).unwrap();
    start(&mut state);
    {
        let table = state.deployments.lock().unwrap();
        assert!(table[&slug].held.is_none() && table[&slug].life.status == Status::Running, "{:?}", table[&slug].attention);
    }
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1", "from an empty state");
    let at = state.deployments_path.at().unwrap();
    let _ = std::fs::remove_file(at);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(at.with_extension(folder));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
