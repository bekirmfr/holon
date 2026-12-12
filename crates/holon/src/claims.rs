//! Key claims (`docs/L4s/key-claims-L4.md`): a key a run read before its first outbound request
//! is held for that run until it commits, is discarded or parks, so two runs that would call out
//! over one key do so one at a time, and the second reads what the first wrote before it can
//! call anyone. A claim is derived from the run's reads and the grant, never declared, and taken
//! only when a run is about to send something: a run that sends nothing claims nothing.
//!
//! A collection's keys are in a table beside the deployment's state ([`StateCell`]): two
//! deployments never share one. A shared resource's (a row or table of a database, a file or
//! folder: `docs/L4s/databases-L4.md` §7.2) are in the server's table, `Folders::claims`, by
//! the resource's real address, so every deployment bound to it sees them; a Postgres or MySQL
//! database's are held in the database too (engines.rs), so the runs of every server that uses it
//! see them. A run holding keys never waits for another's (it releases, waits, and runs again), so
//! there is no deadlock; every wait is bounded by the run's `claim_wait`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use crate::sync::{Condvar, Mutex, Waiters};
use std::time::{Duration, Instant};

use holon_core::Value;
use holon_host::{Claim, State};

use crate::{collections, databases, folders, SharedStore};

/// One deployment's keyed state and the claims on its keys, shared between its runs.
pub(crate) struct StateCell {
    pub(crate) state: Mutex<State>,
    pub(crate) claims: Claims,
    /// Where the deployment's state is kept: a file holding its snapshot's hash (persist.rs's
    /// `state_head_for`), written as each change lands, or held back a moment for a lazy run's
    /// ([`Head`]). None for one kept in memory only.
    head: Option<Arc<Head>>,
    /// What a run's log entry names this state by (`recorder::Commit`): random, made as the
    /// server loads the state or a deploy first makes it, so counts begun afresh don't meet.
    pub(crate) id: String,
    /// Its deployment's next run log seq as it was made ([`StateCell::begun_at`]): every line
    /// another state's runs pushed from there on is a later state's, since a state is made only
    /// where no run of an earlier one is still going (a load, a deploy's first state). A head
    /// names it, so a start can tell those lines from the earlier states' (persist.rs's
    /// `lost_lines`), whether or not this state's own runs left any line.
    from: u64,
    /// The commits to it so far, its runs' and the states put in place; read and counted with
    /// the state's lock held, so they count in the order they land.
    commits: AtomicU64,
    /// The state last kept whole ([`StateCell::save`]): every value of it is in the store, so a
    /// snapshot puts only the values that differ from it. Empty until one is, so the first puts
    /// every value. Taken with the state's lock held.
    kept: Mutex<State>,
}

/// A deployment's state head file, and the head a lazy run left that isn't written yet.
///
/// A run whose handler is marked `log: "lazy"` saves lazily (docs/LANGUAGE.md, "How a handler's
/// runs are recorded"): its values are put as a strict run's are, but not synced, and its head is
/// held here (`hold`), the newest winning, not written. What writes it (`flush`) first syncs the
/// store's journal, so a head on disk never names a value that isn't: the server's sync every
/// second (recorder.rs's `sync_logs`, before the deployment's log, so a lazy run's line and the
/// sends that wait for it never reach the disk or the world before its state), a strict run of
/// the same deployment (its log sync, or its commit when it changed nothing: it stands on the
/// state held), and a save of the deployments file whose record of it names a new state
/// (persist.rs's `persist_deployments`). A strict run's own head (`write_now`) replaces the one
/// held. A strict run of another deployment writes none of it: a strict handler is strict for its
/// own deployment's writes only.
///
/// Three locks, none held across the disk but `writing`: `held` (the head held, taken a moment by
/// a lazy run's commit, which never waits on the disk), `writing` (one write of the file at a
/// time, and the commit last written, so an older head never lands over a newer one) and
/// `cant_keep` (read by every commit). Taken in that order: `writing`, then `held`.
pub(crate) struct Head {
    path: std::path::PathBuf,
    held: Mutex<HeldHead>,
    writing: Mutex<Written>,
    /// Each head's place in the order they were made (`hold`, `write_now`, both under the state's
    /// lock): what a write compares, so an older head never lands over a newer one.
    made: AtomicU64,
    /// Why its state can't be kept, if it can't: the last try to put its state on disk failed
    /// (a journal's sync, a value's put, the head's write: each goes through `tried`), and none
    /// has gone through since. While so, its lazy runs save as strict ones do, and fail as they
    /// do (firing.rs's `keep_state`): held, their state would only pile up in memory, each
    /// answered 200; and the server's sync tries again every second, whether a head is held or
    /// not (`flush`). In memory only: a start finds out again by trying. With whether the server's
    /// sync can try it again (`try_again`): a journal's sync or a head's write can be, a value's
    /// put can't (only a run's own try, which puts again, ends it).
    cant_keep: Mutex<Option<(String, bool)>>,
    /// How many times `cant_keep` was set or cleared: a test's count (one try, one outcome).
    #[cfg(test)]
    changes: AtomicU64,
}

#[derive(Default)]
struct HeldHead {
    /// The newest head a lazy run left, not yet on disk.
    pending: Option<Pending>,
    /// Its deployment was removed ([`StateCell::retire`]): no head is written for it again.
    retired: bool,
}

/// A head a lazy run left: its snapshot's hash, the head file's text (`head_text`), its place in
/// the order heads were made (`Head::made`), and the store its values are in.
struct Pending {
    hex: String,
    text: String,
    made: u64,
    store: SharedStore,
}

/// What the head file was last written with, by this server: its place in the order heads were
/// made, its text, and the store its values went to (what a try again syncs and writes:
/// `Head::flush`).
#[derive(Default)]
struct Written {
    made: Option<u64>,
    text: Option<String>,
    store: Option<SharedStore>,
}

/// What a head file holds: the snapshot's hash, then the commit it is, by its state's id and number
/// (`recorder::Commit`'s `cell` and `n`), and the log seq its state was made at
/// ([`StateCell::from`]), so a start can tell which lines came after it (persist.rs's
/// `lost_lines`).
fn head_text(hex: &str, cell: &str, n: u64, from: u64) -> String {
    format!("{hex} {cell} {n} {from}")
}

