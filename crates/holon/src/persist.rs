//! Saving and loading deployments and flows: atomic writes, and refusing to start on a file that
//! won't parse.

use crate::*;

/// A slug must be non-empty ASCII alphanumeric/`-`/`_` only — keeps the simple prefix-based
/// router in `route()` unambiguous (no `/` inside a slug could be confused with a path
/// separator) and avoids any path-traversal-shaped weirdness reaching `strip_prefix`.
/// Write the whole current deployments table to `path` as a JSON array of `DeploymentRecord`
/// (write-through — called after every successful deploy/delete, not batched or scheduled).
/// A no-op for a table kept nowhere. A failure is said in the server's output and returned, not
/// fatal: the server keeps working, and what wasn't saved won't survive a restart until a save
/// succeeds again. What answers someone tells them so (a waiting run's token, a decision, a
/// restore, a deploy), and a waiting run isn't given its event unless it was saved as going on
/// (`durable::resume_parked`). Each caller is listed as answering for a change or as answering no
/// one by `a_change_the_deployments_file_didnt_take_is_never_answered_as_done` (release audit R59).
///
/// Takes the table's mutex rather than a locked table: the table lock is held only long enough
/// to copy each deployment's fields and clone its state `Arc`. Each state map is then locked on
/// its own, and the disk write happens with no lock held but `PERSIST`. Before, the table lock
/// was held throughout, so one deployment mid-fire (holding its state lock) or one slow disk
/// write stalled every endpoint and the clock scheduler. `PERSIST` serializes whole
/// snapshot-and-write passes, so an older snapshot can never land on disk after a newer one.
///
/// How it went is noted for the admin's warnings and `/health` (failing.rs): a write that fails,
/// or a waiting run left out, until a write keeps everything.
pub(crate) fn persist_deployments(path: &Place, deployments: &Mutex<BTreeMap<String, Deployment>>, own: Option<&str>) -> Result<(), String> {
    static PERSIST: Mutex<()> = Mutex::new(());
    let place = path;
    let Some(path) = path.at() else { return Ok(()) };
    let _persist = PERSIST.lock().unwrap();
    let mut left_out: Vec<String> = Vec::new();
    // Each flow written as last saved, or left out, while its state can't be saved: a warning of
    // its own, said whole (failing.rs's `Whole`), never inside the deployments file's.
    let mut entries: Vec<crate::failing::Whole> = Vec::new();
    // Nothing goes to the disk naming a state the disk doesn't hold (lazy saving's review, N1): a
    // waiting run's record names the state it began from, a session's the state it ended with, a
    // version's the state at its deploy, and a lazy run's state is held a moment before its head
    // is written. So the head held of each deployment whose record names another state than the
    // last save that went through wrote is written first, and the save fails if it can't be. Only
    // those: a deployment whose record names what it named then has nothing new on the disk, and
    // its head is no business of another's save (a strict handler answers for its own deployment
    // only). Taken again until none is due under the same lock the records are made under, so a
    // record that changed meanwhile is never written past its head.
    //
    // And a save never waits on, nor fails for, another deployment's state (review R2): the head
    // of `own`, the deployment the save is for, is waited for and its failure fails the save; any
    // other's is written only if its head is free now and goes down, else that deployment's record
    // is written as the file on disk has it (the last save that went through wrote it, naming a
    // state on disk then: read back only on this path, so no copy is held and a save with every
    // head free reads nothing), its new one left for a later save, and the admin warned.
    let mut flushed: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    let mut as_saved: BTreeMap<String, String> = BTreeMap::new();
    let mut names: Vec<(String, [u8; 32])>;
    let mut table = loop {
        let table = deployments.lock().unwrap();
        names = table.iter().filter(|(_, d)| d.held.is_none()).map(|(slug, d)| (slug.clone(), names_states(d))).collect();
        let due: Vec<(String, Option<Arc<claims::StateCell>>, [u8; 32])> = names
            .iter()
            .filter(|(slug, now)| table[slug].states_saved != Some(*now) && flushed.get(slug) != Some(now) && !as_saved.contains_key(slug))
            .map(|(slug, now)| (slug.clone(), table[slug].state.clone(), *now))
            .collect();
        if due.is_empty() {
            break table;
        }
        drop(table);
        for (slug, cell, now) in due {
            let own = own == Some(slug.as_str());
            if let Some(Err(e)) = cell.map(|c| c.flush_head_waiting(own)) {
                if own {
                    let why = format!("{slug:?}'s state, which a lazy run changed, couldn't be put on disk before its record names it: {e}");
                    return Err(crate::failing::Failed::new(UNWRITTEN, why).said());
                }
                as_saved.insert(slug, e);
                continue;
            }
            flushed.insert(slug, now);
        }
    };
    // The file as it is, read only if a deployment must be written as last saved.
    let on_disk: BTreeMap<String, serde_json::Value> = match as_saved.is_empty() {
        true => BTreeMap::new(),
        false => match last_saved(path) {
            Ok(on_disk) => on_disk,
            // Written without it, the file would lose a record it has: nothing is written.
            Err(why) => {
                drop(table);
                // Said whole, what to do in it: the usual advice (make room) doesn't fit it.
                let whole = crate::failing::Whole { key: "write:deployments".into(), says: why.clone(), todo: crate::storage::HEALTH_UNTIL_THEN.into() };
                crate::failing::note_all(place, crate::failing::Writer::Deployments, crate::failing::Noted { why: None, whole: vec![whole] });
                return Err(crate::failing::Failed::new(UNWRITTEN, why).said());
            }
        },
    };
    // A held deployment's record, and one written as last saved, is JSON as the file had it: it may
    // hold a waiting run's value as deep as one may be, which copying, writing and dropping each
    // walk a frame a level. So they are done with the room the load reads it with
    // (`wire::with_room`), whatever thread saves: a server's start runs on its main thread.
    let rows: &mut BTreeMap<String, Deployment> = &mut table;
    let records: Vec<Kept> = crate::wire::with_room(|| {
        rows
            .iter_mut()
            // One being removed (`Held::removing`) is in the table still, and not in the file.
            .filter(|(_, dep)| !dep.held.as_ref().is_some_and(|held| held.removing))
            .filter_map(|(slug, dep)| {
                // One held: its record as the file had it, whatever of it this server reads.
                if let Some(held) = &dep.held {
                    return Some(Kept::AsRead(held.record.clone()));
                }
                // One whose state can't go down now: as the file has it; one not in it, left out until
                // a save can write it.
                if let Some(why) = as_saved.get(slug) {
                    // A head being written is a moment's wait, not a disk that fails: not warned.
                    if !why.ends_with(claims::HEAD_BUSY) {
                        // The owner's words, settled 2026-12-11. What a restart does then, held by
                        // tests/lazy_saving.rs's a_restart_before_a_flows_state_can_be_saved_does_what_its_warning_says.
                        let says = match on_disk.contains_key(slug) {
                            true => format!("the state of {slug:?} couldn't be saved ({why}), so the deployments file keeps its entry as last saved until it can be. If the server restarts before then, what {slug:?} saved since then is lost."),
                            // Not in the file (a deploy whose save didn't go through): nothing kept.
                            false => format!("the state of {slug:?} couldn't be saved ({why}), so it isn't in the deployments file yet; it is added once its state can be saved. If the server restarts before then, {slug:?} is no longer deployed."),
                        };
                        let todo = format!("make room, or make the data folder writable again (holon host shows its disks); {}", crate::storage::HEALTH_UNTIL_THEN);
                        entries.push(crate::failing::Whole { key: format!("entry:{slug}"), says, todo });
                    }
                    return on_disk.get(slug).cloned().map(Kept::AsRead);
                }
                Some(Kept::Record(Box::new(DeploymentRecord {
                    slug: slug.clone(),
                    unit: to_hex(&dep.unit),
                    deployed_at_epoch_seconds: dep
                        .deployed_at
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs()),
                    deployed_by: dep.deployed_by.clone(),
                    uses: dep.uses.clone(),
                    browsers: dep.browsers.clone(),
                    asked: Some(dep.asked.clone()),
                    agents_propose_off: dep.agents_propose_off,
                    agents_deploy_at_once: dep.agents_deploy_at_once,
                    trigger_count: dep.trigger_count,
                    error_count: dep.error_count,
                    tallies: dep.tallies.clone(),
                    status: Some(dep.life.status),
                    sessions: dep.life.sessions.clone(),
                    versions: Vec::new(),
                    versions_kept: dep.versions.clone(),
                    grant: Some(dep.grant.clone()),
                    // What a waiting run keeps that may hold a secret is sealed under its
                    // deployment's keys, whose root is kept apart from this file: a backup of it
                    // carries none. Sealed once, as it parked (`keep_waiting`), not again here: a save
                    // under the table's lock writes what each holds (release audit D4). With what
                    // each sent as it parked, which its channels hold. One that can't be sealed is
                    // left out, never written in the clear.
                    parked: {
                        let keys = dep.secrets.lock().unwrap().keys.clone();
                        let channels = Arc::clone(&dep.channels);
                        dep.parked
                            .values_mut()
                            .filter_map(|p| {
                                let sent = channels.waiting_sent(&p.run_id);
                                // One whose sealed part didn't open as the server started: as it was.
                                // On a server without keys (a test's), as it is.
                                let Some(keys) = keys.as_deref().filter(|_| p.sealed.is_none()) else {
                                    return Some(ParkedRun { sent, ..p.clone() });
                                };
                                let part = match p.sealed_part.clone().filter(|part| part.sealed.is_some()) {
                                    Some(part) => part,
                                    None => match seal_waiting(slug, Some(keys), p) {
                                        Ok(part) => {
                                            p.sealed_part = Some(Arc::clone(&part));
                                            part
                                        }
                                        Err(e) => {
                                            eprintln!("warning: waiting run {} of {slug:?} not kept: it can't be sealed: {e}", p.run_id);
                                            left_out.push(format!("waiting run {} of {slug:?} isn't kept: it can't be sealed: {e}", p.run_id));
                                            return None;
                                        }
                                    },
                                };
                                #[cfg(debug_assertions)]
                                check_sealed(slug, p, &part);
                                Some(ParkedRun { sent, ..p.sealed_for_disk(part.sealed.as_deref().unwrap_or_default()) })
                            })
                            .collect()
                    },
                })))
            })
            .collect()
    });
    drop(table);
    let made = crate::wire::with_room(move || {
        let made = serde_json::to_vec_pretty(&records);
        drop((records, on_disk));
        made
    });
    let written = match made {
        // Sealed under the server's keys, owner-only: it holds the flows' documents, grants and
        // what their waiting runs need. A test makes it fail where the disk would
        // (`crate::faults`).
        Ok(bytes) => match crate::faults::failing("the deployments file") {
            Some(_) => Err(crate::faults::error("the deployments file")),
            None => crate::at_rest::write_table(path, crate::at_rest::role::DEPLOYMENTS, &bytes),
        }
        .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) => Err(format!("it can't be made: {e}")),
    };
    // The admin's warnings and `/health` (failing.rs): a write that fails, or a waiting run left
    // out, or a flow's entry as last saved, until a write keeps everything.
    let noted = match &written {
        Err(why) => crate::failing::Noted { why: Some(why.clone()), whole: Vec::new() },
        Ok(()) => crate::failing::Noted { why: (!left_out.is_empty()).then(|| left_out.join("; ")), whole: Vec::new() },
    };
    crate::failing::note_all(place, crate::failing::Writer::Deployments, noted);
    // A flow's state that couldn't be saved, its entry written as last saved or left out: the
    // file was written, so said apart from it (`Writer::States`), each flow a warning of its own.
    // A file unwritten says nothing of them, as it wrote none.
    if written.is_ok() {
        crate::failing::note_all(place, crate::failing::Writer::States, crate::failing::Noted { why: None, whole: entries });
    }
    if written.is_ok() {
        let mut table = deployments.lock().unwrap();
        for (slug, now) in names.into_iter().filter(|(slug, _)| !as_saved.contains_key(slug)) {
            if let Some(dep) = table.get_mut(&slug) {
                dep.states_saved = Some(now);
            }
        }
    }
    // Where and why go to the admin (that warning, and stderr), never to whoever asked for the
    // write: a route's or an action's caller, a flow's caller among them (audit R71).
    written.map_err(|why| crate::failing::Failed::new(UNWRITTEN, why).said())
}

