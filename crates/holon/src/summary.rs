//! The host at a glance, as the console's Overview shows it (`GET /summary?hours=24`):
//!
//! - each deployment's runs and failures hour by hour, and how long its runs in the window took
//!   (the median), counted from what its log keeps of each run with no line read (recorder.rs's
//!   `hourly` and `median_ms`), when its newest run on record started, and its unrecorded
//!   handlers' runs (their tallies, which have no hours);
//! - the host's totals: runs and failures in the window, and how many flows run, are paused or are
//!   stopped;
//! - the newest runs across every flow, from what each log holds in memory: when, which route, the
//!   status it answered and whether it failed, never what came in or went out;
//! - its run logs: how many runs they hold on record, the breaks each found in its chain as it was
//!   read and written, the witness its heads go to (heads.rs), and the last check.
//!
//! `POST /summary/check` checks every log again now: it reads each line of each (with the log's
//! lock released, `LogCell::each_line`) and finds where a line doesn't name the hash of the one
//! before it, as the log does as it opens. What it found is kept, and the summary says it until
//! the next check (kept in `AppState::checked`). The same chain `holon verify` checks offline, for one deployment's export.

use std::sync::Arc;

use rouille::{Request, Response};
use serde::{Deserialize, Serialize};

use crate::lifecycle::Status;
use crate::recorder::{line_hash, LogCell};
use crate::AppState;

/// The longest window a summary counts: a week of hours.
const MAX_HOURS: usize = 24 * 7;
/// How many of the newest runs across every flow it says.
const LATEST: usize = 10;

/// A summary, as `GET /summary` answers it.
#[derive(Serialize)]
struct Summary {
    /// When it was made, and the hours it counts: `hours` of them ending at `at_ms`, the oldest
    /// first in each deployment's `runs` and `failed`.
    at_ms: u64,
    hours: usize,
    totals: Totals,
    deployments: Vec<FlowSummary>,
    latest: Vec<Latest>,
    chain: Chain,
}

#[derive(Serialize, Default)]
struct Totals {
    /// Runs the logs hold that started in the window, and of them those that failed.
    runs: u64,
    failed: u64,
    running: usize,
    paused: usize,
    stopped: usize,
}

#[derive(Serialize)]
struct FlowSummary {
    slug: String,
    status: Status,
    /// Its runs in each hour, and of them those that failed (an error, or a 5xx answered).
    runs: Vec<u64>,
    failed: Vec<u64>,
    /// How long its runs in the window took, the middle of them: none if it had none.
    p50_ms: Option<f64>,
    /// When its newest run on record started, in the window or before it: none if it has none.
    last_ms: Option<u64>,
    /// Its unrecorded handlers' runs, all told: never logged, so never in an hour.
    unrecorded: Unrecorded,
    /// How many runs its log holds, its head (hex), and the runs whose line doesn't name the one
    /// before it.
    on_record: usize,
    head: String,
    breaks: Vec<u64>,
}

#[derive(Serialize, Default)]
struct Unrecorded {
    runs: u64,
    failed: u64,
}

/// One of the newest runs: which, when, how long, and how it ended.
#[derive(Serialize)]
struct Latest {
    slug: String,
    seq: u64,
    at_ms: u64,
    duration_ms: f64,
    kind: String,
    route: Option<String>,
    status: Option<u16>,
    failed: bool,
    /// It waited, for an approval or an event, rather than answering: a later run goes on with it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    waited: bool,
}

#[derive(Serialize)]
struct Chain {
    /// The runs every log holds, and how many breaks they found as they were read and written.
    on_record: usize,
    breaks: usize,
    /// Where the logs' heads go (to whoever views the host), and when it last took a batch, if
    /// heads are exported.
    witness: Option<WitnessShown>,
    /// The last check, if there was one since the server started.
    checked: Option<Check>,
}

/// The witness as the summary says it: where it is only to whoever views the host (`host.view`),
/// as where the server keeps its data is; anyone else is told that one is set, when it last took
/// the heads and how many wait.
#[derive(Serialize)]
struct WitnessShown {
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    taken_ms: Option<u64>,
    waiting: usize,
}

