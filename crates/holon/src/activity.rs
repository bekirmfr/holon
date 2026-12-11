//! What was done on the control plane, by whom: each save, deploy, run, pause, stop, grant and
//! delete, appended to `<deployments>.activity.jsonl` beside the deployments file (in memory for
//! an in-memory server). A deployment or flow that is deleted takes its own records with it;
//! this log keeps that it was, and who did it. Secrets have their own audit (secrets.rs).
//! `GET /activity?limit=n` answers the newest first: all of it to a caller who views every flow,
//! and only what was done to the flows they view to one bound at some flows. What the server
//! warned of goes to whoever views the host alone, in its told words ([`WARNED`]).

use std::path::PathBuf;
use crate::sync::Mutex;

use rouille::{Request, Response};

use crate::access::Caller;
use crate::can::{can, everywhere, Action, Resource};
use crate::paths::Place;
use serde::{Deserialize, Serialize};

/// One thing done.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct ActivityEntry {
    pub(crate) at: u64,
    /// `saved`, `deleted flow`, `deployed`, `run`, `paused`, `stopped`, `granted`, `deleted`.
    pub(crate) action: String,
    /// The flow's or deployment's name.
    pub(crate) target: String,
    /// Who did it (access.rs's caller); absent on an open loopback server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) by: Option<String>,
    /// What they said of it: a deploy's note, kept with its grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    /// How they signed in, when through this machine's run file: `local:<user>`, the OS user (the
    /// plan's D45). The name is the account it is tied to; this says it was the run file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) via: Option<String>,
}

