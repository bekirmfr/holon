//! What a deploy does with the units of its text in the storage folder: a unit already there is
//! left as it is (`FileStore::put`), a deploy of a text deployed before writes no unit and reads
//! none from disk (`deploy::deploy` takes its kinds of steps from the closure it loaded), and a
//! unit file damaged on disk never ends in a deploy that says it worked for a flow that can't run.
//!
//! Measured on 2026-12-07: a flow of 2,238 units took about 115 s to deploy and 6 s to compile.
//! Every deploy wrote each unit twice (the preview, then the deploy), each write synced on its
//! own, and read each back twice.
//!
//! **Marks:** docs/manual/guides/deploying.md#What a deploy does

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The server's own sealing, counting the unit files it seals (each about to be written) and the
/// unit files it opens (each just read from disk).
struct Counted {
    inner: Arc<dyn holon_host::AtRest>,
    sealed: AtomicUsize,
    opened: AtomicUsize,
}

impl Counted {
    fn now(&self) -> (usize, usize) {
        (self.sealed.load(Ordering::SeqCst), self.opened.load(Ordering::SeqCst))
    }
}

impl holon_host::AtRest for Counted {
    fn seal(&self, role: &'static str, plain: &[u8]) -> std::io::Result<Vec<u8>> {
        if role == holon_host::role::UNIT {
            self.sealed.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.seal(role, plain)
    }
    fn open(&self, role: &'static str, sealed: &[u8]) -> std::io::Result<Vec<u8>> {
        if role == holon_host::role::UNIT {
            self.opened.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.open(role, sealed)
    }
    fn name(&self, hash: &Hash) -> String {
        self.inner.name(hash)
    }
    fn data_folder(&self, path: &Path) -> std::io::Result<()> {
        self.inner.data_folder(path)
    }
    fn failed(&self, path: &Path, e: std::io::Error) -> std::io::Error {
        self.inner.failed(path, e)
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
/// **Break:** take the `exists` test out of `FileStore::put`: every unit is sealed and written
/// again (the server's sealing never gives the same bytes twice), and the first unit fails here.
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

/// **Guards:** a deploy of a text whose units are in the storage folder writes no unit
/// (`FileStore::put`), and reads none from disk once its closure is in memory: `deploy::deploy`
/// takes its kinds of steps from the closure it loaded (`Loaded::kinds_of_steps`), not from the
/// store again. The first deploy of a text reads each unit it wrote at most once.
///
/// **Why:** a repeat deploy costs the compile, not the store. On the flow measured, the store
/// took about 100 s of a 115 s deploy: two passes of writes, a pass of reads for the closure and
/// another for the kinds of steps.
///
/// **Break:** take the `exists` test out of `FileStore::put` (the second round seals every unit
/// and their files change); or have `deploy::deploy` call `units::kinds_of_steps(store, …)` again
/// (the first round opens each unit twice, the second opens every unit).
#[test]
fn a_repeat_deploy_writes_no_unit_and_reads_none_from_disk() {
    let dir = unique_temp_path("repeat-deploy");
    let counted = Arc::new(Counted { inner: crate::at_rest::store(), sealed: AtomicUsize::new(0), opened: AtomicUsize::new(0) });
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
        let was = counted.now();
        let acknowledge = asked_for(&state, sample.name, sample.text);
        deployed += usize::from(deploy_of(&state, sample.name, sample.text, &acknowledge).status_code == 200);
        asked.push(acknowledge);
        let (sealed, opened) = counted.now();
        assert!(opened - was.1 <= sealed - was.0, "{}: its first deploy wrote {} units and read {} from disk: a unit was read more than once", sample.name, sealed - was.0, opened - was.1);
    }
    assert!(deployed * 2 > samples.len(), "only {deployed} of {} samples deployed: the repeat below shows little", samples.len());
    let (sealed, _) = counted.now();
    assert!(sealed > 100, "only {sealed} units written for the samples");

    // The same again: nothing of the store's is written, nothing of it is read.
    let (files, was) = (unit_files(&dir), counted.now());
    assert_eq!(files.len(), sealed, "a unit written twice, or one not a file of its own");
    for (sample, acknowledge) in samples.iter().zip(&asked) {
        asked_for(&state, sample.name, sample.text);
        deploy_of(&state, sample.name, sample.text, acknowledge);
        let now = counted.now();
        assert_eq!((now.0 - was.0, now.1 - was.1), (0, 0), "{}: deployed again, it wrote and read this many units", sample.name);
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

/// Whether a deploy that says it worked leaves the flow whole in the storage folder on the server
/// that deployed it too, which holds its closure in memory: not until the owner chooses what a
/// redeploy over a damaged file does (see the test below).
const STORED_WHOLE_WHEREVER_DEPLOYED: bool = false;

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

/// **Guards:** whatever a deploy does with a unit file damaged on disk (writes it again, or
/// refuses and says why), it never answers that it deployed a flow that can't run. A deploy that
/// says it worked has a flow that answers; and on a server started after the damage, which holds
/// nothing of the flow in memory, the storage folder then holds the flow whole, so the next start
/// runs it too: `deploy::deploy` loads the closure it deploys from disk there, each unit checked
/// against its hash (`units::load_closure`), before it says so.
///
/// **Why:** `FileStore::put` no longer writes a unit whose file is there, so a redeploy no longer
/// mends a damaged one by the way. Each unit file of a flow is damaged each way, on the server
/// that deployed it and on one started after the damage.
///
/// Not held yet, and the owner's to choose: the server that deployed the flow holds its closure in
/// memory, so its redeploy over a damaged file says it worked, the flow goes on answering, and the
/// file stays damaged until the next start pauses the flow and says so. Whichever is chosen (the
/// deploy refuses, or writes the file again), `STORED_WHOLE_WHEREVER_DEPLOYED` becomes true.
///
/// **Break:** have `deploy::compiled` keep the closure of the units it just compiled in the flow
/// cache, without reading them back: a server started on a damaged file says it deployed, from
/// memory, a flow its storage folder doesn't hold.
#[test]
fn a_deploy_over_a_damaged_unit_file_never_says_it_worked_for_a_flow_that_cannot_run() {
    let dir = unique_temp_path("damaged-units");
    let text = "import { flow, route } from \"holon\"\n\nflow(\"mended\", { port: 8197 })\n\nroute.get(\"/hit/:name\", (req) => [req.params.name, \"hit\"].map((w) => w.toUpperCase()).join(\" \"))\n";
    let runs = |state: &AppState| data_call(state, "mended", "GET", "/hit/ann", "");
    let state = test_state_with(store_at(&dir, crate::at_rest::store()));
    let acknowledge = asked_for(&state, "mended", text);
    assert_eq!(deploy_of(&state, "mended", text, &acknowledge).status_code, 200);
    let healthy = runs(&state);
    assert_eq!((healthy.0, healthy.1.as_str()), (200, "ANN HIT"));

    let plan = holon_author::agent::plan(text).unwrap();
    let root = parse_hash(&plan.unit).unwrap();
    let units: Vec<Hash> = plan.units.iter().map(|bytes| hash_unit(&decode_preimage(bytes).unwrap()).unwrap()).collect();
    let files: Vec<PathBuf> = unit_files(&dir).into_keys().collect();
    assert_eq!(files.len(), units.len(), "the storage folder holds the flow's units, and no other");
    assert!(files.len() >= 5, "a flow of {} units", files.len());
    let (mut refused, mut worked) = (0, 0);
    for file in &files {
        let whole = std::fs::read(file).unwrap();
        for (what, damage) in DAMAGES {
            for started_after in [false, true] {
                damage(file);
                let fresh;
                let server = if started_after {
                    fresh = test_state_with(store_at(&dir, crate::at_rest::store()));
                    &fresh
                } else {
                    &state
                };
                let row = format!("a unit's file {what}, on the server {}", if started_after { "started after it" } else { "that deployed it" });
                let answer = deploy_of(server, "mended", text, &acknowledge);
                let (status, said) = (answer.status_code, String::from_utf8_lossy(&body_bytes(answer)).into_owned());
                if status == 200 {
                    let ran = runs(server);
                    assert_eq!((ran.0, ran.1.as_str()), (200, "ANN HIT"), "{row}: the deploy said it worked ({said}), and the flow doesn't run");
                    if started_after || STORED_WHOLE_WHEREVER_DEPLOYED {
                        let next = test_state_with(store_at(&dir, crate::at_rest::store()));
                        let stored = closure(&next.store, root).map(|loaded| units.iter().all(|u| loaded.resolve(u).is_some()));
                        assert!(matches!(stored, Ok(true)), "{row}: the deploy said it worked, and the storage folder doesn't hold the flow: the next start pauses it");
                    }
                    worked += 1;
                } else {
                    assert!(status >= 400 && !said.trim().is_empty(), "{row}: answered {status} {said:?}");
                    refused += 1;
                }
                std::fs::write(file, &whole).unwrap();
            }
        }
    }
    println!("damaged unit files: {worked} deploys worked and ran, {refused} were refused");
    let _ = std::fs::remove_dir_all(&dir);
}