/// What of `dep`'s record names a state, hashed: its waiting runs' states they began from, its
/// sessions' states, its versions' states at their deploy (`persist_deployments`).
fn names_states(dep: &Deployment) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    let mut refs = |refs: &Option<BTreeMap<String, String>>| {
        for (k, v) in refs.iter().flatten() {
            h.update(k.as_bytes()).update(b"=").update(v.as_bytes()).update(b";");
        }
        h.update(b"|");
    };
    for p in dep.parked.values() {
        refs(&p.state_refs);
    }
    for s in &dep.life.sessions {
        refs(&s.state_refs);
    }
    for v in &dep.versions {
        h.update(v.state_at_deploy.as_deref().unwrap_or_default().as_bytes()).update(b"|");
    }
    *h.finalize().as_bytes()
}

/// A deployment's record as a save writes it: made from what the server holds of it, or, for one
/// held ([`Held`]), as the file had it.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Kept {
    Record(Box<DeploymentRecord>),
    AsRead(serde_json::Value),
}

/// Each record of the deployments file at `path` as it is on disk, by its name: what a save writes
/// for a deployment whose state can't go down now (`persist_deployments`). No file: nothing saved
/// yet, so none (such a deployment is left out, as one never saved is: nothing on disk to lose).
/// A file that can't be read, or that is read but can't be used, is an error, and the save writes
/// nothing: a save never removes a record it didn't mean to (review F). The error is the
/// admin's sentence, what to do in it, which differs by cause: one that can't be read is tried
/// again by the next save; one read but unusable is written whole again only by a save that reads
/// nothing back (one where every flow's state goes down), and a start refuses it
/// (`load_deployments_after`). The owner's words, settled 2026-12-11.
fn last_saved(path: &std::path::Path) -> Result<BTreeMap<String, serde_json::Value>, String> {
    #[cfg(test)]
    READ_BACK.with(|n| n.set(n.get() + 1));
    let unread = |e: &dyn std::fmt::Display| format!("the deployments file ({}) couldn't be read ({e}), so nothing was written to it. The next save tries again by itself.", path.display());
    if crate::faults::failing(READ_BACK_FAILS).is_some() {
        return Err(unread(&crate::faults::error(READ_BACK_FAILS)));
    }
    let bytes = match crate::at_rest::disk::read(path) {
        Ok(bytes) => bytes,
        Err(e) if holon_host::no_file_at(path, &e) => return Ok(BTreeMap::new()),
        Err(e) => return Err(unread(&e)),
    };
    let damaged = |e: &dyn std::fmt::Display| {
        format!(
            "the deployments file ({}) was read but can't be used ({e}), so nothing was written to it. It is written whole again by itself once every flow's state can be saved. Until then, keep the server running: it could not start again from this file.",
            path.display()
        )
    };
    let opened = crate::at_rest::keys().open_file(crate::at_rest::role::DEPLOYMENTS, &bytes).map_err(|e| damaged(&e))?;
    let records = crate::wire::read_json::<Vec<serde_json::Value>>(&opened).map_err(|e| damaged(&e))?;
    Ok(records.into_iter().filter_map(|r| Some((r.get("slug")?.as_str()?.to_string(), r))).collect())
}

/// What a test fails to make `last_saved`'s read fail (`crate::faults`).
pub(crate) const READ_BACK_FAILS: &str = "the deployments file read back";

#[cfg(test)]
thread_local! {
    /// How many times this thread's saves read the deployments file back (`last_saved`): a test's.
    pub(crate) static READ_BACK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many logs this thread's loads synced before numbering a state from them (`load_one`).
    pub(crate) static LOGS_SYNCED_AT_LOAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What whoever asked for a write of the deployments file is told when it fails: that, and no
/// more (`persist_deployments`).
pub(crate) const UNWRITTEN: &str = "the deployments file couldn't be written";

/// A waiting run's part that may hold a secret (its inputs, sourced values, requests, tokens,
/// events and what its points show: `ParkedRun::plain_part`), sealed once under its deployment's
/// keys as it parks or parks again (`keep_waiting`), and written as it is by every save
/// (`persist_deployments`) until it changes.
pub(crate) struct SealedPart {
    /// Sealed, bound to its run; none on a server without keys (a test's).
    pub(crate) sealed: Option<String>,
    /// The BLAKE3 of what was sealed: a debug build checks at each save that the run still holds
    /// it (`check_sealed`), so a path that changed the part without sealing it again fails a
    /// test. Its nonce makes the sealed form no witness of that.
    of: [u8; 32],
    /// How long what was sealed is: what `max_waiting_bytes` counts.
    pub(crate) bytes: u64,
}

impl std::fmt::Debug for SealedPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SealedPart")
    }
}

/// `run`'s part sealed under `keys` (none: only measured).
fn seal_waiting(slug: &str, keys: Option<&crate::at_rest::Keyring>, run: &ParkedRun) -> Result<Arc<SealedPart>, String> {
    let plain = run.plain_part();
    let sealed = match keys {
        Some(keys) => Some(keys.seal_line(&crate::at_rest::deployment(slug), &crate::durable::parked_context(slug, &run.run_id), plain.as_bytes())?),
        None => None,
    };
    Ok(Arc::new(SealedPart { sealed, of: *blake3::hash(plain.as_bytes()).as_bytes(), bytes: plain.len() as u64 }))
}

/// The bytes `run` takes of its deployment's `max_waiting_bytes`: its part's, sealed or not.
fn waiting_bytes(run: &ParkedRun) -> u64 {
    match (&run.sealed_part, &run.sealed) {
        (Some(part), _) => part.bytes,
        (None, Some(sealed)) => sealed.len() as u64,
        (None, None) => run.plain_part().len() as u64,
    }
}

/// Keep `run` waiting in `dep`, in place of what it was: its part sealed once, here, and every
/// waiting run's within the bytes `dep`'s may hold in all (`max_waiting_bytes`); or `dep` left as
/// it was, and why. Every path that parks a run, or changes what a waiting run keeps sealed,
/// comes through here (durable.rs).
pub(crate) fn keep_waiting(slug: &str, dep: &mut Deployment, mut run: ParkedRun) -> Result<(), String> {
    let keys = dep.secrets.lock().unwrap().keys.clone();
    let part = seal_waiting(slug, keys.as_deref(), &run)?;
    let others: u64 = dep.parked.values().filter(|p| p.run_id != run.run_id).map(waiting_bytes).sum();
    let most = dep.permit.durable.max_waiting_bytes;
    if others.saturating_add(part.bytes) > most {
        return Err(format!("{slug:?}'s waiting runs would hold more than the {most} bytes they may (max_waiting_bytes)"));
    }
    run.sealed_part = Some(part);
    dep.parked.insert(run.run_id.clone(), run);
    Ok(())
}

/// That `run` still holds what `part` sealed: a path that changed its sealed part without keeping
/// it through `keep_waiting` would have a save write it as it was.
#[cfg(debug_assertions)]
fn check_sealed(slug: &str, run: &ParkedRun, part: &SealedPart) {
    let now = blake3::hash(run.plain_part().as_bytes());
    assert!(
        now.as_bytes() == &part.of,
        "waiting run {} of {slug:?} changed what it keeps sealed without persist::keep_waiting: a save would write it as it was",
        run.run_id
    );
}

/// Each waiting run of `dep` that opened as the server started, its part sealed again
/// (`keep_waiting`'s, with no cap to hold to: it was within it), for a save to write as it is.
pub(crate) fn seal_opened(slug: &str, dep: &mut Deployment) {
    let keys = dep.secrets.lock().unwrap().keys.clone();
    for run in dep.parked.values_mut().filter(|p| p.sealed.is_none()) {
        match seal_waiting(slug, keys.as_deref(), run) {
            Ok(part) => run.sealed_part = Some(part),
            Err(e) => eprintln!("holon: waiting run {} of {slug:?} can't be sealed: {e}", run.run_id),
        }
    }
}

/// Where deployment `slug`'s state is kept for the deployments file at `path`: a file beside its
/// run log's folder holding the hash of its current snapshot (docs/L4s/request-path-L4.md, C3 b),
/// written as each change lands. None for a table kept nowhere.
pub(crate) fn state_head_for(path: &Place, slug: &str) -> Option<PathBuf> {
    path.beside("state").map(|dir| dir.join(slug).into())
}

/// The state head at `head` (named for its deployment's slug) written: sealed under the server's
/// keys, bound to that slug. A plain hash of a state's snapshot let anyone with the folder confirm
/// a guess of a small state offline (is the counter 41?), as the snapshot's values are hashed
/// unkeyed; the store's file names are keyed for that same reason (release audit, at rest).
/// `text` is the snapshot's hash, then, written by a server, the commit it is (claims.rs's
/// `head_text`).
pub(crate) fn write_state_head(head: &std::path::Path, text: &str) -> std::io::Result<()> {
    let slug = head.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    crate::at_rest::write_table(head, &crate::at_rest::role::state_head(&slug), text.as_bytes())
}

/// The snapshot hash the state head at `head` names: `Ok(None)` if there is none; an error if it
/// doesn't open (a plain one, another deployment's, or damaged).
pub(crate) fn read_state_head(head: &std::path::Path) -> Result<Option<String>, crate::at_rest::Unread> {
    Ok(read_head(head)?.map(|h| h.hex))
}

/// A state head as its file holds it.
pub(crate) struct HeadRead {
    /// The snapshot it names.
    pub(crate) hex: String,
    /// The commit it is (`claims.rs`'s `head_text`). None for a head written with its hash alone
    /// (a test's, or one an older build wrote).
    pub(crate) commit: Option<HeadCommit>,
}

/// The commit a head is: its state's id and number (`recorder::Commit`'s `cell` and `n`), and the
/// log seq its state was made at (claims.rs's `StateCell::from`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadCommit {
    pub(crate) cell: String,
    pub(crate) n: u64,
    pub(crate) from: u64,
}

/// The state head at `head`, whole: `Ok(None)` if there is none.
pub(crate) fn read_head(head: &std::path::Path) -> Result<Option<HeadRead>, crate::at_rest::Unread> {
    let slug = head.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let opened = crate::at_rest::read_sealed(head, &crate::at_rest::role::state_head(&slug))?;
    let Some(bytes) = opened else { return Ok(None) };
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| crate::at_rest::Unread::from(format!("{} isn't a state head", head.display())))?;
    let mut words = text.split_whitespace();
    let hex = words.next().unwrap_or_default().to_string();
    let number = |w: Option<&str>| w.and_then(|n| n.parse::<u64>().ok());
    let commit = match (words.next(), number(words.next()), number(words.next())) {
        (Some(cell), Some(n), Some(from)) => Some(HeadCommit { cell: cell.to_string(), n, from }),
        _ => None,
    };
    Ok(Some(HeadRead { hex, commit }))
}