/// Why a save for another deployment didn't write this one's head: a write of it was under way
/// (`Head::flush_waiting`). Not a failure of the disk: nothing is warned.
pub(crate) const HEAD_BUSY: &str = "its head was being written";

/// Write the head file: whole and synced (`write_private`) before this returns.
fn write_head_file(path: &std::path::Path, text: &str) -> Result<(), String> {
    // A test holds a head's write here, keyed by its file's name (its slug): deploy.rs's `HELD`.
    #[cfg(test)]
    crate::deploy::hold_here("head", &path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::persist::write_state_head(path, text));
    written.map_err(|e| crate::failing::Failed::new("it wasn't kept on the server's disk", format!("the state's head {}: {e}", path.display())).said())
}

impl Head {
    /// What a try to put the state on disk came to, the one place every try passes through: a
    /// failure sets `cant_keep`, a success clears it; each change said once, on stderr (the
    /// admin's warnings say it while it holds: storage.rs).
    ///
    /// One try, one outcome (review R3): a try of several steps (a value's put, the journal's sync,
    /// the head's write) says a failure at the step it fails, and a success only at its last step,
    /// never a success at one step and a failure at the next. `again`: whether the server's sync
    /// may try this failure again (`try_again`).
    fn tried(&self, result: &Result<(), String>, again: bool) {
        let mut cant_keep = self.cant_keep.lock().unwrap();
        match result {
            Err(e) => {
                if cant_keep.is_none() {
                    #[cfg(test)]
                    self.changes.fetch_add(1, Ordering::Relaxed);
                    eprintln!("holon: the state kept at {} can't be put on disk now ({e}): its flow's lazy handlers save as strict ones do, and their runs fail, until it can", self.path.display());
                }
                // A put that failed stays one the sync can't end, until a run's try goes through.
                let again = again && cant_keep.as_ref().is_none_or(|(_, a)| *a);
                *cant_keep = Some((e.clone(), again));
            }
            Ok(()) => {
                if cant_keep.take().is_some() {
                    #[cfg(test)]
                    self.changes.fetch_add(1, Ordering::Relaxed);
                    eprintln!("holon: the state kept at {} is put on disk again: its flow's lazy handlers save lazily again", self.path.display());
                }
            }
        }
    }

    /// Write `text` now, replacing any head held (the state's lock is held, so it is older): a
    /// strict run's, or a state put in place. Its values are on disk already (the caller synced
    /// `store`'s journal).
    fn write_now(&self, text: &str, store: &SharedStore) -> Result<(), String> {
        let made = self.made.fetch_add(1, Ordering::Relaxed);
        let mut written = self.writing.lock().unwrap();
        // A run that outlived its deployment's removal: its head would be left for a deployment of
        // the same name to start from (`retire`).
        if self.held.lock().unwrap().retired {
            return Err("its deployment was removed as it ran".into());
        }
        let result = write_head_file(&self.path, text);
        self.tried(&result, true);
        result?;
        *written = Written { made: Some(made), text: Some(text.to_string()), store: Some(store.clone()) };
        let mut held = self.held.lock().unwrap();
        if held.pending.as_ref().is_some_and(|p| p.made < made) {
            held.pending = None;
        }
        Ok(())
    }

    /// Hold `hex`, a lazy run's, to be written by the next flush (its values in `store`, not yet
    /// synced): newer than any held, which it replaces. Never waits on the disk.
    fn hold(&self, hex: &str, text: String, store: &SharedStore) -> Result<(), String> {
        let made = self.made.fetch_add(1, Ordering::Relaxed);
        let mut held = self.held.lock().unwrap();
        if held.retired {
            return Err("its deployment was removed as it ran".into());
        }
        held.pending = Some(Pending { hex: hex.to_string(), text, made, store: store.clone() });
        Ok(())
    }

    /// Write the head held, if one is: the store's journal synced first, so every value it names
    /// is on disk before it does. One that fails stays held, unless a newer one came meanwhile.
    pub(crate) fn flush(&self) -> Result<(), String> {
        self.flush_waiting(true)
    }

    /// The same, but if `wait` is false and another write of this head is under way, nothing is
    /// waited for: it fails at once, the head held kept (a save for another deployment, which
    /// never waits on this one's state: persist.rs).
    fn flush_waiting(&self, wait: bool) -> Result<(), String> {
        let mut written = if wait {
            self.writing.lock().unwrap()
        } else {
            match self.writing.try_lock() {
                Some(w) => w,
                None => return Err(HEAD_BUSY.into()),
            }
        };
        let pending = {
            let mut held = self.held.lock().unwrap();
            if held.retired {
                return Ok(());
            }
            held.pending.take()
        };
        let Some(p) = pending else { return Ok(()) };
        // Older than the head written since it was held (a strict run's): nothing to write. It never
        // arises, for three reasons: the whole write is under the head's write lock (`writing`);
        // the hold and the strict write are ordered under the state's lock (`made`); and the
        // strict write drops an older held head there (`write_now`). Kept as a guard all the same.
        debug_assert!(written.made.is_none_or(|m| m <= p.made), "a head held older than the one written");
        if written.made.is_some_and(|m| m > p.made) {
            return Ok(());
        }
        let result = p.store.end_batch().map_err(|e| format!("the values a lazy run saved weren't kept: {e:?}")).and_then(|()| write_head_file(&self.path, &p.text));
        self.tried(&result, true);
        match &result {
            Ok(()) => *written = Written { made: Some(p.made), text: Some(p.text), store: Some(p.store) },
            Err(_) => {
                let mut held = self.held.lock().unwrap();
                if !held.retired && held.pending.as_ref().is_none_or(|newer| newer.made < p.made) {
                    held.pending = Some(p);
                }
            }
        }
        result
    }

