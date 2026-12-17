//! What a deploy does with the units of its text in the storage folder: a unit already there and
//! whole is left as it is (`FileStore::put`), a deploy of a text deployed before writes no unit
//! (`deploy::deploy` takes its kinds of steps from the closure it loaded), and a unit file
//! damaged on disk is written again, or the deploy refused when it can't be: never a deploy that
//! says it worked for a flow the storage folder doesn't hold whole.
//!
//! Measured on 2026-12-07: a flow of 2,238 units took about 115 s to deploy and 6 s to compile.
//! Every deploy wrote each unit twice (the preview, then the deploy), each write synced on its
//! own, and read each back twice.
//!
//! **Marks:** docs/manual/guides/deploying.md#What a deploy does

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// The server's own sealing, counting the unit files it seals (each about to be written), the
/// unit files it opens (each just read from disk), and the folders the store is about to sync
/// (the one path it asks about that is a folder). While `spoils` is set, each unit it seals is
/// spoilt: its sealed bytes (`SEALED`: the file doesn't open), what it seals (`GARBLED`: the file
/// opens to bytes that aren't a unit), or which unit (`OTHER`: the file opens to `other`, another
/// unit). Flipping a byte of what it seals isn't one: an encoding may read back as the same unit.
#[derive(Default)]
struct Counted {
    inner: Option<Arc<dyn holon_host::AtRest>>,
    sealed: AtomicUsize,
    opened: AtomicUsize,
    synced: AtomicUsize,
    spoils: AtomicU8,
    other: Vec<u8>,
}

const SEALED: u8 = 1;
const GARBLED: u8 = 2;
const OTHER: u8 = 3;

impl Counted {
    fn new() -> Arc<Counted> {
        Counted::with_other(Vec::new())
    }
    fn with_other(other: Vec<u8>) -> Arc<Counted> {
        Arc::new(Counted { inner: Some(crate::at_rest::store()), other, ..Counted::default() })
    }
    fn inner(&self) -> &dyn holon_host::AtRest {
        self.inner.as_deref().unwrap()
    }

    fn now(&self) -> (usize, usize) {
        (self.sealed.load(Ordering::SeqCst), self.opened.load(Ordering::SeqCst))
    }
}

impl holon_host::AtRest for Counted {
    fn seal(&self, role: &'static str, plain: &[u8]) -> std::io::Result<Vec<u8>> {
        if role == holon_host::role::UNIT {
            self.sealed.fetch_add(1, Ordering::SeqCst);
            let flip = |bytes: &mut Vec<u8>| {
                let middle = bytes.len() / 2;
                bytes[middle] ^= 0xff;
            };
            match self.spoils.load(Ordering::SeqCst) {
                SEALED => {
                    let mut sealed = self.inner().seal(role, plain)?;
                    flip(&mut sealed);
                    return Ok(sealed);
                }
                GARBLED => return self.inner().seal(role, b"not a unit"),
                OTHER => return self.inner().seal(role, &self.other),
                _ => {}
            }
        }
        self.inner().seal(role, plain)
    }
    fn open(&self, role: &'static str, sealed: &[u8]) -> std::io::Result<Vec<u8>> {
        if role == holon_host::role::UNIT {
            self.opened.fetch_add(1, Ordering::SeqCst);
        }
        self.inner().open(role, sealed)
    }
    fn name(&self, hash: &Hash) -> String {
        self.inner().name(hash)
    }
    fn data_folder(&self, path: &Path) -> std::io::Result<()> {
        if path.is_dir() {
            self.synced.fetch_add(1, Ordering::SeqCst);
        }
        self.inner().data_folder(path)
    }
    fn failed(&self, path: &Path, e: std::io::Error) -> std::io::Error {
        self.inner().failed(path, e)
    }
}

/// The store at `dir`, opened anew as a server starting opens it: nothing read before is held.
fn store_at(dir: &str, at_rest: Arc<dyn holon_host::AtRest>) -> SharedStore {
    let disk = FileStore::new(dir, at_rest).unwrap();
    let values = disk.values_dir();
    SharedStore::on_disk(Box::new(disk), values)
}