/// A deployment the server holds, not started: something of its own on disk can't be loaded (its
/// record, its unit, its state head or what that names, its run log, its events). It is in the
/// table, paused, saying why (`attention`), so everything that asks what is deployed still finds
/// it; and nothing of it is read or written until a person fixes or moves the file aside and
/// starts the server again, or removes it:
///
/// - its record is written back by every save as the file had it (`persist_deployments`);
/// - its state, its log and its events aren't opened: it has no state cell, and a log and events
///   refused, in memory (`Log::held`, `Events::held`);
/// - it takes no change at all: every request that isn't a read of it or its removal is refused
///   where requests are routed ([`refuse_change`], http.rs), a deploy over it too
///   ([`Deployment::held_refusal`]); what a change made of it in memory would be answered as done
///   and gone at the next save, its record being written as read. A change of the policy or its
///   grant doesn't resume it (`grants::recheck`), nor does a disk with room again (storage.rs);
/// - the port its unit serves, where that can still be read, is kept for it (`port`);
/// - no sweep removes anything while one is held: what it names can't be told ([`none_held`]).
///
/// Before, any of these ended the start of every deployment: one scratch deployment's missing
/// snapshot took a server's other deployments down with it (2026-12-04).
pub(crate) struct Held {
    /// What is wrong, where, and what a person does about it: its `attention`.
    pub(crate) why: String,
    /// Its record as the deployments file had it.
    pub(crate) record: serde_json::Value,
    /// The port its unit serves, where its unit can still be read from the store (not when the
    /// unit is what can't be loaded): no other deployment takes it meanwhile (deploy.rs).
    pub(crate) port: Option<u16>,
    /// Its removal is under way (`deploy::remove_held`): its record is left out of what a save
    /// writes, while it stays in the table, held, until the file is written without it and what
    /// was its own is cleared. So its name is never another's meanwhile: a deploy under it is
    /// refused as any change is, and the removal's clean-up can only be clearing its own.
    pub(crate) removing: bool,
}

/// A record read from the file's JSON, with the room one holding a waiting run's values nested as
/// deep as they may be takes (`wire::with_room`): the start's own thread has less.
fn read_record(raw: &serde_json::Value) -> serde_json::Result<DeploymentRecord> {
    crate::wire::with_room(|| serde_json::from_value(raw.clone()))
}

/// The port the unit `raw` names serves, read as far as it can be.
fn port_of(store: &SharedStore, raw: &serde_json::Value) -> Option<u16> {
    let unit = raw.get("unit").and_then(|u| u.as_str()).and_then(parse_hash)?;
    let resolver = closure(store, unit).ok()?;
    read_server(resolver.resolve(&unit)?, &resolver).ok()?.port
}

/// A refusal for being held: a conflict (409) whose body says so beside its words (`"held": true`),
/// so what reads it tells this refusal from another without reading the words.
fn refused_as_held(error: String) -> Response {
    Response::json(&serde_json::json!({ "error": error, "held": true })).with_status_code(409)
}

/// The answer to a request that would change `slug` while it is held; none if it isn't held (or
/// isn't there). Asked after the route's own rule let the caller in (`Access::admit`, by can.rs's
/// `ROUTES`, before any request is routed): one who may not make the change is refused for that,
/// and doesn't learn it is held. Why and where are its `attention`, shown to whoever may see it.
pub(crate) fn refuse_change(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Option<Response> {
    deployments
        .lock()
        .unwrap()
        .get(slug)
        .filter(|dep| dep.held.is_some())
        .map(|_| refused_as_held(format!("\"{slug}\" is paused because one of its files can't be read, so it can't be changed right now. Run \"holon deployments {slug}\" to see what is wrong. Then fix it, or remove it.")))
}

/// What of a deployment's own couldn't be loaded, and the file or folder to fix or move aside.
struct Problem {
    /// What couldn't be read, in plain words, with the reason in brackets.
    what: String,
    /// What a person does about it, as the words after "To fix it, ": by default, repair or move
    /// away the file or folder it names. Not for what is in a file or folder that isn't this
    /// deployment's alone (its record in the deployments file, its code in the store): moving
    /// that away would take every other deployment's with it.
    fix: String,
    /// What of the server's own its load found there before it stopped, in the order a load asks
    /// ([`Shared::ASKED`]).
    had: &'static [Shared],
    /// What of the server's own it stopped for want of, if that is why.
    lacked: Option<Shared>,
    /// What was found, as whoever found it said it (which line of which file, under which
    /// version of which scope), where `what` says it in plainer words: for the server's own
    /// output as it starts, not for what a person reads of the deployment.
    detail: Option<String>,
    /// Which file of its own `fix` says to move away, if it says so: what that costs is said
    /// with it ([`Own::moved_away`]).
    moving_away: Option<Own>,
}

/// A file (or folder) that is one deployment's own, which a person can move away to get it
/// running again: each at a cost of its own, said beside the advice so nobody finds it out after.
#[derive(Clone, Copy)]
enum Own {
    /// Its state head: what names the state it saved.
    State,
    /// Its run log, with its folder of sealed segments.
    Runs,
    /// Its events: what was done to it (deployed, paused, restored) and by whom.
    Changes,
}

impl Own {
    /// What `slug` has and has lost once this is moved away and the server started. Each was
    /// done to a deployment with runs and state before it was worded: its state
    /// moved away, a later `holon verify` fails at the next run; its run log, its next run is
    /// numbered 0 and the check ends incomplete; its events, the check passes and `holon history`
    /// begins at the move.
    fn moved_away(self, slug: &str) -> String {
        match self {
            Own::State => format!(
                "If you move it away, \"{slug}\" starts again with nothing saved. Its past runs are kept, but a later check of them (holon verify) will fail at the first run after the move."
            ),
            Own::Runs => format!(
                "If you move it away, \"{slug}\" keeps what it saved, but its past runs are gone from the lists, its next run is numbered 0 again, and a later check of its runs (holon verify) will say they are incomplete."
            ),
            Own::Changes => format!(
                "If you move it away, \"{slug}\" keeps what it saved and its runs. Its history no longer shows what happened to it before, such as when it was deployed and by whom."
            ),
        }
    }
}

/// What the server holds for every deployment, and each one's load asks of it in turn: what tells
/// one deployment's own damage from a server started beside the wrong one (a storage folder, a
/// key file, that aren't its deployments'). No deployment's own file mends that, so a start that
/// finds one of these lacked by every deployment that asked, and had by none, is refused
/// ([`load_deployments`]); lacked by some and had by others, those are held and the rest start.
#[derive(Clone, Copy, PartialEq)]
enum Shared {
    /// The unit its record names, in the store.
    Code,
    /// The keys its events and its run log are sealed under, in `keys.json`.
    Keys,
}

impl Shared {
    /// Each, in the order a load asks: one that stops at the first never asks the second.
    const ASKED: [Shared; 2] = [Shared::Code, Shared::Keys];
}

impl Problem {
    /// A problem found once the store had the deployment's unit, mended as [`Problem::fixed_by`]
    /// says.
    fn new(what: impl Into<String>) -> Problem {
        Problem { what: what.into(), fix: String::new(), had: &[Shared::Code], lacked: None, detail: None, moving_away: None }
    }

    /// A problem found in a file or folder of its own, `own`, `at` this place: repaired or moved
    /// away, at the cost moving that one away has.
    fn in_its_own(what: impl Into<String>, own: Own, at: impl std::fmt::Display) -> Problem {
        Problem { fix: format!("repair or move away {at}"), moving_away: Some(own), ..Problem::new(what) }
    }

    /// What was `found` when something of its own, whole, is sealed under a key `keys.json`
    /// doesn't have: the key file's fault, not that file's. Moving the file aside would lose
    /// what it holds, so it says to put the key file back, and never to move anything away.
    /// Whoever found it says so as a kind (`key_missing`); nothing is read out of its words.
    fn for_a_key(found: String) -> Problem {
        Problem {
            what: match crate::at_rest::keys().file() {
                Some(keys) => format!("it was saved with a key that is not in the key file ({})", keys.display()),
                None => "it was saved with a key this server does not have (its keys are kept in memory only)".to_string(),
            },
            fix: "put back the right key file".to_string(),
            had: &[Shared::Code],
            lacked: Some(Shared::Keys),
            detail: Some(found),
            moving_away: None,
        }
    }

    /// [`Problem::for_a_key`] if `key_missing`, else [`Problem::in_its_own`]: the one rule every
    /// reader of something of a deployment's own goes by.
    fn found(what: String, own: Own, at: impl std::fmt::Display, key_missing: bool) -> Problem {
        if key_missing { Problem::for_a_key(what) } else { Problem::in_its_own(what, own, at) }
    }

    /// The same, fixed another way than by repairing or moving away a file of its own.
    fn fixed_by(self, fix: String) -> Problem {
        Problem { fix, moving_away: None, ..self }
    }

    /// The same, found before the store was asked for its unit.
    fn before_its_code(self) -> Problem {
        Problem { had: &[], ..self }
    }

    /// The same, found by the store not having its unit.
    fn for_want_of_its_code(self) -> Problem {
        Problem { had: &[], lacked: Some(Shared::Code), ..self }
    }

    /// What its deployment says while it is held.
    fn said(&self, slug: &str) -> String {
        let cost = self.moving_away.map(|own| format!(" {}", own.moved_away(slug))).unwrap_or_default();
        format!(
            "Paused: {}. Holon will not read or write anything of \"{slug}\" until this is fixed. To fix it, {} and restart the server.{cost} To remove it instead, run: holon remove {slug}",
            self.what, self.fix
        )
    }
}

/// That no deployment is held, for a sweep: one that is names what nothing here can read (its
/// state, its log), so nothing is removed until it is fixed or removed.
pub(crate) fn none_held(deployments: &BTreeMap<String, Deployment>) -> Result<(), String> {
    match deployments.iter().find(|(_, dep)| dep.held.is_some()) {
        Some((slug, _)) => Err(format!("Clean-up skipped: \"{slug}\" is paused, so Holon can't tell which stored data it still needs. Clean-up will run again once \"{slug}\" is fixed or removed.")),
        None => Ok(()),
    }
}

impl Deployment {
    /// The answer to whoever asks to `act` on it while it is held: none if it isn't.
    pub(crate) fn held_refusal(&self, slug: &str, act: &str) -> Option<Response> {
        self.held.as_ref().map(|held| refused_as_held(format!("Can't {act} \"{slug}\". {}", held.why)))
    }
}

/// The deployments as a start after a stop that wasn't clean loads them (`load_deployments_after`):
/// the tests' entry.
#[cfg(test)]
pub(crate) fn load_deployments(path: &Place, store: &SharedStore, policy: &Policy) -> Result<BTreeMap<String, Deployment>, crate::at_rest::Unread> {
    load_deployments_after(path, store, policy, false)
}

/// Load deployments from `path` at startup — the inverse of `persist_deployments`. Returns an
/// empty table for one kept nowhere or a missing file (first run). A file that exists
/// but can't be read or parsed is an `Err`, and the server refuses to start: starting empty
/// would let the first deploy overwrite the file — every deployment and all its state — with
/// the empty table. So is a record with no name to hold it by, or a name twice. Each record is
/// then loaded on its own (`load_one`), re-materialized against the
/// **current** store and re-deriving its `triggers`/`state`-eligibility fresh via
/// `capabilities()` — exactly what a live `/deploy` call would compute, not a cached copy that
/// could go stale. A record that can't be loaded (one this server can't read, a bad hash, a store
/// error, a unit no longer in the store, a state head or a state that doesn't load, a run log or
/// events that don't open) is held ([`Held`]): skipping it would let the next save drop it and its
/// state for good, and refusing to start for it stopped every other deployment. Persisted state is
/// restored whenever the record has some, even for a unit that no longer derives a state
/// capability, matching `/deploy`, which keeps a slug's state across a stateless version; a
/// state-capable unit with no persisted state (an old file predating this feature) starts from
/// an empty map, same as a fresh `/deploy`.
///
/// Told whether the server before stopped cleanly (`stopping::stopped_cleanly`): after one that
/// didn't, each log with a state is synced before its state's `from` is taken from it
/// (`load_one`). Not after a clean stop, which synced every log as it stopped.
pub(crate) fn load_deployments_after(
    path: &Place,
    store: &SharedStore,
    policy: &Policy,
    stopped_cleanly: bool,
) -> Result<BTreeMap<String, Deployment>, crate::at_rest::Unread> {
    let mut loaded = BTreeMap::new();
    let Some(file) = path.at() else { return Ok(loaded) };

    let bytes = match crate::at_rest::read_sealed(file, crate::at_rest::role::DEPLOYMENTS) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(loaded),
        // The same key file's fault as when it opens none of the flows, found one file sooner.
        Err(e) if e.key_missing => return Err(crate::at_rest::Unread::whole(refused_start(&e).0)),
        Err(e) => return Err(e),
    };
    // Each record as the file has it: one this server can't read is held with the rest of what
    // is its own, not the end of them all.
    let records: Vec<serde_json::Value> = crate::wire::read_json(&bytes)
        .map_err(|e| format!("{file:?} is not valid deployment JSON: {e}"))?;

    // Of each thing the server holds for them all: how many deployments' loads found it there,
    // and how many stopped for want of it.
    let (mut had, mut lacked) = ([0usize; Shared::ASKED.len()], [0usize; Shared::ASKED.len()]);
    let mut count = |had_these: &[Shared], lacked_this: Option<Shared>| {
        for (i, shared) in Shared::ASKED.iter().enumerate() {
            had[i] += usize::from(had_these.contains(shared));
            lacked[i] += usize::from(lacked_this == Some(*shared));
        }
    };
    let mut said = Vec::new();
    // A record is held by its name: one with none (or another's) can't be, and a start without
    // it would let the next save drop it. Every record's name first, before anything of any
    // flow is opened: a start this refuses has opened no flow's files.
    let mut slugs = Vec::with_capacity(records.len());
    for raw in &records {
        let Some(slug) = raw.get("slug").and_then(|s| s.as_str()).filter(|s| is_valid_slug(s)).map(str::to_string) else {
            return Err(format!("{file:?} holds a deployment's record with no name to hold it by").into());
        };
        if slugs.contains(&slug) {
            return Err(format!("{file:?} holds two records of deployment {slug:?}").into());
        }
        slugs.push(slug);
    }
    for (slug, raw) in slugs.into_iter().zip(records) {
        match load_one(path, file, store, policy, &slug, &raw, stopped_cleanly) {
            Ok(Some(dep)) => {
                count(&Shared::ASKED, None);
                loaded.insert(slug, dep);
            }
            // Not loaded for having no handler: its unit read, its events and log not opened.
            Ok(None) => count(&[Shared::Code], None),
            Err(problem) => {
                count(problem.had, problem.lacked);
                let why = problem.said(&slug);
                said.push(format!("holon: flow {slug:?}: {why}"));
                said.extend(problem.detail.iter().map(|detail| format!("holon: flow {slug:?}: {detail}")));
                let port = port_of(store, &raw);
                loaded.insert(slug.clone(), held(&slug, raw, why, port, policy));
            }
        }
    }
    // Something the server holds for them all was there for none that asked: this isn't the
    // store these were deployed into (a wrong --store, an emptied folder), or not the key file
    // they were sealed under (one older than they are, another folder's), which no deployment's
    // own file mends. Holding them all would be a server that listens and runs nothing; refused,
    // the mistake is plain where the server was started. Nothing of any was opened to be written:
    // each stopped at its unit, or at its events (a run log is opened only by a load that ends
    // well, which counts its keys as there).
    for (i, shared) in Shared::ASKED.iter().enumerate() {
        if lacked[i] > 0 && had[i] == 0 {
            return Err(crate::at_rest::Unread::whole(not_started(*shared, lacked[i], store, file)));
        }
    }
    for line in said {
        eprintln!("{line}");
    }
    Ok(loaded)
}