    /// With none held while its state can't be kept, try again all the same: the journal's sync
    /// and the head last written, written again, so a deployment that only reads meanwhile hears
    /// that the disk mended. The server's sync's, every second (recorder.rs's `sync_logs`); not a
    /// run's, whose own failure it would hide.
    ///
    /// Only a failure it can try (`cant_keep`'s flag): a value's put isn't, and a try with no head
    /// to write tries nothing, so says nothing (review R3).
    fn try_again(&self) {
        // Looked at first: on a healthy disk the sync waits on no write of this head under way
        // (review R8). Looked at again under `writing`, which a try in between may have ended.
        if !self.can_try_again() {
            return;
        }
        let written = self.writing.lock().unwrap();
        // Nor for a deployment removed: its head file is gone, and written back it would be left
        // for a deployment of the same name to start from (`retire`; review R5).
        let held = self.held.lock().unwrap();
        if !self.can_try_again() || held.pending.is_some() || held.retired {
            return;
        }
        drop(held);
        let Some(text) = written.text.clone().or_else(|| self.text_on_disk()) else { return };
        let synced = written.store.as_ref().map_or(Ok(()), |s| s.end_batch().map_err(|e| format!("the values a run saved weren't kept: {e:?}")));
        let result = synced.and_then(|()| write_head_file(&self.path, &text));
        self.tried(&result, true);
    }

    /// How many times its can't-keep condition was set or cleared (a test's).
    #[cfg(test)]
    pub(crate) fn cant_keep_changes(&self) -> u64 {
        self.changes.load(Ordering::Relaxed)
    }

    /// Whether its state can't be kept now with a failure the server's sync can try again.
    fn can_try_again(&self) -> bool {
        self.cant_keep.lock().unwrap().as_ref().is_some_and(|(_, again)| *again)
    }

    /// The head file's text as it is on disk, if it reads: what a try again writes when this
    /// server hasn't written it since it loaded.
    fn text_on_disk(&self) -> Option<String> {
        let head = crate::persist::read_head(&self.path).ok()??;
        Some(match head.commit {
            Some(c) => head_text(&head.hex, &c.cell, c.n, c.from),
            None => head.hex,
        })
    }

    /// The head held, not yet written.
    fn pending(&self) -> Option<String> {
        self.held.lock().unwrap().pending.as_ref().map(|p| p.hex.clone())
    }

    /// Sync the journal the head held put its values in, if one is held: what the server's sync
    /// does once before it writes each deployment's head (recorder.rs's `sync_logs`), so the heads
    /// after it find their values synced already.
    fn sync_values(&self) {
        let store = self.held.lock().unwrap().pending.as_ref().map(|p| p.store.clone());
        if let Some(store) = store {
            let _ = store.end_batch();
        }
    }
}

impl StateCell {
    /// A state kept at `head` too.
    pub(crate) fn kept_at(state: State, head: Option<std::path::PathBuf>) -> StateCell {
        let id = format!("{:016x}", rand::random::<u64>());
        let head = head.map(|path| Arc::new(Head { path, held: Mutex::new(HeldHead::default()), writing: Mutex::new(Written::default()), made: AtomicU64::new(0), cant_keep: Mutex::new(None), #[cfg(test)] changes: AtomicU64::new(0) }));
        StateCell { state: Mutex::new(state), claims: Claims::default(), head, id, from: 0, commits: AtomicU64::new(0), kept: Mutex::new(State::new()) }
    }

    /// Made where its deployment's run log is to number its next line `seq` (`from`).
    pub(crate) fn begun_at(self, seq: u64) -> StateCell {
        StateCell { from: seq, ..self }
    }

    /// Write the head of a state just made, before any run of it: `live` (the state it begins
    /// with) as commit 0, nothing counted. A deploy's first state writes it, so that a deployment
    /// with a state always has a head a start can judge its lines by (persist.rs's `lost_lines`):
    /// with none, its lines can't be told from a head moved aside.
    pub(crate) fn write_first_head(&self, live: &State, store: &SharedStore) -> Result<(), String> {
        if self.head.is_none() {
            return Ok(());
        }
        let hex = self.put_failed(self.save(live, store))?;
        self.failed(store.end_batch().map_err(|e| format!("{e:?}")))?;
        self.write_head(&hex, 0, store)
    }

    /// Keep `live` (the state's lock held) as a snapshot in the store: its hash. The values put
    /// are those that differ from the state last kept whole, not from the state a run began with:
    /// that one may hold a value a failed save never put (the run that wrote it failed, its state
    /// in place), and a head naming it would stop the next start.
    pub(crate) fn save(&self, live: &State, store: &SharedStore) -> Result<String, String> {
        let mut kept = self.kept.lock().unwrap();
        let hex = crate::restore::save_snapshot(live, Some(&kept), store)?;
        *kept = live.clone();
        Ok(hex)
    }

    /// The commits so far: the one a run starting now begins after. The state's lock is held.
    pub(crate) fn commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed)
    }

    /// Count a commit as it lands, the state's lock held: its number.
    pub(crate) fn count_commit(&self) -> u64 {
        self.commits.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Make the snapshot `hex` (its values and record already in the store, and synced) the
    /// deployment's durable state: the head is written whole and synced (`write_private`) before
    /// this returns, and any head a lazy run left held is dropped (this one is newer). Called with
    /// the state's lock held, so heads land in the order changes do (docs/L4s/request-path-L4.md,
    /// C3 b). `Err`: that it wasn't, for the caller to say: the state in place is then not the one
    /// the server starts from again. Where the head is, and the error's own text, go to the admin
    /// (stderr), not into the run's record (audit R72).
    /// The head names the commit it is: `n`, this state's commit number (`commits` + 1 for a run's
    /// about to be counted, `commits` for one counted already).
    pub(crate) fn write_head(&self, hex: &str, n: u64, store: &SharedStore) -> Result<(), String> {
        self.head.as_ref().map_or(Ok(()), |head| head.write_now(&head_text(hex, &self.id, n, self.from), store))
    }

    /// Hold the snapshot `hex` as the head a lazy run left (its values put in `store`, not yet
    /// synced): written within a second, or sooner by a strict run of its deployment ([`Head`]).
    /// The state's lock is held, as for `write_head`.
    pub(crate) fn hold_head(&self, hex: &str, n: u64, store: &SharedStore) -> Result<(), String> {
        self.head.as_ref().map_or(Ok(()), |head| head.hold(hex, head_text(hex, &self.id, n, self.from), store))
    }

    /// Why its state can't be put on disk now, if it can't (`Head::cant_keep`): its lazy runs
    /// then save as strict ones do.
    pub(crate) fn cant_keep(&self) -> Option<String> {
        self.head.as_ref().and_then(|head| head.cant_keep.lock().unwrap().as_ref().map(|(why, _)| why.clone()))
    }

    /// What a whole try to put its state on disk came to (`Head::tried`, the one place every try
    /// passes through), passed on: its last step's outcome.
    pub(crate) fn tried<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if let Some(head) = &self.head {
            head.tried(&result.as_ref().map(|_| ()).map_err(Clone::clone), true);
        }
        result
    }

    /// A step of a try before its last (a journal's sync before a head's write): a failure said,
    /// a success left for the last step to say (one try, one outcome).
    pub(crate) fn failed<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if let (Some(head), Err(e)) = (&self.head, &result) {
            head.tried(&Err(e.clone()), true);
        }
        result
    }

