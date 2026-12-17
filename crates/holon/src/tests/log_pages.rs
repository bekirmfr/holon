//! What a read of a deployment's runs makes the server build: one run asked for is one run read,
//! wherever it is among those the log keeps; and no page of `GET …/log` holds more than its bound
//! of whole runs, whoever asks it. Measured with runs of kilobytes and the bound made small, by
//! the bytes of runs' lines the server read whole for the answer (`recorder::BUILT`) and the
//! answer's own bytes, never a process's memory.
//!
//! Why: `holon runs <slug> --run N` asked for every run after N, whole (`limit=100000`), and
//! picked N out: with runs of 2.6 MB and 300 kept, the oldest took 34 s, a 770 MB answer, 12 GB of
//! the server's memory and 6.5 GB of the command's (2026-12-02). The server built any page asked
//! for, of any size, about sixteen times its bytes in memory.
//!
//! **Marks:** docs/engineering/capabilities/run-records-and-verify.md#Reading the runs

use super::*;
use crate::recorder::{BUILT, PAGE_BYTES_HERE};
use std::path::PathBuf;

const FLOW: &str = r#"import { action, flow } from "holon"
import state from "state"

flow("pages", { deployment: { keep: { runs: 72 } } })

export const echo = action((x) => {
  state.n = (state.n ?? 0) + 1
  return x
})
"#;

/// How long each run's input is: a run's line holds it twice (its input and its answer).
const PAD: usize = 20_000;

/// A deployment keeping 72 runs of the 100 it ran, each about `2 * PAD` bytes: the newest 32 in
/// memory, its file holding the newest 34 to 68, the older sealed, so a run asked for may be in
/// any of the three.
struct Pages {
    state: AppState,
    data: PathBuf,
    oldest: u64,
    newest: u64,
    /// The longest line of a run it keeps.
    line: u64,
}