/// What a start is refused with when `lacked` deployments stopped for want of `shared` and none
/// had it.
fn not_started(shared: Shared, lacked: usize, store: &SharedStore, file: &HostPath) -> String {
    let file = file.display();
    let flows = |one: &str, none: &str| if lacked == 1 { format!("The flow listed in {file} {one}") } else { format!("None of the {lacked} flows listed in {file} {none}") };
    match shared {
        Shared::Code => {
            let at = store.2.dir().and_then(|values| values.parent()).map_or("this server's storage, which is kept in memory only".to_string(), |dir| dir.display().to_string());
            format!(
                "{WRONG_STORE}. {} {at}. Nothing was started and nothing was changed. Start it again with the right storage folder (--store). If that folder is lost, move {file} away to start with no flows.",
                flows("is not in", "are in")
            )
        }
        Shared::Keys => format!(
            "{WRONG_KEYS}. {} with {}. Nothing was started and nothing was changed. Put back the right key file and start it again. If you set up a backup folder, it holds a copy named {}.",
            flows("can't be opened", "can be opened"),
            crate::at_rest::keys().file().map_or("this server's keys, which are kept in memory only".to_string(), |path| path.display().to_string()),
            crate::at_rest::BACKUP_KEYS
        ),
    }
}

/// The key file a start was given, as a person reads where it is.
fn key_file_said() -> String {
    crate::at_rest::keys().file().map_or("this server's keys, which are kept in memory only".to_string(), |path| path.display().to_string())
}

/// What a person runs, the server stopped, to remove what of `part`'s secret doesn't open from
/// the secrets file at `file` (`secrets::remove_stopped_command`), its root named only where it
/// isn't where the folder's would be looked for by default.
fn way_out(part: &crate::at_rest::Part, file: &std::path::Path) -> String {
    let keys = crate::at_rest::keys();
    let data = keys.file().and_then(std::path::Path::parent).or(file.parent()).unwrap_or(std::path::Path::new("."));
    let root = keys.source().filter(|s| crate::sealing::KeySource::parse(None, &keys.key_id()).ok().as_ref() != Some(s)).map(|s| s.arg());
    crate::secrets::remove_stopped_command(&part.owner, &part.name, data, file, root.as_deref())
}

/// What a start is refused with when a file of the server's own (`what`, at `file`) is whole
/// under a key the key file doesn't have: the wrong key file's refusal ([`not_started`]), said
/// of that file.
fn not_opened(what: &str, file: &std::path::Path) -> String {
    let mut what = what.to_string();
    what[..1].make_ascii_uppercase();
    format!(
        "{WRONG_KEYS}. {what} ({}) can't be opened with {}. Nothing was started and nothing was changed. Put back the right key file and start it again. If you set up a backup folder, it holds a copy named {}.",
        file.display(),
        key_file_said(),
        crate::at_rest::BACKUP_KEYS
    )
}

/// What a start is refused with when something of secrets kept in a file of the server's own
/// (`what`, at `file`) doesn't open: one form, whether one secret or many, a value or a record
/// kept for checking runs, under a key the key file doesn't have or one it has. Each secret is
/// named with why (never anything of a value), every one: what happened and what to do first,
/// then the list. The file is never said to be moved aside, which would lose every other secret
/// in it: the way out is the key file they were sealed with, or what of each doesn't open removed
/// with the server stopped (`secrets::remove_stopped`), one secret at a time, the command shown
/// once, for the first listed (and for the first of the server's own, when the first is a
/// flow's, or the other way round: it is spelled another way). When every one listed is under a
/// key the key file doesn't have, that is certainly the cause, and it opens as the wrong key
/// file's refusal does ([`WRONG_KEYS`]); any other mix says only what is known.
fn secrets_not_opened(failing: &crate::at_rest::Failing, what: &str, file: &std::path::Path) -> String {
    let first = &failing.parts[0];
    let server = |p: &&crate::at_rest::Part| p.owner == crate::secrets::SERVER;
    let other = failing.parts.iter().find(|p| server(p) != server(&first)).map(|p| {
        format!(" For {}: {}.", if server(&p) { "the server's own" } else { "a flow's" }, way_out(p, file))
    });
    let opening = if failing.parts.iter().all(|p| p.key_missing) { format!("{WRONG_KEYS}. Not everything") } else { "The server did not start: not everything".to_string() };
    let mut said = format!(
        "{opening} kept in {what} ({}) opens with this key file ({}). Nothing was started and nothing was changed. If you have the key file they were sealed with, put that back and start it again. If you set up a backup folder, it holds a copy named {}. If not, remove what can't be opened, one secret at a time, with the server stopped. For the first listed below: {}.{} A secret whose current value can't be opened is removed whole, older values included, and must be set again once the server starts. Every secret not listed below is kept. What doesn't open:",
        file.display(),
        key_file_said(),
        crate::at_rest::BACKUP_KEYS,
        way_out(first, file),
        other.unwrap_or_default()
    );
    for part in &failing.parts {
        let whose = crate::secrets::whose(&part.owner, &part.name);
        let which = if part.value { "its value" } else { "a record kept for checking runs against it" };
        let why = if part.key_missing { "is under a key this key file doesn't have" } else { "doesn't open with it: it was changed, or sealed by another copy of this folder's keys" };
        said += &format!("\n  - {whose}: {which} {why}");
    }
    said
}

/// What a start that `e` ends says, and the line after it, if there is one: the one place the
/// advice is picked, by the kind `e` carries, never its words. Secrets in a file that opened, any
/// of which don't, first: every one named, with the way out ([`secrets_not_opened`]). A file
/// whole under a key the key file doesn't have is the key file's to mend, whichever file it is:
/// it is never said to be fixed or moved aside, which would lose what it holds (every account,
/// every secret). Those refusals, and one for what the server holds for all its flows
/// (`Unread::whole`), open with "The server did not start:" and say what to do: no line follows.
pub(crate) fn refused_start(e: &crate::at_rest::Unread) -> (String, Option<&'static str>) {
    if let (Some((what, file)), Some(failing)) = (e.in_file(), e.secrets.as_deref()) {
        return (secrets_not_opened(failing, what, file), None);
    }
    if let Some((what, file)) = e.under_a_key_missing() {
        return (not_opened(what, file), None);
    }
    (e.said.clone(), (!e.whole).then_some("refusing to start rather than overwrite it — fix the file or move it aside"))
}

/// How every refusal of a start for what the server holds for all its deployments begins: what
/// to do is in the refusal itself, there being no file of a deployment's to fix (main.rs).
#[cfg(test)]
pub(crate) const DID_NOT_START: &str = "The server did not start: ";

/// How the refusal of a start on a store with none of the deployments' units begins.
pub(crate) const WRONG_STORE: &str = "The server did not start: it was started in the wrong storage folder";

/// How the refusal of a start with a key file that has none of the deployments' keys begins.
pub(crate) const WRONG_KEYS: &str = "The server did not start: it was started with the wrong key file";