    /// A value's put, a try's first step: a failure said, one the server's sync can't try again
    /// (`Head::try_again`); a success left for the last step to say.
    pub(crate) fn put_failed<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if let (Some(head), Err(e)) = (&self.head, &result) {
            head.tried(&Err(e.clone()), false);
        }
        result
    }

    /// How many times its can't-keep condition was set or cleared (a test's: `Head::changes`).
    #[cfg(test)]
    pub(crate) fn cant_keep_changes(&self) -> u64 {
        self.head.as_ref().map_or(0, |head| head.cant_keep_changes())
    }

    /// Try again to put its state on disk, if it can't be and no head is held (`Head::try_again`).
    pub(crate) fn try_again(&self) {
        if let Some(head) = &self.head {
            head.try_again();
        }
    }

    /// Sync the journal its head held put values in, if one is held (`Head::sync_values`).
    pub(crate) fn sync_values(&self) {
        if let Some(head) = &self.head {
            head.sync_values();
        }
    }

    /// Write the head a lazy run left, if one is held (its values synced first).
    pub(crate) fn flush_head(&self) -> Result<(), String> {
        self.head.as_ref().map_or(Ok(()), |head| head.flush())
    }

    /// The same, waiting for a write of its head under way only if `wait` (`Head::flush_waiting`).
    pub(crate) fn flush_head_waiting(&self, wait: bool) -> Result<(), String> {
        self.head.as_ref().map_or(Ok(()), |head| head.flush_waiting(wait))
    }

    /// The snapshots the next start may read first: the one its head on disk names now, read as a
    /// start reads it (persist.rs, `load_deployments`), and the one a lazy run left held, to be
    /// written next. What the store's sweep keeps for it, whatever else names them or doesn't
    /// (sweep.rs). None for a state kept in memory only, or with no head yet. Called with the
    /// state's lock held, so no head is being written as it is read.
    pub(crate) fn head_names(&self) -> Result<Vec<String>, String> {
        let Some(head) = &self.head else { return Ok(Vec::new()) };
        let mut names: Vec<String> = crate::persist::read_state_head(&head.path).map_err(String::from)?.into_iter().collect();
        names.extend(head.pending());
        Ok(names)
    }

    /// Its deployment is removed: its head goes, a head held for it with it, and no run of it
    /// still going writes one again (it takes the state's lock, as a commit does, so none is
    /// half-way). A head left behind would be the state a deployment of the same name starts from
    /// after a restart.
    pub(crate) fn retire(&self) {
        let _live = self.state.lock().unwrap();
        let Some(head) = &self.head else { return };
        // After any write of the file under way: none lands after it is removed.
        let _writing = head.writing.lock().unwrap();
        let mut held = head.held.lock().unwrap();
        held.retired = true;
        held.pending = None;
        if let Err(e) = std::fs::remove_file(&head.path)
            && !holon_host::no_file_at(&head.path, &e)
        {
            eprintln!("holon: the removed deployment's state head {} couldn't be deleted: {e}", head.path.display());
        }
    }

    /// Keep `live` (the state now in place, its lock held by the caller) as the deployment's
    /// durable state: its snapshot into the store, synced, then the head. For a state put in place
    /// outside a run: a restore, or a session started from another's state. It counts as a
    /// commit, so no run after it is taken to have begun from the state before it.
    pub(crate) fn keep(&self, live: &State, store: &SharedStore) {
        self.count_commit();
        if self.head.is_none() {
            return;
        }
        // Synced even when it put nothing: the values may be a lazy run's, not yet on disk.
        let saved = self.put_failed(self.save(live, store)).and_then(|hex| self.failed(store.end_batch().map(|()| hex).map_err(|e| format!("{e:?}"))));
        if let Err(e) = saved.and_then(|hex| self.write_head(&hex, self.commits(), store)) {
            eprintln!("holon: the state put in place wasn't kept: {e}");
        }
    }
}

/// What a claim names: one item of a collection, or a whole collection (a listing was read); a
/// row of a database's table, by its primary key, or the whole table (any other read); a file of
/// a folder, or the whole folder (a listing). Never a state cell: a cell is one per deployment,
/// so claiming it would serialize every run that calls out, which is what runs side by side was
/// built to end (the key-claims L4, §2).
///
/// A shared resource's key holds its real address (`at`: the database's file, the folder's or
/// file's path, in lower case), which is what two keys are compared by, and the name the flow
/// knows it by, for its log.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ClaimKey {
    Item { collection: String, key: String },
    Collection(String),
    /// `key`: the primary key's values, as a JSON list, numbers whole and text in lower case, so
    /// `1` and `"1"` are one row (two keys that differ only so share a claim: that only waits).
    Row { at: String, name: String, table: String, key: String },
    Table { at: String, name: String, table: String },
    /// A row an insert adds without naming its primary key: never claimed, only written, so a
    /// commit waits for a claim on its table but not on the table's rows.
    NewRow { at: String, name: String, table: String },
    File { at: String, name: String, file: String },
    Folder { at: String, name: String },
}

impl ClaimKey {
    /// Whether two claims cover the same thing: the same key, or a whole collection and one of
    /// its items; a row and its table; a file and a folder it is in.
    fn conflicts(&self, other: &ClaimKey) -> bool {
        use ClaimKey::*;
        let inside = |file: &str, folder: &str| file.strip_prefix(folder).is_some_and(|rest| rest.starts_with(['/', '\\']));
        match (self, other) {
            (Collection(a), Item { collection, .. }) | (Item { collection, .. }, Collection(a)) => a == collection,
            (Row { at: a, table: t, key: k, .. }, Row { at: b, table: u, key: l, .. }) => a == b && t == u && k == l,
            (Row { at: a, table: t, .. } | Table { at: a, table: t, .. }, Row { at: b, table: u, .. } | Table { at: b, table: u, .. }) => a == b && t == u,
            (NewRow { at: a, table: t, .. }, Table { at: b, table: u, .. }) | (Table { at: b, table: u, .. }, NewRow { at: a, table: t, .. }) => a == b && t == u,
            (NewRow { .. }, _) | (_, NewRow { .. }) => false,
            (File { at: a, .. }, File { at: b, .. }) => a == b,
            (Folder { at: d, .. }, File { at: f, .. }) | (File { at: f, .. }, Folder { at: d, .. }) => inside(f, d),
            (Folder { at: a, .. }, Folder { at: b, .. }) => a == b || inside(a, b) || inside(b, a),
            _ => self == other,
        }
    }

