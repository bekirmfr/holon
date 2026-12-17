//! What removing a deployment keeps of its runs, and what it holds to keep them: its records
//! written as its log is read, a run at a time, wherever each run is (in memory, in its file,
//! sealed in a segment), and the archive the same export, byte for byte, as one made of its
//! whole log. Measured by what the removing thread holds (the counting allocator's
//! `holon_core::memory::held`) at each line read and each write to the sealed file
//! (`recorder::HELD_PEAK`), never by a process's memory.
//!
//! Why: the removal read the whole log into memory, then made the export, its JSON, its gzip and
//! its sealing, each whole: with 540 MiB of runs kept, removing the deployment took the server
//! from 256 MiB to 2 GiB for a few seconds (2026-12-02).
//!
//! **Marks:** docs/engineering/capabilities/run-records-and-verify.md#A removed deployment's records

use super::*;
use crate::recorder::HELD_PEAK;
use std::path::PathBuf;

const FLOW: &str = r#"import { flow, route } from "holon"
import state from "state"

flow("removing", { deployment: { port: 18381 } })

route.post("/echo", (req) => {
  const n = (state.n ?? 0) + 1
  state.n = n
  return `kept ${n}`
})
"#;

/// How long each run's request body is, which its line holds.
const PAD: usize = 50_000;

/// A deployment keeping the 100 runs it ran, each about `PAD` bytes, stopped: the
/// newest in memory, its file holding the newest 34, the older sealed in segments. Every tenth
/// run's request body is past what a line keeps inline (`recorder::BODY_INLINE`), so its line
/// keeps it by hash and the export ships its text.
struct Removing {
    state: AppState,
    data: PathBuf,
    /// Its lines and head, as a read of all of it gives them, and what the export of them is.
    lines: Vec<String>,
    /// The runs it keeps, by seq, as its runs list reads them.
    kept: Vec<u64>,
    whole: Vec<u8>,
}

