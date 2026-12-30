//! A handler marked `log: "lazy"` saves its state lazily (claims.rs's `Head`, firing.rs's
//! `keep_state`): its values put and not synced, its state head held, both written within a second
//! (recorder.rs's `sync_logs`) or by the next strict run of its deployment. A strict run keeps
//! today's promise for its own writes, and never stands on a lazy one's writes of its deployment
//! (the owner's rule, 2026-12-09): the state it began from is on disk before it answers. It writes
//! no other deployment's: a strict route doesn't make a lazy one it calls strict.
//!
//! A crash is modelled as a power loss: every value file written since the store was last settled
//! is gone (written unsynced, it may be), and only what a sync made durable is left (the journal's
//! committed records, the head files). The store is then opened again, as a start opens it, and
//! each head on disk must load whole.
//!
//! **Marks:** docs/engineering/capabilities/triggers-and-clocks.md#How each run is recorded

use super::*;
use std::path::{Path, PathBuf};

/// The value files in `values` (not the journal's folder).
fn value_files(values: &Path) -> BTreeSet<String> {
    std::fs::read_dir(values).map(|r| r.flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
}

/// What a power loss leaves of the store at `root` (its handle dropped first): every value file not
/// in `settled` gone, and the store opened again as a start opens it (the journal replayed).
fn after_a_power_loss(root: &Path, settled: &BTreeSet<String>) -> SharedStore {
    let values = root.join("values");
    for name in value_files(&values).difference(settled) {
        std::fs::remove_file(values.join(name)).unwrap();
    }
    let disk = FileStore::new(root, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    SharedStore::on_disk(Box::new(disk), values)
}

/// One step of a run of steps on two deployments' states, `a` and `b`, sharing one store.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A lazy run of `a` (0) or `b` (1) that changes its state.
    Lazy(usize),
    /// A strict run of `a` that changes its state.
    Strict,
    /// A strict run of `a` that changes nothing (a read).
    Read,
    /// The server's sync every second (`sync_logs`): each deployment's held head written.
    Tick,
}

const STEPS: [Step; 5] = [Step::Lazy(0), Step::Lazy(1), Step::Strict, Step::Read, Step::Tick];

/// **Guards:** what a state head on disk names is on disk, whatever runs, lazy and strict, came
/// before a power loss; a strict run never stands on a lazy one's writes of its own deployment:
/// once a strict run returns (`keep_state`), its deployment's head on disk is the newest it was
/// left, and its values are synced; it writes no other deployment's head (a strict route is strict
/// for its own writes only, the owner's rule); a lazy run's head isn't written until the sync
/// every second or a strict run of its deployment (`StateCell::hold_head`); a head a lazy run left
/// held never lands over a newer one a strict run wrote (`Head::write_now` drops it); and the sync
/// writes a held head only after the values it names are synced (`Head::flush_held`: `end_batch`
/// first). Every sequence of up to three steps of lazy and strict runs on two states and the sync.
///
/// **Why:** the owner's decision of 2026-12-09: a lazy handler's state reaches the disk within a
/// second of its answer, as its line does, so a crash may lose that second; a strict one's is on
/// disk before it answers, and nothing it stands on may be lost after.
///
/// **If it fails:** a strict run answered before what it began from was on disk (its own held head
/// or the journal's sync was missed), a strict run wrote another deployment's held head (it would
/// wait on that deployment's writes), a held head was written over a newer one, a head was written
/// before its values, or a lazy run's head was written at once. After a crash such a server
/// refuses to start that flow (its head names values the store doesn't have) or starts it from
/// an older state than a strict run answered from.
#[test]
fn a_strict_run_never_stands_on_a_lazy_ones_writes() {
    let mut sequences: Vec<Vec<Step>> = vec![vec![]];
    let mut all = Vec::new();
    for _ in 0..3 {
        sequences = sequences.iter().flat_map(|s| STEPS.iter().map(move |step| [s.clone(), vec![*step]].concat())).collect();
        all.extend(sequences.iter().cloned());
    }
    for steps in all {
        let root = PathBuf::from(unique_temp_path("lazy-saving"));
        let disk = FileStore::new(root.join("store"), crate::at_rest::store()).unwrap();
        let values = disk.values_dir();
        let store = SharedStore::on_disk(Box::new(disk), values);
        let heads = [root.join("heads").join("a"), root.join("heads").join("b")];
        let cells = [claims::StateCell::kept_at(State::new(), Some(heads[0].clone())), claims::StateCell::kept_at(State::new(), Some(heads[1].clone()))];
        // The model: each state as it was left, and the head the disk must hold for it.
        let mut live = [State::new(), State::new()];
        let mut on_disk: [Option<String>; 2] = [None, None];
        let mut left: BTreeMap<String, State> = BTreeMap::new();
        for (n, step) in steps.iter().enumerate() {
            let (cell, lazy, changes) = match step {
                Step::Lazy(c) => (*c, true, true),
                Step::Strict => (0, false, true),
                Step::Read => (0, false, false),
                Step::Tick => {
                    for c in &cells {
                        c.flush_head().unwrap();
                    }
                    on_disk = [0, 1].map(|c| (!live[c].is_empty()).then(|| crate::restore::snapshot_hash(&live[c]).unwrap()));
                    continue;
                }
            };
            let start = live[cell].clone();
            if changes {
                // A value of its own, and a collection-sized one, so a step puts a few values.
                live[cell].insert(format!("k{n}"), Value::Text(format!("step {n} of {steps:?}"))).unwrap();
                live[cell].insert("count".into(), Value::Number(n as f64)).unwrap();
            }
            let held = cells[cell].state.lock().unwrap();
            let mut run = FiredRun::nothing();
            run.start_state = Some(start);
            keep_state(&cells[cell], &mut run, &live[cell], &store, lazy);
            drop(held);
            assert!(run.error.is_none(), "{steps:?}, step {n}: {:?}", run.error);
            let hex = run.state_after.clone().unwrap();
            left.insert(hex.clone(), live[cell].clone());
            if !lazy {
                // Its own head (written, or the one held flushed), and no other deployment's.
                on_disk[cell] = (!live[cell].is_empty()).then(|| crate::restore::snapshot_hash(&live[cell]).unwrap());
            }
            for (c, head) in heads.iter().enumerate() {
                let there = crate::persist::read_state_head(head).unwrap();
                assert_eq!(there, on_disk[c], "{steps:?}, after step {n} ({step:?}): state {c}'s head on disk");
            }
        }
        // The power goes: each head on disk loads whole, as the state it names was left.
        drop(store);
        let again = after_a_power_loss(&root.join("store"), &BTreeSet::new());
        for (c, head) in heads.iter().enumerate() {
            if let Some(hex) = crate::persist::read_state_head(head).unwrap() {
                let loaded = crate::restore::load_snapshot(&hex, &again).unwrap_or_else(|e| panic!("{steps:?}: state {c}'s head doesn't load after a power loss: {e}"));
                assert_eq!(crate::restore::snapshot_hash(&loaded), crate::restore::snapshot_hash(&left[&hex]), "{steps:?}: state {c}");
            }
        }
        drop(again);
        let _ = std::fs::remove_dir_all(&root);
    }
}

fn flow_text(port: u16) -> String {
    format!(
        "import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"lazy-saving\", {{ deployment: {{ port: {port} }} }})\n\nroute.post(\"/lazy\", () => `lazy ${{++state.lazy}}`, {{ log: \"lazy\" }})\n\nroute.post(\"/strict\", () => `strict ${{++state.strict}}`)\n"
    )
}

/// The state a deployment's head on disk names, loaded.
fn head_state(state: &AppState, store: &SharedStore, slug: &str) -> Option<BTreeMap<String, f64>> {
    let hex = crate::persist::read_state_head(&state_head_for(&state.deployments_path, slug).unwrap()).unwrap()?;
    let loaded = crate::restore::load_snapshot(&hex, store).unwrap();
    Some(loaded.iter().filter_map(|(k, v)| match v {
        Value::Number(n) => Some((k.clone(), *n)),
        _ => None,
    }).collect())
}

fn counts(pairs: &[(&str, f64)]) -> Option<BTreeMap<String, f64>> {
    Some(pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect())
}

/// **Guards:** the level a route is logged at reaches its commit (`RunWaits::recorded_at` in
/// listeners.rs, `waits.lazy` into `keep_state`): a lazy route's state head isn't written as it
/// answers, the sync every second (`sync_logs`) writes it, and a strict route's run writes its own
/// and the lazy one's before it answers; after a power loss right after a strict run, the state
/// the server starts from holds every write before it, a lazy run's too.
///
/// **Why:** the wiring end to end, through a deployed flow: a route that loses its level on the
/// way saves strictly (slow, not wrong) or, worse, a strict one lazily.
///
/// **If it fails:** a route's run saves at another level than its line says, or the server's sync
/// doesn't write the state a lazy run left.
#[test]
fn a_lazy_routes_state_reaches_the_disk_with_the_sync_and_a_strict_ones_at_once() {
    let dir = unique_temp_path("lazy-route");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values.clone()), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow_text(8197));
    // As a server stopping leaves it: what is there now is synced, each value in its own file.
    state.store.settle_journal().unwrap();
    let settled = value_files(&values);
    let call = |path: &str| data_call(&state, &slug, "POST", path, "").1;

    assert_eq!(call("/lazy"), "lazy 1");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[]), "a lazy run's head isn't written as it answers: the one its deploy wrote");
    crate::recorder::sync_logs(&state.deployments).unwrap();
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("lazy", 1.0)]), "the sync writes it");

    assert_eq!(call("/lazy"), "lazy 2");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("lazy", 1.0)]), "held again");
    assert_eq!(call("/strict"), "strict 1");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("lazy", 2.0), ("strict", 1.0)]), "a strict run writes its own, after the lazy one's");

    assert_eq!(call("/lazy"), "lazy 3");
    assert_eq!(call("/strict"), "strict 2");
    // The power goes now: the state the next start reads holds every write before the strict run.
    let again = after_a_power_loss(Path::new(&dir), &settled);
    assert_eq!(head_state(&state, &again, &slug), counts(&[("lazy", 3.0), ("strict", 2.0)]), "after a power loss");
    drop(again);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** every place that starts a run decides how it saves, from the level its run is
/// logged at (`RunWaits::recorded_at`), and a run started where nothing decided saves strictly.
///
/// **Why:** a run's level is known only where it is started; one that missed it would save as the
/// default, which is strict and so safe, but a handler marked lazy would then not be as fast as it
/// says. A default of lazy would be worse: a strict handler's state lost to a crash.
///
/// **If it fails:** a file calls `fire_with_state` more often than it calls `recorded_at` (decide
/// the level there, as listeners.rs does), decides it by something other than the level its
/// permit logs the handler at (`permit.log_level`), or `RunWaits`' default isn't strict.
#[test]
fn every_place_that_starts_a_run_decides_how_it_saves() {
    assert!(!RunWaits::default().lazy && !RunWaits::default().unrecorded, "a run nothing decided is strict");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut starts = 0;
    for entry in std::fs::read_dir(&src).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".rs") || name == "tests.rs" || name == "firing.rs" {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).unwrap();
        let fired = text.matches("fire_with_state(").count();
        let decided = text.matches(".recorded_at(").count();
        starts += fired;
        assert!(decided >= fired, "{name} starts {fired} run(s) and decides how {decided} save: call `waits.recorded_at(level)` before each `fire_with_state`");
        // Each decides by the level its run is logged at: the permit's, for its handler.
        for (at, _) in text.match_indices(".recorded_at(") {
            let arg = &text[at + ".recorded_at(".len()..];
            let arg = &arg[..arg.find(')').unwrap_or(arg.len())];
            let by_permit = arg.starts_with("permit.log_level(")
                || (arg.chars().all(|c| c.is_alphanumeric() || c == '_') && text.contains(&format!("let {arg} = permit.log_level(")));
            assert!(by_permit, "{name}: a run's saving is decided by {arg:?}, not by the level the permit logs its handler at (`permit.log_level`)");
        }
    }
    assert!(starts >= 9, "the places that start runs weren't found ({starts})");
}