/// What a check found (`POST /summary/check`).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Check {
    at_ms: u64,
    /// The lines it read, across every log.
    runs: u64,
    /// Each run whose line doesn't name the hash of the line before it.
    breaks: Vec<Break>,
    /// Each log's head as it read it: the hash of its newest line.
    heads: Vec<(String, String)>,
    /// The lines it read of each log, by its deployment: what `runs` adds up, for a caller who may
    /// see only some.
    #[serde(skip)]
    each: Vec<(String, u64)>,
    /// The server's records kept a line at a time (the activity list, the secrets' change
    /// history), each line read again: how many can't be read, and why. Only to whoever views the
    /// host: a line that can't be read can't be told to be any flow's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lists: Vec<ListCheck>,
}

/// One of the server's records kept a line at a time, as the check read it: its lines, how many
/// can't be read, how many of those under a key the key file doesn't have (the others were
/// changed, or not written by this server), and whether it couldn't be read at all (why is on
/// the server's output, never in an answer).
#[derive(Serialize, Clone, Debug, PartialEq)]
struct ListCheck {
    list: &'static str,
    lines: usize,
    unreadable: usize,
    key_missing: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    not_read: bool,
}

impl ListCheck {
    fn of(list: &'static str, checked: Option<std::io::Result<crate::at_rest::LinesChecked>>) -> Option<ListCheck> {
        match checked? {
            Ok(c) => Some(ListCheck { list, lines: c.lines, unreadable: c.failing, key_missing: c.key_missing, not_read: false }),
            Err(e) => {
                eprintln!("holon: the check couldn't read {list}: {e}");
                Some(ListCheck { list, lines: 0, unreadable: 0, key_missing: 0, not_read: true })
            }
        }
    }
}