    /// Whether it names a resource other deployments may share: claimed in the server's table.
    pub(crate) fn is_shared(&self) -> bool {
        !matches!(self, ClaimKey::Item { .. } | ClaimKey::Collection(_))
    }
}

impl ClaimKey {
    /// How the key is said (a run's log, a busy answer): as it is, or, where a read a secret
    /// reached gave it (`chosen`), with what names the item, row or file withheld.
    pub(crate) fn shown(&self, chosen: bool) -> String {
        let withheld = crate::taint::WITHHELD;
        match self {
            ClaimKey::Item { collection, .. } if chosen => format!("{collection}[{withheld}]"),
            ClaimKey::Row { name, table, .. } if chosen => format!("{name}/{table}[{withheld}]"),
            ClaimKey::File { name, .. } if chosen => format!("{name}/{withheld}"),
            _ => self.to_string(),
        }
    }
}

impl fmt::Display for ClaimKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClaimKey::Item { collection, key } => write!(f, "{collection}[{key}]"),
            ClaimKey::Collection(name) => write!(f, "{name}[*]"),
            ClaimKey::Row { name, table, key, .. } => write!(f, "{name}/{table}[{}]", key.strip_prefix('[').and_then(|k| k.strip_suffix(']')).unwrap_or(key)),
            ClaimKey::Table { name, table, .. } => write!(f, "{name}/{table}[*]"),
            ClaimKey::NewRow { name, table, .. } => write!(f, "{name}/{table}[new]"),
            ClaimKey::File { name, file, .. } => write!(f, "{name}/{file}"),
            ClaimKey::Folder { name, .. } => write!(f, "{name}[*]"),
        }
    }
}

/// How often a run waiting for a claim another server's run holds asks its database again.
pub(crate) const POLL: Duration = Duration::from_millis(20);

/// Hold the shared resources' `keys` for `run`: in the server's table, then in each Postgres or
/// MySQL database they are in, for the runs of other servers. With a `deadline`, waits until then
/// while another run holds one; without, takes them at once or not at all. How long it waited, or
/// the key still held (then nothing was taken).
pub(crate) fn take_shared(all: &folders::Folders, keys: &[ClaimKey], run: &str, deadline: Option<Instant>) -> Result<Duration, ClaimKey> {
    let started = Instant::now();
    match deadline {
        Some(d) => drop(all.claims.acquire(keys, run, d)?),
        None => all.claims.try_acquire(keys, run)?,
    }
    let mut waiting = None;
    loop {
        match all.databases.claim_in_databases(keys, run) {
            Ok(()) => return Ok(started.elapsed()),
            Err(_) if deadline.is_some_and(|d| Instant::now() + POLL < d) => {
                waiting.get_or_insert_with(|| all.claims.waiters.enter());
                std::thread::sleep(POLL)
            }
            Err(key) => {
                all.claims.release(keys, run);
                return Err(key);
            }
        }
    }
}

/// Let go of the shared resources' `keys` held by `run`, here and in their databases.
pub(crate) fn release_shared(all: &folders::Folders, keys: &[ClaimKey], run: &str) {
    all.claims.release(keys, run);
    all.databases.unclaim_in_databases(keys, run);
}

/// Wait, until `deadline`, while another run, of this server or another, holds any of the shared
/// resources' `keys`: whether they came free.
pub(crate) fn wait_shared(all: &folders::Folders, keys: &[ClaimKey], run: &str, deadline: Instant) -> bool {
    if !all.claims.wait_free(keys, run, deadline) {
        return false;
    }
    let mut waiting = None;
    loop {
        match all.databases.claim_in_databases(keys, run) {
            Ok(()) => {
                all.databases.unclaim_in_databases(keys, run);
                return true;
            }
            Err(_) if Instant::now() + POLL < deadline => {
                waiting.get_or_insert_with(|| all.claims.waiters.enter());
                std::thread::sleep(POLL)
            }
            Err(_) => return false,
        }
    }
}

/// The claims on one deployment's keys: key → the run (id) holding it.
#[derive(Default)]
pub(crate) struct Claims {
    table: Mutex<BTreeMap<ClaimKey, String>>,
    changed: Condvar,
    /// The runs waiting here now for a key another holds, a database's included ([`take_shared`]).
    pub(crate) waiters: Waiters,
}