fn lost_flow_text(port: u16) -> String {
    format!(
        "import {{ flow, route }} from \"holon\"\nimport state from \"state\"\nimport news from \"channel:news\"\n\nflow(\"lost-runs\", {{ deployment: {{ port: {port} }} }})\n\nroute.post(\n  \"/lazy\",\n  () => {{\n    const n = ++state.n\n    news.send({{ n }})\n    return `lazy ${{n}}`\n  }},\n  {{ log: \"lazy\" }},\n)\n\nroute.post(\"/strict\", () => `strict ${{++state.n}}`)\n"
    )
}

/// A start after a stop that wasn't one: the deployments read back from disk as a server starting
/// reads them, and every step it takes with them (`made_ready`). What the stop left of each held
/// head is what the disk has: none of those not written.
fn start_after_a_kill(state: &AppState) {
    let mut loaded = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap();
    persist::made_ready(&mut loaded, &state.deployments_path, &state.secrets, &state.folders, false, &state.policy());
    *state.deployments.lock().unwrap() = loaded;
}

/// The events of `slug` that name lines lost, each as the seqs of the lines it names.
fn lost_said(state: &AppState, slug: &str) -> Vec<Vec<u64>> {
    let table = state.deployments.lock().unwrap();
    table[slug].events.entries().iter().filter(|e| !e.lost.is_empty()).map(|e| e.lost.iter().map(|l| l.seq).collect()).collect()
}