/// The unit files in `dir` (not its values, a folder below), each with its bytes and when it was
/// last written.
fn unit_files(dir: &str) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| {
            let written = std::fs::metadata(&p).unwrap().modified().unwrap();
            let bytes = std::fs::read(&p).unwrap();
            (p, (bytes, written))
        })
        .collect()
}

/// What tells one unit's shape from another's: its kind, and how much of each thing it has.
fn shape(unit: &Unit) -> (String, usize, usize, usize, usize) {
    let (kind, parts) = match &unit.body {
        UnitBody::Primitive { name } => (format!("leaf {name}"), 0),
        UnitBody::Composite { children, edges } => ("composite".to_string(), children.len() * 1000 + edges.len()),
        UnitBody::Module { bytes } => ("module".to_string(), bytes.len()),
    };
    (kind, parts, unit.params.len(), unit.inputs.len(), unit.outputs.len())
}

/// **Guards:** `FileStore::put` returns a unit's hash without writing when its file is there, as
/// `put_value` does for a value.
///
/// **Why:** a deploy puts every unit of its text, twice (its preview, then the deploy), and each
/// write is synced on its own: 24 s a pass for a flow of 2,238 units, all of them there already
/// when the text was deployed before. A unit's file gets its name only by a rename after its
/// sync, and no sweep removes one, so a file under that name was written whole.
///
/// **Break:** have `FileStore::put` write every unit (its first `get` taken as none): every unit
/// is sealed and written again (the server's sealing never gives the same bytes twice), and the
/// first unit fails here.
#[test]
fn a_unit_already_in_the_storage_folder_is_not_written_again() {
    let dir = unique_temp_path("stored-units");
    let mut disk = FileStore::new(&dir, crate::at_rest::store()).unwrap();
    // One unit of each shape the samples compile to: every leaf, composites and modules of every
    // size, with and without params and ports.
    let mut units: BTreeMap<(String, usize, usize, usize, usize), Unit> = BTreeMap::new();
    for sample in holon_author::samples::samples() {
        let plan = holon_author::agent::plan(sample.text).unwrap_or_else(|e| panic!("{}: {e}", sample.name));
        for bytes in &plan.units {
            let unit = decode_preimage(bytes).unwrap();
            units.entry(shape(&unit)).or_insert(unit);
        }
    }
    for kind in ["leaf ", "composite", "module"] {
        assert!(units.keys().any(|shape| shape.0.starts_with(kind)), "no {kind} among the samples' units");
    }
    assert!(units.len() >= 50, "only {} shapes of unit: the samples no longer span them", units.len());
    for (shape, unit) in &units {
        let hash = hash_unit(unit).unwrap();
        assert_eq!(disk.put(unit).unwrap(), hash, "{shape:?}");
        let file = Path::new(&dir).join(crate::at_rest::keys().name(&hash));
        let written = |file: &Path| (std::fs::read(file).unwrap(), std::fs::metadata(file).unwrap().modified().unwrap());
        let first = written(&file);
        assert_eq!(disk.put(unit).unwrap(), hash, "{shape:?}: put again, it is filed under another hash");
        assert!(written(&file) == first, "{shape:?}: put again, its file was written again");
        assert_eq!(disk.get(&hash).unwrap().as_ref(), Some(unit), "{shape:?}: it doesn't read back");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A deploy of `text` as `slug`, acknowledging `acknowledge`: its status.
fn deploy_of(state: &AppState, slug: &str, text: &str, acknowledge: &[String]) -> Response {
    route(state, &req("POST", "/deploy", serde_json::to_vec(&serde_json::json!({ "slug": slug, "text": text, "acknowledge": acknowledge })).unwrap()))
}

/// What a preview of `text` as `slug` says a deploy must acknowledge.
fn asked_for(state: &AppState, slug: &str, text: &str) -> Vec<String> {
    let preview = body_json(route(state, &req("POST", "/deploy/preview", serde_json::to_vec(&serde_json::json!({ "slug": slug, "text": text })).unwrap())));
    serde_json::from_value(preview["needs_approval"].clone()).unwrap_or_default()
}

/// **Guards:** a deploy of a text whose units are in the storage folder writes no unit, and
/// reads each from disk once for each time it puts it (`FileStore::put` checks a file there as
/// the unit), and no more: once its closure is in memory, `deploy::deploy` takes its kinds of
/// steps from it (`Loaded::kinds_of_steps`), not from the store again. And having written
/// nothing, it still syncs the store's folder, once for each pass of puts (`deploy::compiled`,
/// `Store::sync`): the names of units a put found there are made durable before it says so.
///
/// **Why:** a repeat deploy costs the compile, not the store. On the flow measured, the store
/// took about 100 s of a 115 s deploy: two passes of writes (synced unit by unit), a pass of
/// reads for the closure and another for the kinds of steps. A read of a settled file is a tenth
/// of a millisecond, a synced write ten.
///
/// **Break:** have `FileStore::put` write a unit whose file is there and whole (the second round
/// seals every unit, and their files change); or have `deploy::deploy` call
/// `units::kinds_of_steps(store, …)` again (the second round reads each unit once more); or take
/// the `sync` out of `deploy::compiled` (the second round syncs no folder).
#[test]
fn a_repeat_deploy_writes_no_unit_and_reads_each_once_a_put() {
    let dir = unique_temp_path("repeat-deploy");
    let counted = Counted::new();
    let state = test_state_with(store_at(&dir, Arc::clone(&counted) as Arc<dyn holon_host::AtRest>));
    // Room for every sample's closure: one let go of is read from disk again, rightly.
    state.store.3.set_budget(1 << 30);
    // Every fourth sample: each is compiled four times here, and its units written with a sync each.
    let samples: Vec<_> = holon_author::samples::samples().iter().step_by(4).collect();

    // Each sample previewed and deployed, as `holon deploy` and the editor do. Not every sample
    // deploys on this server (one asks for a folder or a secret it doesn't have): a deploy refused
    // for that has put its units and loaded its closure all the same.
    let mut asked: Vec<Vec<String>> = Vec::new();
    let mut deployed = 0;
    for sample in &samples {
        let acknowledge = asked_for(&state, sample.name, sample.text);
        deployed += usize::from(deploy_of(&state, sample.name, sample.text, &acknowledge).status_code == 200);
        asked.push(acknowledge);
    }
    assert!(deployed * 2 > samples.len(), "only {deployed} of {} samples deployed: the repeat below shows little", samples.len());
    let (sealed, _) = counted.now();
    assert!(sealed > 100, "only {sealed} units written for the samples");

    // The same again: nothing of the store's is written, and each unit is read as each of the
    // preview and the deploy puts it, no more.
    let files = unit_files(&dir);
    assert_eq!(files.len(), sealed, "a unit written twice, or one not a file of its own");
    for (sample, acknowledge) in samples.iter().zip(&asked) {
        let units = holon_author::agent::plan(sample.text).unwrap().units.len();
        let (was, synced) = (counted.now(), counted.synced.load(Ordering::SeqCst));
        asked_for(&state, sample.name, sample.text);
        deploy_of(&state, sample.name, sample.text, acknowledge);
        let now = counted.now();
        assert_eq!((now.0 - was.0, now.1 - was.1), (0, 2 * units), "{}: deployed again, it wrote and read this many of its {units} units", sample.name);
        assert_eq!(counted.synced.load(Ordering::SeqCst) - synced, 2, "{}: deployed again, it synced the store's folder this many times (once for the preview's puts, once for the deploy's)", sample.name);
    }
    assert!(unit_files(&dir) == files, "deployed again, a unit's file was written again");
    println!("repeat deploys: {} samples, {deployed} deployed, {sealed} units written once", samples.len());
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** `Loaded::kinds_of_steps` (the kinds of step a loaded closure holds, which a deploy
/// keeps) says what `units::kinds_of_steps` reads from the store (which a start keeps for a flow
/// whose closure doesn't load), on every sample, and on a closure with a unit missing.
///
/// **Why:** a later check compares a deployment's kinds of steps with another build's, flow by
/// flow: the two ways to list them must not differ, or a flow deployed and the same flow after a
/// restart would be told apart.
///
/// **Break:** leave modules out of `Loaded::kinds_of_steps`: every sample with a js step differs.
#[test]
fn the_kinds_of_steps_of_a_loaded_closure_are_the_stores() {
    let state = test_state();
    let mut kinds_seen = BTreeSet::new();
    for sample in holon_author::samples::samples() {
        let unit = stage_text(&state, sample.text);
        let loaded = closure(&state.store, unit).unwrap();
        let kinds = loaded.kinds_of_steps();
        assert_eq!(kinds, crate::units::kinds_of_steps(&state.store, unit), "{}", sample.name);
        assert!(!kinds.is_empty(), "{}: no kind of step", sample.name);
        kinds_seen.extend(kinds);
    }
    assert!(kinds_seen.contains("module") && kinds_seen.len() > 20, "the samples no longer span the kinds: {kinds_seen:?}");
    // A closure with a unit the store doesn't have: both leave it out.
    let plan = holon_author::agent::plan(holon_author::samples::samples()[0].text).unwrap();
    let partial = test_state();
    for u in plan.units.iter().skip(1) {
        assert_eq!(route(&partial, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    let root = parse_hash(&plan.unit).unwrap();
    let loaded = closure(&partial.store, root).unwrap();
    assert_eq!(loaded.kinds_of_steps(), crate::units::kinds_of_steps(&partial.store, root));
}

/// **Guards:** what a deployment keeps as its kinds of steps (`Deployment::kinds_of_steps`, shown
/// as its `steps`) is what `units::kinds_of_steps` reads from the store for its unit: as a deploy
/// keeps them (`deploy::deploy`, from the closure it loaded) and as a start keeps them again
/// (`persist::load_one`), on every sample this server deploys.
///
/// **Why:** a later check compares a deployment's kinds of steps with another build's, flow by
/// flow; a deploy or a start that kept none, or others, would pass every flow or none.
///
/// **Break:** have `deploy::deploy` keep `Vec::new()` for them (every deploy differs), or
/// `persist::load_one` (every start differs).
#[test]
fn a_deployment_keeps_the_kinds_of_steps_its_unit_holds_deployed_and_started() {
    let at = unique_temp_path("kinds-kept");
    let state = test_state_at(Place::parse(&format!("{at}.deployments.json")));
    let mut deployed = BTreeMap::new();
    for sample in holon_author::samples::samples() {
        let acknowledge = asked_for(&state, sample.name, sample.text);
        if deploy_of(&state, sample.name, sample.text, &acknowledge).status_code == 200 {
            let unit = parse_hash(&holon_author::agent::plan(sample.text).unwrap().unit).unwrap();
            deployed.insert(sample.name.to_string(), crate::units::kinds_of_steps(&state.store, unit));
        }
    }
    assert!(deployed.len() > 40, "only {} samples deployed", deployed.len());
    let kept = |table: &BTreeMap<String, Deployment>| table.iter().filter(|(slug, _)| deployed.contains_key(*slug)).map(|(slug, dep)| (slug.clone(), dep.kinds_of_steps.clone())).collect::<BTreeMap<_, _>>();
    assert_eq!(kept(&state.deployments.lock().unwrap()), deployed, "as deployed");
    let listed = body_json(route(&state, &req("GET", "/deployments", vec![])));
    let listed = listed["deployments"].as_array().unwrap();
    assert_eq!(listed.iter().filter(|d| deployed.contains_key(d["slug"].as_str().unwrap_or_default())).count(), deployed.len(), "the list leaves one out");
    for d in listed.iter().filter(|d| deployed.contains_key(d["slug"].as_str().unwrap_or_default())) {
        let steps: Vec<String> = serde_json::from_value(d["steps"].clone()).unwrap();
        assert_eq!(&steps, &deployed[d["slug"].as_str().unwrap()], "{}: as listed", d["slug"]);
    }
    persist_deployments(&state.deployments_path, &state.deployments, None).unwrap();
    let started = load_deployments(&state.deployments_path, &state.store, &state.policy()).unwrap();
    assert_eq!(kept(&started), deployed, "as a start loads them");
    let path = state.deployments_path.at().unwrap().to_path_buf();
    drop(started);
    drop(state);
    let _ = std::fs::remove_file(&path);
    for folder in ["logs", "state", "arrivals"] {
        let _ = std::fs::remove_dir_all(path.with_extension(folder));
    }
}

/// A kind of damage to a file.
type Damage = (&'static str, fn(&Path));

const DAMAGES: &[Damage] = &[
    ("bytes changed", |file| {
        let mut bytes = std::fs::read(file).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xff;
        std::fs::write(file, bytes).unwrap();
    }),
    ("cut short", |file| {
        let bytes = std::fs::read(file).unwrap();
        std::fs::write(file, &bytes[..bytes.len() / 2]).unwrap();
    }),
    ("emptied", |file| std::fs::write(file, b"").unwrap()),
    ("removed", |file| std::fs::remove_file(file).unwrap()),
];

/// **Guards:** a deploy of a flow's text over a unit file damaged on disk (bytes changed, cut
/// short, emptied, removed) writes it again, and says it worked only with the flow whole in the
/// storage folder, on the server that deployed it (which holds the flow in memory, and would run
/// it on whatever the folder holds) as on one started after the damage (which reads it):
/// `FileStore::put` reads a file there back and checks it as the unit, as any read does. And when
/// the file written again doesn't read back as the unit (here its writing is spoilt: what the
/// read straight after a write catches, most likely from the system's cache, not a disk that
/// damages what it keeps later), the deploy is refused in the store's words, naming no hash, and
/// the file named to the admin; the server that deployed the flow runs on the version it holds,
/// and the next start doesn't load it.
///
/// Only a deploy of a text puts its units (`deploy::compiled`): a restore, which deploys a
/// version's unit again, puts none, and with the closure in memory proves nothing of the folder.
///
/// **Why:** `put` doesn't write a unit whose file is there and whole: a redeploy no longer
/// rewrites every unit, and so no longer mends a damaged one by the way. The owner's rule: check
/// and mend; if it fails again, stop and say so.
///
/// **Break:** have `FileStore::put` take a file there as whole without reading it (`path.exists()`
/// for its first `get`): on the server that deployed it, a deploy over a damaged file says it
/// worked and the file stays damaged. Or take its read after the write out: with writes spoilt,
/// the deploy says it worked. Or return a read-back's `Corrupt` or `Decode` as it is: the answer
/// says the hashes, and the admin isn't told which file.
#[test]
fn a_deploy_over_a_damaged_unit_file_mends_it_or_says_it_cannot() {
    let dir = unique_temp_path("damaged-units");
    let text = "import { flow, route } from \"holon\"\n\nflow(\"mended\", { deployment: { port: 8197 } })\n\nroute.get(\"/hit/:name\", (req) => [req.params.name, \"hit\"].map((w) => w.toUpperCase()).join(\" \"))\n";
    let runs = |state: &AppState| data_call(state, "mended", "GET", "/hit/ann", "");
    // Another unit, of another flow: what a file spoilt as `OTHER` opens to.
    let other = holon_author::agent::plan(&text.replace("hit", "missed")).unwrap().units.into_iter().last().unwrap();
    let counted = Counted::with_other(other);
    let server_on = || test_state_with(store_at(&dir, Arc::clone(&counted) as Arc<dyn holon_host::AtRest>));
    let state = server_on();
    let acknowledge = asked_for(&state, "mended", text);
    assert_eq!(deploy_of(&state, "mended", text, &acknowledge).status_code, 200);
    let healthy = runs(&state);
    assert_eq!((healthy.0, healthy.1.as_str()), (200, "ANN HIT"));

    let plan = holon_author::agent::plan(text).unwrap();
    let root = parse_hash(&plan.unit).unwrap();
    let units: Vec<Hash> = plan.units.iter().map(|bytes| hash_unit(&decode_preimage(bytes).unwrap()).unwrap()).collect();
    // What the next start finds: the flow whole in the storage folder, read and checked unit by unit.
    let whole_on_disk = || {
        let next = server_on();
        closure(&next.store, root).is_ok_and(|loaded| units.iter().all(|u| loaded.resolve(u).is_some()))
    };
    let files: Vec<PathBuf> = unit_files(&dir).into_keys().collect();
    assert_eq!(files.len(), units.len(), "the storage folder holds the flow's units, and no other");
    assert!(files.len() >= 5, "a flow of {} units", files.len());
    let mut rows = 0;
    for file in &files {
        let whole = std::fs::read(file).unwrap();
        for (what, damage) in DAMAGES {
            for started_after in [false, true] {
                damage(file);
                let fresh;
                let server = if started_after {
                    fresh = server_on();
                    &fresh
                } else {
                    &state
                };
                let row = format!("a unit's file {what}, on the server {}", if started_after { "started after it" } else { "that deployed it" });
                let answer = deploy_of(server, "mended", text, &acknowledge);
                let (status, said) = (answer.status_code, String::from_utf8_lossy(&body_bytes(answer)).into_owned());
                assert_eq!(status, 200, "{row}: not mended: {said}");
                let ran = runs(server);
                assert_eq!((ran.0, ran.1.as_str()), (200, "ANN HIT"), "{row}: the deploy said it worked, and the flow doesn't run");
                assert!(whole_on_disk(), "{row}: the deploy said it worked, and the storage folder doesn't hold the flow whole: the next start pauses it");
                rows += 1;

                // The same damage, with what is written again spoilt (its file doesn't open, or
                // opens to other bytes): refused, in the words of any failure of the store's own
                // files, never its hashes, and the file named to the admin alone (`Failed`).
                for spoil in [SEALED, GARBLED, OTHER] {
                    let row = format!("{row}, written again {}", ["", "unopenable", "as no unit", "as another unit"][usize::from(spoil)]);
                    // From the whole file each time: a damage done over the last round's spoilt
                    // write could undo it (a byte flipped back).
                    std::fs::write(file, &whole).unwrap();
                    damage(file);
                    counted.spoils.store(spoil, Ordering::SeqCst);
                    let answer = deploy_of(server, "mended", text, &acknowledge);
                    counted.spoils.store(0, Ordering::SeqCst);
                    let (status, said) = (answer.status_code, String::from_utf8_lossy(&body_bytes(answer)).into_owned());
                    assert_eq!(status, 500, "{row}: {said}");
                    assert!(said.contains(crate::failing::STORE_FAILED), "{row}: not in the store's words: {said}");
                    let raw = units.iter().any(|u| said.contains(&to_hex(u))) || ["Corrupt", "Decode", "key", "["].iter().any(|w| said.contains(w));
                    assert!(!raw && !said.contains(&dir), "{row}: says a hash, a raw error or a place: {said}");
                    assert!(!whole_on_disk(), "{row}: the next start would load it");
                    if !started_after {
                        let ran = runs(server);
                        assert_eq!((ran.0, ran.1.as_str()), (200, "ANN HIT"), "{row}: the version it ran is no longer running");
                    }
                    if *what == "bytes changed" && file == &files[0] && !started_after {
                        println!("refused when a mend fails ({row}): {status} {said}");
                    }
                }
                std::fs::write(file, &whole).unwrap();
            }
        }
    }
    assert_eq!(rows, files.len() * DAMAGES.len() * 2);

    // What the admin reads of a mend that failed names the file, as for every failure of a file
    // of the store's (`AtRest::failed`), whichever way it failed.
    let mut disk = FileStore::new(&dir, Arc::clone(&counted) as Arc<dyn holon_host::AtRest>).unwrap();
    let unit = decode_preimage(&plan.units[0]).unwrap();
    let file = Path::new(&dir).join(crate::at_rest::keys().name(&hash_unit(&unit).unwrap()));
    for spoil in [SEALED, GARBLED, OTHER] {
        std::fs::write(&file, b"damaged").unwrap();
        counted.spoils.store(spoil, Ordering::SeqCst);
        let failed = disk.put(&unit);
        counted.spoils.store(0, Ordering::SeqCst);
        let Err(holon_host::StoreError::Io(e)) = failed else { panic!("spoilt {spoil}: {failed:?}") };
        let why = crate::failing::Failed::in_io(&e).map(|f| f.for_the_admin().to_string()).unwrap_or_else(|| panic!("spoilt {spoil}: not the store's own failure: {e}"));
        assert!(why.contains(&file.display().to_string()), "spoilt {spoil}: the admin isn't told which file: {why}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