/// `slug` held for `why`, its record `raw` kept as it is: paused, with no handler, no state cell,
/// and a log and events that open no file. What its record says that this server can read is
/// shown (who deployed it and when, its versions, its counts); the rest is empty.
fn held(slug: &str, raw: serde_json::Value, why: String, port: Option<u16>, policy: &Policy) -> Deployment {
    let record: Option<DeploymentRecord> = read_record(&raw).ok();
    let unit = record.as_ref().and_then(|r| parse_hash(&r.unit)).unwrap_or([0; 32]);
    let caps = holon_core::Capabilities::default();
    let grant = record
        .as_ref()
        .and_then(|r| r.grant.clone())
        .unwrap_or_else(|| Grant::for_manifest(&Manifest::new(caps.iter(), Requirements::default()), epoch_now(), "held"));
    let permit = Arc::new(Permit::new(unit, &grant, policy));
    let deployed_at = record
        .as_ref()
        .and_then(|r| r.deployed_at_epoch_seconds)
        .map(|secs| UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap_or_else(SystemTime::now);
    let mut life = Lifecycle { status: Status::Paused, sessions: record.as_ref().map(|r| r.sessions.clone()).unwrap_or_default() };
    if life.sessions.is_empty() {
        life.sessions = Lifecycle::deployed(deployed_at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()).sessions;
    }
    let versions = record.as_ref().map(|r| if r.versions_kept.is_empty() { r.versions.clone() } else { r.versions_kept.clone() }).unwrap_or_default();
    let log = Log::held(why.clone());
    Deployment {
        events: crate::events::Events::held(why.clone()),
        channels: Arc::new(channels::Channels::from_log(&log, &permit.channels, &Default::default())),
        sockets: Default::default(),
        unit,
        triggers: Vec::new(),
        deployed_by: record.as_ref().and_then(|r| r.deployed_by.clone()),
        uses: record.as_ref().and_then(|r| r.uses.clone()),
        browsers: record.as_ref().map(|r| r.browsers.clone()).unwrap_or_default(),
        // As a readable record's (load_deployments): its own, else its latest version's.
        asked: record.as_ref().and_then(|r| r.asked.clone()).or_else(|| versions.last().and_then(|v| v.request.as_ref()).map(|r| r.requirements.clone())).unwrap_or_default(),
        clock_due: Vec::new(),
        history: Vec::new(),
        state: None,
        server: None,
        life,
        grant,
        permit,
        attention: Some(why.clone()),
        listen_error: None,
        secrets: Vault::default(),
        folders: Arc::new(folders::Scoped::memory()),
        arrivals: Arc::new(arrivals::Watch::open(&Place::Nowhere, slug, &caps, Vec::new())),
        parked: BTreeMap::new(),
        log: Arc::new(LogCell::new(log)),
        versions,
        trigger_count: record.as_ref().map_or(0, |r| r.trigger_count),
        error_count: record.as_ref().map_or(0, |r| r.error_count),
        tallies: record.as_ref().map(|r| r.tallies.clone()).unwrap_or_default(),
        counts_changed: false,
        kinds_of_steps: Vec::new(),
        deployed_at,
        agents_propose_off: record.as_ref().is_some_and(|r| r.agents_propose_off),
        agents_deploy_at_once: record.as_ref().is_some_and(|r| r.agents_deploy_at_once),
        held: Some(Held { why, record: raw, port, removing: false }),
        states_saved: None,
        start_record: None,
    }
}

/// One deployment loaded from its record `raw`: none for one this server doesn't load (it has no
/// handler), or what of its own couldn't be loaded, and where. What can't be loaded is found
/// before anything of it is opened to be written: its unit, then its state, then its events, and
/// its run log last (opening a log that reads cuts back what it no longer keeps).
fn load_one(path: &Place, file: &HostPath, store: &SharedStore, policy: &Policy, slug: &str, raw: &serde_json::Value, stopped_cleanly: bool) -> Result<Option<Deployment>, Problem> {
    let in_store = || store.2.dir().and_then(|values| values.parent()).map_or("the storage folder it was deployed into".to_string(), |dir| format!("the storage folder at {}", dir.display()));
    // Its code put back: deploying its text again sends it, though that deploy is refused.
    let code_back = || format!("put its code back in {} (deploying its text again sends it)", in_store());
    let in_record = || format!("repair its record in {}", file.display());
    {
        let record: DeploymentRecord =
            read_record(raw).map_err(|e| Problem::new(format!("its record can't be read ({e})")).fixed_by(in_record()).before_its_code())?;
        let Some(unit_hash) = parse_hash(&record.unit) else {
            return Err(Problem::new(format!("its record doesn't say which code it runs ({:?} is not a valid hash)", record.unit)).fixed_by(in_record()).before_its_code());
        };
        // A unit this server doesn't run (core's `validate` refuses it: deployed before a rule it
        // breaks) isn't served: it is loaded paused, saying why, with no handler, its record, runs
        // and state kept as they are, until a person deploys it again (`unrunnable`).
        // Its kinds of steps with them: a closure that loaded says its own, and one `validate`
        // refuses, which never loads, is walked in the store.
        let (server, caps, file_triggers, unrunnable, kinds_of_steps) = match closure(store, unit_hash) {
            Err(crate::units::Closure::Invalid(why)) => (None, holon_core::Capabilities::default(), Vec::new(), Some(why), crate::units::kinds_of_steps(store, unit_hash)),
            Err(crate::units::Closure::Store(e)) if crate::at_rest::key_missing_in_store(&e) => {
                return Err(Problem::for_a_key(format!("its code can't be read from the storage folder ({e:?})")));
            }
            Err(e) => return Err(Problem::new(format!("its code can't be read from the storage folder ({e:?})")).fixed_by(format!("repair {}", in_store()))),
            Ok(resolver) => {
                let Some(root_unit) = resolver.resolve(&unit_hash) else {
                    return Err(Problem::new(format!("its code is missing from the storage folder (code {})", record.unit)).fixed_by(code_back()).for_want_of_its_code());
                };
                // A deployment from before every flow was a server (one run by an interval or by
                // hand, with no handler) isn't loaded: nothing would start it now (Holon is in
                // development, so it isn't carried forward).
                let server = match read_server(root_unit, &resolver) {
                    Ok(s) => s,
                    Err(holon_core::DeclError::NotAServer | holon_core::DeclError::NoHandlers) => {
                        eprintln!("holon: deployment {slug:?} isn't loaded: it has no route, clock, file handler or action, so nothing would start a run. Deploy it again with one.");
                        return Ok(None);
                    }
                    Err(e) => return Err(Problem::new(format!("its code is not a flow this server can start ({e:?})")).fixed_by(format!("repair {}", in_store()))),
                };
                (Some(server), holon_core::deployed_capabilities(root_unit, &resolver), holon_core::file_triggers(root_unit, &resolver), None, resolver.kinds_of_steps())
            }
        };
        let arrivals = Arc::new(arrivals::Watch::open(path, slug, &caps, file_triggers));
        let triggers = server.as_ref().map(trigger_labels).unwrap_or_default();
        let clock_due = vec![SystemTime::now(); server.as_ref().map_or(0, |s| s.clocks.len())];

        // The grant, re-checked against what the unit needs now and the policy in force. A record
        // from before grants is granted what it was acknowledged for at its deploy.
        let mut grant = match record.grant {
            Some(grant) => grant,
            None => Grant::for_manifest(&Manifest::new(caps.iter(), Requirements::default()), epoch_now(), "migrated"),
        };
        // A file from before rc.30 keeps earlier versions only: number them, and add the current
        // version.
        let kept = if record.versions_kept.is_empty() { record.versions } else { record.versions_kept };
        let mut attention = match &unrunnable {
            Some(why) => {
                // The release that took the current version in, where its record says.
                let built = kept.last().filter(|v| v.unit == record.unit).and_then(|v| v.holon.as_deref());
                Some(format!(
                    "this server (Holon {}) doesn't run its unit, built by {} ({why}): deploy it again from its text, and it runs on with its runs and state",
                    crate::selfmanage::VERSION,
                    crate::wire::built_by(built)
                ))
            }
            None => grant.attention(&grant.manifest_of(caps.iter()), policy),
        };
        if let Some(why) = &attention {
            eprintln!("holon: deployment {slug:?} is paused: {why}");
        }
        let permit = Arc::new(Permit::new(unit_hash, &grant, policy).never_keeping(server.as_ref()));

        // Its state as its head names it (C3 b): no head, none kept yet. No older form is read
        // forward (Holon is in development: a data folder from before heads loads empty).
        let head = state_head_for(path, slug);
        // Moved aside, it starts with an empty state: what a person does when the state is lost.
        let head_at = || head.as_deref().map_or_else(String::new, |h| h.display().to_string());
        let head_read = match head.as_deref() {
            Some(h) => read_head(h).map_err(|e| Problem::found(format!("its saved state can't be read ({e})"), Own::State, head_at(), e.key_missing))?,
            None => None,
        };
        let state = match head_read.as_ref().map(|h| &h.hex) {
            Some(hex) => {
                let refs = crate::restore::snapshot_refs(hex, store)
                    .map_err(|e| Problem::found(format!("its saved state is missing from the storage folder ({e})"), Own::State, head_at(), e.key_missing))?;
                let state = State::load(&refs, store).map_err(|e| {
                    let key_missing = matches!(&e, holon_host::LoadError::Store(e) if crate::at_rest::key_missing_in_store(e));
                    Problem::found(format!("its saved state can't be read from the storage folder ({e:?})"), Own::State, head_at(), key_missing)
                })?;
                Some(state)
            }
            None if derives_state(caps.iter()) => Some(State::new()),
            None => None,
        };
        let sessions = record.sessions;
        let deployed_at = record
            .deployed_at_epoch_seconds
            .map(|secs| UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap_or_else(SystemTime::now);
        let current = crate::wire::Version {
            number: 0,
            unit: record.unit.clone(),
            deployed_at: record.deployed_at_epoch_seconds,
            by: record.deployed_by.clone(),
            restored_from: None,
            request: None,
            text_ref: None,
            layout_ref: None,
            state_at_deploy: None,
            first_seq: None,
            // Its release unknown: a version the file holds already says it (complete_versions).
            holon: None,
        };
        let versions = crate::deploy::complete_versions(kept, current);

        // Not started on a log or events it can't read: it would number its runs again from 0,
        // and cut what it holds (recorder.rs, `Log::refused`). Its events first: opening them
        // writes nothing, and a log is opened only once everything else of it has loaded.
        let mut events = crate::events::Events::for_deployment(path, &record.slug);
        if let Some(why) = events.refused() {
            let at = crate::recorder::file_for(path, slug).map_or_else(String::new, |f| f.with_extension("events.jsonl").display().to_string());
            return Err(Problem::found(format!("its events can't be read ({why})"), Own::Changes, at, events.refused_for_a_key()));
        }
        // Opened as a start opens it: what it would write is held until nothing can refuse the
        // start (`settle_logs`).
        let mut log = Log::for_deployment_held(path, &record.slug);
        if let Some(why) = log.refused() {
            let at = crate::recorder::file_for(path, slug).map_or_else(String::new, |f| format!("{} (with its folder of sealed segments, {})", f.display(), f.with_extension("sealed").display()));
            return Err(Problem::found(format!("its run log can't be read ({why})"), Own::Runs, at, log.is_refused_for_a_key()));
        }
        println!("loaded deployment {:?} from {file:?} (triggers: {triggers:?})", record.slug);
        // Writing what it lets go of to the backup from its first run, as a new deployment's does
        // (deploy.rs), not only from the housekeeping's first look; and before its retention,
        // which cuts back a file past its age at once: set after, the aged runs a restart found
        // were let go of with no backup written (release audit R46). The cut on disk waits with
        // the log's other writes (`settle_logs`); what it keeps is pruned in memory at once.
        log.set_backup(policy.storage.backup.dir().cloned().map(|dir| (dir.into(), false)));
        log.retain(permit.log.keep_runs as usize, permit.log.max_age_ms());
        if !log.breaks().is_empty() {
            let runs: Vec<String> = log.breaks().iter().map(u64::to_string).collect();
            eprintln!(
                "holon: {:?}'s run log was changed outside holon: run {} doesn't follow the run before it",
                record.slug,
                runs.join(", run ")
            );
        }
        // Its state's cell, made where its log numbers its next line: every line before it is an
        // earlier state's (claims.rs's `StateCell::from`). After a stop that wasn't clean, the
        // lines read may be in the computer's memory only, not yet on disk: a power loss after
        // this state's first head was written would take them, and a later state would number
        // its lines below `from` again, where a start can't name them lost (review R1). So the log
        // is synced first. Not after a clean stop: its mark is left only once the stop's
        // `sync_to_disk` (main.rs's `serve`, -> recorder.rs's `sync_logs`) synced every log, and
        // with nothing cut off (`stopping::mark_stopped`).
        if state.is_some()
            && !stopped_cleanly
            && let Some(file) = crate::recorder::file_for(path, slug).filter(|f| f.exists())
        {
            #[cfg(test)]
            LOGS_SYNCED_AT_LOAD.with(|n| n.set(n.get() + 1));
            if let Err(e) = crate::recorder::sync_file(&file) {
                let folder = file.parent().unwrap_or(&file).display().to_string();
                return Err(Problem::new(format!("the server stopped unexpectedly, and it couldn't make sure this flow's run log is on disk ({e}); nothing of the flow is removed"))
                    .fixed_by(format!("free some room on the disk that holds {folder}, or make that folder writable again,")));
            }
        }
        let state = state.map(|state| Arc::new(claims::StateCell::kept_at(state, head).begun_at(log.next_seq())));
        // Its log read once, as on every start: its channels' kept packs, and the lines that
        // committed, for the start to judge which of them have their state on disk.
        let mut lines = Vec::new();
        let mut channels = channels::Channels::from_log_seeing(&log, &permit.channels, &events.lost(), |e| lines.extend(CommitLine::of(e)));
        // What it says of them is held, not written: written once nothing can refuse the start,
        // before anything acts on it (`made_ready`), so a refused start has written nothing.
        events.hold();
        let named = state.is_some() && judge_lines(slug, &mut events, log.next_seq(), head_read.as_ref(), &lines);
        // Its record kept to hold it with, should what was said not be written (`made_ready`).
        let start_record = events.holds_lines().then(|| (raw.clone(), port_of(store, raw)));
        if !events.holds_lines() {
            // Nothing held: what is pushed from here is written as it is.
            let _ = events.write_held();
        }
        if named {
            channels = channels::Channels::from_log(&log, &permit.channels, &events.lost());
        }
        let channels = Arc::new(channels);
        for p in &record.parked {
            channels.keep_waiting_sent(&p.run_id, p.sent.clone());
        }
        if !events.breaks().is_empty() {
            eprintln!("holon: {:?}'s events were changed outside holon: event {:?} doesn't follow the one before it", record.slug, events.breaks());
        }
        Ok(Some(
            Deployment {
                events,
                channels,
                sockets: Default::default(),
                unit: unit_hash,
                triggers,
                deployed_by: record.deployed_by.clone(),
                uses: record.uses.clone(),
                browsers: record.browsers.clone(),
                // A file from before kept it only with each version (`VersionRequest`): its latest's.
                asked: record.asked.clone().or_else(|| versions.last().and_then(|v| v.request.as_ref()).map(|r| r.requirements.clone())).unwrap_or_default(),
                clock_due,
                history: Vec::new(),
                state,
                server,
                life: {
                    let started = deployed_at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                    let mut life = Lifecycle { status: record.status.unwrap_or(Status::Running), sessions };
                    if life.sessions.is_empty() {
                        life.sessions = Lifecycle::deployed(started).sessions;
                    }
                    // Not covered by its grant: it doesn't run until it is again. Covered again
                    // (the policy changed while it was down), it runs if the grant paused it.
                    if attention.is_some() && life.status == Status::Running {
                        life.status = Status::Paused;
                        grant.paused = true;
                    } else if attention.is_none() && grant.paused && life.status == Status::Paused {
                        life.status = Status::Running;
                        grant.paused = false;
                    }
                    life
                },
                grant,
                permit,
                attention: attention.take(),
                listen_error: None,
                secrets: Vault::default(),
                folders: Arc::new(folders::Scoped::memory()),
                arrivals,
                parked: record.parked.into_iter().map(|p| (p.run_id.clone(), p)).collect(),
                log: Arc::new(LogCell::new(log)),
                versions,
                trigger_count: record.trigger_count,
                error_count: record.error_count,
                tallies: record.tallies,
                counts_changed: false,
                kinds_of_steps,
                deployed_at,
                agents_propose_off: record.agents_propose_off,
                agents_deploy_at_once: record.agents_deploy_at_once,
                held: None,
                states_saved: None,
                start_record,
            },
        ))
    }
}

/// What a start does with the deployments it loaded, before any of them runs (main.rs): a state a
/// crash left is said, a waiting run it cut off is ended, each deployment is given its secrets and
/// its folders, and the mail and messages its runs left unsent are sent, removed or kept. Whether a
/// waiting run was ended, for the caller to save. One held ([`Held`]) passes through as it is: it
/// has no log to compare, no waiting run in memory, and what its runs spooled without landing is
/// kept (its log tells nothing: `LogCell::kept_runs`).
pub(crate) fn made_ready(deployments: &mut BTreeMap<String, Deployment>, at: &Place, secrets: &SecretStore, folders: &Arc<folders::Folders>, stopped_cleanly: bool, policy: &Policy) -> bool {
    // What each start said as its list loaded (`judge_lines`: the runs lost, or that it can't
    // tell), held until now, when nothing can refuse the start: written and synced before
    // anything acts on it. One whose lines can't be written is held, as one whose events can't
    // be read is: nothing of it runs, so no head of its state is written over the lines it
    // named, and the next start names them again.
    for (slug, dep) in deployments.iter_mut() {
        let record = dep.start_record.take();
        let Err(e) = dep.events.write_held() else { continue };
        let Some((raw, port)) = record else { continue };
        // The owner's words, settled 2026-12-11. The cause is the disk at this point in practice:
        // the line's seal needs the flow's key, which the start has. One that wasn't would be told
        // "event N's line couldn't be written", the key's cause on stderr alone.
        let events_file = crate::recorder::file_for(at, slug).map(|f| f.with_extension("events.jsonl"));
        let folder = events_file.as_ref().and_then(|f| f.parent()).map_or_else(String::new, |d| d.display().to_string());
        let why = Problem::new(format!("it couldn't write to this flow's timeline which of its runs were lost ({e}); nothing of the flow is removed"))
            .fixed_by(format!("free some room on the disk that holds {folder}, or make that folder writable again,"))
            .said(slug);
        eprintln!("holon: flow {slug:?}: {why}");
        *dep = held(slug, raw, why, port, policy);
    }
    // Which lines' state isn't on disk was judged as each loaded (`judge_lines`), and written above.
    note_cut_off_runs(at, deployments, stopped_cleanly);
    // A waiting run a crash cut off as it went on is ended, not run again (durable.rs).
    let ended_cut_off = durable::end_cut_off_parts(deployments);
    for (slug, dep) in deployments.iter_mut() {
        dep.secrets = secrets.vault(slug);
        // Its waiting runs' sealed parts open under its keys.
        let keys = dep.secrets.lock().unwrap().keys.clone();
        for run in dep.parked.values_mut() {
            if let Err(e) = run.open(slug, keys.as_deref()) {
                eprintln!("holon: waiting run {} of {slug:?} can't be opened: {e}", run.run_id);
            }
        }
        seal_opened(slug, dep);
        dep.folders = Arc::new(folders::Scoped::new(Arc::clone(folders), slug));
    }
    // The mail its runs sent that wasn't delivered when the server stopped, sent now if its run
    // landed, and the messages to its queues (spools.rs): marked landed, or as its deployment's
    // log tells, or kept until a start whose log reads.
    let deployed = |slug: &str| deployments.contains_key(slug);
    // What a line named lost spooled is removed, and said where its outcome would have gone; by
    // the line's commit, so a waiting run's other parts are as their own lines say.
    let runs = |slug: &str| {
        let Some(dep) = deployments.get(slug) else { return Default::default() };
        let mut kept = dep.log.kept_runs();
        kept.lost = dep.events.lost().keys().cloned().collect();
        kept
    };
    let unsent: Vec<_> = folders.mails.recover(deployed, runs).into_iter().map(|n| ("mail", n)).chain(folders.queues.recover(deployed, runs).into_iter().map(|n| ("queue", n))).collect();
    for (kind, (slug, name, what)) in unsent {
        if let Some(dep) = deployments.get_mut(&slug) {
            let name = if kind == "mail" { name.rsplit('/').next().unwrap_or(&name).to_string() } else { name };
            dep.note(kind, what, None, crate::events::Detail { name: Some(name), ..Default::default() });
        }
    }
    ended_cut_off
}

/// What a start says of a deployment with a state as it loads it (`load_one`), before any runs, at
/// every start, clean or not, from the lines that committed in its log (`lines`, gathered as its
/// log is read for its channels) and its head as read (`head`). Whether it named lines lost. What
/// it says is held (`Events::hold`), and written once nothing can refuse the start, before
/// anything acts on it (`made_ready`).
///
/// - **Run lines whose state isn't on disk** (`lost_lines`): each committed a state the head on
///   disk doesn't hold and no head after it was written (claims.rs's `Head`: a lazy run's is held a
///   moment before it is written; a strict run's that failed to be written failed its run). A
///   `lifecycle` event names them, each by its commit (`Event::lost`), and the state loaded
///   (`Event::loaded`). What reads a line as landed skips them: the spools remove their mail and
///   queue messages unsent (`made_ready`), a channel's kept packs leave theirs out (channels.rs's
///   `from_log`). After a clean stop there are none but a strict run's that failed (a clean stop
///   writes every head held); a deployment held at a start is judged at the start that loads it.
/// - **A head that names no commit** (an older build's), **or none** (moved aside, or a deployment
///   an older build made) where its log holds lines that committed: which lines are lost can't be
///   told, and that is said, once for the state it loads.
///
/// The words an event here says, the lost runs' and the can't-tell ones ([`CANT_TELL`]), are the
/// owner's, settled 2026-12-11.
fn judge_lines(slug: &str, events: &mut crate::events::Events, run_seq: u64, head: Option<&HeadRead>, lines: &[CommitLine]) -> bool {
    match lost_lines(lines, &events.lost(), head) {
        Err(CantTell) => {
            // Said once for the state it loads: a start after another from the same head says
            // nothing more.
            let loaded = head.map(|h| h.hex.clone()).or_else(|| crate::restore::snapshot_hash(&State::new()).ok());
            let said = events.entries().iter().any(|ev| ev.kind == "lifecycle" && ev.what.starts_with(CANT_TELL) && ev.loaded == loaded);
            if !said {
                let why = match head {
                    Some(_) => "its saved state was written by an older version of Holon, which didn't record which run saved it",
                    None => "no saved state was found for it (it was moved away, or its runs never saved any), so it starts with an empty state",
                };
                eprintln!("holon: {slug:?}: which run lines' state isn't on disk can't be told: {why}");
                events.push("lifecycle", format!("{CANT_TELL}: {why}"), None, run_seq, crate::events::Detail { loaded, ..Default::default() });
            }
            false
        }
        Ok(lost) if !lost.is_empty() => {
            let Some(loaded) = head.map(|h| h.hex.clone()) else { return false };
            let runs: Vec<String> = lost.iter().map(|l| format!("run {}", l.line.seq)).collect();
            let count = |f: fn(&LostRun) -> bool| lost.iter().filter(|l| f(l)).count();
            let (wrote, sent, outside) = (count(|l| l.wrote), count(|l| l.sends), count(|l| l.outside));
            eprintln!(
                "holon: {slug:?}: {} run line(s) committed a state that isn't on disk ({}): it starts from the state on disk",
                lost.len(),
                runs.join(", ")
            );
            // Each part said only where it is so: of the runs named, those that changed the state,
            // sent, or acted outside it.
            let mut what = format!("started again from the state on disk, without what {} of its runs saved ({}): it didn't reach the disk before the server stopped.", lost.len(), runs.join(", "));
            if wrote > 0 {
                what += &format!(" {wrote} of them changed its state or collections, and those changes aren't there.");
            }
            if wrote < lost.len() {
                what += &format!(" {} of them changed nothing in it.", lost.len() - wrote);
            }
            if sent > 0 {
                what += &format!(" {sent} of them sent mail or queue messages, which were not sent; channel messages they sent are not kept.");
            }
            if outside > 0 {
                what += &format!(" {outside} of them wrote files in bound folders or database rows, made requests, or acted on other runs: what they did there stays.");
            }
            let lines = lost.into_iter().map(|l| l.line).collect();
            events.push("lifecycle", what, None, run_seq, crate::events::Detail { loaded: Some(loaded), lost: lines, ..Default::default() });
            true
        }
        Ok(_) => false,
    }
}

/// What a start says, after a stop that wasn't one, of each deployment it loaded with a state
/// whose lines `judge_lines` named none and could tell (`made_ready`): **a state no run here
/// left**. A run lands its state, and its head, before its line is written (C3 b), so a run the
/// stop cut off between the two may have left it. The event names the state loaded, and `holon
/// verify` takes the run after, begun from that state, as one it can't check where it began, not
/// as a state changed outside holon (verify.rs). Not where a deploy, a restore or a stop and run
/// again came after that run, which put a state in place their events say; nor where no run here
/// left a state to compare, or an event says so already (a second crash before a run, or the
/// start's own naming of lines lost, or its saying it can't tell).
///
/// Every word an event here says is a draft, for the owner to word.
pub(crate) fn note_cut_off_runs(path: &Place, deployments: &mut BTreeMap<String, Deployment>, stopped_cleanly: bool) {
    if stopped_cleanly {
        return;
    }
    for (slug, dep) in deployments.iter_mut() {
        if dep.state.is_none() {
            continue;
        }
        // One that doesn't read stops the deployment's load before this (`load_deployments`).
        let Some(Ok(Some(head))) = state_head_for(path, slug).map(|head| read_head(&head)) else { continue };
        let loaded = head.hex;
        if dep.events.entries().iter().any(|ev| ev.loaded.as_ref() == Some(&loaded) && ev.what.starts_with(CANT_TELL)) {
            continue;
        }
        // The run verify takes a run after it to have begun from: the last that ran and didn't fail.
        let last = dep.log.with(|log| log.newest().find(|e| !e.run_id.is_empty() && e.error.is_none()).map(|e| (e.seq, e.state_after.clone())));
        let Some((seq, Some(left))) = last else { continue };
        let said = dep.events.entries().iter().any(|ev| ev.run_seq > seq && (crate::verify::moves_state(ev) || ev.loaded.as_ref() == Some(&loaded)));
        if left == loaded || said {
            continue;
        }
        eprintln!("holon: {slug:?}'s state isn't the one its last run (run {seq}) left: the server stopped without finishing, and may have cut a run off between its commit and its line");
        let what = format!(
            "started again after a crash or a power loss, from a state the last run here (run {seq}) didn't leave: a run cut off between its commit and its line may have left it"
        );
        dep.note("lifecycle", what, None, crate::events::Detail { loaded: Some(loaded), ..Default::default() });
    }
}

/// How the event a start writes when its head names no commit begins: a start finds it to say it
/// once. The owner's words (settled 2026-12-11), with the two reasons in `judge_lines`.
pub(crate) const CANT_TELL: &str = "started again, but it can't be told which runs' saved changes reached the disk";

/// A head that names no commit: which lines are lost can't be told.
#[derive(Debug, PartialEq)]
pub(crate) struct CantTell;

/// A run line a start found whose state isn't on disk (`lost_lines`).
#[derive(Debug, PartialEq)]
pub(crate) struct LostRun {
    pub(crate) line: crate::events::LostLine,
    /// It changed its state or collections: those changes aren't there. One that only read them
    /// lost nothing of its own.
    pub(crate) wrote: bool,
    /// It sent mail or queue messages (spooled, now removed unsent).
    pub(crate) sends: bool,
    /// It wrote files in bound folders or database rows, made requests, or acted on other runs:
    /// those went out at its commit, and stay.
    pub(crate) outside: bool,
}

/// What a start reads of a log line that committed, to judge it (`lost_lines`): a few dozen bytes,
/// gathered as the log is read for its channels, so a start reads each log once.
pub(crate) struct CommitLine {
    seq: u64,
    run_id: String,
    cell: String,
    n: u64,
    state_after: Option<String>,
    wrote: bool,
    sends: bool,
    outside: bool,
}

impl CommitLine {
    /// Of `e`, if it committed.
    pub(crate) fn of(e: &crate::recorder::LogEntry) -> Option<CommitLine> {
        let commit = e.commit.as_ref()?;
        let has = |kinds: &[&str]| e.performed.iter().any(|p| kinds.iter().any(|k| p.capability.starts_with(k)));
        Some(CommitLine {
            seq: e.seq,
            run_id: e.run_id.clone(),
            cell: commit.cell.clone(),
            n: commit.n?,
            state_after: e.state_after.clone(),
            wrote: has(&["StateWrite(", "CollectionWrite("]),
            sends: has(&["MailSend(", "QueueSend("]),
            outside: has(&["FileWrite(", "DbWrite(", "HttpRequest(", "RunsAction("]),
        })
    }
}

/// The lines of a log (`lines`, those that committed) whose state isn't on disk, `head` being its
/// state head as the start read it, those its events name already (`said`) left out: each by
/// [`lost_by_head`]. By the line's commit, never its place in the log nor its run: a line is pushed
/// after its commit with the state's lock let go, so the log's order isn't the commits' (two runs
/// pushing at once), and a waiting run's parts share its id.
///
/// - **No head**, or **a head that names no commit**: none, `CantTell` where its log holds a line
///   that committed (nothing to tell otherwise). A deployment with a state has a head from its first
///   deploy (claims.rs's `write_first_head`), so none is one a person moved aside, or a deployment
///   an earlier build made; one that names no commit, an earlier build's.
pub(crate) fn lost_lines(lines: &[CommitLine], said: &crate::events::Lost, head: Option<&HeadRead>) -> Result<Vec<LostRun>, CantTell> {
    let Some((head, at)) = head.and_then(|h| Some((h, h.commit.as_ref()?))) else {
        return if lines.is_empty() { Ok(Vec::new()) } else { Err(CantTell) };
    };
    Ok(lines
        .iter()
        .filter(|l| !l.run_id.is_empty() && !said.contains_key(&(l.cell.clone(), l.n)))
        .filter_map(|l| {
            let why = lost_by_head(at, &head.hex, l.seq, &l.cell, l.n, l.state_after.as_deref())?;
            Some(LostRun { wrote: l.wrote, sends: l.sends, outside: l.outside, line: crate::events::LostLine { seq: l.seq, run_id: l.run_id.clone(), cell: l.cell.clone(), n: l.n, why } })
        })
        .collect())
}

/// The rule: whether a line that committed `(cell, n)`, at `seq` in its log, leaving the state
/// `state_after`, has its state on disk, the head on disk being commit `head` of the snapshot
/// `hex`. Lost, and why, if it left a state other than `hex` and:
///
/// - **its state is the head's** and it committed after it (`n` above the head's): no head of it
///   was written after. One at or below committed before the head, which holds it (a restore's
///   head, put after runs of its state, is one: those runs landed, and a restore is no loss);
/// - **its state is another's, made after the head's** (its line at or after the seq the head's
///   state was made at, `HeadCommit::from`): a later start's, or a deploy's, none of whose heads
///   was written. A state is made only where no run of an earlier one still goes (a load, a
///   deploy's first state), so every line of an earlier state comes before `from`, and every line
///   at or after it that isn't the head's state's is a later state's.
///
/// By place only for the second, and safely: no line of a state is pushed before the state is
/// made.
pub(crate) fn lost_by_head(head: &HeadCommit, hex: &str, seq: u64, cell: &str, n: u64, state_after: Option<&str>) -> Option<crate::events::LostWhy> {
    use crate::events::LostWhy;
    if state_after == Some(hex) {
        return None;
    }
    if cell == head.cell {
        (n > head.n).then_some(LostWhy::AfterHead)
    } else {
        (seq >= head.from).then_some(LostWhy::LaterState)
    }
}

/// Persist the flows table — same write-through discipline and opt-out (kept nowhere) as
/// `persist_deployments`, but simpler: a `FlowRecord` is already its own on-disk shape (no
/// store cross-references, no re-derivation needed on the way back in). Why it isn't written, if
/// it isn't: the save that changed it is then put back and refused (flows.rs), never answered as
/// kept.
pub(crate) fn persist_flows(path: &Place, flows: &BTreeMap<String, FlowRecord>) -> Result<(), String> {
    let Some(path) = path.at() else { return Ok(()) };
    let records: Vec<&FlowRecord> = flows.values().collect();
    let bytes = serde_json::to_vec_pretty(&records).map_err(|e| format!("the flows don't serialize: {e}"))?;
    crate::at_rest::write_table(path, crate::at_rest::role::FLOWS, &bytes).map_err(|e| {
        eprintln!("warning: failed to persist flows to {path:?}: {e}");
        format!("the flows file isn't written: {e}")
    })
}

/// Load flows at startup — the inverse of `persist_flows`. A missing file (first run) or
/// one kept nowhere yields an empty table; an unreadable or unparseable file is an `Err` and the
/// server refuses to start, for the same reason as `load_deployments`: the next save would
/// overwrite every flow with the empty table. A record whose name fails `is_valid_slug` is an
/// `Err` too, for the same reason.
pub(crate) fn load_flows(path: &Place) -> Result<BTreeMap<String, FlowRecord>, crate::at_rest::Unread> {
    let Some(path) = path.at() else { return Ok(BTreeMap::new()) };
    let Some(bytes) = crate::at_rest::read_sealed(path, crate::at_rest::role::FLOWS)? else { return Ok(BTreeMap::new()) };
    let records: Vec<FlowRecord> =
        serde_json::from_slice(&bytes).map_err(|e| format!("{path:?} is not valid flows JSON: {e}"))?;
    let mut loaded = BTreeMap::new();
    for record in records {
        if !is_valid_slug(&record.name) {
            // Skipping it would let the next save drop it; refuse instead, like a parse error.
            return Err(format!("{path:?} has a flow with an invalid name: {:?}", record.name).into());
        }
        loaded.insert(record.name.clone(), record);
    }
    Ok(loaded)
}

/// What the server keeps beside its list of flows, each named after it (`deployments.logs`), and
/// whether it is kept under a key: the flows' logs (run logs, their sealed segments, events,
/// console lines, what a removal or a hold set aside), their state heads, what each has seen of
/// its folders, mailboxes, feeds and queues, and the activity record. In clear on purpose: the
/// heads published to a witness, and the mark of a clean stop. No folder an admin binds may be
/// one of them (main.rs `server_files`); no key file is made over a kept one ([`Files::sealed`]).
pub(crate) const BESIDE_DEPLOYMENTS: &[(&str, bool)] = &[
    ("logs", true),
    ("state", true),
    ("arrivals", true),
    ("mail-seen", true),
    ("feed-seen", true),
    ("queue-seen", true),
    ("activity.jsonl", true),
    ("heads", false),
    ("stopped", false),
];

/// Where the files of the server's own are kept, as it was started.
pub(crate) struct Files<'a> {
    /// The storage folder: the flows' units and the values of their state.
    pub(crate) store: &'a str,
    pub(crate) secrets: &'a str,
    pub(crate) folders: &'a str,
    pub(crate) databases: &'a str,
    pub(crate) mails: &'a str,
    pub(crate) feeds: &'a str,
    pub(crate) queues: &'a str,
    pub(crate) host_key: &'a str,
    pub(crate) accounts: &'a str,
    pub(crate) flows: &'a Place,
    pub(crate) deployments: &'a Place,
    /// The file a secret's, a database's or a mail server's source is read from, beside the
    /// environment.
    pub(crate) dotenv: Option<PathBuf>,
}

impl Files<'_> {
    /// Where the file sealed for `role` is kept, for each row of `at_rest::OWN_FILES`: none for
    /// one kept nowhere (`:memory:`).
    fn of(&self, role: &str) -> Option<PathBuf> {
        use crate::at_rest::role;
        let kept = |at: &str| (at != ":memory:").then(|| PathBuf::from(at));
        let place = |at: Option<&HostPath>| at.map(|p| PathBuf::from(p.clone()));
        let access = || kept(self.accounts).map(|accounts| crate::bindings::beside(&accounts));
        match role {
            role::DEPLOYMENTS => place(self.deployments.at()),
            role::FLOWS => place(self.flows.at()),
            role::FLOW_PROPOSALS => place(self.flows.beside("proposals.json").as_ref()),
            role::SECRETS => kept(self.secrets),
            role::FOLDERS => kept(self.folders),
            role::DATABASES => kept(self.databases),
            role::MAILS => kept(self.mails),
            role::FEEDS => kept(self.feeds),
            role::QUEUES => kept(self.queues),
            crate::durable::HOST_KEY_ROLE => kept(self.host_key),
            role::ACCOUNTS => kept(self.accounts),
            role::ACCESS => access(),
            role::ACCESS_HISTORY => access().map(|access| crate::bindings::history(&access)),
            role::ACCESS_PROPOSALS => access().map(|access| crate::access_proposals::beside(&access)),
            _ => None,
        }
    }

    /// Every place the server keeps something under its keys, the server's or a flow's: each
    /// file `at_rest::OWN_FILES` names; what is kept beside the list of flows
    /// ([`BESIDE_DEPLOYMENTS`]); the mail and the queue messages on their way, beside the
    /// mailboxes and the queues files (mails.rs, queues.rs); the secrets' audit, beside the
    /// secrets file (secrets.rs); and the storage folder. Paths only: nothing is read to tell
    /// them.
    pub(crate) fn sealed(&self) -> Vec<PathBuf> {
        let kept = |at: &str| (at != ":memory:").then(|| PathBuf::from(at));
        let own = crate::at_rest::OWN_FILES.iter().filter_map(|(role, _)| self.of(role));
        let list = self.deployments.at().map(|p| PathBuf::from(p.clone()));
        let beside = BESIDE_DEPLOYMENTS.iter().filter(|(_, kept)| *kept).filter_map(|(name, _)| list.as_ref().map(|list| list.with_extension(name)));
        let spools = [kept(self.mails).map(|p| p.with_file_name("mail-spool")), kept(self.queues).map(|p| p.with_file_name("queue-spool"))];
        let audit = kept(self.secrets).map(|p| p.with_extension("audit.jsonl"));
        own.chain(beside).chain(spools.into_iter().flatten()).chain(audit).chain(kept(self.store)).collect()
    }

    /// The server's files kept a line at a time that are only a record (the activity list, the
    /// secrets' change history), each with what a person calls it: a start reads nothing of them
    /// but the end of each, to take off a last line left unfinished (main.rs); a line that can't
    /// be read is said where they are read, and in the check (summary.rs).
    pub(crate) fn record_lines(&self) -> Vec<(&'static str, PathBuf)> {
        let activity = self.deployments.beside("activity.jsonl").map(PathBuf::from);
        let history = (self.secrets != ":memory:").then(|| std::path::Path::new(self.secrets).with_extension("audit.jsonl"));
        [("the activity list", activity), ("the secrets' change history", history)].into_iter().filter_map(|(called, path)| path.map(|p| (called, p))).collect()
    }
}