/// **Guards:** a start after a stop that wasn't one names, once, each lazy run whose line the stop
/// kept and whose state it lost (persist.rs's `lost_lines`, by the commit the head names), with
/// the head its deploy wrote (only lazy runs wrote: the state loaded is the empty one) and with a
/// run's (a strict run's, or the sync's); the state loaded is the one the head names; a channel's kept packs leave
/// out the lost runs' (channels.rs's `from_log`); a second start names none again; a stop that
/// lost none names none.
///
/// **Why:** the owner's rule (2026-12-09): a lazy run's state may be lost with its last second, but
/// nothing is sent or reported whose state isn't on disk, and a person reading the flow must see
/// which runs were lost, not take their lines for what happened.
///
/// **If it fails:** a lost run is taken as landed (its packs served again, nothing said), or a run
/// that landed is named lost, or the same runs are named at every start.
#[test]
fn a_start_names_the_lazy_runs_a_stop_lost_once_and_keeps_none_of_their_packs() {
    let dir = unique_temp_path("lost-runs");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8198));
    let call = |path: &str| data_call(&state, &slug, "POST", path, "").1;
    let packs = || state.deployments.lock().unwrap()[&slug].channels.kept("news", true).iter().map(|p| p.json.clone()).collect::<Vec<_>>();

    // Only lazy runs wrote, and the stop lost both: the head its deploy wrote, the empty state.
    assert_eq!((call("/lazy"), call("/lazy")), ("lazy 1".into(), "lazy 2".into()));
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0, 1]], "both named");
    // Its words say only what is so: both changed the state; none only read it, sent mail or
    // queue messages, or acted outside it.
    let what = state.deployments.lock().unwrap()[&slug].events.entries().iter().find(|e| !e.lost.is_empty()).unwrap().what.clone();
    // Of its runs, not its lazy handlers': a strict run whose head failed is named too.
    assert!(what.contains(" 2 of them changed its state") && !what.contains("changed nothing") && !what.contains("lazy") && !what.contains("mail or queue") && !what.contains("bound folders"), "{what}");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[]));
    assert!(packs().is_empty(), "no pack of a lost run kept: {:?}", packs());
    assert_eq!(call("/strict"), "strict 1", "it starts from the empty state");
    // Named once: a start after another kill, with nothing lost since, names none again.
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0, 1]]);

    // A head on disk: the sync writes one lazy run's, the next is lost.
    assert_eq!(call("/lazy"), "lazy 2");
    crate::recorder::sync_logs(&state.deployments).unwrap();
    assert_eq!(call("/lazy"), "lazy 3");
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0, 1], vec![4]], "only the run after the head");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("n", 2.0)]));
    assert_eq!(packs(), [r#"{"n":2}"#], "the landed run's pack kept, the lost one's not");
    assert_eq!(call("/lazy"), "lazy 3", "it starts from the state the head names");

    // The sync after the last lazy run: none lost, none said.
    crate::recorder::sync_logs(&state.deployments).unwrap();
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug).len(), 2, "nothing more named");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("n", 3.0)]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a lazy mail handler's run has its state and its line on disk before it returns
/// (inbox.rs, `firing::landed`), as the mailbox takes the message (noted seen, moved to its done
/// folder) as soon as it does, and never gives it again; a lazy route's waits for the sync.
///
/// **Why:** a queue's message is deleted and a feed's position moved only once their run's line
/// and state are down; a mail moved before them would be lost with its run's state by a crash,
/// never run again.
///
/// **If it fails:** a lazy mail run's head isn't written, or its line isn't synced, when the look
/// goes on to move its message.
#[test]
fn a_lazy_mail_runs_state_is_on_disk_before_its_message_is_taken() {
    let dir = std::env::temp_dir().join(format!("holon-lazy-mail-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let imap = imap::stand_in::start("remit", "s3cret", true);
    let env = dir.join(".env");
    std::fs::write(&env, format!("HOLON_SECRET_REMIT_IMAP=imap://remit:s3cret@127.0.0.1:{}\n", imap.port)).unwrap();
    let disk = FileStore::new(dir.join("store"), crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let mut state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&dir.join("deployments.json").to_string_lossy()));
    let sources = secret_sources::Sources::new(Some(env.clone())).unwrap();
    state.folders = Arc::new(folders::Folders::memory().with_mails(mails::Mails::memory().with_sources(sources)));
    let bind = serde_json::json!({ "name": "remit", "imap": "env:HOLON_SECRET_REMIT_IMAP", "verdict_from": "mx.acme.com" });
    assert_eq!(route(&state, &req("POST", "/admin/mails", serde_json::to_vec(&bind).unwrap())).status_code, 200);
    let text = "import { flow, on } from \"holon\"\nimport state from \"state\"\nimport remit from \"mail:remit\"\n\nflow(\"lazy-mail\", {})\n\non.mail(\n  remit,\n  (m) => {\n    state.n = (state.n ?? 0) + 1\n  },\n  { log: \"lazy\" },\n)\n";
    let slug = deploy_plain_text(&state, text);
    let message = |n: u32| holon_core::parse_json(&serde_json::json!({ "from": "a@acme.com", "name": "A", "to": ["ops@acme.com"], "cc": [], "subject": "s", "date": 0, "message_id": format!("<{n}@acme.com>"), "text": "hi", "attachments": [], "authenticated": true, "verdict": "pass" }).to_string()).unwrap();
    for n in 1..=2 {
        assert!(inbox::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, "remit", message(n)));
        // No sync between: what the look finds once the run returns.
        assert_eq!(head_state(&state, &state.store, &slug), counts(&[("n", n as f64)]), "mail {n}: its state is on disk");
        let log = Arc::clone(&state.deployments.lock().unwrap()[&slug].log);
        assert_eq!(log.synced(), log.next_seq(), "mail {n}: its line is synced");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** one "can't keep" condition per deployment (claims.rs's `cant_keep`): set by any try
/// to put its state on disk that fails, the journal's commit (here a new segment that can't be
/// made: its folder is a file) or the head's write (its path a folder); while it holds, a lazy run
/// saves as a strict one does and fails as one does (`keep_state`); the head the runs before it
/// left stays held, and the tick tries it again; the admin's warnings say it once while it holds
/// (storage.rs's `CANT_KEEP`), and it ends with the first try that goes through.
///
/// **Why:** a lazy run never tried the disk itself: while the journal's new segment or the head
/// couldn't be written, every lazy run answered 200 and what was held in memory only grew (review
/// F1, F2).
///
/// **If it fails:** the step named: a lazy run answered as saved while nothing can reach the disk,
/// a held head dropped, a warning missing or left after it mended, or a lazy run left strict.
#[test]
fn a_deployment_that_cant_keep_its_state_saves_its_lazy_runs_strictly_until_it_can() {
    for blocked in ["the journal", "the head"] {
        let dir = unique_temp_path("cant-keep");
        let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
        let values = disk.values_dir();
        let state = test_state_in(SharedStore::on_disk(Box::new(disk), values.clone()), Place::parse(&format!("{dir}.deployments.json")));
        let slug = deploy_plain_text(&state, &flow_text(8195));
        let call = |path: &str| {
            let (status, said, _) = data_call(&state, &slug, "POST", path, "");
            (status, said)
        };
        let warned = || crate::storage::warnings(&state).iter().any(|w| w.key == format!("keep:{slug}"));
        let head = state_head_for(&state.deployments_path, &slug).unwrap();
        let in_the_way = match blocked {
            "the journal" => {
                state.store.settle_journal().unwrap();
                let journal = std::path::Path::new(&values).join("journal");
                let _ = std::fs::remove_dir_all(&journal);
                std::fs::write(&journal, b"in the way").unwrap();
                journal
            }
            _ => {
                std::fs::remove_file(&head).unwrap();
                std::fs::create_dir_all(head.join("in-the-way")).unwrap();
                head.clone()
            }
        };
        assert_eq!(call("/lazy"), (200, "lazy 1".to_string()), "{blocked}: answered before it is known");
        let failed = crate::recorder::sync_logs(&state.deployments).expect_err("the tick's try fails");
        // In the owner's words (settled 2026-12-11), exactly, what follows the colon the cause.
        assert!(failed.starts_with("what a lazy run saved couldn't be kept, so its run record isn't safely on disk yet: "), "{blocked}: {failed}");
        assert!(warned(), "{blocked}: the admin's warnings say it");
        // The head the run before left stays held: the tick tries it again (none held, it would
        // have nothing to fail at).
        assert!(crate::recorder::sync_logs(&state.deployments).is_err(), "{blocked}: the held head tried again");
        let (status, said) = call("/lazy");
        assert_eq!(status, 500, "{blocked}: a lazy run fails as a strict one does: {said}");

        // Mended: the first try that goes through ends it, its warning with it, and lazy runs
        // save lazily again.
        match blocked {
            "the journal" => std::fs::remove_file(&in_the_way).unwrap(),
            _ => std::fs::remove_dir_all(&in_the_way).unwrap(),
        }
        assert_eq!(call("/lazy").0, 200, "{blocked}: mended");
        assert!(!warned(), "{blocked}: no longer warned of");
        assert_eq!(head_state(&state, &state.store, &slug).and_then(|s| s.get("lazy").copied()), Some(3.0), "{blocked}: saved as a strict run, its head written, the held one's write in it");
        assert_eq!(call("/lazy").0, 200);
        assert_eq!(head_state(&state, &state.store, &slug).and_then(|s| s.get("lazy").copied()), Some(3.0), "{blocked}: lazily again: its head held");
        crate::recorder::sync_logs(&state.deployments).unwrap();
        assert_eq!(head_state(&state, &state.store, &slug).and_then(|s| s.get("lazy").copied()), Some(4.0), "{blocked}: written by the tick");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// One step of the class test's walk (`after_any_stop_nothing_whose_state_isnt_on_disk_was_sent_answered_or_said`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Walk {
    /// A lazy route of the keeper: its state, a pack on its channel, a message to its queue.
    Lazy,
    /// A strict route of the keeper that writes its state.
    Strict,
    /// A strict route of the keeper that only reads it.
    Read,
    /// A strict route of the stateless caller that runs the keeper's lazy action (which writes the
    /// keeper's state and sends a message to its queue).
    Call,
    /// The server's sync every second.
    Tick,
}

/// How the server stops at the end of a walk.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    /// A kill: what was written stays, what was held in memory is gone (the heads held, and the
    /// values put and not synced: the store is opened again from its folder); the next start is
    /// told the stop wasn't one.
    Kill,
    /// The power goes: a kill, and what was written and not synced is gone too: each run log is
    /// cut back to the lines synced (`LogCell::synced`).
    PowerLoss,
    /// The stop's own: `sync_to_disk`, then a start told it was clean.
    Clean,
}

const WALK: [Walk; 5] = [Walk::Lazy, Walk::Strict, Walk::Read, Walk::Call, Walk::Tick];

fn keeper_text(port: u16) -> String {
    [
        "import { action, flow, route } from \"holon\"",
        "import state from \"state\"",
        "import news from \"channel:news\"",
        "import out from \"queue:out\"",
        "",
        &format!("flow(\"keeper\", {{ deployment: {{ port: {port} }} }})"),
        "",
        "route.post(",
        "  \"/lazy\",",
        "  () => {",
        "    const n = ++state.n",
        "    news.send({ n })",
        "    out.send({ data: { n } })",
        "    return n",
        "  },",
        "  { log: \"lazy\" },",
        ")",
        "",
        "route.post(\"/strict\", () => ++state.n)",
        "",
        "route.post(\"/read\", () => state.n ?? 0)",
        "",
        "export const bump = action(",
        "  () => {",
        "    const n = ++state.n",
        "    out.send({ data: { n } })",
        "    return n",
        "  },",
        "  { log: \"lazy\" },",
        ")",
        "",
    ]
    .join("\n")
}

/// A caller with a state of its own: its strict route writes it, then runs the keeper's action.
fn caller_text(port: u16) -> String {
    [
        "import { flow, route } from \"holon\"",
        "import state from \"state\"",
        "import { bump } from \"flow:keeper\"",
        "",
        &format!("flow(\"caller\", {{ deployment: {{ port: {port} }} }})"),
        "",
        "route.post(\"/call\", async () => {",
        "  state.calls = (state.calls ?? 0) + 1",
        "  const r = await bump()",
        "  return r.answer",
        "})",
        "",
    ]
    .join("\n")
}

/// The class test's server: an on-disk store, deployments file and queue spool, its queue bound to
/// a stand-in, the two flows deployed.
struct Walker {
    dir: PathBuf,
    state: AppState,
    sqs: sqs::stand_in::StandIn,
    queues_file: String,
    env: PathBuf,
}

impl Walker {
    fn start() -> Walker {
        let dir = std::env::temp_dir().join(format!("holon-lazy-walk-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let sqs = sqs::stand_in::StandIn::start();
        sqs.make("outbox");
        let env = dir.join(".env");
        std::fs::write(&env, format!("HOLON_SECRET_OUT_URL={}\n", sqs.url("outbox"))).unwrap();
        let disk = FileStore::new(dir.join("store"), crate::at_rest::store()).unwrap();
        let values = disk.values_dir();
        let mut state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&dir.join("deployments.json").to_string_lossy()));
        *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
        let queues_file = dir.join("queues.json").to_string_lossy().into_owned();
        state.folders = walk_folders(&queues_file, &env);
        let walker = Walker { dir, state, sqs, queues_file, env };
        walker.state.folders.queues.serve(Arc::clone(&walker.state.deployments));
        let bind = serde_json::json!({ "name": "out", "url": "env:HOLON_SECRET_OUT_URL" });
        assert_eq!(route(&walker.state, &req("POST", "/admin/queues", serde_json::to_vec(&bind).unwrap())).status_code, 200);
        deploy_text(&walker.state, &keeper_text(8199), "127.0.0.1");
        deploy_text(&walker.state, &caller_text(8200), "127.0.0.1");
        walker
    }

    /// The server starts again after `stop`.
    fn start_again(&mut self, stop: Stop) {
        let state = &mut self.state;
        if stop == Stop::Clean {
            crate::sync_to_disk(&state.deployments, &state.deployments_path).unwrap();
        }
        // What the old server sent is out, so the new one finds only what it never let go.
        let spool = Path::new(&self.queues_file).with_file_name("queue-spool");
        eventually("the old server's released messages delivered", || std::fs::read_dir(&spool).map_or(true, |d| d.flatten().all(|f| !crate::spools::is_landed(&f.path()))));
        if stop != Stop::Clean {
            // The power goes: each log keeps only the lines synced.
            if stop == Stop::PowerLoss {
                for (slug, dep) in state.deployments.lock().unwrap().iter() {
                    let (next, synced) = (dep.log.next_seq(), dep.log.synced());
                    let Some(file) = crate::recorder::file_for(&state.deployments_path, slug) else { continue };
                    let Ok(text) = std::fs::read_to_string(&file) else { continue };
                    let lines: Vec<&str> = text.lines().collect();
                    let keep = lines.len().saturating_sub((next - synced) as usize);
                    std::fs::write(&file, lines[..keep].iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
                }
            }
            // Memory goes: the old server's deployments, and its store with the values it put
            // and didn't sync; the store is opened again from its folder.
            drop(std::mem::take(&mut *state.deployments.lock().unwrap()));
            let disk = FileStore::new(self.dir.join("store"), crate::at_rest::store()).unwrap();
            let values = disk.values_dir();
            state.store = SharedStore::on_disk(Box::new(disk), values);
            state.store.1.connect(Arc::clone(&state.deployments), state.deployments_path.clone());
        }
        state.folders = walk_folders(&self.queues_file, &self.env);
        let mut loaded = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap();
        persist::made_ready(&mut loaded, &state.deployments_path, &state.secrets, &state.folders, stop == Stop::Clean, &state.policy());
        *state.deployments.lock().unwrap() = loaded;
        state.folders.queues.serve(Arc::clone(&state.deployments));
    }

    fn delivered(&self) -> Vec<f64> {
        self.sqs.messages("outbox").iter().map(|m| serde_json::from_str::<serde_json::Value>(&m.body).unwrap()["n"].as_f64().unwrap()).collect()
    }

    fn packs(&self) -> Vec<f64> {
        self.state.deployments.lock().unwrap()["keeper"].channels.kept("news", true).iter().map(|p| serde_json::from_str::<serde_json::Value>(&p.json).unwrap()["n"].as_f64().unwrap()).collect()
    }

    fn keeper_next_seq(&self) -> u64 {
        self.state.deployments.lock().unwrap()["keeper"].log.next_seq()
    }
}

/// The class test server's folders as a start opens them: its queues read from their file, their
/// spool beside it.
fn walk_folders(queues_file: &str, env: &Path) -> Arc<folders::Folders> {
    let sources = secret_sources::Sources::new(Some(env.to_path_buf())).unwrap();
    let queues = queues::Queues::open(queues_file).unwrap().with_sources(sources).with_retry([Duration::from_millis(50); 4], Duration::from_secs(60));
    Arc::new(folders::Folders::memory().with_queues(queues))
}

/// What the class test expects of the keeper: its state as the runs left it, the state its head
/// on disk names, its lazy runs not yet on disk (each: its seq, its `n`, whether it sent a pack),
/// what its queue and channel let go of, and the runs each start named lost.
#[derive(Debug, Default)]
struct Kept {
    live: f64,
    disk: Option<f64>,
    pending: Vec<(u64, f64, bool)>,
    delivered: Vec<f64>,
    packs: Vec<f64>,
    lost: Vec<Vec<u64>>,
}

impl Kept {
    /// The keeper's state is on disk as it is now: what was held lands, and what it sent goes.
    fn lands(&mut self) {
        if !self.pending.is_empty() {
            self.disk = Some(self.live);
        }
        for (_, n, pack) in self.pending.drain(..) {
            self.delivered.push(n);
            if pack {
                self.packs.push(n);
            }
        }
    }
}

/// **Guards:** after any stop, nothing was sent, answered strict, or said whose state isn't on
/// disk. A walk of steps on two deployments, a keeper with a state (a lazy route that writes,
/// sends on its channel and to its queue; a strict route that writes; a strict one that reads; a
/// lazy action that writes and sends) and a stateless caller whose strict route runs the keeper's
/// action, with the server's sync between; then a kill (what is written stays, every head held is
/// lost) or a clean stop, and a start. Every walk of up to two steps, and some of three, each
/// ending in each stop, one after another on one server:
/// - a strict run of the keeper answers with its state on disk, a lazy one's it began from
///   included (`keep_state`, `log_run`'s strict arm);
/// - a strict run of the caller writes none of the keeper's: it doesn't wait on another
///   deployment (a strict route is strict for its own writes only, the owner's rule);
/// - the sync writes each held head before letting go of what its runs sent (`sync_logs`), and the
///   stop's sync too (`sync_to_disk`);
/// - after a kill, the start loads the state the head names, names exactly the lazy runs whose
///   state didn't land, once (`persist::lost_lines`), removes their queue messages unsent
///   (`KeptRuns::lost`) and keeps none of their packs (`Channels::from_log`); after a clean stop,
///   none is lost.
///
/// **Why:** the owner's rule (2026-12-09): "lazy savings go with the lazy routes"; a strict route
/// saves only its own flow's data; a lazy run may lose its last second, but nothing goes out, or is
/// answered as kept, on a state the disk doesn't have.
///
/// **If it fails:** the step and the walk name where: a strict answer on a state not on disk, a
/// strict caller flushing (waiting on) the keeper, a message or pack of a run whose state was
/// lost sent or kept, a lost run not named or one that landed named, or a state loaded other than
/// the one the disk holds.
#[test]
fn after_any_stop_nothing_whose_state_isnt_on_disk_was_sent_answered_or_said() {
    let mut walks: Vec<Vec<Walk>> = WALK.iter().map(|w| vec![*w]).collect();
    walks.extend(WALK.iter().flat_map(|a| WALK.iter().map(move |b| vec![*a, *b])));
    walks.extend([vec![Walk::Lazy, Walk::Tick, Walk::Lazy], vec![Walk::Call, Walk::Read, Walk::Call], vec![Walk::Lazy, Walk::Call, Walk::Strict], vec![Walk::Tick, Walk::Lazy, Walk::Call]]);
    let mut w = Walker::start();
    let mut kept = Kept::default();
    for walk in &walks {
        for stop in [Stop::Kill, Stop::PowerLoss, Stop::Clean] {
            let at = format!("{walk:?} then {stop:?}");
            for (i, step) in walk.iter().enumerate() {
                let at = format!("{at}, step {i} ({step:?})");
                let seq = w.keeper_next_seq();
                let call = |slug: &str, path: &str| {
                    let (status, body, _) = data_call(&w.state, slug, "POST", path, "");
                    assert_eq!(status, 200, "{at}: {body}");
                    body
                };
                match step {
                    Walk::Lazy => {
                        kept.live += 1.0;
                        assert_eq!(call("keeper", "/lazy"), format!("{}", kept.live), "{at}");
                        kept.pending.push((seq, kept.live, true));
                    }
                    Walk::Call => {
                        kept.live += 1.0;
                        assert_eq!(call("caller", "/call"), format!("{}", kept.live), "{at}");
                        kept.pending.push((seq, kept.live, false));
                    }
                    Walk::Strict => {
                        kept.live += 1.0;
                        assert_eq!(call("keeper", "/strict"), format!("{}", kept.live), "{at}");
                        kept.lands();
                        kept.disk = Some(kept.live);
                    }
                    Walk::Read => {
                        assert_eq!(call("keeper", "/read"), format!("{}", kept.live), "{at}");
                        kept.lands();
                    }
                    Walk::Tick => {
                        crate::recorder::sync_logs(&w.state.deployments).unwrap();
                        kept.lands();
                    }
                }
                assert_eq!(head_state(&w.state, &w.state.store, "keeper").and_then(|s| s.get("n").copied()), kept.disk, "{at}: the keeper's head on disk");
                let delivered = kept.delivered.clone();
                eventually(&format!("{at}: what was let go delivered"), || w.delivered().len() >= delivered.len());
            }
            w.start_again(stop);
            match stop {
                Stop::Kill => {
                    let lost: Vec<u64> = kept.pending.drain(..).map(|(seq, ..)| seq).collect();
                    if !lost.is_empty() {
                        kept.lost.push(lost);
                    }
                    kept.live = kept.disk.unwrap_or(0.0);
                }
                // The lines of the runs whose state didn't land were never synced: gone with
                // them, nothing names them, and what they sent never goes.
                Stop::PowerLoss => {
                    kept.pending.clear();
                    kept.live = kept.disk.unwrap_or(0.0);
                }
                Stop::Clean => kept.lands(),
            }
            assert_eq!(head_state(&w.state, &w.state.store, "keeper").and_then(|s| s.get("n").copied()), kept.disk, "{at}: the state loaded");
            assert_eq!(lost_said(&w.state, "keeper"), kept.lost, "{at}: the runs said lost");
            assert_eq!(w.packs(), kept.packs, "{at}: the packs kept");
            // What the new server found in its spool is sent or removed before it is compared.
            let spool = Path::new(&w.queues_file).with_file_name("queue-spool");
            eventually(&format!("{at}: the spool emptied"), || std::fs::read_dir(&spool).map_or(true, |d| d.count() == 0));
            assert_eq!(w.delivered(), kept.delivered, "{at}: the messages sent");
        }
    }
    let _ = std::fs::remove_dir_all(&w.dir);
}

/// **Guards:** the head a lazy run left held (`StateCell::hold_head`): listed for the sweep to spare
/// while held (`head_names`); kept when its write fails, and written by the next flush; replaced
/// by a state put in place (`StateCell::keep`, a restore's or a session's), whose head names the
/// commit it counted; dropped, and its file removed, when the deployment is (`retire`), and none
/// held after. Each head written names its commit (`persist::read_head`).
///
/// **Why:** each is a way a head held could be lost, outlive its deployment, land over a newer
/// state, or name values a sweep removed: a start would then load a state no run left, or refuse.
///
/// **If it fails:** the step named: a held head the sweep doesn't see, one dropped by a failed
/// write, one written over a state put in place, or one a removed deployment wrote.
#[test]
fn a_held_head_is_spared_kept_through_a_failed_write_and_dropped_by_keep_or_retire() {
    let root = PathBuf::from(unique_temp_path("held-head"));
    let disk = FileStore::new(root.join("store"), crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let store = SharedStore::on_disk(Box::new(disk), values);
    let path = root.join("heads").join("a");
    let cell = claims::StateCell::kept_at(State::new(), Some(path.clone()));
    let (one, two) = ("11".repeat(32), "22".repeat(32));
    let commit = || crate::persist::read_head(&path).unwrap().map(|h| (h.hex, h.commit.map(|c| (c.cell == cell.id, c.n))));

    cell.hold_head(&one, 1, &store).unwrap();
    assert_eq!(cell.head_names().unwrap(), std::slice::from_ref(&one), "held: the sweep spares it");
    assert_eq!(commit(), None, "held, not written");

    // Its write fails (where the file goes is a folder): it stays held, and the next flush writes it.
    std::fs::create_dir_all(path.join("in-the-way")).unwrap();
    assert!(cell.flush_head().is_err(), "the write failed");
    std::fs::remove_dir_all(&path).unwrap();
    cell.flush_head().unwrap();
    assert_eq!(commit(), Some((one.clone(), Some((true, 1)))), "kept through the failure, written with its commit");

    // A state put in place replaces the one held.
    cell.hold_head(&two, 2, &store).unwrap();
    let mut put = State::new();
    put.insert("restored".into(), Value::Number(1.0)).unwrap();
    {
        let _live = cell.state.lock().unwrap();
        cell.keep(&put, &store);
    }
    let kept = crate::restore::snapshot_hash(&put).unwrap();
    assert_eq!(commit(), Some((kept.clone(), Some((true, 1)))), "the state put in place, its commit counted");
    cell.flush_head().unwrap();
    assert_eq!(commit(), Some((kept, Some((true, 1)))), "the head held before it isn't written after it");

    // Removed: its head goes, none held is written, none is held again.
    cell.hold_head(&two, 3, &store).unwrap();
    cell.retire();
    assert!(!path.exists());
    cell.flush_head().unwrap();
    assert!(!path.exists(), "a removed deployment's held head written");
    assert!(cell.hold_head(&two, 4, &store).is_err());
    drop(store);
    let _ = std::fs::remove_dir_all(&root);
}

/// **Guards:** the rule a start names lost lines by (`persist::lost_by_head`), row by row: a line
/// is lost by its own commit against the head's, never by its place in the log nor by its run; and
/// what a start does with what such a line spooled (`spools::unmarked`).
///
/// **Why:** a line is pushed after its commit with the state's lock let go, so two runs can push
/// out of commit order, and a waiting run's parts share its id: by place, a lazy line pushed
/// before the strict line its head is passed as landed and its sends went out; by run, a part that
/// landed lost its packs with a later one. A restore's head, put after runs of its state, is no
/// loss.
///
/// **If it fails:** the row named: a line whose state isn't on disk taken as landed, or one that
/// landed named lost, or a lost line's mail sent, or removed while the event naming it isn't on
/// disk.
#[test]
fn which_lines_are_lost_is_told_by_their_commit_against_the_heads() {
    use crate::events::LostWhy::{self, AfterHead, LaterState};
    use crate::spools::AtStart;
    let head = |cell: &str, n: u64, from: u64| persist::HeadCommit { cell: cell.into(), n, from };
    // Each line: its seq, its state's id, its commit number, the state it left ("H": the head's).
    type Line = (u64, &'static str, u64, &'static str);
    // Each row: what it is, the head, the lines, and the lines named lost with why.
    type Row = (&'static str, persist::HeadCommit, Vec<Line>, Vec<(u64, LostWhy)>);
    let rows: Vec<Row> = vec![
        ("out of order: a lazy line pushed before the strict line the head is", head("A", 5, 0), vec![(10, "A", 4, "s4"), (11, "A", 6, "s6"), (12, "A", 5, "H")], vec![(11, AfterHead)]),
        ("two parts of one run: the first landed, the second after the head", head("A", 3, 0), vec![(1, "A", 2, "s2"), (2, "A", 3, "H"), (3, "A", 4, "s4")], vec![(3, AfterHead)]),
        ("a restore's head, put after runs of its state: they landed", head("A", 4, 0), vec![(1, "A", 1, "s1"), (2, "A", 2, "s2"), (3, "A", 3, "s3")], vec![]),
        ("a restore's head, a lazy line after it", head("A", 4, 0), vec![(1, "A", 3, "s3"), (2, "A", 5, "s5")], vec![(2, AfterHead)]),
        ("a line after the head that left the head's state lost nothing", head("A", 2, 0), vec![(5, "A", 3, "H")], vec![]),
        ("a trimmed log: none of the head's state's lines left, a later state's are", head("A", 7, 20), vec![(25, "B", 1, "b1"), (26, "B", 2, "b2")], vec![(25, LaterState), (26, LaterState)]),
        ("an earlier state's lines come before the head's state was made", head("B", 1, 20), vec![(18, "A", 9, "a9"), (19, "A", 10, "a10"), (21, "B", 1, "H"), (22, "B", 2, "b2")], vec![(22, AfterHead)]),
        ("the head a deploy wrote (commit 0, no line of its own), a later start's lines", head("A", 0, 0), vec![(0, "A", 1, "a1"), (1, "B", 1, "b1")], vec![(0, AfterHead), (1, LaterState)]),
        ("a later state's first line, alone, sitting exactly where its state began", head("A", 3, 10), vec![(10, "B", 1, "b1")], vec![(10, LaterState)]),
        ("a head a start's own run wrote, none of its lines kept, an earlier state's after it", head("B", 1, 9), vec![(7, "A", 3, "a3"), (8, "A", 4, "a4")], vec![]),
    ];
    for (row, at, lines, lost) in rows {
        let found: Vec<(u64, LostWhy)> = lines
            .iter()
            .filter_map(|&(seq, cell, n, left)| {
                let left = if left == "H" { "hex" } else { left };
                persist::lost_by_head(&at, "hex", seq, cell, n, Some(left)).map(|why| (seq, why))
            })
            .collect();
        assert_eq!(found, lost, "{row}");
    }

    // What a line spooled: by its commit, whatever its run's other lines say.
    let kept = crate::recorder::KeptRuns { runs: BTreeMap::from([("r".to_string(), true)]), lost: [("A".to_string(), 4)].into(), ..Default::default() };
    let at = |kept: &crate::recorder::KeptRuns, n: u64| match crate::spools::unmarked(kept, "r", Some(&("A".to_string(), n))) {
        AtStart::Send => "send",
        AtStart::Remove => "remove",
        AtStart::Keep(_) => "keep",
    };
    assert_eq!((at(&kept, 3), at(&kept, 4)), ("send", "remove"), "a landed part's sent, the lost part's removed");
}

/// **Guards:** a start judges a deployment's lines at every start, a clean one too (a deployment
/// held at the start before is judged at the one that loads it), names nothing by a head with its
/// hash alone (an older build's) and says that once, and names nothing with no head (one a person
/// moved aside, or a deployment an older build made: it starts empty) and says that once.
///
/// **Why:** judged only after a crash, a deployment held through the crash's start and loaded at a
/// clean one never had its lost lines named, and their mail went out; with no head every line that
/// ever committed would be named.
///
/// **If it fails:** the step named.
#[test]
fn a_start_judges_lines_at_every_start_and_names_nothing_it_cant_tell() {
    let dir = unique_temp_path("judged");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8196));
    let call = |path: &str| data_call(&state, &slug, "POST", path, "").1;
    let start = |clean: bool| {
        let mut loaded = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap();
        persist::made_ready(&mut loaded, &state.deployments_path, &state.secrets, &state.folders, clean, &state.policy());
        *state.deployments.lock().unwrap() = loaded;
    };
    let cant_tell = || state.deployments.lock().unwrap()[&slug].events.entries().iter().filter(|e| e.what.starts_with(persist::CANT_TELL)).count();

    // A clean start finds the line whose head was never written.
    assert_eq!(call("/lazy"), "lazy 1");
    start(true);
    assert_eq!(lost_said(&state, &slug), [vec![0]], "judged at a clean start");
    // The runs listing marks it, and `holon verify` reads the same list: not checked as what it
    // left, nor the run after as where it began.
    assert_eq!(call("/strict"), "strict 1");
    let page = body_json(route(&state, &req("GET", &format!("/deployments/{slug}/log/heads"), vec![])));
    assert_eq!(page["lost"]["0"]["why"], "after_head", "the listing marks it: {page}");
    assert!(page["lost"].get("1").is_none(), "the strict run after it isn't marked");
    // `holon mcp`'s explain says it first.
    struct Open<'a>(&'a AppState);
    impl crate::mcp::Api for Open<'_> {
        fn server(&self) -> String {
            "the test server".into()
        }
        fn send(&self, method: &str, path: &str, body: Option<crate::mcp::Body>) -> Result<(u16, Vec<u8>), String> {
            let bytes = body.map(|b| match b {
                crate::mcp::Body::Json(v) => serde_json::to_vec(&v).unwrap(),
                crate::mcp::Body::Bytes(b) => b,
            });
            let response = route(self.0, &req(method, path, bytes.unwrap_or_default()));
            Ok((response.status_code, body_bytes(response)))
        }
    }
    let connect = || -> Result<Box<dyn crate::mcp::Api + '_>, String> { Ok(Box::new(Open(&state))) };
    let explained = crate::mcp::call_tool("explain", &serde_json::json!({ "slug": slug, "run": 0 }), &connect, &crate::mcp::Ctx::default()).unwrap();
    assert!(explained.starts_with(&format!("Run 0: {}.", crate::deploy::lost_said(crate::events::LostWhy::AfterHead))), "explain: {explained}");
    let export: crate::verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
    let report = crate::verify::check(&export, None, &BTreeMap::new());
    let text = crate::verify::describe(&report, None);
    let states = report.states.as_ref().unwrap();
    assert_eq!(states.unchecked.get(crate::verify::LOST_AT_START), Some(&vec![0]), "{text}");
    assert_eq!(states.unchecked.get(crate::verify::AFTER_LOST), Some(&vec![1]), "{text}");
    // In the owner's words (settled 2026-12-11; each said as "Failed to check where …", 2026-12-27),
    // exactly, as verify says them.
    for said in [
        "  Failed to check what run 0 left: the state it saved didn't reach the disk before the server stopped; the next start recorded this in the flow's timeline\n",
        "  Failed to check where run 1 began: from the state on disk, after an earlier run whose saved state didn't reach the disk; the next start recorded this in the flow's timeline\n",
    ] {
        assert!(text.contains(said), "verify says {said:?}: {text}");
    }
    assert!(report.ok(), "{text}");

    // A head with its hash alone: none named, said once.
    assert_eq!(call("/lazy"), "lazy 2");
    let path = state_head_for(&state.deployments_path, &slug).unwrap();
    let hex = persist::read_state_head(&path).unwrap().unwrap();
    persist::write_state_head(&path, &hex).unwrap();
    start(false);
    start(false);
    assert_eq!((lost_said(&state, &slug).len(), cant_tell()), (1, 1), "none named by a hash alone, said once");
    // In the owner's words (settled 2026-12-11), exactly.
    let said = |n: usize| state.deployments.lock().unwrap()[&slug].events.entries().iter().filter(|e| e.what.starts_with(persist::CANT_TELL)).nth(n).map(|e| e.what.clone());
    assert_eq!(
        said(0).as_deref(),
        Some("started again, but it can't be told which runs' saved changes reached the disk: its saved state was written by an older version of Holon, which didn't record which run saved it")
    );

    // No head (moved aside): none named, said once.
    assert_eq!(call("/lazy"), "lazy 2");
    std::fs::remove_file(&path).unwrap();
    start(false);
    start(false);
    assert_eq!((lost_said(&state, &slug).len(), cant_tell()), (1, 2), "none named with no head, said once");
    assert_eq!(
        said(1).as_deref(),
        Some("started again, but it can't be told which runs' saved changes reached the disk: no saved state was found for it (it was moved away, or its runs never saved any), so it starts with an empty state")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a line a start named lost is known by its commit wherever it is read (the channels'
/// kept packs, the runs listing, `holon verify`, the next start's said list), never by its seq.
///
/// **Why:** a power loss after a start named a line can drop the line itself from the log (the
/// start syncs its events, not the log), and the log gives its seq again to the next run; read by
/// seq, that run would be marked lost, its packs dropped, and itself never judged.
///
/// **If it fails:** the reader named lets the new run's seq stand for the lost line.
#[test]
fn a_line_named_lost_is_known_by_its_commit_not_a_seq_a_new_run_may_reuse() {
    let dir = unique_temp_path("reused-seq");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8197));
    let call = |path: &str| data_call(&state, &slug, "POST", path, "").1;

    // Line 0 is named lost; then the log loses it (its tail, at a power loss).
    assert_eq!(call("/lazy"), "lazy 1");
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0]]);
    let log = crate::recorder::file_for(&state.deployments_path, &slug).unwrap();
    let lose_the_tail = || {
        std::fs::write(&log, b"").unwrap();
        start_after_a_kill(&state);
    };
    lose_the_tail();

    // A new run takes seq 0 and is lost too: the said list doesn't hide it.
    assert_eq!(call("/lazy"), "lazy 1");
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0], vec![0]], "the said list: the new line 0 is named");
    lose_the_tail();

    // A new run takes seq 0 again, and lands (the strict run after it writes its head).
    assert_eq!(call("/lazy"), "lazy 1");
    assert_eq!(call("/strict"), "strict 2");
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), [vec![0], vec![0]], "the new line 0 isn't named");
    let packs = state.deployments.lock().unwrap()[&slug].channels.kept("news", true).len();
    assert_eq!(packs, 1, "channels: the new line 0's pack is kept");
    let page = body_json(route(&state, &req("GET", &format!("/deployments/{slug}/log/heads"), vec![])));
    assert!(page.get("lost").is_none(), "the listing marks none: {page}");
    let export: crate::verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
    let report = crate::verify::check(&export, None, &BTreeMap::new());
    let text = crate::verify::describe(&report, None);
    assert!(!report.states.as_ref().unwrap().unchecked.contains_key(crate::verify::LOST_AT_START), "verify: {text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a start that names lines lost and can't write that to the deployment's events holds
/// the deployment (persist.rs's `made_ready`, as one whose events can't be read is held): nothing of
/// it runs, what its runs spooled is kept unsent (its log set aside, as a held one's is), and the
/// next start whose events can be written names the same lines.
///
/// **Why:** carried on unheld, its runs would write a head of its new state within a second; a
/// crash then, before the event reached the disk, and the next start would judge the old lines by
/// that head as earlier than it, not lost, and send what they spooled.
///
/// **If it fails:** the step named.
#[test]
fn a_start_that_cant_write_the_lines_it_names_lost_holds_the_deployment() {
    let dir = unique_temp_path("unsaid");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8198));
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 1");
    let events = crate::recorder::file_for(&state.deployments_path, &slug).unwrap().with_extension("events.jsonl");
    let writable = |yes: bool| {
        let mut perms = std::fs::metadata(&events).unwrap().permissions();
        perms.set_readonly(!yes);
        std::fs::set_permissions(&events, perms).unwrap();
    };

    writable(false);
    start_after_a_kill(&state);
    {
        let table = state.deployments.lock().unwrap();
        let dep = &table[&slug];
        let held = dep.held.as_ref().expect("held: its events can't be written");
        // In the owner's words (settled 2026-12-11), exactly, the error between the brackets.
        let folder = events.parent().unwrap().display().to_string();
        let error = held.why.split_once(" lost (").and_then(|(_, rest)| rest.split_once("); nothing")).map(|(e, _)| e.to_string()).unwrap_or_default();
        assert!(error.starts_with("event ") && error.ends_with("'s line couldn't be written"), "the error: {}", held.why);
        assert_eq!(
            held.why,
            format!(
                "Paused: it couldn't write to this flow's timeline which of its runs were lost ({error}); nothing of the flow is removed. Holon will not read or write anything of \"{slug}\" until this is fixed. To fix it, free some room on the disk that holds {folder}, or make that folder writable again, and restart the server. To remove it instead, run: holon remove {slug}"
            )
        );
        assert!(dep.log.kept_runs().unread.is_some(), "its spool items are kept: its log isn't read");
    }
    writable(true);
    start_after_a_kill(&state);
    assert!(state.deployments.lock().unwrap()[&slug].held.is_none(), "loaded once its events can be written");
    assert_eq!(lost_said(&state, &slug), [vec![0]], "the same line named at the next start");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A flow whose lazy action `w` reads the count, waits for the event `ok`, then writes one more