thread_local! {
    /// The run file the request this thread serves signed in through (`Caller::local`), which each
    /// entry it records says (`Via`).
    static VIA: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// While it lives, what this thread records came through the run file `local:<user>`, if any: set
/// once a request is let in (http.rs `route`), and put back when it is answered, a panic included.
pub(crate) struct Via(Option<String>);

impl Via {
    pub(crate) fn set(local: Option<&str>) -> Via {
        Via(VIA.with(|v| v.replace(local.map(String::from))))
    }
}

impl Drop for Via {
    fn drop(&mut self) {
        VIA.with(|v| *v.borrow_mut() = self.0.take());
    }
}

pub(crate) struct Activity {
    path: Option<PathBuf>,
    kept: Mutex<Vec<ActivityEntry>>,
}

/// The most entries `GET /activity` answers.
const MAX_READ: usize = 500;

impl Activity {
    /// Beside the deployments file, or in memory if that is kept nowhere.
    pub(crate) fn beside(deployments_path: &Place) -> Activity {
        let path = deployments_path.beside("activity.jsonl").map(PathBuf::from);
        Activity { path, kept: Mutex::new(Vec::new()) }
    }

    #[cfg(test)]
    pub(crate) fn memory() -> Activity {
        Activity::beside(&Place::Nowhere)
    }

    pub(crate) fn record(&self, action: &str, target: &str, by: Option<&str>) {
        self.record_noted(action, target, by, None);
    }

    /// Record it with what its doer said of it.
    pub(crate) fn record_noted(&self, action: &str, target: &str, by: Option<&str>, note: Option<&str>) {
        let via = VIA.with(|v| v.borrow().clone());
        let entry = ActivityEntry { at: crate::deploy::epoch_now(), action: action.into(), target: target.into(), by: by.map(String::from), note: note.map(String::from), via };
        let Some(path) = &self.path else {
            self.kept.lock().unwrap().push(entry);
            return;
        };
        let _one_at_a_time = self.kept.lock().unwrap();
        // A line at a time, each sealed under the server's keys (at_rest.rs, §5.2).
        let appended = serde_json::to_string(&entry).map_err(std::io::Error::other).and_then(|line| seal().append(path, &line));
        if let Err(e) = appended {
            eprintln!("holon: could not append to the activity log {path:?}: {e}");
        }
    }

    /// Every line of the list read again, streamed (the check, summary.rs): how many, and how many
    /// can't be read and why. None for a list kept in memory.
    pub(crate) fn check(&self) -> Option<std::io::Result<crate::at_rest::LinesChecked>> {
        self.path.as_ref().map(|path| seal().check_file(path))
    }

    /// The newest `limit` entries that `keep` keeps, newest first (what tests look for).
    #[cfg(test)]
    pub(crate) fn newest(&self, limit: usize, keep: impl Fn(&ActivityEntry) -> bool) -> Vec<ActivityEntry> {
        self.shown(limit, keep, false).into_iter().filter_map(|s| match s {
            Shown::Entry(e) => Some(e),
            Shown::Unreadable { .. } => None,
        }).collect()
    }

    /// The newest `limit` of what is shown, newest first: each entry `keep` keeps, and, when
    /// `unreadable`, each line that can't be read, at its place, with why (it can't be told
    /// whose it is, so only to whoever views every flow). The list is read a line at a time, and
    /// only the newest `limit` kept so far are held: never the whole list, which nothing bounds.
    pub(crate) fn shown(&self, limit: usize, keep: impl Fn(&ActivityEntry) -> bool, unreadable: bool) -> Vec<Shown> {
        let limit = limit.min(MAX_READ);
        let mut newest = std::collections::VecDeque::with_capacity(limit);
        let mut take = |s: Shown| {
            if limit > 0 {
                if newest.len() == limit {
                    newest.pop_front();
                }
                newest.push_back(s);
            }
        };
        match &self.path {
            None => self.kept.lock().unwrap().iter().filter(|e| keep(e)).cloned().map(Shown::Entry).for_each(&mut take),
            Some(path) => seal().each_read(path, |l| match l {
                Ok(l) => {
                    if let Ok(e) = serde_json::from_str::<ActivityEntry>(&l)
                        && keep(&e)
                    {
                        take(Shown::Entry(e));
                    }
                }
                Err(cause) if unreadable => take(Shown::Unreadable { unreadable: cause }),
                Err(_) => {}
            }),
        }
        newest.into_iter().rev().collect()
    }
}

/// What `GET /activity` shows at one place of the list: an entry, or a line that can't be read
/// and why (`{"unreadable": "key_missing" | "changed"}`).
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum Shown {
    Entry(ActivityEntry),
    Unreadable { unreadable: crate::at_rest::LineCant },
}

/// How the activity's lines are sealed.
fn seal() -> crate::at_rest::LineSeal {
    crate::at_rest::LineSeal::new(crate::at_rest::SERVER, crate::at_rest::role::ACTIVITY)
}

/// What is done to a flow, by the words its entry is kept in (flows.rs, deploy.rs, proposals.rs,
/// durable.rs, http.rs). What isn't here is shown only to whoever views every flow.
const DONE_TO_A_FLOW: &[&str] =
    &["saved", "deleted flow", "deployed", "restored", "restored state", "asked to restore", "proposed", "declined", "approved", "granted", "run", "paused", "stopped", "deleted"];

/// The flow `e` was done to, if it was: its target, or a decision's run's ("payout run 7 at "ok"").
fn flow_of(e: &ActivityEntry) -> Option<&str> {
    DONE_TO_A_FLOW.contains(&e.action.as_str()).then(|| e.target.split(" run ").next().unwrap_or_default())
}

/// What the server warned of, by itself, as each warning started (storage.rs `Sweeps::watch`):
/// shown only to whoever views the host, as the warnings are. Its target is the warning's told
/// words alone (`Warning::told`), never where or why (release audit R114).
pub(crate) const WARNED: &str = "warned";

/// `GET /activity?limit=n` (default 50): what was done, newest first, as far as `who` may see it.
pub(crate) fn handle_get_activity(activity: &Activity, request: &Request, who: &Caller) -> Response {
    let limit = request.get_param("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
    let all = everywhere(who, Action::FlowView);
    let host = can(who, Action::HostView, &Resource::Host).is_ok();
    let keep = |e: &ActivityEntry| match e.action.as_str() {
        WARNED => host,
        _ => all || flow_of(e).is_some_and(|slug| can(who, Action::FlowView, &Resource::Flow(slug)).is_ok()),
    };
    Response::json(&serde_json::json!({ "entries": activity.shown(limit, keep, all) }))
}