/// The server's keys, from the key file of the data folder `dir` (`keys.json`), as a start takes
/// them, in its order. With no key file, a new one is made only in a folder that holds nothing
/// kept under one: none of `at`'s files, and no file in the storage folder ([`Files::sealed`]).
/// Over any of them a new key file would open none of it, and the start would go on to blame the
/// wrong file; it is refused instead. That, and a root key kept in the folder it opens, are
/// looked for before the folder's lock is taken, which makes a file (`keys.lock`): a start
/// refused for either leaves the folder as it was. Then the lock, held for as long as the server
/// runs (a second server on the folder is refused there), and the keys opened or made.
pub(crate) fn keys_at(dir: &Path, root: Option<&str>, at: &Files) -> Result<crate::at_rest::Keyring, String> {
    let path = dir.join("keys.json");
    let sealed = at.sealed();
    let sealed: Vec<&Path> = sealed.iter().map(PathBuf::as_path).collect();
    crate::at_rest::Keyring::none_to_make(&path, &sealed)?;
    // A root key file kept in the folder it opens: a copy of the folder would open itself.
    if let Some(root) = root.and_then(|a| a.strip_prefix("file:"))
        && sealing::inside(Path::new(root), dir)
    {
        return Err(format!(
            "--root-key {root} is in the data folder {}: a root kept with what it opens protects nothing. Keep it apart (holon key rotate --root --to file:PATH moves it)",
            dir.display()
        ));
    }
    crate::at_rest::hold_folder(dir)?;
    // What opening a key file that is there would write waits for `Keyring::settle`, which the
    // start calls once nothing can refuse it.
    crate::at_rest::Keyring::open_held(&path, root, &sealed)
}

