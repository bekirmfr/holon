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
fn port(name: &str) -> u16 {
    8100 + name.bytes().map(u16::from).sum::<u16>() % 90
}

fn flow(name: &str) -> String {
    flow_on(name, port(name))
}

fn flow_on(name: &str, port: u16) -> String {
    format!("import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"{name}\", {{ deployment: {{ port: {port} }} }})\n\nroute.get(\"/hit\", () => `hit ${{++state.hits}}`)\n")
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

/// A line added to `slug`'s events that is whole but sealed under a key the server's keys don't
/// have: what a key rotated after `keys.json` was copied leaves. With `only`, in place of every
/// line it held: what a `keys.json` copied before the deployment was made finds.
fn events_under_a_key_missing(state: &AppState, slug: &str, only: bool) -> PathBuf {
    use std::io::Write;
    let events = log_file(state, slug).with_extension("events.jsonl");
    let line = crate::at_rest::testing::line_of_missing_key(None) + "\n";
    if only {
        std::fs::write(&events, "").unwrap();
    }
    std::fs::OpenOptions::new().append(true).open(&events).unwrap().write_all(line.as_bytes()).unwrap();
    events
}

/// The store's value `hash`, whole in its file but sealed under a version of the server's key the
/// keys don't have.
fn under_a_key_missing(state: &AppState, hash: &Hash) {
    // As a server stopping leaves it: no journal to replay (holon-host's journal.rs), which would
    // write the value back whole at the next opening.
    state.store.settle_journal().unwrap();
    let file = state.store.2.dir().unwrap().join(crate::at_rest::keys().name(hash));
    assert!(file.is_file(), "{} isn't a file of its own", file.display());
    std::fs::write(file, crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER)).unwrap();
}

/// The store's value `hash` packed, its own file gone, and the pack whole but its index sealed
/// under a version of the server's key the keys don't have: what a sweep after a rotation leaves
/// for an older key file to find.
fn packed_under_a_key_missing(state: &AppState, hash: &Hash) {
    let file = state.store.2.dir().unwrap().join(crate::at_rest::keys().name(hash));
    let plain = crate::at_rest::keys().open_file(holon_host::role::VALUE, &std::fs::read(&file).unwrap()).unwrap().to_vec();
    let packs = state.store.2.packs().unwrap();
    assert_eq!(packs.pack(&[(*hash, plain)]).unwrap(), 1);
    std::fs::remove_file(file).unwrap();
    let pack = std::fs::read_dir(state.store.2.dir().unwrap().join("packs")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "pack")).unwrap();
    let whole = std::fs::read(&pack).unwrap();
    // A pack ends with where its sealed index begins, and its mark (holon-host's packs.rs).
    let (body, end) = whole.split_at(whole.len() - 16);
    let index_at = u64::from_le_bytes(end[..8].try_into().unwrap()) as usize;
    std::fs::write(pack, [&body[..index_at], &crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER), end].concat()).unwrap();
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
/// folder, the deployment's name), the file or folder its message must name, whether its name
/// deploys again once it is removed (not while the store's own file of its unit is damaged: that
/// file is the store's to repair, whoever is deployed), and whether its unit still reads (its port
/// is then kept for it).
type Damage = (&'static str, fn(&AppState, &str, &str) -> String, bool, bool);

/// A deploy of `text`, as it is answered: its units put in the store first if `staged` (not for a
/// deploy over a held deployment: putting its very unit back would mend the store under it).
fn deploy_answer(state: &AppState, text: &str, staged: bool) -> Response {
    let plan = holon_author::agent::plan(text).unwrap();
    for u in plan.units.iter().filter(|_| staged) {
        assert_eq!(route(state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    deploy_json(state, &plan.name, parse_hash(&plan.unit).unwrap(), serde_json::json!({ "acknowledge": ["NetworkIngress", "StateRead(\"hits\")", "StateWrite(\"hits\")"], "text": text }))
}

/// How many values the store's folder holds.
fn values(state: &AppState) -> usize {
    std::fs::read_dir(state.store.2.dir().unwrap()).unwrap().count()
}

/// Every request that would change deployment `slug`, but its removal: each route of the server's
/// own list (can.rs, `ROUTES`: a route not on it is never reached) that names a deployment and
/// isn't a read. One added later is here without being written here.
fn changes(slug: &str) -> Vec<(&'static str, String)> {
    let changes: Vec<(&'static str, String)> = crate::can::ROUTES
        .iter()
        .filter(|r| r.method != "GET" && (r.path.starts_with("/deployments/{slug}") || r.path.starts_with("/trigger/{slug}")))
        .filter(|r| (r.method, r.path) != ("DELETE", "/deployments/{slug}"))
        .map(|r| (r.method, r.path.replace("{slug}", slug).replace("{name}", "KEY").replace("{id}", "r1")))
        .collect();
    assert!(changes.len() >= 13 && changes.iter().all(|(_, url)| !url.contains('{')), "{changes:?}");
    changes
}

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
    }, true, true),
    ("its record names its unit by no hash", |state, _, slug| {
        change_record(state, slug, |r| r["unit"] = "not-hex".into());
        deployments_file(state)
    }, true, false),
    ("its record names a unit the store doesn't have", |state, _, slug| {
        change_record(state, slug, |r| r["unit"] = "ab".repeat(32).into());
        store_folder(state)
    }, true, false),
    ("its unit's file is gone from the store", |state, dir, slug| {
        std::fs::remove_file(unit_file(dir, state, slug)).unwrap();
        store_folder(state)
    }, true, false),
    ("its unit's file is damaged", |state, dir, slug| {
        std::fs::write(unit_file(dir, state, slug), b"damaged").unwrap();
        store_folder(state)
    }, false, false),
    ("its state head doesn't open", |state, _, slug| {
        std::fs::write(head_file(state, slug), b"damaged").unwrap();
        head_file(state, slug).display().to_string()
    }, true, true),
    // The one found: the snapshot swept, the head left naming it.
    ("its state head names a state the store doesn't have", |state, _, slug| {
        persist::write_state_head(&head_file(state, slug), &"cd".repeat(32)).unwrap();
        head_file(state, slug).display().to_string()
    }, true, true),
    ("a value of its state is gone from the store", |state, _, slug| {
        let hash = {
            let table = state.deployments.lock().unwrap();
            let live = table[slug].state.as_ref().unwrap().state.lock().unwrap();
            *live.hash_of("hits").unwrap()
        };
        std::fs::remove_file(state.store.2.dir().unwrap().join(crate::at_rest::keys().name(&hash))).unwrap();
        head_file(state, slug).display().to_string()
    }, true, true),
    ("its events can't be read", |state, _, slug| {
        let events = log_file(state, slug).with_extension("events.jsonl");
        unreadable(&events);
        events.display().to_string()
    }, true, true),
    ("its run log can't be read", |state, _, slug| {
        unreadable(&log_file(state, slug));
        log_file(state, slug).display().to_string()
    }, true, true),
    // What its message names is the key file, in whatever words: not the file the line is in.
    ("a line of its events is under a key the key file doesn't have", |state, _, slug| {
        events_under_a_key_missing(state, slug, false);
        "saved with a key".to_string()
    }, true, true),
    ("a line of its run log is under a key the key file doesn't have", |state, _, slug| {
        use std::io::Write;
        let (seq, head) = {
            let table = state.deployments.lock().unwrap();
            table[slug].log.with(|log| (log.next_seq(), log.head().to_string()))
        };
        let line = crate::at_rest::testing::line_of_missing_key(Some((seq, &head))) + "\n";
        std::fs::OpenOptions::new().append(true).open(log_file(state, slug)).unwrap().write_all(line.as_bytes()).unwrap();
        "saved with a key".to_string()
    }, true, true),
    // The server's own key rotated after the key file was copied: its state head, its snapshot
    // and each value of it are whole, under a version of that key the key file doesn't have. A
    // value in the store is the store's, whoever is deployed: the same name deployed again comes
    // to the same value, and only the key file opens it.
    ("its state head is under a server key the key file doesn't have", |state, _, slug| {
        std::fs::write(head_file(state, slug), crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER)).unwrap();
        "saved with a key".to_string()
    }, true, true),
    ("its saved state is under a server key the key file doesn't have", |state, _, slug| {
        let named = persist::read_state_head(&head_file(state, slug)).unwrap().unwrap();
        under_a_key_missing(state, &parse_hash(&named).unwrap());
        "saved with a key".to_string()
    }, false, true),
    ("a value of its state is under a server key the key file doesn't have", |state, _, slug| {
        let hash = {
            let table = state.deployments.lock().unwrap();
            let live = table[slug].state.as_ref().unwrap().state.lock().unwrap();
            *live.hash_of("hits").unwrap()
        };
        under_a_key_missing(state, &hash);
        "saved with a key".to_string()
    }, false, true),
    // The same value packed by a sweep after the rotation: the pack doesn't open as the store
    // does, and the store can't say which value it held. Still the key file's to mend.
    ("a value of its state is in a pack under a server key the key file doesn't have", |state, _, slug| {
        let hash = {
            let table = state.deployments.lock().unwrap();
            let live = table[slug].state.as_ref().unwrap().state.lock().unwrap();
            *live.hash_of("hits").unwrap()
        };
        packed_under_a_key_missing(state, &hash);
        "saved with a key".to_string()
    }, false, true),
    ("its unit's file is under a server key the key file doesn't have", |state, dir, slug| {
        std::fs::write(unit_file(dir, state, slug), crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER)).unwrap();
        "saved with a key".to_string()
    }, false, false),
    // Its older runs, sealed as one file: whole, under a version of its own key that is missing.
    ("a sealed segment of its run log is under a key the key file doesn't have", |state, _, slug| {
        let sealed = log_file(state, slug).with_extension("sealed");
        std::fs::create_dir_all(&sealed).unwrap();
        std::fs::write(sealed.join("0-0.jsonl.gz"), crate::at_rest::testing::file_of_missing_key(&crate::at_rest::deployment(slug))).unwrap();
        "saved with a key".to_string()
    }, true, true),
];

/// A kind of file that is a deployment's own: what it is, where it is, and words only the
/// sentence of its cost has.
type Cost = (&'static str, fn(&AppState, &str) -> PathBuf, &'static str);

/// What moving away a file of a deployment's own costs, one row per kind of file: the file, and
/// words only its own sentence has. A message that says to move a file away says what that one
/// costs and no other's; one that doesn't (its record, the store, a key missing) says none.
const COSTS: &[Cost] = &[
    ("its saved state", head_file, "starts again with nothing saved"),
    ("its run log", log_file, "its next run is numbered 0 again"),
    ("its events", |state, slug| log_file(state, slug).with_extension("events.jsonl"), "Its history no longer shows"),
];