impl Claims {
    /// The first of `keys` another run holds, if any.
    fn blocker<'k>(table: &BTreeMap<ClaimKey, String>, keys: &'k [ClaimKey], run: &str) -> Option<&'k ClaimKey> {
        keys.iter().find(|k| table.iter().any(|(held, by)| by != run && held.conflicts(k)))
    }

    /// Hold every one of `keys` for `run`, all at once: waits, until `deadline`, while another run
    /// holds any of them. How long it waited, or the key still held when the deadline passed
    /// (then nothing was taken).
    pub(crate) fn acquire(&self, keys: &[ClaimKey], run: &str, deadline: Instant) -> Result<Duration, ClaimKey> {
        let started = Instant::now();
        let mut table = self.table.lock().unwrap();
        let mut waiting = None;
        loop {
            match Self::blocker(&table, keys, run) {
                None => {
                    for k in keys {
                        table.insert(k.clone(), run.to_string());
                    }
                    return Ok(started.elapsed());
                }
                Some(k) => {
                    let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                        return Err(k.clone());
                    };
                    waiting.get_or_insert_with(|| self.waiters.enter());
                    table = self.changed.wait_timeout(table, left).unwrap().0;
                }
            }
        }
    }

    /// Hold `keys` for `run` only if none is held by another run: the key that is, otherwise.
    pub(crate) fn try_acquire(&self, keys: &[ClaimKey], run: &str) -> Result<(), ClaimKey> {
        let mut table = self.table.lock().unwrap();
        if let Some(k) = Self::blocker(&table, keys, run) {
            return Err(k.clone());
        }
        for k in keys {
            table.insert(k.clone(), run.to_string());
        }
        Ok(())
    }

    /// Let go of `keys` held by `run`.
    pub(crate) fn release(&self, keys: &[ClaimKey], run: &str) {
        let mut table = self.table.lock().unwrap();
        table.retain(|k, by| !(by == run && keys.contains(k)));
        drop(table);
        self.changed.notify_all();
    }

    /// Wait, until `deadline`, while another run holds any of `keys`: whether they came free.
    pub(crate) fn wait_free(&self, keys: &[ClaimKey], run: &str, deadline: Instant) -> bool {
        let mut table = self.table.lock().unwrap();
        let mut waiting = None;
        while Self::blocker(&table, keys, run).is_some() {
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                return false;
            };
            waiting.get_or_insert_with(|| self.waiters.enter());
            table = self.changed.wait_timeout(table, left).unwrap().0;
        }
        true
    }

    /// Wait, until `deadline`, while any run holds any key: whether the table came empty.
    pub(crate) fn wait_until_empty(&self, deadline: Instant) -> bool {
        let mut table = self.table.lock().unwrap();
        while !table.is_empty() {
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                return false;
            };
            table = self.changed.wait_timeout(table, left).unwrap().0;
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> Vec<ClaimKey> {
        self.table.lock().unwrap().keys().cloned().collect()
    }
}

/// One claim a run took (or tried to), for its log entry.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClaimRecord {
    pub(crate) key: ClaimKey,
    /// A read a secret reached gave it: said withheld ([`ClaimKey::shown`]).
    pub(crate) chosen: bool,
    pub(crate) waited: Duration,
    /// The run found what it read changed once it held the key (or let go to wait for it), and ran
    /// again from the new state, having sent nothing on this attempt.
    pub(crate) overtaken: bool,
    /// When it was taken (or given up on), and how long it was held: none for a key never held.
    pub(crate) taken: Instant,
    pub(crate) held: Option<Duration>,
}

impl ClaimRecord {
    fn new(key: ClaimKey, chosen: bool, waited: Duration, overtaken: bool) -> ClaimRecord {
        ClaimRecord { key, chosen, waited, overtaken, taken: Instant::now(), held: None }
    }

    /// Its key as the run's log says it ([`ClaimKey::shown`]).
    pub(crate) fn shown(&self) -> String {
        self.key.shown(self.chosen)
    }
}

/// What a run reads of the resources other deployments share, to claim their keys: the folders
/// and databases it sees, and what it may write in them (the only keys it claims), with readers
/// to ask its reads again as they now are.
pub(crate) struct SharedReads {
    pub(crate) folders: std::sync::Arc<folders::Scoped>,
    /// The tables it may write, as `shop/orders`.
    pub(crate) tables_written: BTreeSet<String>,
    /// The folders it may write, by name.
    pub(crate) folders_written: BTreeSet<String>,
    pub(crate) files: folders::Readable,
    pub(crate) databases: databases::Readable,
}

impl SharedReads {
    /// The key of a read of a shared resource it may write: its row or table, file or folder.
    fn keys_of(&self, request: &Value) -> Vec<ClaimKey> {
        let Value::Record(q) = request else { return Vec::new() };
        if q.contains_key("database") {
            return databases::claims_of_read(&self.folders, request, &self.tables_written);
        }
        if q.contains_key("folder") {
            return self.folders.claim_of_read(request, &self.folders_written).into_iter().collect();
        }
        Vec::new()
    }

    /// Whether a read of a shared resource answers now as it did.
    fn still_as_read(&mut self, read: &collections::Read) -> bool {
        let Value::Record(q) = &read.request else { return true };
        if q.contains_key("database") {
            return read.same_now(self.databases.answer(&read.request));
        }
        read.same_now(self.files.answer(&read.request, false).map(|(now, _)| now))
    }
}

/// One attempt's claiming: what it holds, and what it needs to decide the next claim.
pub(crate) struct Claiming {
    cell: std::sync::Arc<StateCell>,
    store: SharedStore,
    /// The collections the grant lets the flow write: the only ones whose keys it claims.
    writable: BTreeSet<String>,
    /// The collections it may read (to re-ask its reads against the live state).
    readable: BTreeSet<String>,
    /// Its shared resources, if it has any (a run with no folders on the server has none).
    shared: Option<SharedReads>,
    run: String,
    deadline: Instant,
    held: Vec<ClaimKey>,
    pub(crate) records: Vec<ClaimRecord>,
    /// What the run's secrets reach (taint.rs), if it was given any: a key a read they reach
    /// gave is said withheld.
    fed: Option<crate::taint::SecretFed>,
}

impl fmt::Debug for Claiming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Claiming").field("run", &self.run).field("held", &self.held).finish()
    }
}