/// What a start read of the server's own: every file `at_rest::OWN_FILES` names but the list of
/// flows.
pub(crate) struct OwnFiles {
    pub(crate) secrets: SecretStore,
    /// With the databases, mailboxes, feeds and queues an admin bound.
    pub(crate) folders: folders::Folders,
    pub(crate) flows: BTreeMap<String, FlowRecord>,
    pub(crate) proposals: proposals::Proposals,
    pub(crate) accounts: accounts::Accounts,
    /// Whether there is no host key yet (`durable::make_host_key`, once nothing can refuse the
    /// start).
    pub(crate) no_host_key: bool,
}

/// Every file of the server's own but the list of flows, opened: the first thing a start does
/// with the data folder, so that one of them the server can't read ends the start before anything
/// of a flow is read. It only reads: nothing is written to the data folder, nothing is sent
/// (`Accounts::find_provider` and `SecretStore::resolve_now` are the caller's, later), and no
/// thread is started.
fn own_files(at: &Files, apart: &[PathBuf], keys: &Arc<crate::at_rest::Keyring>) -> Result<OwnFiles, crate::at_rest::Unread> {
    let sources = || secret_sources::Sources::new(at.dotenv.clone());
    let secrets = SecretStore::read(at.secrets, Arc::clone(keys), sources()?)?;
    // The folders an admin bound (folders.rs), and beside them the databases, the mail resources,
    // the feeds and the queues: each one's URL with its login is fetched from the environment and
    // dotenv file a secret's source is.
    let folders = folders::Folders::open(at.folders, apart)?
        .with_databases(databases::Databases::open(at.databases, apart)?.with_sources(sources()?))
        .with_mails(mails::Mails::open(at.mails)?.with_sources(sources()?))
        .with_feeds(feeds::Feeds::open(at.feeds)?.with_sources(sources()?))
        .with_queues(queues::Queues::open(at.queues)?.with_sources(sources()?));
    let no_host_key = durable::load_host_key(at.host_key, keys)?;
    let flows = load_flows(at.flows)?;
    let proposals = proposals::Proposals::beside(at.flows)?;
    // Who may sign in, with the access document, its history and its proposals beside them.
    let accounts = accounts::Accounts::open(at.accounts)?;
    Ok(OwnFiles { secrets, folders, flows, proposals, accounts, no_host_key })
}