/// than it read; `/inc` adds one lazily, `/strict` strictly.
fn parks_text(port: u16) -> String {
    format!(
        "import {{ action, event, flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"parks\", {{ deployment: {{ port: {port} }} }})\n\nroute.post(\"/inc\", () => `inc ${{++state.count}}`, {{ log: \"lazy\" }})\n\nroute.post(\"/strict\", () => `strict ${{++state.count}}`)\n\nexport const w = action(\n  async () => {{\n    const seen = state.count\n    const ok = await event(\"ok\", {{ expires: \"1h\" }})\n    state.count = seen + 1\n    return state.count\n  }},\n  {{ log: \"lazy\" }},\n)\n\nroute.post(\"/ok/:token\", () => \"resumed\", {{ resumes: \"ok\" }})\n"
    )
}

/// **Guards:** nothing goes to the disk naming a state the disk doesn't hold: a save of the
/// deployments file writes first the head held of each deployment whose record names a new state
/// (persist.rs's `persist_deployments`): a waiting run's, here; a session's and a version's state
/// at deploy are the same field of the same save. And only those: a waiting run parks, and a
/// strict run answers, while another deployment's head can't be written.
///
/// **Why:** a lazy run that waits pins the state it began from in the deployments file. Saved with
/// that state's head still held, a crash then had the start name the state lost while the waiting
/// run still held it, and the run, resumed, brought the lost write back on top of the state on
/// disk. Flushing every deployment's head instead would make one deployment's save wait on, and
/// fail with, another's disk.
///
/// **If it fails:** the step named.
#[test]
fn a_saved_record_never_names_a_state_the_disk_lacks_nor_waits_on_another_deployment() {
    let dir = unique_temp_path("parks");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &parks_text(8200));
    let call = |path: &str| data_call(&state, &slug, "POST", path, "");
    for _ in 0..5 {
        call("/inc");
    }
    crate::recorder::sync_logs(&state.deployments).unwrap();
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("count", 5.0)]));

    // Another deployment whose head can't be written.
    let other = deploy_plain_text(&state, &lost_flow_text(8201));
    assert_eq!(data_call(&state, &other, "POST", "/lazy", "").1, "lazy 1");
    let other_head = state_head_for(&state.deployments_path, &other).unwrap();
    std::fs::remove_file(&other_head).unwrap();
    std::fs::create_dir_all(other_head.join("in-the-way")).unwrap();

    assert_eq!(call("/strict").1, "strict 6", "a strict run answers for its own deployment only");

    // A lazy write, then a lazy run that reads it and waits: it parks, the other's head aside.
    assert_eq!(call("/inc").1, "inc 7");
    let parked = run_action_named(&state, &slug, "w", serde_json::json!(null));
    let status = parked.status_code;
    let reply = body_json(parked);
    assert!(status < 300, "it parks while another deployment's head can't be written: {status} {reply}");
    let run = state.deployments.lock().unwrap()[&slug].parked.keys().next().cloned().unwrap_or_else(|| panic!("it waits: {reply}"));
    let token = durable::token_for(&run, "ok");

    // Killed now, then started from the disk: the state the waiting run began from is on disk, so
    // no line is named lost, and it goes on from it.
    std::fs::remove_dir_all(&other_head).unwrap();
    start_after_a_kill(&state);
    assert_eq!(lost_said(&state, &slug), Vec::<Vec<u64>>::new(), "no line named lost");
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("count", 7.0)]));
    assert_eq!(call(&format!("/ok/{token}")).0, 200);
    eventually("the waiting run goes on", || state.deployments.lock().unwrap()[&slug].parked.is_empty());
    assert_eq!(call("/strict").1, "strict 9", "it wrote one more than it read, on the state it read");

    // The other writers of a record that names a state, each after a lazy write, then a kill: a
    // deploy carrying the state (its version's state at deploy), and a stop (its session's).
    let lifecycle = |what: &str| assert_eq!(route(&state, &req("POST", &format!("/deployments/{slug}/{what}"), vec![])).status_code, 200, "{what}");
    assert_eq!(call("/inc").1, "inc 10");
    assert_eq!(deploy_plain_text(&state, &parks_text(8200)), slug);
    start_after_a_kill(&state);
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("count", 10.0)]), "a deploy carrying the state");
    assert_eq!(call("/inc").1, "inc 11");
    lifecycle("stop");
    start_after_a_kill(&state);
    assert_eq!(head_state(&state, &state.store, &slug), counts(&[("count", 11.0)]), "a stop");
    assert_eq!(lost_said(&state, &slug), Vec::<Vec<u64>>::new(), "no line named lost");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a save of the deployments file never fails for another deployment's state