impl Drop for Removing {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn removing() -> Removing {
    let mut state = test_state();
    let data = PathBuf::from(unique_temp_path("removal-records"));
    std::fs::create_dir_all(&data).unwrap();
    state.deployments_path = data.join("deployments.json").display().to_string().into();
    *state.policy.write().unwrap() = Arc::new(crate::permissions::Policy::parse("[grants]\nallow_private_addresses = true\n").unwrap());
    assert_eq!(deploy_text_to(&state, FLOW, &[]), "removing");
    state.deployments.lock().unwrap()["removing"].log.with(|l| l.set_hot(34));
    for i in 0..100 {
        let pad = if i % 10 == 0 { crate::recorder::BODY_INLINE + 1000 } else { PAD };
        let body = serde_json::to_vec(&serde_json::json!({ "pad": format!("{i:05}{}", "p".repeat(pad)) })).unwrap();
        let (status, said, _) = data_call(&state, "removing", "POST", "/echo", std::str::from_utf8(&body).unwrap());
        assert_eq!(status, 200, "{said}");
        if i % 4 == 0 {
            crate::recorder::sync_logs(&state.deployments).unwrap();
            state.deployments.lock().unwrap()["removing"].log.cut_if_planned();
        }
    }
    crate::recorder::sync_logs(&state.deployments).unwrap();
    state.deployments.lock().unwrap()["removing"].log.cut_if_planned();
    assert_eq!(route(&state, &req("POST", "/deployments/removing/stop", vec![])).status_code, 200);
    let (log, redactor, events, events_head) = {
        let deployments = state.deployments.lock().unwrap();
        let dep = &deployments["removing"];
        (Arc::clone(&dep.log), crate::secrets::Redactor::of(&dep.secrets), dep.events.lines(), dep.events.head().to_string())
    };
    let (sealed, in_memory) = (log.with(|l| l.sealed_holds()).0, log.with(|l| l.holds()).1);
    assert!(sealed > 0 && in_memory > 0, "runs sealed ({sealed}) and in memory ({in_memory})");
    // The runs it keeps, as the runs list reads them (`Wanted`, not the lines' reader).
    let kept: Vec<u64> = log.after(None, usize::MAX).unwrap().iter().map(|e| e.seq).collect();
    assert!(kept.len() > 34, "runs sealed, in its file and in memory: {}", kept.len());
    let (lines, head) = log.lines_to_head().unwrap();
    let export = verify::export_of(&state.store, &state.folders, Some(&redactor), "removing", lines.clone(), head, events, events_head, u64::MAX).unwrap();
    assert!(!export.blobs.is_empty() && !export.units.is_empty() && !export.events.is_empty(), "it ships texts ({}), units ({}) and events ({})", export.blobs.len(), export.units.len(), export.events.len());
    let whole = serde_json::to_vec(&export).unwrap();
    Removing { state, data, lines, whole, kept }
}

/// Remove it: where its records went.
fn remove(r: &Removing) -> PathBuf {
    let answer = body_json(route(&r.state, &req("DELETE", "/deployments/removing", vec![])));
    PathBuf::from(answer["records"].as_str().unwrap_or_else(|| panic!("where its records are: {answer}")))
}

/// Guards: removing a deployment holds about one of its runs at a time, not its log: what the
/// removing thread holds, at every line it reads and every write to the sealed file, grows by no
/// more than a few runs' lines and the gzip's and the files' buffers, whether the run is in
/// memory, in its file or sealed in a segment, and however many it keeps.
/// Why: read whole, then written as an export, its JSON, its gzip and its sealing each whole, the
/// records of 540 MiB of runs took the server from 256 MiB to 2 GiB for a few seconds
/// (2026-12-02).
/// If it fails: something on the removal's path holds what it read (deploy.rs `keep_records`,
/// verify.rs `write_export`, recorder.rs `Removal::each_to_head` and `Lines::each`, at_rest.rs
/// `Pieces`), or reads a segment whole (`segment_lines`).
#[test]
fn removing_a_deployment_reads_its_runs_one_at_a_time() {
    let r = removing();
    let log: usize = r.lines.iter().map(String::len).sum();
    let line = r.lines.iter().map(String::len).max().unwrap();
    let bound = (1 << 20) + 4 * line;
    assert!(log > 4 * bound, "the log ({log} bytes) is past a few runs ({bound})");
    HELD_PEAK.with(|p| p.set(i64::MIN));
    let before = holon_core::memory::held();
    let kept = remove(&r);
    let held = HELD_PEAK.with(std::cell::Cell::get) - before;
    assert!(kept.exists(), "{}", kept.display());
    assert!(held > 0, "it was measured: {held}");
    assert!(held <= bound as i64, "removing it held {held} bytes at once, past {bound} (a run's line is {line}, the log {log})");
}

/// Guards: a removed deployment's records hold every run it kept, sealed in segments, in its file
/// and in memory, and are the export of its whole log (its units, the texts its runs' bodies were
/// kept by, its timeline), byte for byte, as writing that export whole made them; sealed under
/// the deployment's keys, they verify.
/// Why: written as they are read, a line at a time, the records must stay what `holon verify`
/// checks, and what they always were.
/// If it fails: verify.rs `write_export` writes other than serde_json writes of `export_of`, or the
/// removal's read (`Removal::each_to_head`) gives other lines than a read of all of them.
#[test]
fn a_removed_deployments_records_hold_every_kept_run_and_verify() {
    let r = removing();
    let kept = remove(&r);
    let sealed = std::fs::read(&kept).unwrap();
    let gz = crate::at_rest::open_export(crate::at_rest::keys(), &sealed).unwrap();
    let mut json = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&gz[..]), &mut json).unwrap();
    assert!(json == r.whole, "the records are the whole log's export, byte for byte ({} and {} bytes)", json.len(), r.whole.len());
    let export = verify::read_export(&kept, || Ok(Arc::clone(crate::at_rest::keys()))).unwrap();
    assert_eq!(export.lines, r.lines, "its lines, as a read of all of them gives them");
    let seqs: std::collections::BTreeSet<u64> = export.lines.iter().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()?["seq"].as_u64()).collect();
    let missing: Vec<&u64> = r.kept.iter().filter(|s| !seqs.contains(s)).collect();
    assert!(missing.is_empty(), "every run it kept, sealed, in its file and in memory: {missing:?} missing");
    let report = verify::check(&export, Some(&export.head), &BTreeMap::new());
    assert!(report.ok(), "{}", verify::describe(&report, None));
}