impl Check {
    /// What it found of the logs whose deployments `sees` says a caller may see the runs of: no
    /// other deployment's name, head or count goes to them (audit R51).
    pub(crate) fn seen(&self, sees: impl Fn(&str) -> bool, sees_host: bool) -> Check {
        let each: Vec<(String, u64)> = self.each.iter().filter(|(slug, _)| sees(slug)).cloned().collect();
        Check {
            at_ms: self.at_ms,
            runs: each.iter().map(|(_, n)| n).sum(),
            breaks: self.breaks.iter().filter(|b| sees(&b.slug)).cloned().collect(),
            heads: self.heads.iter().filter(|(slug, _)| sees(slug)).cloned().collect(),
            each,
            lists: if sees_host { self.lists.clone() } else { Vec::new() },
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
struct Break {
    slug: String,
    seq: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `GET /summary?hours=24` (1 to a week of hours), of the deployments `who` may see the runs of.
pub(crate) fn handle_get_summary(state: &AppState, request: &Request, who: &crate::access::Caller) -> Response {
    let hours = request.get_param("hours").and_then(|h| h.parse::<usize>().ok()).unwrap_or(24).clamp(1, MAX_HOURS);
    let sees = |slug: &str| crate::can::can(who, crate::can::Action::RunView, &crate::can::Resource::Flow(slug)).is_ok();
    Response::json(&summary(state, now_ms(), hours, sees, crate::can::sees_data(who)))
}

fn summary(state: &AppState, at_ms: u64, hours: usize, sees: impl Fn(&str) -> bool, sees_host: bool) -> Summary {
    // The table only to find each log, so a summary never holds up a deployment's runs.
    let found: Vec<(String, Status, Unrecorded, Arc<LogCell>)> = state
        .deployments
        .lock()
        .unwrap()
        .iter()
        .filter(|(slug, _)| sees(slug))
        .map(|(slug, dep)| {
            let unrecorded = dep.tallies.values().fold(Unrecorded::default(), |u, t| Unrecorded { runs: u.runs + t.runs, failed: u.failed + t.failed });
            (slug.clone(), dep.life.status, unrecorded, Arc::clone(&dep.log))
        })
        .collect();
    let mut totals = Totals::default();
    let mut latest: Vec<Latest> = Vec::new();
    let mut deployments = Vec::with_capacity(found.len());
    for (slug, status, unrecorded, log) in found {
        let ((runs, failed), p50_ms, last_ms, on_record, head, breaks) = log.with(|log| {
            latest.extend(log.newest().take(LATEST).map(|e| Latest {
                slug: slug.clone(),
                seq: e.seq,
                at_ms: e.at_ms,
                duration_ms: e.duration_ms,
                kind: e.kind.clone(),
                route: e.route.clone(),
                status: e.status,
                failed: crate::recorder::ran_failed(e),
                waited: !e.parked.is_empty(),
            }));
            let last_ms = log.newest().next().map(|e| e.at_ms);
            (log.hourly(at_ms, hours), log.median_ms(at_ms, hours), last_ms, log.runs_kept(), log.head().to_string(), log.breaks().to_vec())
        });
        totals.runs += runs.iter().sum::<u64>();
        totals.failed += failed.iter().sum::<u64>();
        match status {
            Status::Running => totals.running += 1,
            Status::Paused => totals.paused += 1,
            Status::Stopped => totals.stopped += 1,
        }
        deployments.push(FlowSummary { slug, status, runs, failed, p50_ms, last_ms, unrecorded, on_record, head, breaks });
    }
    latest.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| b.seq.cmp(&a.seq)));
    latest.truncate(LATEST);
    let chain = Chain {
        on_record: deployments.iter().map(|d| d.on_record).sum(),
        breaks: deployments.iter().map(|d| d.breaks.len()).sum(),
        witness: crate::heads::witness().map(|w| WitnessShown { address: sees_host.then_some(w.address), taken_ms: w.taken_ms, waiting: w.waiting }),
        checked: state.checked.lock().unwrap().as_ref().map(|c| c.seen(&sees, sees_host)),
    };
    Summary { at_ms, hours, totals, deployments, latest, chain }
}

/// `POST /summary/check`: every log's chain checked again now, line by line; what it found is
/// kept for the summary, and answered of the deployments `who` may see the runs of.
pub(crate) fn handle_post_check(state: &AppState, who: &crate::access::Caller) -> Response {
    let check = check_all(state, now_ms());
    *state.checked.lock().unwrap() = Some(check.clone());
    let sees = |slug: &str| crate::can::can(who, crate::can::Action::RunView, &crate::can::Resource::Flow(slug)).is_ok();
    Response::json(&check.seen(sees, crate::can::sees_data(who)))
}

fn check_all(state: &AppState, at_ms: u64) -> Check {
    let logs: Vec<(String, Arc<LogCell>)> = state.deployments.lock().unwrap().iter().map(|(slug, dep)| (slug.clone(), Arc::clone(&dep.log))).collect();
    let mut check = Check { at_ms, runs: 0, breaks: Vec::new(), heads: Vec::with_capacity(logs.len()), each: Vec::with_capacity(logs.len()), lists: Vec::new() };
    for (slug, log) in logs {
        let (runs, breaks, head) = check_log(&log);
        check.runs += runs;
        check.each.push((slug.clone(), runs));
        check.breaks.extend(breaks.into_iter().map(|seq| Break { slug: slug.clone(), seq }));
        check.heads.push((slug, head));
    }
    // The server's records, each read a line at a time: on asking only, as the logs are.
    check.lists.extend(ListCheck::of("activity", state.activity.check()));
    check.lists.extend(ListCheck::of("secrets history", state.secrets.check_history()));
    check
}

/// What a check reads of a line: its run and the hash it names.
#[derive(Deserialize)]
struct Linked {
    seq: u64,
    #[serde(default)]
    prev: String,
}

/// One log's lines read again: how many, the runs whose line doesn't follow the one before (as
/// the log finds them as it opens, recorder.rs), and the hash of the newest. A line that doesn't
/// parse (the newest, cut short as it is written) is left out.
fn check_log(log: &LogCell) -> (u64, Vec<u64>, String) {
    let (mut runs, mut breaks, mut head, mut chained) = (0u64, Vec::new(), String::new(), false);
    let read = log.each_line(|line| {
        let Ok(linked) = serde_json::from_str::<Linked>(line) else { return };
        if (chained || !linked.prev.is_empty()) && !head.is_empty() && linked.prev != head {
            breaks.push(linked.seq);
        }
        chained |= !linked.prev.is_empty();
        head = line_hash(line);
        runs += 1;
    });
    if let Err(e) = read {
        eprintln!("holon: a run log's chain is checked only as far as its lines could be read: {e}");
    }
    (runs, breaks, head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::{Log, LogEntry};

    fn entry(at_ms: u64, status: Option<u16>, error: Option<&str>) -> LogEntry {
        LogEntry { at_ms, status, error: error.map(str::to_string), kind: "request".into(), route: Some("GET /".into()), ..LogEntry::default() }
    }

    const HOUR: u64 = 3600 * 1000;

    #[test]
    fn a_log_counts_its_runs_and_failures_by_hour() {
        let now = 100 * HOUR;
        let mut log = Log::open(None);
        // One before the window, not counted; three hours back, one that answered; two back, one
        // that failed (an error); this last hour, a 503 (failed) and a 404 (answered, not failed).
        log.push(entry(now - 30 * HOUR, Some(200), None));
        log.push(entry(now - 2 * HOUR - 1, Some(200), None));
        log.push(entry(now - 2 * HOUR + 5, None, Some("boom")));
        log.push(entry(now - HOUR + 1, Some(503), None));
        log.push(entry(now - 10, Some(404), None));
        let (runs, failed) = log.hourly(now, 24);
        assert_eq!(runs.len(), 24);
        assert_eq!(&runs[21..], &[1, 1, 2]);
        assert_eq!(&failed[21..], &[0, 1, 1]);
        assert_eq!(runs.iter().sum::<u64>(), 4, "the run before the window isn't counted");
        assert_eq!(log.runs_kept(), 5);
    }

    #[test]
    fn a_log_answers_the_median_time_of_its_runs_in_the_window() {
        let now = 100 * HOUR;
        let took = |at_ms: u64, duration_ms: f64| LogEntry { duration_ms, ..entry(at_ms, Some(200), None) };
        let mut log = Log::open(None);
        assert_eq!(log.median_ms(now, 24), None, "no runs, no median");
        // Before the window: not counted, however long it took.
        log.push(took(now - 30 * HOUR, 9000.0));
        assert_eq!(log.median_ms(now, 24), None);
        for (at, ms) in [(now - 3 * HOUR, 40.0), (now - 2 * HOUR, 10.0), (now - HOUR - 1, 30.0), (now - 10, 20.0)] {
            log.push(took(at, ms));
        }
        // 10, 20, 30, 40: the lower of the middle two.
        assert_eq!(log.median_ms(now, 24), Some(20.0));
        log.push(took(now - 5, 25.0));
        assert_eq!(log.median_ms(now, 24), Some(25.0));
        // The last hour only: 20 and 25.
        assert_eq!(log.median_ms(now, 1), Some(20.0));
    }

    #[test]
    fn failures_of_runs_no_longer_kept_are_let_go_of() {
        let now = 10 * HOUR;
        let mut log = Log::open_keeping(None, 2);
        log.push(entry(now - 3, None, Some("boom")));
        log.push(entry(now - 2, Some(200), None));
        log.push(entry(now - 1, Some(200), None));
        let (runs, failed) = log.hourly(now, 1);
        assert_eq!((runs, failed), (vec![2], vec![0]));
    }

    #[test]
    fn a_check_reads_every_line_and_finds_a_line_changed_outside_holon() {
        let dir = std::env::temp_dir().join(format!("holon-summary-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("flow.log.jsonl");
        let mut log = Log::open(Some(path.clone()));
        for i in 0..4 {
            log.push(entry(1000 + i, Some(200), None));
        }
        let head = log.head().to_string();
        drop(log);
        let cell = LogCell::new(Log::open(Some(path.clone())));
        let (runs, breaks, read) = check_log(&cell);
        assert_eq!((runs, breaks, read), (4, vec![], head));
        // Run 2's line changed: run 3 no longer names it.
        let mut lines = crate::at_rest::testing::open_lines(&path);
        lines[2] = lines[2].replace("\"status\":200", "\"status\":201");
        crate::at_rest::testing::write_lines(&path, &lines);
        let cell = LogCell::new(Log::open(Some(path)));
        let (runs, breaks, _) = check_log(&cell);
        assert_eq!((runs, breaks), (4, vec![3]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