/// (persist.rs's `persist_deployments`, review R2): while B's record names a state whose head
/// can't go down, every save writes B's record as the last save that went through wrote it, and
/// goes through for the rest (A's park, deploy and resume); B's own park is told it isn't saved;
/// once B's disk mends, B's record is saved as it is.
///
/// **Why:** each save flushed every deployment whose record changed and failed if one couldn't be,
/// so one deployment whose head couldn't be written failed every other deployment's park, deploy
/// and decision until it mended.
///
/// **If it fails:** the step named.
#[test]
fn a_save_writes_a_deployment_whose_state_cant_go_down_as_last_saved_and_fails_only_its_own() {
    let dir = unique_temp_path("as-saved");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let a = deploy_plain_text(&state, &parks_text(8205).replace("flow(\"parks\"", "flow(\"parks-a\""));
    let b = deploy_plain_text(&state, &parks_text(8206).replace("flow(\"parks\"", "flow(\"parks-b\""));
    let call = |slug: &str, path: &str| data_call(&state, slug, "POST", path, "");
    let park = |slug: &str| {
        let r = run_action_named(&state, slug, "w", serde_json::json!(null));
        (r.status_code, body_json(r))
    };
    // How many waiting runs the file on disk keeps of `slug`.
    let on_disk = |slug: &str| -> usize {
        let at = state.deployments_path.at().unwrap();
        let bytes = crate::at_rest::read_sealed(at, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
        let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
        let record = records.iter().find(|r| r["slug"] == slug).unwrap_or_else(|| panic!("{slug} is in the file"));
        record["parked"].as_array().map_or(0, Vec::len)
    };

    // B's head can't be written, and B's record changes: its park, a lazy run's state held.
    assert_eq!(call(&b, "/inc").1, "inc 1");
    let b_head = state_head_for(&state.deployments_path, &b).unwrap();
    let _ = std::fs::remove_file(&b_head);
    std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
    let (status, reply) = park(&b);
    assert!(status >= 500, "B's own park is told it isn't saved: {status} {reply}");
    assert_eq!(on_disk(&b), 0, "B's record as last saved");

    // A's saves go through all the same, each writing B's record as last saved.
    assert_eq!(call(&a, "/inc").1, "inc 1");
    let (status, reply) = park(&a);
    assert!(status < 300, "A parks: {status} {reply}");
    assert_eq!((on_disk(&a), on_disk(&b)), (1, 0), "A's park saved, B's record as last saved");
    // The admin told so, in the owner's words (settled 2026-12-11), exactly, the reason in it.
    // Said whole, a warning of its own, never inside the deployments file's.
    let (says, todo, key) = deployments_warning(&state);
    let why = between(
        &says,
        &format!("the state of {b:?} couldn't be saved ("),
        &format!("), so the deployments file keeps its entry as last saved until it can be. If the server restarts before then, what {b:?} saved since then is lost."),
    );
    assert!(!why.is_empty(), "the system's reason: {says}");
    assert_eq!(todo, "make room, or make the data folder writable again (holon host shows its disks); GET /health answers 503 until then");
    assert_eq!(key, format!("entry:{b}"));
    // And /health says it fails while it does (the file written all the same).
    assert_eq!(crate::failing::health(&state.deployments_path, 0), (503, "not ok: a flow's state can't be saved".to_string()), "/health, in its own words");
    assert_eq!(deploy_plain_text(&state, &parks_text(8205).replace("flow(\"parks\"", "flow(\"parks-a\"")), a, "A deploys");
    let run = state.deployments.lock().unwrap()[&a].parked.keys().next().cloned().unwrap();
    assert_eq!(call(&a, &format!("/ok/{}", durable::token_for(&run, "ok"))).0, 200, "A resumes");
    eventually("A's waiting run goes on", || state.deployments.lock().unwrap()[&a].parked.is_empty());
    eventually("A's resume saved", || on_disk(&a) == 0);
    assert_eq!(on_disk(&b), 0, "B's record as last saved");

    // B's disk mends: the next save writes B's record as it is.
    std::fs::remove_dir_all(&b_head).unwrap();
    let (status, reply) = park(&a);
    assert!(status < 300, "A parks again: {status} {reply}");
    assert_eq!(on_disk(&b), state.deployments.lock().unwrap()[&b].parked.len(), "B's record saved as it is");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** what the warnings of a flow whose state can't be saved say of a restart before it
/// can be (persist.rs's `persist_deployments`), as a restart with its state still unwritable does
/// it: one kept as last saved loses what it saved since, whether it starts again from its earlier
/// state (that state still readable) or is paused (unreadable); one not in the deployments file is
/// no longer deployed.
///
/// **Why:** the owner's words (settled 2026-12-11) tell the admin what a restart then does; a
/// sentence the code doesn't keep would be a promise broken at the worst moment.
///
/// **If it fails:** the case named does otherwise than its warning says.
#[test]
fn a_restart_before_a_flows_state_can_be_saved_does_what_its_warning_says() {
    // Kept as last saved, its earlier state readable; kept, unreadable; not in the file.
    for (case, port) in [("readable", 8222u16), ("unreadable", 8226), ("not in the file", 8224)] {
        let dir = unique_temp_path(&format!("restart-{}", case.replace(' ', "-")));
        let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
        let values = disk.values_dir();
        let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
        let a = deploy_plain_text(&state, &parks_text(port).replace("flow(\"parks\"", "flow(\"rs-a\""));
        let b = deploy_plain_text(&state, &parks_text(port + 1).replace("flow(\"parks\"", "flow(\"rs-b\""));
        let file = state.deployments_path.at().unwrap().to_path_buf();
        // B's earlier state on disk: one strict run.
        assert_eq!(data_call(&state, &b, "POST", "/strict", "").1, "strict 1", "{case}");
        if case == "not in the file" {
            // The file as if B's deploy had never reached it: A's record alone.
            let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
            let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
            let only_a: Vec<&serde_json::Value> = records.iter().filter(|r| r["slug"] == a.as_str()).collect();
            crate::at_rest::write_table(&file, crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&only_a).unwrap()).unwrap();
        }
        // B's head can't be written: read-only, so still readable; or a folder in its place.
        let b_head = state_head_for(&state.deployments_path, &b).unwrap();
        let writable = |yes: bool| {
            #[cfg(windows)]
            {
                let mut perms = std::fs::metadata(&b_head).unwrap().permissions();
                perms.set_readonly(!yes);
                std::fs::set_permissions(&b_head, perms).unwrap();
            }
            #[cfg(not(windows))]
            {
                use std::os::unix::fs::PermissionsExt;
                let folder = b_head.parent().unwrap();
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(if yes { 0o755 } else { 0o555 })).unwrap();
            }
        };
        match case {
            "unreadable" => {
                std::fs::remove_file(&b_head).unwrap();
                std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
            }
            _ => writable(false),
        }
        // What B saves since: a lazy run's, then its park, which isn't saved.
        assert_eq!(data_call(&state, &b, "POST", "/inc", "").1, "inc 2", "{case}");
        let r = run_action_named(&state, &b, "w", serde_json::json!(null));
        assert!(r.status_code >= 500, "{case}: B's park isn't saved");
        // A's save writes B as its warning says.
        persist_deployments(&state.deployments_path, &state.deployments, Some(&a)).unwrap();
        let (says, _, _) = deployments_warning(&state);
        let ending = match case {
            "not in the file" => format!(", so it isn't in the deployments file yet; it is added once its state can be saved. If the server restarts before then, {b:?} is no longer deployed."),
            _ => format!(", so the deployments file keeps its entry as last saved until it can be. If the server restarts before then, what {b:?} saved since then is lost."),
        };
        let why = between(&says, &format!("the state of {b:?} couldn't be saved ("), &format!("){ending}"));
        assert!(!why.is_empty(), "{case}: the system's reason: {says}");

        // The server restarts, B's head still unwritable.
        start_after_a_kill(&state);
        let table = state.deployments.lock().unwrap();
        match case {
            "readable" => {
                let dep = table.get(&b).unwrap_or_else(|| panic!("{case}: B is deployed"));
                assert!(dep.held.is_none(), "{case}: B starts again");
                drop(table);
                writable(true);
                // From its earlier state: what it saved since (the lazy run's count) is lost.
                assert_eq!(data_call(&state, &b, "POST", "/strict", "").1, "strict 2", "{case}: from the earlier state");
            }
            "unreadable" => {
                let held = table.get(&b).and_then(|d| d.held.as_ref()).unwrap_or_else(|| panic!("{case}: B is paused"));
                assert!(held.why.starts_with("Paused: its saved state can't be read"), "{case}: {}", held.why);
            }
            _ => assert!(!table.contains_key(&b), "{case}: B is no longer deployed"),
        }
        if case == "not in the file" {
            writable(true);
        }
        let _ = std::fs::remove_dir_all(&b_head);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **Guards:** several flows whose state can't be saved at once are each a warning of their own,
/// said whole, apart from the deployments file's own (a waiting run left out, a draft), never
/// inside it (storage.rs's `writer_warnings`); and `/health` says which of the two fails, one rule
/// (failing.rs's `Writer::health`): a flow's state that can't be saved in its own words, the
/// deployments file unwritten in its own, both at once both. No path, no name, no error.
///
/// **Why:** joined into the deployments file's frame, each read "the deployments file can't be
/// written (…)", brackets in brackets, of a file that was written; and /health said so too.
///
/// **If it fails:** the warnings, or the /health answer, as they came.
#[test]
fn flows_whose_state_cant_be_saved_are_said_apart_from_the_deployments_file() {
    let at = Place::parse(&format!("{}.deployments.json", unique_temp_path("said-apart")));
    let whole = |slug: &str| crate::failing::Whole { key: format!("entry:{slug}"), says: format!("the state of {slug:?} couldn't be saved (x), so …"), todo: "make room".into() };
    let note = |writer, why: Option<&str>, whole: Vec<crate::failing::Whole>| crate::failing::note_all(&at, writer, crate::failing::Noted { why: why.map(str::to_string), whole });
    use crate::failing::Writer::{Deployments, States};

    // A flow's state can't be saved (two flows): each said whole; /health in the new words.
    note(States, None, vec![whole("a"), whole("b")]);
    let warnings: Vec<(String, String)> = crate::failing::now(&at).iter().flat_map(|(w, n)| crate::storage::writer_warnings(*w, n)).map(|w| (w.key, w.says)).collect();
    assert_eq!(warnings, [("entry:a".to_string(), "the state of \"a\" couldn't be saved (x), so …".to_string()), ("entry:b".to_string(), "the state of \"b\" couldn't be saved (x), so …".to_string())]);
    assert_eq!(crate::failing::health(&at, 0), (503, "not ok: a flow's state can't be saved".to_string()));

    // Both at once: both said.
    note(Deployments, Some("the disk is full"), Vec::new());
    assert_eq!(crate::failing::health(&at, 0), (503, "not ok: the deployments file can't be written; a flow's state can't be saved".to_string()));

    // The file unwritten alone: the old words.
    note(States, None, Vec::new());
    assert_eq!(crate::failing::health(&at, 0), (503, "not ok: the deployments file can't be written".to_string()));
    note(Deployments, None, Vec::new());
    assert_eq!(crate::failing::health(&at, 0), (200, "ok".to_string()));
}

/// The one warning of the deployments file now (failing.rs, storage.rs's `writer_warnings`), as
/// the admin reads it: what it says, its to-do, and its key. Printed, so a row's run shows the
/// line (seen with --nocapture).
fn deployments_warning(state: &AppState) -> (String, String, String) {
    let failing = crate::failing::now(&state.deployments_path);
    let warnings: Vec<crate::storage::Warning> = failing.iter().flat_map(|(w, noted)| crate::storage::writer_warnings(*w, noted)).collect();
    assert_eq!(warnings.len(), 1, "one warning: {failing:?}");
    let w = &warnings[0];
    eprintln!("the deployments file's warning ({}): {}\n  to do: {}", w.key, w.says, w.todo);
    (w.says.clone(), w.todo.clone(), w.key.clone())
}

/// What `said` holds between `before` and `after`, it being exactly those around it.
fn between(said: &str, before: &str, after: &str) -> String {
    assert!(said.starts_with(before) && said.ends_with(after) && said.len() >= before.len() + after.len(), "not {before:?}…{after:?}: {said:?}");
    said[before.len()..said.len() - after.len()].to_string()
}

/// **Guards:** a save never removes a record it didn't mean to (persist.rs's `last_saved`, review
/// F): when it must write a deployment as last saved and the file can't be read back, it writes
/// nothing, the file as it was, and fails as unwritten; the next save that reads it writes.
///
/// **Why:** a failed read was taken for a file with no records, and the save wrote the file
/// without that deployment's record: a crash then started a server without it.
///
/// **If it fails:** the step named.
#[test]
fn a_save_that_cant_read_back_the_last_saved_record_writes_nothing() {
    let dir = unique_temp_path("read-back-fails");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let a = deploy_plain_text(&state, &parks_text(8214).replace("flow(\"parks\"", "flow(\"rb-a\""));
    let b = deploy_plain_text(&state, &parks_text(8215).replace("flow(\"parks\"", "flow(\"rb-b\""));
    let file = state.deployments_path.at().unwrap().to_path_buf();
    // B's record changes while its head can't go down: B's own park isn't saved.
    assert_eq!(data_call(&state, &b, "POST", "/inc", "").1, "inc 1");
    let b_head = state_head_for(&state.deployments_path, &b).unwrap();
    let _ = std::fs::remove_file(&b_head);
    std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
    let r = run_action_named(&state, &b, "w", serde_json::json!(null));
    assert!(r.status_code >= 500, "B's park isn't saved");
    let as_it_was = std::fs::read(&file).unwrap();

    // A's save must write B as last saved, and the read back fails: nothing written.
    crate::faults::fail(crate::persist::READ_BACK_FAILS, false);
    let told = persist_deployments(&state.deployments_path, &state.deployments, Some(&a));
    assert_eq!(told, Err(crate::persist::UNWRITTEN.to_string()), "the save fails as unwritten, told nothing of where or why");
    crate::faults::heal();
    assert!(std::fs::read(&file).unwrap() == as_it_was, "the file as it was");
    // The admin is told it couldn't be read, and that the next save tries again: in the owner's
    // words (settled 2026-12-11), exactly, the advice in the sentence and not again in the to-do.
    let (says, todo, _) = deployments_warning(&state);
    let error = crate::faults::error(crate::persist::READ_BACK_FAILS).to_string();
    assert_eq!(says, format!("the deployments file ({}) couldn't be read ({error}), so nothing was written to it. The next save tries again by itself.", file.display()));
    assert_eq!(todo, "GET /health answers 503 until then");
    // Nothing was written: /health says the file can't be written.
    assert_eq!(crate::failing::health(&state.deployments_path, 0), (503, "not ok: the deployments file can't be written".to_string()));

    // The next save that reads it writes, B's record kept.
    persist_deployments(&state.deployments_path, &state.deployments, Some(&a)).unwrap();
    let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(records.iter().any(|r| r["slug"] == b.as_str()), "B's record kept");
    let _ = std::fs::remove_dir_all(&b_head);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** only a deployments file that isn't there is "nothing saved yet" to a save that
/// reads it back (persist.rs's `last_saved`): a real error reading it (a sharing violation on
/// Windows, a folder where the file belongs elsewhere) fails the save, which writes nothing, and
/// the file is as it was. The fault-made row stops before the real read; this one goes through it.
///
/// **Why:** an error read as "no file" writes the table without the record of a flow whose state
/// can't go down now: a save removes a record it didn't mean to (review F), for a moment's lock
/// held by a backup or a virus scanner.
///
/// **If it fails:** the save went through on a file it couldn't read, or failed for another reason.
#[test]
fn a_save_that_meets_a_real_read_error_writes_nothing_and_never_takes_it_for_no_file() {
    let dir = unique_temp_path("read-back-real");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let a = deploy_plain_text(&state, &parks_text(8220).replace("flow(\"parks\"", "flow(\"rr-a\""));
    let b = deploy_plain_text(&state, &parks_text(8221).replace("flow(\"parks\"", "flow(\"rr-b\""));
    let file = state.deployments_path.at().unwrap().to_path_buf();
    assert_eq!(data_call(&state, &b, "POST", "/inc", "").1, "inc 1");
    let b_head = state_head_for(&state.deployments_path, &b).unwrap();
    let _ = std::fs::remove_file(&b_head);
    std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
    let r = run_action_named(&state, &b, "w", serde_json::json!(null));
    assert!(r.status_code >= 500, "B's park isn't saved");
    let as_it_was = std::fs::read(&file).unwrap();

    // The file there, and unreadable now: held open by another with no one let read it, as a
    // backup or a scanner may (Windows); a folder in its place elsewhere.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_DELETE alone: a read is a sharing violation; a rename over it isn't refused.
        std::fs::OpenOptions::new().read(true).share_mode(0x4).open(&file).unwrap()
    };
    #[cfg(not(windows))]
    {
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(&file).unwrap();
    }
    let told = persist_deployments(&state.deployments_path, &state.deployments, Some(&a));
    let (says, _, _) = deployments_warning(&state);
    #[cfg(windows)]
    drop(held);
    #[cfg(not(windows))]
    {
        assert!(file.is_dir(), "the folder as it was");
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, &as_it_was).unwrap();
    }
    assert_eq!(told, Err(crate::persist::UNWRITTEN.to_string()), "the save fails as unwritten");
    // Failed for the read, not taken for no file: in the owner's words, the system's reason in it.
    let error = between(&says, &format!("the deployments file ({}) couldn't be read (", file.display()), "), so nothing was written to it. The next save tries again by itself.");
    assert!(!error.is_empty(), "the system's reason: {says}");
    assert!(std::fs::read(&file).unwrap() == as_it_was, "the file as it was");
    let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(records.iter().any(|r| r["slug"] == b.as_str()), "B's record still in it");
    let _ = std::fs::remove_dir_all(&b_head);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a save whose read back finds the deployments file damaged writes nothing, and says
/// so with advice that fits (persist.rs's `last_saved`, `READ_BACK_DAMAGED`): not "make room",
/// which a damaged file doesn't need; and what the advice says holds: once every flow's state can
/// be put on disk, the next save writes the whole file again.
///
/// **Why:** the warning's usual to-do is for a disk that won't take a write; read for a damaged
/// file, it sends the admin to free room that changes nothing.
///
/// **If it fails:** the step named.
#[test]
fn a_save_that_reads_back_a_damaged_file_writes_nothing_and_says_it_is_damaged() {
    let dir = unique_temp_path("read-back-damaged");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let a = deploy_plain_text(&state, &parks_text(8216).replace("flow(\"parks\"", "flow(\"rd-a\""));
    let b = deploy_plain_text(&state, &parks_text(8217).replace("flow(\"parks\"", "flow(\"rd-b\""));
    let file = state.deployments_path.at().unwrap().to_path_buf();
    assert_eq!(data_call(&state, &b, "POST", "/inc", "").1, "inc 1");
    let b_head = state_head_for(&state.deployments_path, &b).unwrap();
    let _ = std::fs::remove_file(&b_head);
    std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
    let r = run_action_named(&state, &b, "w", serde_json::json!(null));
    assert!(r.status_code >= 500, "B's park isn't saved");
    // The file damaged: sealed, but not a list of flows.
    crate::at_rest::write_table(&file, crate::at_rest::role::DEPLOYMENTS, b"not a list").unwrap();
    let as_it_was = std::fs::read(&file).unwrap();

    assert!(persist_deployments(&state.deployments_path, &state.deployments, Some(&a)).is_err(), "the save fails as unwritten");
    assert!(std::fs::read(&file).unwrap() == as_it_was, "the file as it was");
    // In the owner's words (settled 2026-12-11), exactly: no room to make, and the advice once.
    let (says, todo, _) = deployments_warning(&state);
    let reason = between(
        &says,
        &format!("the deployments file ({}) was read but can't be used (", file.display()),
        "), so nothing was written to it. It is written whole again by itself once every flow's state can be saved. Until then, keep the server running: it could not start again from this file.",
    );
    assert!(!reason.is_empty(), "the system's reason: {says}");
    assert_eq!(todo, "GET /health answers 503 until then");
    // What it says holds: a start can't read it.
    assert!(load_deployments(&state.deployments_path, &state.store, &state.policy()).is_err(), "a start refuses it");

    // B's head free again: the next save writes the whole file, B's record in it.
    let _ = std::fs::remove_dir_all(&b_head);
    persist_deployments(&state.deployments_path, &state.deployments, Some(&a)).unwrap();
    let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(records.iter().any(|r| r["slug"] == b.as_str()) && records.iter().any(|r| r["slug"] == a.as_str()), "the whole file written again");
    assert!(crate::failing::now(&state.deployments_path).is_empty(), "nothing failing once it is written");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a flow whose state can't go down now and that isn't in the deployments file at all
/// is said as what it is: not in the saved list yet, added once its state can be saved; never
/// "kept as last saved", which nothing is (persist.rs's `persist_deployments`).
///
/// **Why:** an admin told its record is kept would take a restart for safe; it would start
/// without that flow.
///
/// **If it fails:** the warning's words, or the record found in the file.
#[test]
fn a_flow_not_in_the_file_is_said_not_saved_yet_not_kept_as_last_saved() {
    let dir = unique_temp_path("not-in-file");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let a = deploy_plain_text(&state, &parks_text(8218).replace("flow(\"parks\"", "flow(\"nf-a\""));
    let b = deploy_plain_text(&state, &parks_text(8219).replace("flow(\"parks\"", "flow(\"nf-b\""));
    let file = state.deployments_path.at().unwrap().to_path_buf();
    // The file as if B's deploy had never reached it: A's record alone.
    let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    let only_a: Vec<&serde_json::Value> = records.iter().filter(|r| r["slug"] == a.as_str()).collect();
    crate::at_rest::write_table(&file, crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&only_a).unwrap()).unwrap();
    // B's state changes while its head can't go down.
    assert_eq!(data_call(&state, &b, "POST", "/inc", "").1, "inc 1");
    let b_head = state_head_for(&state.deployments_path, &b).unwrap();
    let _ = std::fs::remove_file(&b_head);
    std::fs::create_dir_all(b_head.join("in-the-way")).unwrap();
    let r = run_action_named(&state, &b, "w", serde_json::json!(null));
    assert!(r.status_code >= 500, "B's park isn't saved");

    persist_deployments(&state.deployments_path, &state.deployments, Some(&a)).unwrap();
    // In the owner's words (settled 2026-12-11), exactly, the system's reason in it.
    let (says, todo, _) = deployments_warning(&state);
    let why = between(
        &says,
        &format!("the state of {b:?} couldn't be saved ("),
        &format!("), so it isn't in the deployments file yet; it is added once its state can be saved. If the server restarts before then, {b:?} is no longer deployed."),
    );
    assert!(!why.is_empty() && !says.contains("last saved"), "never said kept: {says}");
    assert_eq!(todo, "make room, or make the data folder writable again (holon host shows its disks); GET /health answers 503 until then");
    let bytes = crate::at_rest::read_sealed(&file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(!records.iter().any(|r| r["slug"] == b.as_str()), "B isn't in the file");
    let _ = std::fs::remove_dir_all(&b_head);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a save with every head free costs what it did before R2: it never reads the
/// deployments file back (persist.rs's `last_saved`, only for a deployment whose state can't go
/// down now) and holds no copy of any record.
///
/// **Why:** keeping the last saved record of each deployment in memory, and building each record
/// twice per save, would be paid on every server for a case that needs a head to be unwritable.
///
/// **If it fails:** a save read the file back with every head free.
#[test]
fn a_save_with_every_head_free_reads_nothing_back() {
    let dir = unique_temp_path("free-save");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let read_back = || crate::persist::READ_BACK.with(std::cell::Cell::get);
    let before = read_back();
    let a = deploy_plain_text(&state, &parks_text(8211).replace("flow(\"parks\"", "flow(\"free-a\""));
    let b = deploy_plain_text(&state, &parks_text(8212).replace("flow(\"parks\"", "flow(\"free-b\""));
    for slug in [&a, &b] {
        assert_eq!(data_call(&state, slug, "POST", "/inc", "").1, "inc 1");
        let r = run_action_named(&state, slug, "w", serde_json::json!(null));
        assert!(r.status_code < 300, "{slug} parks");
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    assert_eq!(read_back() - before, 0, "no save read the file back");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a start after a stop that wasn't clean syncs each log with a state before it
/// numbers the state from it (persist.rs's `load_one`, review R1); a start after a clean stop
/// syncs none (the stop synced them all), so the cost never creeps onto every start.
///
/// **Why:** the log read after a kill may be in the computer's memory only. The state's `from`
/// was taken from it, its head written, and a power loss then took the lines below `from`: a later
/// state numbered its lines there again, where no start could name them lost, their mail sent.
///
/// **If it fails:** the count of logs synced at the start named.
#[test]
fn a_start_after_a_crash_syncs_each_log_before_numbering_from_it_and_a_clean_one_none() {
    let dir = unique_temp_path("synced-at-load");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8213));
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 1");
    crate::sync_to_disk(&state.deployments, &state.deployments_path).unwrap();
    let synced = || crate::persist::LOGS_SYNCED_AT_LOAD.with(std::cell::Cell::get);
    let start = |clean: bool| {
        let before = synced();
        let loaded = crate::persist::load_deployments_after(&state.deployments_path, &state.store, &state.policy(), clean).unwrap();
        assert!(loaded.contains_key(&slug));
        drop(loaded);
        synced() - before
    };
    assert_eq!(start(false), 1, "after a crash: its log synced before its state is numbered");
    assert_eq!(start(true), 0, "after a clean stop: none");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** one try, one outcome (claims.rs's `tried`, review R3): a strict run whose values
/// sync but whose head can't be written sets the can't-keep condition once, never clearing it at
/// one step and setting it again at the next; and the server's sync, with no head to write (none
/// written since the start, none that reads on disk), tries nothing and clears nothing. A run's
/// try that goes through clears it.
///
/// **Why:** each strict run said "can't be put on disk" and "put on disk again" (on a flow with no
/// lazy handler too), and the sync cleared the condition with no head written, giving lazy runs a
/// second of answers each time.
///
/// **If it fails:** the step named.
#[test]
fn a_try_to_keep_a_state_says_one_outcome_and_the_sync_clears_nothing_it_didnt_write() {
    let dir = unique_temp_path("one-outcome");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8207));
    // Loaded again: nothing written by this server since.
    start_after_a_kill(&state);
    let cell = || state.deployments.lock().unwrap()[&slug].state.clone().unwrap();
    let head = state_head_for(&state.deployments_path, &slug).unwrap();
    std::fs::remove_file(&head).unwrap();
    std::fs::create_dir_all(head.join("in-the-way")).unwrap();

    data_call(&state, &slug, "POST", "/strict", "");
    data_call(&state, &slug, "POST", "/strict", "");
    assert!(cell().cant_keep().is_some(), "set by the head that can't be written");
    assert_eq!(cell().cant_keep_changes(), 1, "set once, never cleared and set again within a run");

    // The sync, with no head to write, tries nothing: before the disk mends and after.
    let _ = crate::recorder::sync_logs(&state.deployments);
    assert!(cell().cant_keep().is_some(), "the sync cleared nothing it didn't write");
    std::fs::remove_dir_all(&head).unwrap();
    let _ = crate::recorder::sync_logs(&state.deployments);
    assert!(cell().cant_keep().is_some(), "still nothing written");
    assert_eq!(cell().cant_keep_changes(), 1);

    // A run's try that goes through clears it.
    assert_eq!(data_call(&state, &slug, "POST", "/strict", "").0, 200);
    assert!(cell().cant_keep().is_none(), "cleared by the run's head written");
    assert_eq!(cell().cant_keep_changes(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** the server's sync never writes a removed deployment's head back (claims.rs's
/// `try_again`, review R5): a cell the sync took before the removal, its state unkept, tries
/// nothing once retired.
///
/// **Why:** the sync takes the cells under the table's lock, then lets it go; a removal then
/// retires the cell and removes its head; the sync's try wrote the head back, left for a
/// deployment of the same name to start from.
///
/// **If it fails:** the head file is there after the try.
#[test]
fn the_sync_never_writes_a_removed_deployments_head_back() {
    let dir = unique_temp_path("retired-try");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8208));
    assert_eq!(data_call(&state, &slug, "POST", "/strict", "").1, "strict 1");
    let cell = state.deployments.lock().unwrap()[&slug].state.clone().unwrap();
    let head = state_head_for(&state.deployments_path, &slug).unwrap();
    std::fs::remove_file(&head).unwrap();
    std::fs::create_dir_all(head.join("in-the-way")).unwrap();
    data_call(&state, &slug, "POST", "/strict", "");
    assert!(cell.cant_keep().is_some(), "its state can't be kept");
    // Removed, the cell as a sync took it before.
    cell.retire();
    let _ = std::fs::remove_dir_all(&head);
    cell.try_again();
    assert!(!head.exists(), "no head written back for a removed deployment");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** on a healthy disk the server's sync never waits on a head being written: its try
/// again (claims.rs's `try_again`) looks at the can't-keep condition before it takes the head's
/// write lock (review R8).
///
/// **Why:** it took the lock first, so each second's sync, and every deployment's sync and
/// release after it, waited behind any write of that head under way.
///
/// **If it fails:** the try waited for the write let go.
#[test]
fn the_sync_waits_on_no_head_being_written_while_the_disk_is_healthy() {
    let dir = unique_temp_path("try-no-wait");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    // A name of its own: the hold is by the head file's name.
    let slug = deploy_plain_text(&state, &flow_text(8209).replace("\"lazy-saving\"", "\"try-no-wait\""));
    assert_eq!(slug, "try-no-wait");
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 1");
    let cell = state.deployments.lock().unwrap()[&slug].state.clone().unwrap();
    let (there, at_write) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    crate::deploy::HELD.lock().unwrap().insert(("head", slug.clone()), (there, wait));
    std::thread::scope(|s| {
        let flushing = s.spawn(|| cell.flush_head());
        at_write.recv_timeout(EVENTUALLY).expect("the flush reaches the head's write");
        let (done, tried) = std::sync::mpsc::channel();
        let cell = &cell;
        s.spawn(move || {
            cell.try_again();
            let _ = done.send(());
        });
        let returned = tried.recv_timeout(EVENTUALLY).is_ok();
        let during = go.send(()).is_ok();
        assert_eq!((returned, during), (true, true), "the try returned while the head was being written");
        flushing.join().unwrap().unwrap();
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a start that refuses for the deployments file itself (a record with no name, or
/// two of one name) refuses before any record's load writes: no log cut, no event written or
/// synced (persist.rs's `load_deployments`, review R6).
///
/// **Why:** the names were checked as each record loaded, so records before the bad one had cut
/// their logs and written and synced their events (the runs a crash lost, named), and the start
/// then refused.
///
/// **If it fails:** a deployment's log folder changed before the refusal.
#[test]
fn a_start_refused_for_the_file_writes_nothing_first() {
    let dir = unique_temp_path("refused-first");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &lost_flow_text(8210));
    // Lazy runs whose state the disk lacks: a start loading it names them, writing an event.
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 1");
    crate::sync_to_disk(&state.deployments, &state.deployments_path).unwrap();
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 2");
    let file = state.deployments_path.at().unwrap();
    let bytes = crate::at_rest::read_sealed(file, crate::at_rest::role::DEPLOYMENTS).unwrap().unwrap();
    let mut records: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    records.push(records[0].clone());
    crate::at_rest::write_table(file, crate::at_rest::role::DEPLOYMENTS, &serde_json::to_vec(&records).unwrap()).unwrap();
    let logs: std::path::PathBuf = state.deployments_path.beside("logs").unwrap().into();
    let snapshot = || {
        let mut all: Vec<(String, Vec<u8>)> = std::fs::read_dir(&logs).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap())).collect();
        all.sort();
        all
    };
    let before = snapshot();
    let refused = load_deployments(&state.deployments_path, &state.store, &state.policy());
    assert!(refused.as_ref().is_err_and(|e| e.said.contains("two records")), "refused: {:?}", refused.as_ref().err().map(|e| &e.said));
    assert!(before == snapshot(), "nothing of a deployment written before the refusal");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** every try to put a deployment's state on disk says how it went, in one place
/// (claims.rs's `tried`): a strict run's sync of its values that fails sets the condition its
/// lazy runs save strictly under, as a held head's write does; and the server's sync tries again
/// every second while it holds, whether a head is held or not, so a deployment that only reads
/// meanwhile is cleared once the disk mends.
///
/// **Why:** set by a strict run's failure with nothing held, it stayed set with nothing trying
/// again: the admin was warned of a disk long mended.
///
/// **If it fails:** the step named.
#[test]
fn every_try_to_keep_a_state_says_how_it_went_and_the_sync_tries_again_with_none_held() {
    let dir = unique_temp_path("tried");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values.clone()), Place::parse(&format!("{dir}.deployments.json")));
    let slug = deploy_plain_text(&state, &flow_text(8203));
    let warned = || crate::storage::warnings(&state).iter().any(|w| w.key == format!("keep:{slug}"));
    state.store.settle_journal().unwrap();
    let journal = std::path::Path::new(&values).join("journal");
    let _ = std::fs::remove_dir_all(&journal);
    std::fs::write(&journal, b"in the way").unwrap();

    let (status, said, _) = data_call(&state, &slug, "POST", "/strict", "");
    assert_eq!(status, 500, "the strict run fails: {said}");
    assert!(warned(), "a strict run's failed sync sets it");
    std::fs::remove_file(&journal).unwrap();
    assert!(warned(), "nothing has tried since");
    crate::recorder::sync_logs(&state.deployments).unwrap();
    assert!(!warned(), "the sync tried again with no head held, and cleared it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a deployment's lazy run commits and answers while its head is being written: the
/// head held is taken out under its lock and written outside it (claims.rs's `Head::flush`).
///
/// **Why:** the flush held the head's lock through the journal's sync and the head file's, and
/// every commit of the deployment takes that lock under its state's lock: once a second, every
/// run of it waited on two syncs of the disk, lazy runs too, which are meant not to.
///
/// **If it fails:** a lazy run waited on the flush.
#[test]
fn a_lazy_run_is_never_held_up_by_its_deployments_head_being_written() {
    let dir = unique_temp_path("not-held-up");
    let disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    let values = disk.values_dir();
    let state = test_state_in(SharedStore::on_disk(Box::new(disk), values), Place::parse(&format!("{dir}.deployments.json")));
    // A name of its own: the hold is by the head file's name, and other tests deploy this text.
    let slug = deploy_plain_text(&state, &flow_text(8204).replace("\"lazy-saving\"", "\"not-held-up\""));
    assert_eq!(slug, "not-held-up");
    assert_eq!(data_call(&state, &slug, "POST", "/lazy", "").1, "lazy 1");
    let cell = state.deployments.lock().unwrap()[&slug].state.clone().unwrap();
    let (there, at_write) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    crate::deploy::HELD.lock().unwrap().insert(("head", slug.clone()), (there, wait));
    std::thread::scope(|s| {
        let flushing = s.spawn(|| cell.flush_head());
        at_write.recv_timeout(EVENTUALLY).expect("the flush reaches the head's write");
        let (done, answered) = std::sync::mpsc::channel();
        let (state, slug) = (&state, &slug);
        s.spawn(move || {
            let said = data_call(state, slug, "POST", "/lazy", "").1;
            let _ = done.send(said);
        });
        let said = answered.recv_timeout(EVENTUALLY);
        // Let go only now: taken, the hold was still waiting, so the run answered during the write
        // (a hold lets itself go after a while: deploy.rs's `hold_here`).
        let during = go.send(()).is_ok();
        assert_eq!((said.as_deref(), during), (Ok("lazy 2"), true), "the lazy run answered while the head was being written");
        flushing.join().unwrap().unwrap();
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a server's start refuses, if it does, before it writes anything of the deployments
/// it loaded, sends anything their runs left, or starts their clocks and watchers: no
/// `refuse_to_start` in main.rs after `made_ready`.
///
/// **Why:** the accounts' file was opened after the start had removed spool items, sent what runs
/// left and run clock ticks: a start refused then had already acted.
///
/// **If it fails:** the line named refuses the start after `made_ready`: move it above.
#[test]
fn a_start_refuses_before_it_acts_on_the_deployments() {
    let main = include_str!("../main.rs");
    let start = main.find("fn main(").expect("main");
    let ready = start + main[start..].find("persist::made_ready(").expect("made_ready in main");
    let after: Vec<&str> = main[ready..].lines().filter(|l| l.contains("refuse_to_start(") && !l.trim_start().starts_with("//")).collect();
    assert!(after.is_empty(), "refused after made_ready: {after:?}");
}