impl Drop for Pages {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn pages() -> Pages {
    let mut state = test_state();
    let data = PathBuf::from(unique_temp_path("log-pages"));
    std::fs::create_dir_all(&data).unwrap();
    state.deployments_path = data.join("deployments.json").display().to_string().into();
    let plan = holon_author::agent::plan(FLOW).unwrap_or_else(|e| panic!("{e}"));
    let requirements = plan.requirements.clone().unwrap();
    for u in &plan.units {
        assert_eq!(route(&state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    let preview = body_json(route(&state, &req("POST", "/deploy/preview", serde_json::to_vec(&serde_json::json!({ "slug": "pages", "unit": plan.unit, "requirements": requirements })).unwrap())));
    let ask = serde_json::json!({ "acknowledge": preview["needs_approval"], "requirements": requirements });
    assert_eq!(deploy_json(&state, "pages", parse_hash(&plan.unit).unwrap(), ask).status_code, 200);
    state.deployments.lock().unwrap()["pages"].log.with(|l| l.set_hot(34));
    for i in 0..100 {
        let body = serde_json::to_vec(&serde_json::json!({ "pad": format!("{i:05}{}", "p".repeat(PAD)) })).unwrap();
        assert_eq!(route(&state, &req("POST", "/trigger/pages/echo", body)).status_code, 200);
        if i % 4 == 0 {
            crate::recorder::sync_logs(&state.deployments).unwrap();
            state.deployments.lock().unwrap()["pages"].log.cut_if_planned();
        }
    }
    crate::recorder::sync_logs(&state.deployments).unwrap();
    state.deployments.lock().unwrap()["pages"].log.cut_if_planned();
    let log = Arc::clone(&state.deployments.lock().unwrap()["pages"].log);
    assert!(log.with(|l| l.sealed_holds()).0 > 0, "its older runs sealed");
    let runs = log.after(None, usize::MAX).unwrap();
    assert_eq!(runs.len(), 72, "the runs it keeps");
    let line = runs.iter().map(|r| serde_json::to_string(r).unwrap().len() as u64).max().unwrap();
    assert!(line > 2 * PAD as u64, "a run's line holds its input and its answer: {line}");
    Pages { state, data, oldest: runs[0].seq, newest: runs[71].seq, line }
}

/// What `url` answered (its status, its body's bytes, the runs on it, `earlier`), and the bytes
/// of runs' lines the server read whole to answer it.
fn ask(p: &Pages, url: &str) -> (u16, usize, Vec<u64>, Option<u64>, u64) {
    BUILT.with(|b| b.set(0));
    let response = route(&p.state, &req("GET", url, vec![]));
    let status = response.status_code;
    let body = body_bytes(response);
    let built = BUILT.with(std::cell::Cell::get);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let seqs = v["entries"].as_array().map(|e| e.iter().filter_map(|e| e["seq"].as_u64()).collect()).unwrap_or_default();
    (status, body.len(), seqs, v["earlier"].as_u64(), built)
}

/// Guards: whatever shows one run (`holon runs --run N`, an agent's `explain` with a run) asks the
/// server for that run alone, and the server reads that run alone: the answer and what it read
/// are about one run's bytes, whether the run is the newest (in memory), one its file holds, or
/// the oldest it keeps (in a sealed segment), however many came after it.
/// Why: `holon runs --run N` asked for every run after N whole and picked N out, so the older the
/// run, the larger the answer: 770 MB and 12 GB of the server's memory for the oldest of 300 runs
/// of 2.6 MB (2026-12-02).
/// If it fails: a reader of one run asks for more than `opscmd::one_run`'s query, or the server
/// reads more of the log than the runs a page holds (`Log::plan_page`, `Wanted::read_each`).
#[test]
fn asking_for_one_run_moves_one_runs_bytes_wherever_it_is() {
    let p = pages();
    let middle = p.newest - 50;
    for (seq, where_) in [(p.newest, "in memory"), (middle, "in its file"), (p.oldest, "sealed"), (p.oldest + 1, "sealed")] {
        let url = format!("/deployments/pages/log?{}", crate::opscmd::one_run(seq));
        let (status, bytes, seqs, earlier, built) = ask(&p, &url);
        assert_eq!(status, 200, "run {seq} ({where_})");
        assert_eq!(seqs, [seq], "run {seq} ({where_}) alone");
        assert_eq!(earlier, None, "run {seq}: nothing asked for left out");
        assert!(bytes as u64 <= p.line + 1024, "run {seq} ({where_}): a {bytes}-byte answer for a run of {} bytes", p.line);
        assert!(built <= p.line, "run {seq} ({where_}): read {built} bytes of runs for a run of {} bytes", p.line);
    }
}

/// Every reader of a deployment's runs, as it asks the server for them: the command line's, the
/// agents' (`holon mcp`), the terminal console's and the web editor's (server.ts, useFlowLog.ts),
/// and any page asked whole by hand.
fn callers(p: &Pages) -> Vec<(&'static str, String)> {
    // The console's, as workbench/client.rs makes them.
    use crate::workbench::client as console;
    let one = |seq| format!("/deployments/pages/log?{}", crate::opscmd::one_run(seq));
    let (old, new) = (p.oldest + 3, p.newest - 3);
    vec![
        ("holon runs --run (the oldest)", one(p.oldest)),
        ("holon runs --run (the newest)", one(p.newest)),
        ("holon runs --last 200", "/deployments/pages/log/heads?limit=200".into()),
        ("holon history", "/deployments/pages/log/heads?limit=200".into()),
        ("agent explain, a run", one(old)),
        ("agent explain, the newest", "/deployments/pages/log?limit=1".into()),
        ("agent call: may it read the steps", "/deployments/pages/log?limit=0".into()),
        ("agent runs", "/deployments/pages/log/heads?limit=200".into()),
        ("console: a flow's page and View runs", console::runs_path("pages")),
        ("console: the list a viewer sees", console::heads_path("pages", console::RUNS)),
        ("console: a deployment's row", console::recent_path("pages")),
        ("console: a run picked (the oldest)", console::run_path("pages", p.oldest)),
        ("console: a run picked (the newest)", console::run_path("pages", p.newest)),
        ("editor: a run's page", format!("/deployments/pages/log?after={}&through={new}", new - 1)),
        ("editor: the runs beside it", format!("/deployments/pages/log?after={}&through={}&brief=1", new - 2, new + 1)),
        ("editor: the list of runs", "/deployments/pages/log?brief=1".into()),
        ("editor: what is new", format!("/deployments/pages/log?after={old}&brief=1")),
        ("editor: the list a viewer sees", "/deployments/pages/log/heads".into()),
        ("by hand: the default page", "/deployments/pages/log".into()),
        ("by hand: every run after one", format!("/deployments/pages/log?after={}&limit=100000", p.oldest - 1)),
        ("by hand: every run", "/deployments/pages/log?limit=100000".into()),
    ]
}

/// Guards: no `GET …/log` page holds more whole runs than its bound (`recorder::PAGE_BYTES`, here
/// five runs' worth), whoever asks it and however much they ask for: the server reads no more of
/// them than the bound and one run (a run longer than the bound is read alone), and the answer is
/// no longer than that; a page that leaves runs out says the newest of them (`earlier`), and
/// asking `through` it gives the next page, until every run asked for was given once. A page of
/// briefs or of the list's heads holds each run shortened, so its answer is within the bound too.
/// Why: the server built whatever page was asked for in memory, about sixteen times its bytes:
/// 12 GB for one request (2026-12-02).
/// If it fails: `log_page` (deploy.rs) reads whole runs without `page_bytes()`, or
/// `Log::plan_page` / `Wanted::read_each` read past it.
#[test]
fn no_log_page_builds_past_its_bound_for_any_reader() {
    let p = pages();
    let bound = 5 * p.line;
    PAGE_BYTES_HERE.with(|b| b.set(bound));
    for (who, url) in callers(&p) {
        let (status, bytes, seqs, earlier, built) = ask(&p, &url);
        assert_eq!(status, 200, "{who}: {url}");
        assert!(bytes as u64 <= bound + p.line + 4096, "{who}: a {bytes}-byte answer, past the bound {bound} ({url})");
        if url.contains("brief=1") || url.contains("/heads") {
            continue;
        }
        assert!(built <= bound + p.line, "{who}: read {built} bytes of runs, past the bound {bound} ({url})");
        // A page that left runs out names the newest of them; through it, the rest, page by page,
        // each run once, oldest first.
        let Some(mut through) = earlier else { continue };
        let mut given: Vec<u64> = seqs;
        let after = url.split("after=").nth(1).and_then(|a| a.split('&').next()).and_then(|a| a.parse::<u64>().ok());
        let limit = url.split("limit=").nth(1).and_then(|l| l.split('&').next()).unwrap_or("200");
        let from = after.map(|a| format!("after={a}&")).unwrap_or_default();
        loop {
            let (status, _, more, next, built) = ask(&p, &format!("/deployments/pages/log?{from}through={through}&limit={limit}"));
            assert_eq!(status, 200, "{who}: the page through {through}");
            assert!(built <= bound + p.line, "{who}: the page through {through} read {built} bytes");
            assert_eq!(more.last(), Some(&through), "{who}: the page through {through} ends at it: {more:?}");
            given.splice(0..0, more);
            match next {
                Some(n) => through = n,
                None => break,
            }
        }
        let wanted: Vec<u64> = (after.map_or(p.oldest, |a| a + 1)..=p.newest).collect();
        assert_eq!(given, wanted, "{who}: page by page, every run asked for");
    }
}