/// **Guards:** `persist::load_deployments` loads each deployment on its own (`load_one`) and holds
/// the one whose own files don't load (`Held`), through the start's own steps
/// (`persist::made_ready`); `persist_deployments` writes a held one's record back as read;
/// `persist::refuse_change` (the router), `Deployment::held_refusal`, `grants::recheck`, the
/// housekeeping's look (storage.rs) and `persist::none_held` keep everything else off it, its port
/// with it; `deploy::remove_held` is the way out, all of it or none.
///
/// **Why:** each of these ended the start of every deployment ("refusing to start rather than
/// overwrite it"). What the refusal was for is kept another way: the damaged one is never
/// overwritten because nothing of it is opened, and the others run.
///
/// And whoever is told to move a file away is told, with it, what moving that file costs
/// (`persist::Own::moved_away`, by `COSTS`): each kind of file its own sentence.
///
/// **Break:** give `Own::Runs` the state's sentence, or drop the cost from `Problem::said`; or
/// have `load_deployments` return a `load_one` error as it used to (every row fails:
/// the server doesn't start); or let `grants::recheck` run on a held deployment (a policy reload
/// resumes it); or leave `none_held` out of the sweep (it removes what the held one's log names);
/// or drop the router's `refuse_change` (a secret set or a grant changed is answered 200); or the
/// `continue` in storage.rs's room-again step (it shows running); or `put_back` in `remove_held`
/// (a move failing partway leaves its log aside and its record in place).
#[test]
fn one_deployments_damaged_files_hold_it_and_no_other() {
    let costs_said = std::cell::RefCell::new(BTreeSet::new());
    for (what, damage, deploys_again, unit_reads) in DAMAGES {
        let dir = unique_temp_path("held");
        let mut state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
        let text = flow("broken");
        for name in ["other", "broken"] {
            let slug = deploy_plain_text(&state, &flow(name));
            assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1", "{what}");
        }
        // The healthy one's state is its own: no line of the damaged one names it.
        assert_eq!(data_call(&state, "other", "GET", "/hit", "").1, "hit 2", "{what}");
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        for dep in state.deployments.lock().unwrap().values() {
            dep.log.sync().unwrap();
        }
        // As a server stopping leaves it: the values its runs put each in its own file, no journal
        // to replay (holon-host's journal.rs), so the damage below is what the next start finds.
        state.store.settle_journal().unwrap();

        let names = damage(&state, &dir, "broken");
        let (files, kept) = (its_files(&state, "broken"), record(&state, "broken"));

        // The server starts: the healthy one as it was, the damaged one held, saying why and where.
        let start = |state: &mut AppState| {
            // The stopped server's store goes with it before the folder is opened again: its
            // packs are read as a start reads them, not as that server left them in memory. Its
            // deployments too: each state's head keeps the store it last wrote to (claims.rs's
            // `Written`), and with it the packs (holon-host shares one per folder while open).
            state.deployments.lock().unwrap().clear();
            state.store = SharedStore::new(Box::new(holon_host::MemStore::new()));
            state.store = store_at(&dir);
            let mut loaded = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap_or_else(|e| panic!("{what}: the server doesn't start: {e}"));
            // As after a crash: every step a start takes with what it loaded.
            persist::made_ready(&mut loaded, &state.deployments_path, &state.secrets, &state.folders, false, &state.policy());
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
            assert!(why.contains("holon remove broken"), "{what}: its message doesn't say how to remove it: {why}");
            // A key missing is mended by the key file: moving its file aside loses what it holds.
            assert!(!what.contains("key") || (why.contains("key file") && !why.contains("move away")), "{what}: {why}");
            // Told to move a file away, it is told what moving that file costs, and no other's.
            let said: Vec<&str> = COSTS.iter().filter(|(_, _, cost)| why.contains(cost)).map(|c| c.0).collect();
            let due: Vec<&str> = COSTS.iter().filter(|(_, file, _)| why.contains("move away") && names == file(state, "broken").display().to_string()).map(|c| c.0).collect();
            assert_eq!(said, due, "{what}: {why}");
            assert_eq!(why.contains("move away"), due.len() == 1, "{what}: told to move away a file with no cost said: {why}");
            assert_eq!(why.contains("If you move it away, \"broken\""), due.len() == 1, "{what}: {why}");
            costs_said.borrow_mut().extend(said);
        };
        held(&state);
        assert_eq!(data_call(&state, "other", "GET", "/hit", "").1, "hit 3", "{what}: the other serves, from its state");
        let asked = data_call(&state, "broken", "GET", "/hit", "");
        assert!(asked.0 >= 400, "{what}: the held one answered a request: {asked:?}");

        // Whatever would change it is refused, and so not answered as done: what the server holds
        // of it is never written. Asked by an admin, signed in, whom nothing else refuses: the
        // refusal is the hold's own (a conflict saying it is held), on every route. A deploy over
        // it too.
        let open = std::mem::take(&mut state.access);
        let ada = with_people(&mut state).ada;
        let held_refusal = |r: Response, asked: &str| {
            let (status, body) = (r.status_code, body_json(r));
            assert!(status == 409 && body["held"] == true, "{what}: {asked} answered {status} {body}");
        };
        for (method, url) in changes("broken") {
            held_refusal(route(&state, &req_as(&ada, method, &url, b"{}".to_vec())), &format!("{method} {url}"));
        }
        // What names it in its body, or is the server's own: a preview of a deploy over it, its
        // keys forgotten (refused: it is deployed) or rotated, the policy read again. Whatever
        // each answers, its files and its record are compared below.
        let preview = serde_json::json!({ "slug": "broken", "unit": kept["unit"] });
        let _ = route(&state, &req_as(&ada, "POST", "/deploy/preview", serde_json::to_vec(&preview).unwrap()));
        let forgotten = route(&state, &req_as(&ada, "POST", "/admin/keys/forget", br#"{"slug":"broken"}"#.to_vec()));
        assert_eq!(forgotten.status_code, 409, "{what}: its keys were forgotten while it is deployed, held");
        let rotate = serde_json::json!({ "scope": crate::at_rest::deployment("broken") });
        let _ = route(&state, &req_as(&ada, "POST", "/admin/keys/rotate", serde_json::to_vec(&rotate).unwrap()));
        let _ = route(&state, &req_as(&ada, "POST", "/permissions/reload", b"{}".to_vec()));
        held(&state);
        state.access = open;
        // Its removal under way (the deployments file being written without it): its name is
        // still its own, so no deploy takes it before what was its own is cleared; and the file
        // is written without it.
        state.deployments.lock().unwrap().get_mut("broken").unwrap().held.as_mut().unwrap().removing = true;
        held_refusal(deploy_answer(&state, &text, false), "a deploy as it is being removed");
        assert_eq!(route(&state, &req("DELETE", "/deployments/broken", vec![])).status_code, 409, "{what}: removed twice at once");
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        assert!(records(&state).iter().all(|r| r["slug"] != "broken"), "{what}: being removed, and its record is written");
        state.deployments.lock().unwrap().get_mut("broken").unwrap().held.as_mut().unwrap().removing = false;
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        held_refusal(deploy_answer(&state, &text, false), "a deploy over it");
        // Its port is its own while its unit says which: no other deployment is given it.
        // (Another unit than its own: staging its very unit again would put it back in the store.)
        let taken = deploy_answer(&state, &flow_on("taker", port("broken")).replace("/hit", "/taken"), true).status_code;
        assert_eq!(state.deployments.lock().unwrap()["broken"].held.as_ref().unwrap().port, unit_reads.then(|| port("broken")), "{what}");
        assert_eq!(taken, if *unit_reads { 409 } else { 200 }, "{what}: another deployment on its port");
        if taken == 200 {
            assert_eq!(route(&state, &req("POST", "/deployments/taker/stop", b"{}".to_vec())).status_code, 200, "{what}");
            assert_eq!(route(&state, &req("DELETE", "/deployments/taker", vec![])).status_code, 200, "{what}");
        }
        // Another deployed and removed beside it: saves of the file, each writing its record.
        assert_eq!(deploy_plain_text(&state, &flow("third")), "third", "{what}");
        assert_eq!(route(&state, &req("POST", "/deployments/third/stop", b"{}".to_vec())).status_code, 200, "{what}");
        assert_eq!(route(&state, &req("DELETE", "/deployments/third", vec![])).status_code, 200, "{what}");
        // Neither a reload of the policy nor the housekeeping's look (a disk with room again, its
        // grant saying the host paused it for a full one) resumes it.
        {
            let policy = state.policy();
            let mut table = state.deployments.lock().unwrap();
            let caps = holon_core::Capabilities::default();
            let broken = table.get_mut("broken").unwrap();
            crate::grants::recheck(broken, &caps, &policy, crate::deploy::epoch_now());
            broken.grant.paused_full = true;
        }
        // And no sweep removes anything while what it names can't be told: the store's, by an
        // admin's word and on its own schedule, with every value past its hour.
        let had = values(&state);
        // Room on its disk, whatever disk the test runs on: floors of free space none is under.
        {
            let mut roomy = (*state.policy()).clone();
            roomy.storage.warn_at = crate::permissions::Threshold::Free(2048);
            roomy.storage.full_at = crate::permissions::Threshold::Free(1024);
            *state.policy.write().unwrap() = Arc::new(roomy);
        }
        state.sweeps.act(&state, 1);
        let later = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 + 2 * sweep::SPARES_MS;
        assert!(sweep::sweep(&state.store, &state.deployments, later, 0, false, false).is_err(), "{what}: a sweep went on beside it");
        assert!(sweep::Scheduled::default().sweep(&state.store, &state.deployments, later).is_err(), "{what}: the server's own sweep went on beside it");
        assert_eq!(values(&state), had, "{what}: a sweep removed a value beside it");
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        crate::sync_to_disk(&state.deployments, &state.deployments_path).unwrap();
        held(&state);

        // Nothing of it was written: its files byte for byte, its record as the file had it. And
        // a second start finds it as the first did.
        assert_eq!(its_files(&state, "broken"), files, "{what}: a file of the held one changed");
        assert_eq!(record(&state, "broken"), kept, "{what}: its record was written over");
        start(&mut state);
        held(&state);
        assert_eq!(its_files(&state, "broken"), files, "{what}: a file of the held one changed at the second start");

        // A removal that can't be whole removes nothing: a file that doesn't move (the first, or
        // one after others moved), or a deployments file that can't be written without it. It is
        // held as it was, on disk and at the next start.
        let own = {
            let log = log_file(&state, "broken");
            [log.clone(), log.with_extension("sealed"), log.with_extension("events.jsonl"), head_file(&state, "broken")].iter().filter(|p| p.exists()).count()
        };
        let aside_folder = state.deployments_path.at().unwrap().with_extension("logs").join("held");
        for (fails, partway) in [("a held deployment's move", false), ("a held deployment's move", true), ("the deployments file", false)] {
            if own == 0 && fails != "the deployments file" || own < 2 && partway {
                continue;
            }
            crate::faults::fail(fails, partway);
            let r = route(&state, &req("DELETE", "/deployments/broken", vec![]));
            crate::faults::heal();
            assert_eq!(r.status_code, 500, "{what}: removed though {fails} failed (partway: {partway})");
            assert_eq!(its_files(&state, "broken"), files, "{what}: {fails} failed (partway: {partway}), and its files aren't as they were");
            assert!(std::fs::read_dir(&aside_folder).map_or(true, |mut d| d.next().is_none()), "{what}: {fails} failed, and something is left aside");
            persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
            assert_eq!(record(&state, "broken"), kept, "{what}: {fails} failed, and its record isn't as it was");
            start(&mut state);
            held(&state);
        }

        // The way out that needs no repair: removed, everything of it moved aside as it is (its
        // record with it), its name free for a deployment that starts on none of them.
        let plain: Vec<PathBuf> = files.keys().filter(|p| p.is_file()).cloned().collect();
        let (log_folder, head) = (log_file(&state, "broken").parent().unwrap().to_path_buf(), head_file(&state, "broken"));
        let removed = route(&state, &req("DELETE", "/deployments/broken", vec![]));
        assert_eq!(removed.status_code, 200, "{what}: it can't be removed");
        let aside = body_json(removed)["moved_aside"].as_str().map(PathBuf::from).unwrap_or_else(|| panic!("{what}: nothing says where it went"));
        let aside = if aside.is_absolute() { aside } else { PathBuf::from(state.deployments_path.at().unwrap().parent().unwrap().join(aside)) };
        assert!(its_files(&state, "broken").is_empty(), "{what}: files of it are left under its name: {:?}", its_files(&state, "broken").keys());
        let record_aside: Vec<serde_json::Value> = serde_json::from_str(&crate::at_rest::opened(aside.join("record.json"), crate::at_rest::role::DEPLOYMENTS)).unwrap();
        assert_eq!(record_aside, vec![kept.clone()], "{what}: its record isn't kept aside as the file had it");
        for (was, bytes) in files.iter().filter(|(was, _)| plain.contains(was)) {
            // Its head under the name of what it is; a file of a folder, within that folder.
            let name = if *was == head { PathBuf::from("state-head") } else { was.strip_prefix(&log_folder).unwrap().to_path_buf() };
            assert_eq!(std::fs::read(aside.join(&name)).ok().as_ref(), Some(bytes), "{what}: {} isn't aside as it was", name.display());
        }
        assert!(records(&state).iter().all(|r| r["slug"] != "broken"), "{what}: its record stayed");
        if *deploys_again {
            assert_eq!(deploy_plain_text(&state, &text), "broken", "{what}");
            assert_eq!(data_call(&state, "broken", "GET", "/hit", "").1, "hit 1", "{what}: deployed again, it starts afresh");
        }
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        start(&mut state);
        assert!(state.deployments.lock().unwrap().values().all(|dep| dep.held.is_none()), "{what}: held after it was removed and deployed again");

        let at = state.deployments_path.at().unwrap();
        let _ = std::fs::remove_file(at);
        for folder in ["logs", "state", "arrivals"] {
            let _ = std::fs::remove_dir_all(at.with_extension(folder));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert_eq!(costs_said.into_inner().len(), COSTS.len(), "a kind of file whose cost no row of the table was told");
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
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    let head = head_file(&state, &slug);
    persist::write_state_head(&head, &"cd".repeat(32)).unwrap();
    let start = |state: &mut AppState| {
        state.store = store_at(&dir);
        *state.deployments.lock().unwrap() = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap();
    };
    start(&mut state);
    assert!(state.deployments.lock().unwrap()[&slug].held.is_some());
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();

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

/// **Guards:** the way out of a hold for a unit gone from the store: the unit put back, and the
/// server started again (it starts while the store has another deployment's unit: with none of
/// them there the start is refused, as on another store). A unit is put by what it is, not by which deployment has it (`POST
/// /unit`, which `holon deploy` and the editor's Deploy send before the deploy itself), so
/// deploying the held deployment's text again puts it back though the deploy is refused; it stays
/// held until the start after, which finds nothing wrong and runs it from its own state.
///
/// **Why:** this happened by accident in this file's table (a deploy attempt mended the store
/// under the held one) before it was a stated way out.
///
/// **Break:** refuse to store a unit a held deployment names: it stays held after the restart.
#[test]
fn a_deployment_held_for_a_unit_gone_runs_again_once_the_unit_is_put_back_and_the_server_started() {
    let dir = unique_temp_path("held-unit");
    let mut state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    let text = flow("gone");
    assert_eq!(deploy_plain_text(&state, &flow("near")), "near");
    let slug = deploy_plain_text(&state, &text);
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    state.deployments.lock().unwrap()[&slug].log.sync().unwrap();
    std::fs::remove_file(unit_file(&dir, &state, &slug)).unwrap();
    let start = |state: &mut AppState| {
        state.store = store_at(&dir);
        *state.deployments.lock().unwrap() = load_settled(&state.deployments_path, &state.store, &state.policy()).unwrap();
    };
    start(&mut state);
    assert!(state.deployments.lock().unwrap()[&slug].held.is_some());

    // Its text deployed again, as the command line does: its units put, then the deploy, refused.
    let again = deploy_answer(&state, &text, true);
    assert_eq!((again.status_code, body_json(again)["held"].clone()), (409, serde_json::json!(true)));
    assert!(state.deployments.lock().unwrap()[&slug].held.is_some(), "held until the server starts again");
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();

    start(&mut state);
    {
        let table = state.deployments.lock().unwrap();
        assert!(table[&slug].held.is_none() && table[&slug].life.status == Status::Running, "{:?}", table[&slug].attention);
    }
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 2", "from its own state");
    let at = state.deployments_path.at().unwrap();
    let _ = std::fs::remove_file(at);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(at.with_extension(folder));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A start, by what the store has of the units the deployments file names: what it is, how many
/// are deployed, what is done before the start (the server, its store's folder, the deployments'
/// names), giving the folder of the store the server is then started on, and how many are held
/// once it has started, or how its refusal begins.
type Start = (&'static str, usize, fn(&AppState, &str, &[String]) -> String, Result<usize, &'static str>);

fn elsewhere(dir: &str) -> String {
    format!("{dir}-elsewhere")
}

const STARTS: &[Start] = &[
    ("no deployment, on an empty store", 0, |_, dir, _| elsewhere(dir), Ok(0)),
    ("every one deployed into another store", 3, |_, dir, _| elsewhere(dir), Err(persist::WRONG_STORE)),
    ("the only one deployed into another store", 1, |_, dir, _| elsewhere(dir), Err(persist::WRONG_STORE)),
    // No record's unit was asked for but those the store lacks: the record that doesn't read says
    // nothing of the store.
    ("every one deployed into another store, one's record unread besides", 3, |state, dir, slugs| {
        change_record(state, &slugs[0], |r| r["sessions"] = "not a list".into());
        elsewhere(dir)
    }, Err(persist::WRONG_STORE)),
    ("one's unit gone from its store", 3, |state, dir, slugs| {
        std::fs::remove_file(unit_file(dir, state, &slugs[0])).unwrap();
        dir.to_string()
    }, Ok(1)),
    // The store has one of their units, damaged as it is: it is their store.
    ("every one's unit gone from its store but one's, damaged", 3, |state, dir, slugs| {
        std::fs::write(unit_file(dir, state, &slugs[0]), b"damaged").unwrap();
        for slug in &slugs[1..] {
            std::fs::remove_file(unit_file(dir, state, slug)).unwrap();
        }
        dir.to_string()
    }, Ok(3)),
    // Held for what is their own, each: nothing says the store is another, and a start refused
    // for them is the fault a hold is there to end.
    ("every one's own state file damaged", 3, |state, dir, slugs| {
        for slug in slugs {
            std::fs::write(head_file(state, slug), b"damaged").unwrap();
        }
        dir.to_string()
    }, Ok(3)),
    // The key file older than every one of them: no line of theirs opens.
    ("every one's events under a key the key file doesn't have", 3, |state, dir, slugs| {
        for slug in slugs {
            events_under_a_key_missing(state, slug, true);
        }
        dir.to_string()
    }, Err(persist::WRONG_KEYS)),
    ("the only one's events under a key the key file doesn't have", 1, |state, dir, slugs| {
        events_under_a_key_missing(state, &slugs[0], true);
        dir.to_string()
    }, Err(persist::WRONG_KEYS)),
    // Their keys rotated since the key file was copied: their earlier lines open, the latest not.
    ("every one's latest events under a key the key file doesn't have", 3, |state, dir, slugs| {
        for slug in slugs {
            events_under_a_key_missing(state, slug, false);
        }
        dir.to_string()
    }, Err(persist::WRONG_KEYS)),
    // The key file has one's keys: it is theirs, older than the other two.
    ("two's events under a key the key file doesn't have, the third's as they were", 3, |state, dir, slugs| {
        for slug in &slugs[1..] {
            events_under_a_key_missing(state, slug, true);
        }
        dir.to_string()
    }, Ok(2)),
    // Each thing is counted among those that asked for it: the one whose unit is gone never asked
    // for its keys, and the store has the others' units.
    ("one's unit gone from its store, the others' events under a key the key file doesn't have", 3, |state, dir, slugs| {
        std::fs::remove_file(unit_file(dir, state, &slugs[0])).unwrap();
        for slug in &slugs[1..] {
            events_under_a_key_missing(state, slug, true);
        }
        dir.to_string()
    }, Err(persist::WRONG_KEYS)),
    // The server's own key rotated since the key file was copied, and every one has kept state
    // since: the key file opens no state of theirs.
    ("every one's state head under a server key the key file doesn't have", 3, |state, dir, slugs| {
        for slug in slugs {
            std::fs::write(head_file(state, slug), crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER)).unwrap();
        }
        dir.to_string()
    }, Err(persist::WRONG_KEYS)),
];

/// **Guards:** `persist::load_deployments` refuses the start when the store has none of the units
/// the deployments file names (`WRONG_STORE`), before anything of any deployment is opened; in
/// every other case it starts, holding each deployment whose own files don't load, and
/// `GET /health` says how many are held (`failing::health`) while still answering 200 "ok".
///
/// **Why:** a server started with another `--store` than its deployments' found no unit of any.
/// Holding each (as one deployment's missing unit is held) gave a server that listened and ran
/// nothing, its health check "ok"; the owner chose the refusal (2026-12-05). A hold stays the
/// answer wherever a deployment's own files are what is wrong, all of them included: refusing
/// then is one flow's files stopping the rest again.
///
/// The same rule holds for the key file (`WRONG_KEYS`): one that has none of the keys the
/// deployments' events are sealed under (older than they are, or another folder's) is no
/// deployment's own damage either, and the owner chose the refusal there too (2026-12-05); with
/// the keys of one of them, it is theirs, and the others are held.
///
/// **Break:** drop the check after `load_deployments`'s loop (`lacked[i] > 0 && had[i] == 0`): the
/// rows on another store or under another key file start, every deployment held. Or have
/// `Problem::new` take a missing key for the file's own damage (`lacked: None`): the key rows
/// start, and their message says to move the file away. Or count a held deployment in
/// `failing::health` as nothing: a start with one held answers a bare "ok".
#[test]
fn a_start_is_refused_only_when_the_store_or_the_key_file_has_nothing_of_the_deployments() {
    for (what, deployed, before, held) in STARTS {
        let dir = unique_temp_path("held-store");
        let mut state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
        let slugs: Vec<String> = ["first", "second", "third"][..*deployed].iter().map(|name| deploy_plain_text(&state, &flow(name))).collect();
        for slug in &slugs {
            assert_eq!(data_call(&state, slug, "GET", "/hit", "").1, "hit 1", "{what}");
        }
        persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
        for dep in state.deployments.lock().unwrap().values() {
            dep.log.sync().unwrap();
        }
        let on = before(&state, &dir, &slugs);
        let file = PathBuf::from(deployments_file(&state));
        let kept = |state: &AppState| (std::fs::read(&file).ok(), slugs.iter().map(|slug| its_files(state, slug)).collect::<Vec<_>>());
        let was = kept(&state);

        state.store = store_at(&on);
        // The values in the folder of the store it is started on: none where it isn't made yet.
        let put = |state: &AppState| std::fs::read_dir(state.store.2.dir().unwrap()).map_or(0, |values| values.count());
        let values = put(&state);
        // By the start's own steps (`persist::opened`), its other files beside: none there yet,
        // the host key among them, and the mark of a clean stop left.
        let own = PathBuf::from(format!("{dir}.own"));
        std::fs::create_dir_all(&own).unwrap();
        crate::stopping::mark_stopped(&state.deployments_path).unwrap();
        let mark: PathBuf = state.deployments_path.beside("stopped").unwrap().into();
        let started = started_in(&own, &state.deployments_path, &state).map_err(|e| persist::refused_start(&e));
        match (started, held) {
            (Err((refusal, then)), Err(begins)) => {
                assert_eq!(then, None, "{what}: a line follows a refusal that says it all: {refusal}");
                assert!(std::fs::read_dir(&own).unwrap().next().is_none(), "{what}: a refused start wrote one of the server's own files (a host key)");
                assert!(mark.exists(), "{what}: a refused start took the mark of the last stop away");
                assert!(refusal.starts_with(begins) && refusal.starts_with(persist::DID_NOT_START), "{what}: refused for something else: {refusal}");
                assert!(refusal.contains(&file.display().to_string()), "{what}: it doesn't name the deployments file: {refusal}");
                assert!(*begins != persist::WRONG_STORE || refusal.contains(&on), "{what}: it doesn't name the store: {refusal}");
                // A key missing is mended by the key file, never by moving a file away.
                assert!(*begins != persist::WRONG_KEYS || (refusal.contains("key file") && !refusal.contains("away")), "{what}: {refusal}");
                assert!(was == kept(&state), "{what}: a refused start wrote to a deployment's files");
                assert_eq!(put(&state), values, "{what}: a refused start wrote to the store it was started on");
            }
            (Ok(loaded), Ok(held)) => {
                let now: Vec<bool> = slugs.iter().map(|slug| loaded[slug].held.is_some()).collect();
                assert_eq!(now.iter().filter(|h| **h).count(), *held, "{what}: held: {now:?}");
                *state.deployments.lock().unwrap() = loaded;
                let health = route(&state, &req("GET", "/health", vec![]));
                let (status, says) = (health.status_code, String::from_utf8(body_bytes(health)).unwrap());
                assert_eq!(status, 200, "{what}: {says}");
                // What the command line takes for a holon answering (local.rs), held or not.
                assert!(crate::local::is_ok(&says), "{what}: {says}");
                assert_eq!(says == crate::failing::OK, *held == 0, "{what}: {says}");
                assert!(*held == 0 || says.contains(&held.to_string()), "{what}: not how many: {says}");
                for (slug, _) in slugs.iter().zip(&now).filter(|(_, held)| !**held) {
                    assert_eq!(data_call(&state, slug, "GET", "/hit", "").1, "hit 2", "{what}: {slug}");
                }
            }
            (Err((refusal, _)), Ok(_)) => panic!("{what}: the server doesn't start: {refusal}"),
            (Ok(loaded), Err(_)) => panic!("{what}: the server started, {} held", loaded.values().filter(|dep| dep.held.is_some()).count()),
        }
        let at = state.deployments_path.at().unwrap();
        let _ = std::fs::remove_file(at);
        for folder in ["logs", "state", "arrivals"] {
            let _ = std::fs::remove_dir_all(at.with_extension(folder));
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&own);
        let _ = std::fs::remove_file(&mark);
        let _ = std::fs::remove_dir_all(elsewhere(&dir));
    }
}

/// A start on the server's own files in `dir`, each under the name it has by default, with the
/// list of flows at `deployments`: the start's own steps up to its first write
/// (`persist::opened`, which `main` calls), and the deployments it loaded.
fn started_in(dir: &Path, deployments: &Place, state: &AppState) -> Result<BTreeMap<String, Deployment>, crate::at_rest::Unread> {
    with_files_in(dir, deployments, |files| persist::opened(files, &[], crate::at_rest::keys(), &state.store, &state.policy()).map(|(_, deployments, _)| deployments))
}

/// Where a server started on `dir` keeps its own files, each under the name it has by default,
/// its storage folder `store` in it, and the list of flows at `deployments`.
fn with_files_in<T>(dir: &Path, deployments: &Place, f: impl FnOnce(&persist::Files) -> T) -> T {
    let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let (store, secrets, folders, databases, mails, feeds, queues, host_key, accounts) =
        (at("store"), at("secrets.json"), at("folders.json"), at("databases.json"), at("mails.json"), at("feeds.json"), at("queues.json"), at("host.key"), at("accounts.json"));
    let files = persist::Files {
        store: &store,
        secrets: &secrets,
        folders: &folders,
        databases: &databases,
        mails: &mails,
        feeds: &feeds,
        queues: &queues,
        host_key: &host_key,
        accounts: &accounts,
        flows: &Place::parse(&at("flows.json")),
        deployments,
        dotenv: None,
    };
    f(&files)
}

/// Every file under `dir`, with what it holds.
fn all_of(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.path() {
            path if path.is_dir() => found.extend(all_of(&path)),
            // One that can't be read (a lock's file, held) is still one that is there.
            path => drop(found.insert(path.clone(), std::fs::read(&path).unwrap_or_else(|e| format!("not read: {e}").into_bytes()))),
        }
    }
    found
}

/// A file of the server's own that a start reads: the role it is sealed for, the file's name in
/// the data folder, and whether it is sealed whole (not a line at a time).
type OwnFile = (&'static str, &'static str, bool);

/// Every one of them (`at_rest::OWN_FILES` names each: the test says so).
const OWN_FILES: &[OwnFile] = &[
    (crate::at_rest::role::DEPLOYMENTS, "deployments.json", true),
    (crate::at_rest::role::FLOWS, "flows.json", true),
    (crate::at_rest::role::FLOW_PROPOSALS, "flows.proposals.json", true),
    (crate::at_rest::role::SECRETS, "secrets.json", true),
    (crate::at_rest::role::FOLDERS, "folders.json", true),
    (crate::at_rest::role::DATABASES, "databases.json", true),
    (crate::at_rest::role::MAILS, "mails.json", true),
    (crate::at_rest::role::FEEDS, "feeds.json", true),
    (crate::at_rest::role::QUEUES, "queues.json", true),
    (crate::durable::HOST_KEY_ROLE, "host.key", true),
    (crate::at_rest::role::ACCOUNTS, "accounts.json", true),
    (crate::at_rest::role::ACCESS, "access.json", true),
    (crate::at_rest::role::ACCESS_HISTORY, "access.versions.jsonl", false),
    (crate::at_rest::role::ACCESS_PROPOSALS, "access.proposals.json", true),
];

/// **Guards:** a file of the server's own that the key file can't open (whole, under a key it
/// doesn't have) ends the start as the wrong key file does, and the start has then changed
/// nothing. What it says (`persist::refused_start`, which `main` prints) names that file and the
/// key file, says to put the right key file back, and never to fix the file or move it aside.
/// Every file of the data folder is as it was: no host key made where there was none, the mark of
/// the last stop still there. And the list of flows was not loaded first: each row's list is
/// unreadable too, and the refusal is of the row's file, not of the list. One row per file a
/// start reads, each through the start's own steps (`persist::opened`); every file
/// `at_rest::OWN_FILES` names has its row.
///
/// **Why:** each is under the server's own key. With that key rotated and an older key file put
/// in place, the start said to "fix the file or move it aside": moved aside, every flow, account
/// or secret is gone from the server. And it said "nothing was changed" of a file it read late,
/// after the flows were made ready (unsent mail put in line, a new host key written).
///
/// **Break:** have a loader pass the failure on as its words (`.map_err(|e| format!(…))`), or
/// `refused_start` pick by the words: that file's row is told to fix it or move it aside. Or
/// have `refused_start` give a second line for these: each row has a line after its refusal. Or
/// have `durable::load_host_key` write the key it finds none of: every row but the host key's
/// finds a host key made. Or load the list of flows before `own_files` in `persist::opened`:
/// every row but the list's is refused for the list.
#[test]
fn a_file_of_the_servers_own_the_key_file_cant_open_ends_the_start_with_nothing_changed() {
    let state = test_state();
    for (role, name, whole) in OWN_FILES {
        let dir = PathBuf::from(unique_temp_path("own-files"));
        std::fs::create_dir_all(&dir).unwrap();
        let under = |whole: bool| match whole {
            true => crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER),
            false => (crate::at_rest::testing::line_of_missing_key(None) + "\n").into_bytes(),
        };
        let file = dir.join(name);
        let list = Place::parse(&dir.join("deployments.json").to_string_lossy());
        std::fs::write(list.at().unwrap(), under(true)).unwrap();
        std::fs::write(&file, under(*whole)).unwrap();
        crate::stopping::mark_stopped(&list).unwrap();
        let was = all_of(&dir);
        let refused = started_in(&dir, &list, &state).err().unwrap_or_else(|| panic!("{name}: it was read"));
        let (said, then) = persist::refused_start(&refused);
        // It opens with "The server did not start" and says what to do: no line follows it.
        assert_eq!(then, None, "{name}: a line follows the refusal: {said}");
        let all = said.clone();
        let called = crate::at_rest::OWN_FILES.iter().find(|(r, _)| r == role).unwrap_or_else(|| panic!("{name}: at_rest::OWN_FILES has no name for it")).1;
        assert!(said.starts_with(persist::WRONG_KEYS), "{name}: refused for something else: {all}");
        assert!(said.to_lowercase().contains(called) && said.contains(&file.display().to_string()), "{name}: it doesn't say which file ({called}): {all}");
        assert!(said.contains("Put back the right key file"), "{name}: {all}");
        // But for where the file is: a file's own name may hold any word.
        let words = all.replace(&file.display().to_string(), "");
        for never in ["fix the file", "aside", "away", "version"] {
            assert!(!words.contains(never), "{name}: it says {never:?}: {all}");
        }
        let now = all_of(&dir);
        let names = |files: &BTreeMap<PathBuf, Vec<u8>>| files.keys().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert!(was == now, "{name}: the refused start changed the data folder: it held {:?}, now {:?}", names(&was), names(&now));
        let _ = std::fs::remove_dir_all(&dir);
    }
    let rows: BTreeSet<&str> = OWN_FILES.iter().map(|row| row.0).collect();
    let named: BTreeSet<&str> = crate::at_rest::OWN_FILES.iter().map(|row| row.0).collect();
    assert_eq!(rows, named, "a file of the server's own with no row here, or a row with no name there");
    // A file that is damaged itself is another refusal: it keeps the line that says what to do.
    let dir = PathBuf::from(unique_temp_path("own-files"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("flows.json"), b"not a file of the server's").unwrap();
    let refused = started_in(&dir, &Place::parse(&dir.join("deployments.json").to_string_lossy()), &state).err().expect("a damaged file is refused");
    let (said, then) = persist::refused_start(&refused);
    assert!(!said.starts_with(persist::DID_NOT_START) && then.is_some_and(|then| then.contains("fix the file")), "{said} / {then:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a file of the server's own that is only a record, kept a line at a time (the
/// activity list, the secrets' change history), is not read at a start but for its end: no line
/// of it is opened and none of it read whole, so a line that can't be read never stops a start
/// (it is said where the list is read, and in the check). A last line cut short (being written
/// when the server stopped) is taken off (`at_rest::cut_short_line`, main.rs once nothing can
/// refuse the start), every other line as it was. And a line appended is never joined onto a cut
/// one.
///
/// **Why:** a line of a record that can't be read is a thing to say, not a reason to stop the
/// server (the owner, 2026-12-09); and a start that read every line of a list nothing bounds
/// would grow with it.
///
/// **Break:** open the lines of the two files in `persist::opened` (check them there): the start
/// rows count the lines read. Append in `LineSeal::append` without taking a cut line off first,
/// or keep the file's end vouched for after an append that failed: the append rows find a joined
/// line. Look at the end on every append: the row of appends after one that went through whole
/// counts the looks. Take `WHOLE_TAIL`'s lock only around the vouch, not across the append: the
/// row of threads appending at once finds more than one under way.
#[test]
fn a_record_kept_a_line_at_a_time_is_read_at_a_start_only_at_its_end() {
    use crate::at_rest::{disk, role, testing, LineSeal, SECRETS, SERVER};
    let state = test_state();
    for (role, scope, name) in [(role::ACTIVITY, SERVER, "deployments.activity.jsonl"), (role::SECRETS_AUDIT, SECRETS, "secrets.audit.jsonl")] {
        let seal = LineSeal::new(scope, role);
        let line = |n: usize| seal.seal(&format!("{{\"n\":{n}}}")).unwrap();
        let whole = |lines: &[String]| lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        let good = [line(1), line(2), line(3)];
        // Enough before them that reading it whole would show (a few hundred KB).
        let before: String = (0..2000).map(|n| line(100 + n) + "\n").collect();
        let torn = line(4)[..20].to_string();
        let changed = {
            let mut l = good[1].clone().into_bytes();
            let at = l.len() - 5;
            l[at] = if l[at] == b'A' { b'B' } else { b'A' };
            String::from_utf8(l).unwrap()
        };
        // Sealed under a version of the key this key file doesn't have.
        let under_another_key = format!("a1.99.{}", "A".repeat(80));
        let rows = [
            ("a last line cut short", format!("{}{torn}", whole(&good)), true),
            ("a line cut short, the next joined onto it (an older server's append)", format!("{}{torn}{}", whole(&good[..1]), whole(&good[1..])), false),
            ("a line changed in the middle", whole(&[good[0].clone(), changed, good[2].clone()]), false),
            ("a line under a key this key file doesn't have", whole(&[good[0].clone(), under_another_key, good[2].clone()]), false),
            ("every line readable", whole(&good), false),
        ];
        for (row, bytes, cut) in rows {
            let dir = PathBuf::from(unique_temp_path("lines"));
            std::fs::create_dir_all(&dir).unwrap();
            let list = Place::parse(&dir.join("deployments.json").to_string_lossy());
            let file = dir.join(name);
            let bytes = format!("{before}{bytes}");
            std::fs::write(&file, &bytes).unwrap();
            let was = all_of(&dir);
            let (_, _) = (testing::lines_read(), disk::largest_whole_read());
            let opened = with_files_in(&dir, &list, |files| persist::opened(files, &[], crate::at_rest::keys(), &state.store, &state.policy()).map(|_| files.record_lines()));
            let (read, largest) = (testing::lines_read(), disk::largest_whole_read());
            assert!(was == all_of(&dir), "{name}, {row}: the start changed the folder");
            assert!(read == 0 && largest < bytes.len() / 2, "{name}, {row}: the start read {read} lines of it, and {largest} bytes at once");
            let record_lines = opened.unwrap_or_else(|e| panic!("{name}, {row}: refused: {}", persist::refused_start(&e).0));
            assert!(record_lines.iter().any(|(_, p)| *p == file), "{name}, {row}: the start looks at its end: {record_lines:?}");
            // What main.rs does once nothing can refuse the start.
            assert_eq!(crate::at_rest::cut_short_line(&file).unwrap(), if cut { 20 } else { 0 }, "{name}, {row}");
            let left = if cut { format!("{before}{}", whole(&good)) } else { bytes.clone() };
            assert_eq!(std::fs::read_to_string(&file).unwrap(), left, "{name}, {row}: only a cut last line goes");
            let _ = std::fs::remove_dir_all(&dir);
        }
        // An append onto a cut last line (a write that failed before) starts a line of its own.
        let dir = PathBuf::from(unique_temp_path("lines"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, format!("{}{torn}", whole(&good[..2]))).unwrap();
        seal.append(&file, "{\"n\":5}").unwrap();
        let checked = seal.check_file(&file).unwrap();
        assert_eq!((checked.failing, checked.cut), (0, false), "{name}: the line appended onto a cut one: {checked:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 3, "{name}");
        // An append that failed (here its folder made to fail, as a full disk would) leaves the
        // file's end unvouched: the next append looks at it again, and takes off what a write
        // cut short there left.
        crate::at_rest::fail_folder(&dir);
        assert!(seal.append(&file, "{\"n\":6}").is_err(), "{name}: the append made to fail");
        crate::at_rest::heal_folder(&dir);
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&file).unwrap(), torn.as_bytes()).unwrap();
        seal.append(&file, "{\"n\":7}").unwrap();
        let checked = seal.check_file(&file).unwrap();
        assert_eq!((checked.failing, checked.cut), (0, false), "{name}: the append after one that failed: {checked:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 4, "{name}");
        // A file whose end this process wrote whole is not looked at again.
        let _ = crate::at_rest::testing::looks();
        for n in 8..18 {
            seal.append(&file, &format!("{{\"n\":{n}}}")).unwrap();
        }
        assert_eq!(crate::at_rest::testing::looks(), 0, "{name}: appends after one that went through whole looked at the end");
        let _ = std::fs::remove_dir_all(&dir);
    }
    // Many threads appending to one file at once: one append at a time, every line whole.
    let dir = PathBuf::from(unique_temp_path("lines"));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("secrets.audit.jsonl");
    let _ = crate::at_rest::testing::most_appends_at_once();
    std::thread::scope(|threads| {
        for t in 0..8 {
            let file = &file;
            threads.spawn(move || {
                let seal = LineSeal::new(SECRETS, role::SECRETS_AUDIT);
                for n in 0..50 {
                    seal.append(file, &format!("{{\"t\":{t},\"n\":{n}}}")).unwrap();
                }
            });
        }
    });
    let checked = LineSeal::new(SECRETS, role::SECRETS_AUDIT).check_file(&file).unwrap();
    assert_eq!((checked.failing, checked.cut), (0, false), "lines appended at once: {checked:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 400);
    assert_eq!(crate::at_rest::testing::most_appends_at_once(), 1, "appends under way at once");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** the activity list (`holon activity`, the editor's activity page: both
/// `GET /activity`) is read a line at a time, holding only what is shown, and shows what it
/// showed when it was read whole: the same entries, in the same order, for every limit and
/// filter, past a line that doesn't open and a last line cut short.
///
/// **Why:** nothing bounds the list, and each look read all of it into memory to show at most
/// 500 entries: about 270 MB for a moment at a million lines.
///
/// **Break:** read it whole again in `Activity::newest` (`read_lines`): the bound row fails with
/// the bytes read at once. Keep the first entries rather than the newest: the shown row fails.
#[test]
fn the_activity_list_is_shown_a_line_at_a_time_as_it_was_shown_whole() {
    use crate::activity::{Activity, ActivityEntry};
    use crate::at_rest::{disk, role, LineSeal, SERVER};
    let seal = LineSeal::new(SERVER, role::ACTIVITY);
    let dir = PathBuf::from(unique_temp_path("activity-shown"));
    std::fs::create_dir_all(&dir).unwrap();
    let list = Place::parse(&dir.join("deployments.json").to_string_lossy());
    let file = dir.join("deployments.activity.jsonl");
    let actions = ["saved", crate::activity::WARNED, "deployed", "run"];
    let mut text = String::new();
    for n in 0..20_000usize {
        let entry = ActivityEntry { at: n as u64, action: actions[n % 4].into(), target: format!("f{}", n % 37), by: None, note: None, via: None };
        text += &(seal.seal(&serde_json::to_string(&entry).unwrap()).unwrap() + "\n");
        if n == 10_000 {
            text += "a1.1.AAAAAAAAAA\n";
        }
    }
    text += "a1.1.AAAA";
    std::fs::write(&file, &text).unwrap();
    let activity = Activity::beside(&list);
    // As it was shown: the whole list read, then the newest kept.
    let whole = |limit: usize, keep: &dyn Fn(&ActivityEntry) -> bool| -> Vec<ActivityEntry> {
        let all: Vec<ActivityEntry> = seal.read_lines(&file).iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
        all.into_iter().rev().filter(|e| keep(e)).take(limit.min(500)).collect()
    };
    type Filter<'a> = (&'a str, &'a dyn Fn(&ActivityEntry) -> bool);
    let filters: [Filter; 3] = [("every entry", &|_| true), ("one action", &|e| e.action == "saved"), ("one flow", &|e| e.target == "f7")];
    for limit in [0, 1, 3, 50, 500, 10_000] {
        for (called, keep) in filters {
            assert_eq!(activity.newest(limit, keep), whole(limit, keep), "{called}, at most {limit}: shown otherwise than when read whole");
        }
    }
    // The bound: no read of the list brings more than a line into memory at once.
    let _ = disk::largest_whole_read();
    assert_eq!(activity.newest(500, |_| true).len(), 500);
    let largest = disk::largest_whole_read();
    assert!(text.len() > 2_000_000 && largest < 4096, "the list ({} bytes) was read {largest} bytes at once", text.len());
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** no key file is made in a folder that holds anything kept under one. A start with no
/// key file, on a data folder holding one file of the server's own, or a storage folder holding
/// one file (a pack), is refused for the missing key file, and has written nothing: no key file,
/// no root key, every file as it was. One row per file `at_rest::OWN_FILES` names, and one per
/// place a flow's own files, the activity, the secrets' audit and the store are kept, each alone
/// in its folder, through the start's own steps in their order
/// (`persist::keys_at`, which `main` calls: the look, the folder's lock, the keys), so not even
/// the lock's file is made. A folder that holds nothing, its storage folder there and empty
/// included, still gets its key file; and a folder another server holds is refused at the lock.
///
/// **Why:** only the secrets file, the host key and the list of flows were looked for. With the
/// key file deleted from a folder holding only the accounts, a new key file was written first,
/// and the start then blamed "the wrong key file" for the accounts it could no longer open: the
/// folder was changed, and the refusal pointed away from what had happened.
///
/// **Break:** drop a row's arm from `persist::Files::of`, or a place from `Files::sealed` (the
/// storage folder, a spool, a name of `BESIDE_DEPLOYMENTS`): that row gets a key file. Or mark
/// the heads kept in `BESIDE_DEPLOYMENTS`: the new folder is refused. Or have `Keyring::open` take a folder that is there
/// for one that holds a file: the new folder with an empty storage folder is refused. Or take
/// the lock before the look in `keys_at`: every row finds a `keys.lock` made. Or count an empty
/// file in `at_rest::holds_a_file`: the new folder is refused. Or have `written_in_clear` look at
/// a file only: the old release's folder is told to put back a key file it never had. Or look
/// at the storage folder itself without following it: the one given as a link is refused.
#[test]
fn no_key_file_is_made_in_a_folder_that_holds_what_one_sealed() {
    // What is kept under a key that isn't a file of the server's own: a flow's, the activity,
    // the secrets' audit, the store's. Each by one file of it, as the server names them.
    let others: [OwnFile; 11] = [
        ("a run log", "deployments.logs/kept.jsonl", false),
        ("a state head", "deployments.state/kept", true),
        ("the files seen", "deployments.arrivals/kept.json", true),
        ("the mail seen", "deployments.mail-seen/kept/in.json", true),
        ("a feed's entries seen", "deployments.feed-seen/kept/news.json", true),
        ("a queue's messages seen", "deployments.queue-seen/kept/jobs.json", true),
        ("the activity", "deployments.activity.jsonl", false),
        ("mail on its way", "mail-spool/kept.1.0.mail", true),
        ("a queue message on its way", "queue-spool/kept.1.0.msg", true),
        ("the secrets' audit", "secrets.audit.jsonl", false),
        ("the storage folder", "store/values/packs/one.pack", true),
    ];
    let keys_in = |dir: &Path, root: &Path| {
        let list = Place::parse(&dir.join("deployments.json").to_string_lossy());
        with_files_in(dir, &list, |files| persist::keys_at(dir, Some(&format!("file:{}", root.display())), files))
    };
    for (_, name, whole) in OWN_FILES.iter().chain(&others) {
        let dir = PathBuf::from(unique_temp_path("no-keys"));
        let root = PathBuf::from(unique_temp_path("no-keys-root"));
        let file = dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let held = match whole {
            true => crate::at_rest::testing::file_of_missing_key(crate::at_rest::SERVER),
            false => (crate::at_rest::testing::line_of_missing_key(None) + "
").into_bytes(),
        };
        std::fs::write(&file, held).unwrap();
        let was = all_of(&dir);
        let refused = keys_in(&dir, &root).err().unwrap_or_else(|| panic!("{name}: a key file was made over it"));
        // It names the place it found something in: the file, or the folder of the data folder.
        let there = dir.join(Path::new(name).components().next().unwrap());
        assert!(refused.contains("keys.json is missing") && refused.contains(&there.display().to_string()), "{name}: refused for something else: {refused}");
        assert!(!refused.contains("written in clear"), "{name}: {refused}");
        let now = all_of(&dir);
        let left: Vec<String> = now.keys().filter(|f| !was.contains_key(*f)).map(|f| f.strip_prefix(&dir).unwrap().display().to_string()).collect();
        assert!(left.is_empty(), "{name}: the refused start left {left:?} behind in the data folder");
        assert!(now == was, "{name}: the refused start changed a file of the data folder");
        assert!(!root.exists(), "{name}: a root key was made for a start that was refused");
        let _ = std::fs::remove_dir_all(&dir);
    }
    // A file named in `at_rest::OWN_FILES` with no row here would go unlooked for (`Files::of`
    // gives no path for a role it has no arm for).
    let rows: BTreeSet<&str> = OWN_FILES.iter().map(|row| row.0).collect();
    let named: BTreeSet<&str> = crate::at_rest::OWN_FILES.iter().map(|row| row.0).collect();
    assert_eq!(rows, named, "a file of the server's own with no row here, or a row with no name there");
    // A folder nothing was ever kept in: its storage folder there and empty, and in it what is
    // in clear on purpose (the policy a person wrote before the first start, a clean stop's
    // mark, the heads published). A new key file.
    let dir = PathBuf::from(unique_temp_path("no-keys"));
    let root = PathBuf::from(unique_temp_path("no-keys-root"));
    std::fs::create_dir_all(dir.join("store").join("values")).unwrap();
    std::fs::create_dir_all(dir.join("deployments.heads")).unwrap();
    for clear in ["holon.toml", "secrets.env", "deployments.stopped", "deployments.heads/pending.jsonl"] {
        std::fs::write(dir.join(clear), "in clear\n").unwrap();
    }
    // Nor does an empty file hold anything: nothing sealed is empty.
    std::fs::write(dir.join("accounts.json"), "").unwrap();
    let made = keys_in(&dir, &root).unwrap_or_else(|e| panic!("a new folder was refused: {e}"));
    // Written once the start settles (main.rs, after the reading), not as it opens its keys.
    assert!(!dir.join("keys.json").exists() && !root.exists(), "a new folder's key file written before the start settled");
    made.settle().unwrap();
    assert!(dir.join("keys.json").is_file() && root.is_file(), "a new folder got no key file");
    // A folder an older release wrote in clear is told so, wherever in it the clear file is: there
    // was never a key file to put back.
    let old = PathBuf::from(unique_temp_path("no-keys"));
    std::fs::create_dir_all(old.join("deployments.logs")).unwrap();
    std::fs::write(old.join("deployments.logs").join("kept.jsonl"), "{\"seq\":0}\n").unwrap();
    let refused = keys_in(&old, &root).err().expect("a key file was made over a folder written in clear");
    assert!(refused.contains("written in clear") && !refused.contains("is missing"), "{refused}");
    let _ = std::fs::remove_dir_all(&old);
    // The storage folder given as a link (or a junction) to an empty folder elsewhere, or to
    // nothing: the link is where the admin keeps it, and is followed: a new folder all the same.
    let link = |at: &Path, to: &Path| {
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(to, at).is_ok();
        assert!(made, "the link {} was made", at.display());
    };
    for gone in [false, true] {
        let (fresh, elsewhere) = (PathBuf::from(unique_temp_path("no-keys")), PathBuf::from(unique_temp_path("no-keys-store")));
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        link(&fresh.join("store"), &elsewhere);
        if gone {
            std::fs::remove_dir(&elsewhere).unwrap();
        }
        drop(keys_in(&fresh, &PathBuf::from(unique_temp_path("no-keys-root"))).unwrap_or_else(|e| panic!("a new folder whose storage folder is a link (to nothing: {gone}) was refused: {e}")));
        let _ = std::fs::remove_dir(fresh.join("store"));
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
    // A link inside is something there, and is not followed: one that leads back up ends the look.
    let looped = PathBuf::from(unique_temp_path("no-keys"));
    std::fs::create_dir_all(looped.join("store")).unwrap();
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(looped.join("store").join("up")).arg(&looped).output().is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&looped, looped.join("store").join("up")).is_ok();
    assert!(linked, "the link was made");
    let refused = keys_in(&looped, &root).err().expect("a key file was made over a folder holding a link");
    assert!(refused.contains("keys.json is missing"), "{refused}");
    let _ = std::fs::remove_dir(looped.join("store").join("up"));
    let _ = std::fs::remove_dir_all(&looped);
    // A root key kept in the folder it opens is refused, and that folder too is left as it was.
    let inside = PathBuf::from(unique_temp_path("no-keys"));
    std::fs::create_dir_all(&inside).unwrap();
    let refused = keys_in(&inside, &inside.join("root.key")).err().expect("a root key in the data folder was taken");
    assert!(refused.contains("--root-key") && all_of(&inside).is_empty(), "{refused}: left {:?}", all_of(&inside).keys());
    let _ = std::fs::remove_dir_all(&inside);
    // A folder a server runs on (it holds the lock): a second start is refused there, as before.
    let other = PathBuf::from(unique_temp_path("no-keys"));
    std::fs::create_dir_all(&other).unwrap();
    let running = crate::at_rest::lock_folder(&other).unwrap();
    let second = keys_in(&other, &root).err().expect("a second server started on a folder one holds");
    assert!(second.contains("a server is running"), "{second}");
    assert!(!other.join("keys.json").exists(), "the second start made a key file");
    drop(running);
    let _ = std::fs::remove_dir_all(&other);
    let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_file(&root));
}

/// **Guards:** a list of flows refused for one of its records (one with no name, a name that
/// comes twice) is refused before anything of any flow is opened: no flow's log is opened, which
/// writes (what a cut that crashed left aside is taken away, a log past its age is cut back).
///
/// **Why:** the records were looked at one by one as each was loaded, so a good flow before the
/// bad record had its log opened, and cut back, by a start that then refused.
///
/// **Break:** check a record's name inside the loop that loads them in `load_deployments`: the
/// file left aside is gone after the refusal.
#[test]
fn a_list_refused_for_one_of_its_records_opens_no_flows_log() {
    let mut state = test_state();
    let path = unique_temp_path("names-first");
    state.deployments_path = path.clone().into();
    let unit = stage_writer(&state, "k");
    let body = serde_json::to_vec(&serde_json::json!({ "slug": "writer", "unit": to_hex(&unit), "acknowledge": ["Action(\"put\")", "StateWrite(\"k\")"] })).unwrap();
    assert_eq!(route(&state, &req("POST", "/deploy", body)).status_code, 200);
    assert_eq!(put(&state, "writer", "kept").status_code, 200);
    let list = Path::new(&path);
    let good: Vec<serde_json::Value> = serde_json::from_str(&crate::at_rest::opened(list, crate::at_rest::role::DEPLOYMENTS)).unwrap();
    assert_eq!(good.len(), 1, "the one flow deployed");
    // What a cut that crashed leaves in the flow's folder of sealed segments.
    let aside = list.with_extension("logs").join("writer.sealed").join("00000000000000000000-00000000000000000000.jsonl.gz.cut-1-1");
    std::fs::create_dir_all(aside.parent().unwrap()).unwrap();
    for (what, bad) in [("a name twice", good[0].clone()), ("no name", serde_json::json!({ "unit": "not-hex" }))] {
        std::fs::write(&aside, "left aside").unwrap();
        let records = serde_json::to_vec(&vec![good[0].clone(), bad]).unwrap();
        crate::at_rest::write_table(list, crate::at_rest::role::DEPLOYMENTS, &records).unwrap();
        assert!(load_deployments(&Place::parse(&path), &state.store, &state.policy()).is_err(), "{what}: the list was taken");
        assert!(aside.exists(), "{what}: the flow before the bad record had its log opened by a start that was refused");
    }
    // Nor does a log that is itself refused take it away: what refuses writes nothing.
    let log = list.with_extension("logs").join("writer.jsonl");
    let lines = std::fs::read(&log).expect("the flow's log");
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    crate::at_rest::write_table(list, crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&good).unwrap()).unwrap();
    let _ = load_deployments(&Place::parse(&path), &state.store, &state.policy());
    assert!(aside.exists(), "a log that can't be read: its opening, refused, took away what a cut left aside");
    std::fs::remove_dir(&log).unwrap();
    std::fs::write(&log, lines).unwrap();
    // The control: the same list without the bad record opens the log, and the start, once
    // nothing can refuse it, takes it away; not before.
    crate::at_rest::write_table(list, crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&good).unwrap()).unwrap();
    let loaded = load_deployments(&Place::parse(&path), &state.store, &state.policy()).expect("the good list loads");
    assert!(aside.exists(), "taken away as the log opened, before nothing could refuse the start");
    crate::persist::settle_logs(&loaded);
    assert!(!aside.exists(), "a settled start no longer takes away what a cut left aside: the rows above prove nothing");
    let _ = std::fs::remove_dir_all(list.with_extension("logs"));
    let _ = std::fs::remove_file(list);
}

/// **Guards:** what the store tells whoever asked for a value it can't open is the same fixed
/// sentence whatever the reason (`failing::STORE_FAILED`), a key missing included: nothing of the
/// key, its version, the key file's name or what to do about it. The reason is the admin's
/// (`Failed::for_the_admin`), and that a key is missing is a kind beside it
/// (`at_rest::key_missing_in_store`), which is all the pause and the start's refusal go by.
///
/// **Why:** a store's error is formatted into answers (a restore's 500, a run's failure): the
/// words of a missing key in it would tell a flow's caller the server's key versions and files.
///
/// **Break:** have `StoreKeys::open` wrap a key missing as a `Failed` told in the reason's words:
/// the answer holds them. Or drop the kind from `Failed::of_file`: the table's rows of a stored
/// value under a key missing say to move the state away.
#[test]
fn a_stored_value_under_a_key_missing_tells_whoever_asked_nothing_of_the_key() {
    let dir = unique_temp_path("held-told");
    let state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow("first"));
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");
    let hash = {
        let table = state.deployments.lock().unwrap();
        let live = table[&slug].state.as_ref().unwrap().state.lock().unwrap();
        *live.hash_of("hits").unwrap()
    };
    under_a_key_missing(&state, &hash);
    let failed = store_at(&dir).get_value(&hash).expect_err("it opened");
    for told in [format!("{failed:?}"), match &failed { holon_host::StoreError::Io(e) => e.to_string(), _ => String::new() }] {
        assert_eq!(told, crate::failing::STORE_FAILED, "what whoever asked is told");
    }
    assert!(crate::at_rest::key_missing_in_store(&failed), "the kind is lost");
    let holon_host::StoreError::Io(io) = &failed else { panic!("{failed:?}") };
    let why = crate::failing::Failed::in_io(io).unwrap().for_the_admin();
    assert!(why.contains("sealed under version") && why.contains("keys don't have"), "the admin's reason: {why}");
    let at = state.deployments_path.at().unwrap();
    let _ = std::fs::remove_file(at);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(at.with_extension(folder));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a record is read, and saved again, with room for values nested as deep as one may
/// be (`persist::read_record` and `persist_deployments`, on `wire::with_room`), whatever thread
/// starts the server.
///
/// **Why:** the records are read from the file as generic JSON, each then made a record on its
/// own, and one that can't be is held and written back as the file had it. Made, copied, written
/// or dropped on the start's own thread (1 MB on Windows), a waiting run holding a value 256
/// records deep would end the server past its stack: a crash where a hold belongs. The save
/// walked it there, within 35 KB of that megabyte, until a change of the record's frames took it
/// past in one run of two.
///
/// The start here runs on a quarter of the main thread, 256 KB: loading and saving with the room
/// take 138 KB of it, and either one walking the value on it takes about a megabyte, so a walk left
/// outside the room fails this test on every run, not on a few kilobytes' luck. What it loaded is
/// handed back and dropped on the test's own thread: the server keeps its table, and drops a held
/// deployment's record only when it is removed or deployed again.
///
/// **Break:** make the record on the calling thread (`serde_json::from_value` in `read_record`
/// without `with_room`), or copy or write the records there (`persist_deployments` without
/// `with_room`): this test's start overflows.
#[test]
fn a_record_holding_a_value_as_deep_as_one_may_be_is_read_and_saved_on_a_quarter_of_the_main_threads_stack() {
    let dir = unique_temp_path("held-deep");
    let state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    for name in ["other", "deep"] {
        deploy_plain_text(&state, &flow(name));
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    // A waiting run whose input is a record 256 deep, and nothing else a waiting run has: read
    // all the way down before what it lacks is found.
    let mut value = serde_json::json!({ "type": "Number", "value": 1.0 });
    for _ in 0..holon_core::MAX_VALUE_DEPTH {
        value = serde_json::json!({ "type": "Record", "value": [["a", value]] });
    }
    change_record(&state, "deep", |r| r["parked"] = serde_json::json!([{ "inputs": [value.clone()] }]));
    let (path, store, policy) = (state.deployments_path.clone(), store_at(&dir), state.policy());
    let shared = std::thread::Builder::new()
        .stack_size(1 << 18)
        .spawn(move || {
            let loaded = load_settled(&path, &store, &policy).unwrap();
            let shared = Mutex::new(loaded);
            persist_deployments(&path, &shared, None).unwrap();
            shared
        })
        .unwrap()
        .join()
        .expect("the start's thread ended");
    let held: Vec<(String, bool)> = shared.lock().unwrap().iter().map(|(slug, dep)| (slug.clone(), dep.held.is_some())).collect();
    drop(shared);
    assert_eq!(held, [("deep".to_string(), true), ("other".to_string(), false)]);
    let at = state.deployments_path.at().unwrap();
    let _ = std::fs::remove_file(at);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(at.with_extension(folder));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** the check (`POST /summary/check`) reads every line of the server's records kept a
/// line at a time, the activity list and the secrets' change history, and says of each how many
/// lines it read and how many can't be read, by cause (under a key the key file doesn't have, or
/// changed): in its answer and in the summary's `chain.checked`, to whoever views the host and
/// no one else. Every case: none can't be read, one list's line under a missing key, one changed,
/// both lists at once.
///
/// **Why:** a line of either that can't be read is said, not refused (the owner, 2026-12-09):
/// where the list is read, and in the check, which reads the whole of each on asking only.
///
/// **Break:** leave a list out of `summary::check_all`, or count a line that can't be read as
/// read: the row of that list fails. Give `lists` to a caller who doesn't view the host in
/// `Check::seen`: the last row fails.
#[test]
fn the_check_reads_every_line_of_the_servers_records() {
    use crate::at_rest::{role, LineSeal, SECRETS, SERVER};
    let activity = LineSeal::new(SERVER, role::ACTIVITY);
    let history = LineSeal::new(SECRETS, role::SECRETS_AUDIT);
    let lines = |seal: &LineSeal, spoiled: &[String]| {
        let mut all: Vec<String> = (0..3).map(|n| seal.seal(&format!("{{\"n\":{n}}}")).unwrap()).collect();
        all.splice(1..1, spoiled.iter().cloned());
        all.iter().map(|l| format!("{l}\n")).collect::<String>()
    };
    let missing = || format!("a1.99.{}", "A".repeat(80));
    let changed = |seal: &LineSeal| {
        let mut l = seal.seal("{\"n\":9}").unwrap().into_bytes();
        let at = l.len() - 5;
        l[at] = if l[at] == b'A' { b'B' } else { b'A' };
        String::from_utf8(l).unwrap()
    };
    // Each row: the activity list's lines that can't be read, the history's, and what the check
    // says of each: (lines, unreadable, key_missing).
    type Said = (u64, u64, u64);
    type Row = (&'static str, Vec<String>, Vec<String>, Said, Said);
    let rows: [Row; 4] = [
        ("every line readable", vec![], vec![], (3, 0, 0), (3, 0, 0)),
        ("the activity list, a line under a key this key file doesn't have", vec![missing()], vec![], (4, 1, 1), (3, 0, 0)),
        ("the history, a line changed", vec![], vec![changed(&history)], (3, 0, 0), (4, 1, 0)),
        ("both lists, each cause", vec![missing(), changed(&activity)], vec![changed(&history), missing(), missing()], (5, 2, 1), (6, 3, 2)),
    ];
    for (row, in_activity, in_history, said_activity, said_history) in rows {
        let dir = PathBuf::from(unique_temp_path("check-lists"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("deployments.activity.jsonl"), lines(&activity, &in_activity)).unwrap();
        std::fs::write(dir.join("secrets.audit.jsonl"), lines(&history, &in_history)).unwrap();
        let mut state = test_state();
        state.activity = crate::activity::Activity::beside(&Place::parse(&dir.join("deployments.json").to_string_lossy()));
        state.secrets = Arc::new(crate::secrets::SecretStore::open(&dir.join("secrets.json").to_string_lossy(), Arc::clone(crate::at_rest::keys()), crate::secret_sources::Sources::none()).unwrap());
        let check = body_json(route(&state, &req("POST", "/summary/check", vec![])));
        let summary = body_json(route(&state, &req("GET", "/summary", vec![])));
        assert_eq!(summary["chain"]["checked"]["lists"], check["lists"], "{row}: the summary keeps what the check found");
        for (list, said) in [("activity", said_activity), ("secrets history", said_history)] {
            let found = check["lists"].as_array().and_then(|l| l.iter().find(|l| l["list"] == list)).unwrap_or_else(|| panic!("{row}: the check didn't read {list}: {check}"));
            let got = (found["lines"].as_u64().unwrap(), found["unreadable"].as_u64().unwrap(), found["key_missing"].as_u64().unwrap());
            assert_eq!(got, said, "{row}, {list}: {found}");
        }
        // To a caller who doesn't view the host: no list.
        let kept = state.checked.lock().unwrap().clone().unwrap();
        let shown = serde_json::to_value(kept.seen(|_| true, false)).unwrap();
        assert!(shown.get("lists").is_none(), "{row}: {shown}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **Guards:** a line of the server's records that can't be read is said where it is read, never
/// left out without a word. In the activity list (`GET /activity`, as the command line and the
/// terminal print it): an entry at its place with why, counted toward the limit, to whoever views
/// every flow. In a secret's history (`GET …/secrets/<name>`, as printed): how many lines of the
/// whole history can't be read, to whoever views the host. Every case: under a key the key file
/// doesn't have, changed, and none.
///
/// **Why:** a line of a record that can't be read is said, not refused (the owner, 2026-12-09):
/// before, either list left it out, and no one could tell anything was missing.
///
/// **Break:** pass over a line that can't be read in `Activity::shown` or `Audit::read`: the
/// rows find nothing said. Show it in place of an entry but not count it toward the limit: the
/// limit row finds more than asked.
#[test]
fn a_line_of_a_record_that_cant_be_read_is_said_where_it_is_read() {
    let missing = format!("a1.99.{}", "A".repeat(80));
    let changed = |line: &str| {
        let mut l = line.as_bytes().to_vec();
        let at = l.len() - 5;
        l[at] = if l[at] == b'A' { b'B' } else { b'A' };
        String::from_utf8(l).unwrap()
    };
    // Put `bad` in place of the file's second line, keeping the others.
    let spoil = |file: &Path, bad: &dyn Fn(&str) -> String| {
        let text = std::fs::read_to_string(file).unwrap();
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        lines[1] = bad(&lines[1]);
        std::fs::write(file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    };
    let rows: [(&str, Option<&str>, &str); 3] = [
        ("every line readable", None, ""),
        ("a line under a key this key file doesn't have", Some("key_missing"), "it was written under a key this key file doesn't have"),
        ("a line changed", Some("changed"), "it was changed, or wasn't written by this server"),
    ];
    for (row, cause, words) in rows {
        let dir = PathBuf::from(unique_temp_path("said-where-read"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = test_state();
        state.activity = crate::activity::Activity::beside(&Place::parse(&dir.join("deployments.json").to_string_lossy()));
        state.secrets = Arc::new(crate::secrets::SecretStore::open(&dir.join("secrets.json").to_string_lossy(), Arc::clone(crate::at_rest::keys()), crate::secret_sources::Sources::none()).unwrap());
        let bad = |l: &str| if cause == Some("key_missing") { missing.clone() } else { changed(l) };
        // The activity list: four entries, the second spoiled.
        for n in 0..4 {
            state.activity.record("saved", &format!("f{n}"), None);
        }
        if cause.is_some() {
            spoil(&dir.join("deployments.activity.jsonl"), &bad);
        }
        let shown = body_json(route(&state, &req("GET", "/activity?limit=10", vec![])));
        let entries = shown["entries"].as_array().unwrap();
        let at_place: Vec<String> = entries.iter().map(|e| e["target"].as_str().map_or_else(|| format!("?{}", e["unreadable"].as_str().unwrap_or("nothing")), String::from)).collect();
        let want: Vec<String> = match cause {
            None => ["f3", "f2", "f1", "f0"].map(String::from).to_vec(),
            Some(c) => vec!["f3".into(), "f2".into(), format!("?{c}"), "f0".into()],
        };
        assert_eq!(at_place, want, "{row}: {shown}");
        let printed = crate::flowscmd::activity_lines(&shown).join("\n");
        assert_eq!(printed.contains(&format!("(this line can't be read: {words})")), cause.is_some(), "{row}: {printed}");
        // Counted toward the limit: the newest two are the two above it.
        let two = body_json(route(&state, &req("GET", "/activity?limit=2", vec![])));
        assert_eq!(two["entries"].as_array().map(Vec::len), Some(2), "{row}: {two}");
        let three = body_json(route(&state, &req("GET", "/activity?limit=3", vec![])));
        assert_eq!(three["entries"][2].get("unreadable").is_some(), cause.is_some(), "{row}: {three}");
        // A secret's history: three changes, the second line spoiled.
        for v in ["sk_test_value_one", "sk_test_value_two", "sk_test_value_three"] {
            assert_eq!(route(&state, &req("POST", "/deployments/pay/secrets/token", serde_json::to_vec(&serde_json::json!({ "value": v })).unwrap())).status_code, 200, "{row}");
        }
        if cause.is_some() {
            spoil(&dir.join("secrets.audit.jsonl"), &bad);
        }
        let history = body_json(route(&state, &req("GET", "/deployments/pay/secrets/token", vec![])));
        assert_eq!(history["unreadable"].as_u64(), cause.map(|_| 1), "{row}: {history}");
        assert_eq!(history["events"].as_array().map(Vec::len), Some(if cause.is_some() { 2 } else { 3 }), "{row}: {history}");
        let printed = crate::secretcmd::history_lines(&history).join("\n");
        assert_eq!(printed.contains("1 line of the secrets' change history can't be read, so which secret it is about can't be told."), cause.is_some(), "{row}: {printed}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **Guards:** what can't be read of the server's records goes only to whom it may: a line of
/// the activity list that can't be read, to whoever may view every flow; the count of the
/// secrets' change history's lines that can't be read, to whoever views the host. A person bound
/// at only some flows sees neither (their own flow's entries and history, yes); the host's admin
/// sees both.
///
/// **Why:** which flow or secret such a line is about can't be told, so showing it to someone
/// bound at one flow would tell them of what may not be theirs.
///
/// **Break:** show the line to any caller in `handle_get_activity` (`shown(…, true)`), or the
/// count to any caller in `deploy::secrets_of`: the row of the person bound at one flow fails.
#[test]
fn what_cant_be_read_of_the_records_goes_only_to_whom_it_may() {
    use super::access_table::ask;
    use crate::accounts::Accounts;
    use serde_json::{json, Value};
    const PW: &str = "correct horse battery";
    let dir = PathBuf::from(unique_temp_path("records-who-sees"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut state = test_state();
    state.activity = crate::activity::Activity::beside(&Place::parse(&dir.join("deployments.json").to_string_lossy()));
    state.secrets = Arc::new(crate::secrets::SecretStore::open(&dir.join("secrets.json").to_string_lossy(), Arc::clone(crate::at_rest::keys()), crate::secret_sources::Sources::none()).unwrap());
    let book = Arc::new(Accounts::memory());
    let (ada, _) = book.setup(&book.setup_code().unwrap(), "ada", PW).unwrap();
    let (bob, _) = book.accept(&book.invite("bob", "viewer", None, "ada").unwrap(), PW).unwrap();
    state.access = crate::access::Access::new(book, vec![], vec![]);
    let admin = |method: &str, path: &str, body: Value| {
        let (code, said) = ask(&state, Some(&ada), method, path, serde_json::to_vec(&body).unwrap());
        assert!((200..300).contains(&code), "{method} {path}: {said}");
    };
    admin("POST", "/bindings", json!({ "who": { "principal": "bob" }, "role": "editor", "scope": { "flows": { "slug": "pay" } } }));
    let on_host = state.access.accounts().unwrap().bindings_of("bob").into_iter().find(|b| b.scope == crate::bindings::Scope::Host).unwrap();
    admin("DELETE", &format!("/bindings/{}", on_host.id), Value::Null);
    // The secret's three changes, and an activity entry about pay, then a line of each spoiled.
    for v in ["sk_test_value_one", "sk_test_value_two", "sk_test_value_three"] {
        admin("POST", "/deployments/pay/secrets/token", json!({ "value": v }));
    }
    for _ in 0..3 {
        state.activity.record("deployed", "pay", Some("ada"));
    }
    let spoil = |name: &str| {
        let file = dir.join(name);
        let mut lines: Vec<String> = std::fs::read_to_string(&file).unwrap().lines().map(String::from).collect();
        lines.insert(1, format!("a1.99.{}", "A".repeat(80)));
        std::fs::write(&file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    };
    spoil("deployments.activity.jsonl");
    spoil("secrets.audit.jsonl");
    for (who, token, sees) in [("the host's admin", &ada, true), ("a person bound at pay only", &bob, false)] {
        let (code, said) = ask(&state, Some(token), "GET", "/activity?limit=50", vec![]);
        assert_eq!(code, 200, "{who}: {said}");
        let entries: Value = serde_json::from_str(&said).unwrap();
        let entries = entries["entries"].as_array().unwrap();
        assert!(!entries.is_empty(), "{who} sees pay's entries: {said}");
        assert_eq!(entries.iter().any(|e| e.get("unreadable").is_some()), sees, "{who}: {said}");
        let (code, said) = ask(&state, Some(token), "GET", "/deployments/pay/secrets/token", vec![]);
        assert_eq!(code, 200, "{who}: {said}");
        let history: Value = serde_json::from_str(&said).unwrap();
        assert!(!history["events"].as_array().unwrap().is_empty(), "{who} sees the secret's history: {said}");
        assert_eq!(history["unreadable"].as_u64(), sees.then_some(1), "{who}: {said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a run's state head is written only once the journal holding the run's values is
/// on disk (firing.rs's keep_state: `end_batch` before `write_head`): with the journal unwritable,
/// the run's change isn't kept and the head still names the state before it; writable again, the
/// next run's change is kept.
///
/// **Why:** a head written before the journal's sync would name values a power loss can take
/// (their files are written without a sync of their own, holon-host's journal.rs).
///
/// **Break:** write the head when `end_batch` fails, or before it.
#[test]
fn a_runs_state_head_waits_for_its_values_journal() {
    let dir = unique_temp_path("journal-order");
    let state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow("order"));
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");
    let head = || persist::read_state_head(&persist::state_head_for(&state.deployments_path, &slug).unwrap()).unwrap();
    let before = head();
    assert!(before.is_some(), "the first run's state has a head");
    // The journal's folder replaced by a file: its next segment can't be made.
    state.store.settle_journal().unwrap();
    let journal = Path::new(&dir).join("values").join("journal");
    let _ = std::fs::remove_dir_all(&journal);
    std::fs::write(&journal, b"in the way").unwrap();
    data_call(&state, &slug, "GET", "/hit", "");
    assert_eq!(head(), before, "no head names values not yet on disk");
    std::fs::remove_file(&journal).unwrap();
    data_call(&state, &slug, "GET", "/hit", "");
    let after = head();
    assert!(after.is_some() && after != before, "the journal writable again, the change is kept");
}

/// **Guards:** the line the server prints when its store's journal can't be emptied
/// (main.rs's `unsettled`: every two seconds, at a stop, before a clean-up) says the error in
/// plain words, as a person reads it: never Rust's debug form (`Io(Os { … })`).
///
/// **Why:** the owner's rule: plain words, with the system's reason as a person reads it.
///
/// **If it fails:** the line, as printed.
#[test]
fn a_journal_that_cant_be_emptied_is_said_in_plain_words() {
    let dir = unique_temp_path("unsettled");
    let state = test_state_in(store_at(&dir), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow("unsettled"));
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").1, "hit 1");
    // The run's value files refuse their sync: read-only, so opening one to sync it is denied.
    let values = std::path::PathBuf::from(&dir).join("values");
    let files: Vec<std::path::PathBuf> = std::fs::read_dir(&values).unwrap().flatten().map(|f| f.path()).filter(|p| p.is_file()).collect();
    assert!(!files.is_empty(), "the run's values are files of their own: {}", values.display());
    let writable = |yes: bool| {
        for f in &files {
            let mut perms = std::fs::metadata(f).unwrap().permissions();
            perms.set_readonly(!yes);
            std::fs::set_permissions(f, perms).unwrap();
        }
    };
    writable(false);
    let failed = state.store.settle_journal();
    writable(true);
    let e = failed.expect_err("the move fails");
    for when in [crate::Settling::Tick, crate::Settling::Stop, crate::Settling::Sweep] {
        let line = crate::unsettled(when, &e);
        eprintln!("{line}");
        assert!(!line.contains("Io(") && !line.contains("Os {"), "plain words: {line}");
        // What to check, said every two seconds while it lasts; a stop or a clean-up says what
        // happens next instead.
        let advises = line.contains("Check that the storage folder can be written to and the disk isn't full.");
        assert_eq!(advises, matches!(when, crate::Settling::Tick), "the advice is the two-second line's alone: {line}");
    }
    // Once the files can be synced, the next move goes through.
    state.store.settle_journal().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