impl Claiming {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        cell: std::sync::Arc<StateCell>,
        store: SharedStore,
        writable: BTreeSet<String>,
        readable: BTreeSet<String>,
        shared: Option<SharedReads>,
        run: String,
        wait: Duration,
        records: Vec<ClaimRecord>,
        fed: Option<crate::taint::SecretFed>,
    ) -> Claiming {
        Claiming { cell, store, writable, readable, shared, run, deadline: Instant::now() + wait, held: Vec::new(), records, fed }
    }

    /// Whether a read a secret reaches gave `key` (its item's key, a file's name, a row's).
    fn chosen(&self, key: &ClaimKey, reads: &[collections::Read]) -> bool {
        let Some(fed) = &self.fed else { return false };
        reads.iter().any(|r| fed.fed(&r.path) > crate::taint::Taint::Clean && self.keys_of(std::slice::from_ref(r)).contains(key))
    }

    /// The keys `reads` touch that this run may write.
    fn keys_of(&self, reads: &[collections::Read]) -> Vec<ClaimKey> {
        let mut keys: BTreeSet<ClaimKey> = BTreeSet::new();
        for r in reads {
            let Value::Record(req) = &r.request else { continue };
            if let Some(shared) = &self.shared {
                keys.extend(shared.keys_of(&r.request));
            }
            let Some(Value::Text(name)) = req.get("collection") else { continue };
            if !self.writable.contains(name) {
                continue;
            }
            match req.get("get") {
                Some(Value::Text(key)) => keys.insert(ClaimKey::Item { collection: name.clone(), key: key.clone() }),
                _ => keys.insert(ClaimKey::Collection(name.clone())),
            };
        }
        keys.into_iter().collect()
    }

    /// Whether what the attempt read under `keys` is still as it found it: in the live state, or
    /// the database or folder as it now is.
    fn still_as_read(&mut self, keys: &[ClaimKey], reads: &[collections::Read]) -> bool {
        let live = self.cell.state.lock().unwrap();
        let now = collections::Readable { store: self.store.clone(), roots: collections::roots(&live), granted: self.readable.clone() };
        drop(live);
        let under: Vec<&collections::Read> = reads.iter().filter(|r| self.keys_of(std::slice::from_ref(r)).iter().any(|k| keys.iter().any(|c| c.conflicts(k)))).collect();
        under.into_iter().all(|r| match self.shared.as_mut() {
            Some(shared) if matches!(&r.request, Value::Record(q) if q.contains_key("database") || q.contains_key("folder")) => shared.still_as_read(r),
            _ => r.same_now(now.answer(&r.request)),
        })
    }

    /// Before the attempt's requests go out: hold every key it has read that it may write, and
    /// check those reads against the live state. Nothing new to hold is `Held` at once.
    pub(crate) fn claim(&mut self, reads: &[collections::Read]) -> Claim {
        let wanted = self.keys_of(reads);
        let new: Vec<ClaimKey> = wanted.into_iter().filter(|k| !self.held.contains(k)).collect();
        if new.is_empty() {
            return Claim::Held;
        }
        let started = Instant::now();
        let cell = std::sync::Arc::clone(&self.cell);
        let folders = self.shared.as_ref().map(|s| std::sync::Arc::clone(&s.folders));
        // The deployment's keys, then the shared ones: the first group waits for its keys only if
        // the run holds none yet; any other it can't take at once, it lets everything go for.
        let (shared, own): (Vec<ClaimKey>, Vec<ClaimKey>) = new.iter().cloned().partition(|k| k.is_shared() && folders.is_some());
        let first_waits = self.held.is_empty();
        for group in [own, shared].into_iter().filter(|g| !g.is_empty()) {
            let all = folders.as_deref().filter(|_| group[0].is_shared()).map(|f| &*f.all);
            let wait = (first_waits && self.held.is_empty()).then_some(self.deadline);
            let taken = match (all, wait) {
                (Some(all), wait) => take_shared(all, &group, &self.run, wait).map(|_| ()),
                (None, Some(deadline)) => cell.claims.acquire(&group, &self.run, deadline).map(|_| ()),
                (None, None) => cell.claims.try_acquire(&group, &self.run),
            };
            match taken {
                Ok(()) => self.held.extend(group),
                Err(key) if self.held.is_empty() => {
                    let chosen = self.chosen(&key, reads);
                    self.records.push(ClaimRecord::new(key.clone(), chosen, started.elapsed(), false));
                    return Claim::Busy { key: key.shown(chosen) };
                }
                Err(key) => {
                    // Holding some and needing one another run holds: let go, wait for it, run again.
                    self.release_all();
                    let one = std::slice::from_ref(&key);
                    let free = match all {
                        Some(all) => wait_shared(all, one, &self.run, self.deadline),
                        None => cell.claims.wait_free(one, &self.run, self.deadline),
                    };
                    let chosen = self.chosen(&key, reads);
                    self.records.push(ClaimRecord::new(key.clone(), chosen, started.elapsed(), free));
                    return if free { Claim::Overtaken } else { Claim::Busy { key: key.shown(chosen) } };
                }
            }
        }
        let waited = started.elapsed();
        let chosen: Vec<bool> = new.iter().map(|key| self.chosen(key, reads)).collect();
        if self.still_as_read(&new, reads) {
            self.records.extend(new.into_iter().zip(chosen).map(|(key, chosen)| ClaimRecord::new(key, chosen, waited, false)));
            Claim::Held
        } else {
            self.records.extend(new.into_iter().zip(chosen).map(|(key, chosen)| ClaimRecord::new(key, chosen, waited, true)));
            self.release_all();
            Claim::Overtaken
        }
    }

    fn release_all(&mut self) {
        if !self.held.is_empty() {
            let folders = self.shared.as_ref().map(|s| std::sync::Arc::clone(&s.folders));
            let (shared, own): (Vec<ClaimKey>, Vec<ClaimKey>) = self.held.iter().cloned().partition(|k| k.is_shared() && folders.is_some());
            self.cell.claims.release(&own, &self.run);
            if let Some(f) = &folders {
                release_shared(&f.all, &shared, &self.run);
            }
            for r in self.records.iter_mut().filter(|r| r.held.is_none() && self.held.contains(&r.key)) {
                r.held = Some(r.taken.elapsed());
            }
            self.held.clear();
        }
    }

    /// Let go of everything and hand back the records, each held key's time now known.
    pub(crate) fn finish(mut self) -> Vec<ClaimRecord> {
        self.release_all();
        std::mem::take(&mut self.records)
    }
}

impl Drop for Claiming {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// The keys a run's performed effects write: what its commit must not do under another run's
/// claim. A collection's, in its deployment's table.
pub(crate) fn written_keys(performed: &[(holon_core::Capability, Value)]) -> Vec<ClaimKey> {
    use holon_core::Capability;
    performed
        .iter()
        .filter_map(|(cap, payload)| match (cap, payload) {
            (Capability::CollectionWrite(name), Value::Record(item)) => match item.get("key") {
                Some(Value::Text(key)) => Some(ClaimKey::Item { collection: name.clone(), key: key.clone() }),
                _ => None,
            },
            (Capability::CollectionWrite(name), Value::Text(key)) => Some(ClaimKey::Item { collection: name.clone(), key: key.clone() }),
            _ => None,
        })
        .collect()
}

/// The keys of the shared resources a run's performed effects write: its databases' rows (or
/// tables) and its folders' files, in the server's table.
pub(crate) fn shared_written_keys(folders: &folders::Scoped, performed: &[(holon_core::Capability, Value)]) -> Vec<ClaimKey> {
    let mut keys = databases::claims_of_writes(folders, performed);
    keys.extend(folders.claims_of_writes(performed));
    keys
}

/// Every shared resource a deployment may read or write, whole: what its last try holds for its
/// whole run, so no run of another deployment calls out over what it may touch meanwhile.
pub(crate) fn whole_of(folders: &folders::Scoped, permit: &crate::permissions::Permit) -> Vec<ClaimKey> {
    let mut keys = databases::tables_of(folders, permit);
    keys.extend(folders.whole_claims(&permit.folders_read(), &permit.folders_written()));
    keys
}

/// Claims on shared resources a run holds until it is dropped: the last try's, on everything
/// shared it may touch, and a commit's, on the rows and files it writes.
pub(crate) struct Hold<'c> {
    all: &'c folders::Folders,
    keys: Vec<ClaimKey>,
    run: String,
}