/// The start's steps on the data folder up to the first write, in their order: the server's own
/// files are opened ([`own_files`]), then the list of flows is loaded with each flow's files
/// ([`load_deployments`]). Either may refuse the start, and has then written nothing: "nothing was
/// changed" is true of every refusal. It only reads: what the start must then write (the host key
/// where there is none, each flow's log mended and cut back, the mark of the last stop taken away:
/// the third value) is the caller's, once nothing can refuse the start (main.rs).
///
/// `apart` is what no folder or database an admin bound may be, or hold (folders.rs).
pub(crate) fn opened(
    at: &Files,
    apart: &[PathBuf],
    keys: &Arc<crate::at_rest::Keyring>,
    store: &SharedStore,
    policy: &Policy,
) -> Result<(OwnFiles, BTreeMap<String, Deployment>, stopping::StopMark), crate::at_rest::Unread> {
    let own = own_files(at, apart, keys)?;
    // Whether the server before stopped with every line on disk: after a crash, each flow's log
    // is synced before its state's place in it is taken (`load_one`). Only read here; the mark is
    // taken away once nothing can refuse the start.
    let stop_mark = stopping::StopMark::read(at.deployments);
    let deployments = load_deployments_after(at.deployments, store, policy, stop_mark.cleanly())?;
    Ok((own, deployments, stop_mark))
}

/// [`load_deployments`], what each flow's log held back settled at once ([`settle_logs`]): the
/// flows loaded as a start leaves them once nothing can refuse it, for a test that loads them
/// with no start around it. A log left held is never cut back for its age, nor its file mended,
/// which a started server's is.
#[cfg(test)]
pub(crate) fn load_settled(path: &Place, store: &SharedStore, policy: &Policy) -> Result<BTreeMap<String, Deployment>, crate::at_rest::Unread> {
    let loaded = load_deployments(path, store, policy)?;
    settle_logs(&loaded);
    Ok(loaded)
}

/// The heads' sender started (`export`, nothing when heads aren't exported), then what the
/// flows' logs held back settled (`settle`, [`settle_logs`]): in that order, the one place it is
/// kept, so the witness is told of a trim a settle makes, not sent a log with runs gone and no
/// word of it. Neither is begun if the sender can't start.
pub(crate) fn export_then_settle(export: impl FnOnce() -> Result<(), String>, settle: impl FnOnce()) -> Result<(), String> {
    export()?;
    settle();
    Ok(())
}

/// What opening each flow's log held back ([`Log::for_deployment_held`]), done: its file mended
/// and cut back for its age. Once nothing can refuse the start, and after the heads' sender
/// starts ([`export_then_settle`]), so the witness is told of a trim. One that can't be done is
/// said, and the start goes on.
pub(crate) fn settle_logs(deployments: &BTreeMap<String, Deployment>) {
    for dep in deployments.values() {
        dep.log.with(Log::settle);
    }
}