impl<'c> Hold<'c> {
    /// Hold `keys` for `run` once no other run (of this server or another) holds any, waiting
    /// until `deadline`: none if one was still held then.
    pub(crate) fn take(all: &'c folders::Folders, keys: Vec<ClaimKey>, run: String, deadline: Instant) -> Result<Hold<'c>, ClaimKey> {
        take_shared(all, &keys, &run, Some(deadline))?;
        Ok(Hold { all, keys, run })
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        release_shared(self.all, &self.keys, &self.run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(c: &str, k: &str) -> ClaimKey {
        ClaimKey::Item { collection: c.into(), key: k.into() }
    }

    #[test]
    fn a_key_is_held_by_one_run_at_a_time_and_a_listing_covers_its_items() {
        let claims = Claims::default();
        // not a bound: the claims' own deadline, under test (a free key is taken at once, a held one is refused at it)
        let soon = || Instant::now() + Duration::from_millis(30);
        assert!(claims.acquire(&[item("c", "k")], "a", soon()).is_ok());
        assert_eq!(claims.acquire(&[item("c", "k")], "b", soon()), Err(item("c", "k")));
        assert!(claims.acquire(&[item("c", "other")], "b", soon()).is_ok(), "another key never waits");
        assert_eq!(claims.try_acquire(&[ClaimKey::Collection("c".into())], "x"), Err(ClaimKey::Collection("c".into())), "a listing waits for any item");
        assert!(claims.acquire(&[item("c", "k")], "a", soon()).is_ok(), "its own claim again is free");
        claims.release(&[item("c", "k")], "a");
        assert!(claims.acquire(&[item("c", "k")], "b", soon()).is_ok());
        assert!(!claims.wait_until_empty(soon()));
        claims.release(&[item("c", "k"), item("c", "other")], "b");
        assert!(claims.wait_until_empty(soon()));
    }

    /// A row conflicts with itself and its table, never another row; a new row only with its
    /// table; a file with itself and a folder it is in; a collection's keys with no shared
    /// resource's.
    #[test]
    fn rows_and_files_conflict_with_their_tables_and_folders() {
        let row = |t: &str, k: &str| ClaimKey::Row { at: "/db".into(), name: "shop".into(), table: t.into(), key: k.into() };
        let table = |t: &str| ClaimKey::Table { at: "/db".into(), name: "shop".into(), table: t.into() };
        let new_row = ClaimKey::NewRow { at: "/db".into(), name: "shop".into(), table: "orders".into() };
        assert!(row("orders", "[1]").conflicts(&row("orders", "[1]")));
        assert!(!row("orders", "[1]").conflicts(&row("orders", "[2]")));
        assert!(row("orders", "[1]").conflicts(&table("orders")) && table("orders").conflicts(&row("orders", "[1]")));
        assert!(!row("orders", "[1]").conflicts(&table("refunds")));
        let elsewhere = ClaimKey::Row { at: "/other".into(), name: "shop".into(), table: "orders".into(), key: "[1]".into() };
        assert!(!row("orders", "[1]").conflicts(&elsewhere), "another database");
        let renamed = ClaimKey::Row { at: "/db".into(), name: "store".into(), table: "orders".into(), key: "[1]".into() };
        assert!(row("orders", "[1]").conflicts(&renamed), "one database under two names is one");
        assert!(new_row.conflicts(&table("orders")) && !new_row.conflicts(&row("orders", "[1]")) && !new_row.conflicts(&new_row.clone()));
        let file = |at: &str| ClaimKey::File { at: at.into(), name: "inbox".into(), file: "a".into() };
        let folder = |at: &str| ClaimKey::Folder { at: at.into(), name: "inbox".into() };
        assert!(file("/srv/in/a.csv").conflicts(&file("/srv/in/a.csv")) && !file("/srv/in/a.csv").conflicts(&file("/srv/in/b.csv")));
        assert!(folder("/srv/in").conflicts(&file("/srv/in/a.csv")) && file("c:\\srv\\in\\a.csv").conflicts(&folder("c:\\srv\\in")));
        assert!(!folder("/srv/in").conflicts(&file("/srv/inbox/a.csv")), "a folder whose name starts the same is another");
        assert!(!item("orders", "1").conflicts(&row("orders", "[1]")));
        assert_eq!(row("orders", "[1]").to_string(), "shop/orders[1]");
        assert_eq!(table("orders").to_string(), "shop/orders[*]");
    }

    /// A run waiting for a key is woken when it is let go, not when its deadline passes: with a
    /// deadline an hour off and the key released once the run waits for it (its `waiters`), it
    /// holds the key long before. Nothing here is timed: on a loaded machine "released after 50
    /// ms" may come before the waiter has started, "released once it waits" doesn't.
    #[test]
    fn a_waiting_run_is_woken_by_the_release() {
        let claims = std::sync::Arc::new(Claims::default());
        claims.acquire(&[item("c", "k")], "a", Instant::now()).unwrap();
        let waiter = std::sync::Arc::clone(&claims);
        let t = std::thread::spawn(move || waiter.acquire(&[item("c", "k")], "b", Instant::now() + Duration::from_secs(3600)));
        assert!(crate::tests::soon(|| claims.waiters.now() == 1), "b waits for the key");
        claims.release(&[item("c", "k")], "a");
        assert!(crate::tests::soon(|| t.is_finished()), "woken by the release, not the deadline");
        t.join().unwrap().unwrap();
        assert_eq!(claims.held(), vec![item("c", "k")], "held by b now");
        assert_eq!(claims.waiters.now(), 0, "and no longer counted as waiting");
    }
}
