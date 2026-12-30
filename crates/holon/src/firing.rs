//! Running a unit once: the recording host, firing with a deployment's state, and turning a
//! run into a flow-log entry.

use crate::*;

/// The `Host` a run evaluates against: it performs nothing itself. It records each
/// `(capability, payload)` the run hands it, in order, and the server performs them once the run
/// commits: its state's writes and its files at its commit ([`commit`]), then its mails and queue
/// messages from their spools, and its packs to their subscribers. So a run that fails, waits or
/// runs again has performed nothing yet. Its outbound requests aren't effects: they go out in its
/// rounds, as it runs. `holon verify` runs a run again against one, and compares what it records
/// with the log.
pub(crate) struct RecordingHost {
    pub(crate) performed: Vec<(Capability, Value)>,
    /// The lines it wrote to its log: kept out of `performed`, so a run is the same with or
    /// without them to what replays and `holon verify` compare (logs.rs).
    pub(crate) logs: Vec<(String, Value)>,
}

impl RecordingHost {
    pub(crate) fn new() -> RecordingHost {
        RecordingHost { performed: Vec::new(), logs: Vec::new() }
    }
}

impl Host for RecordingHost {
    fn perform(&mut self, capability: Capability, payload: &Value) {
        if let Capability::Log(level) = capability {
            self.logs.push((level, payload.clone()));
            return;
        }
        self.performed.push((capability, payload.clone()));
    }
}

/// Fire `root_unit` with one extra sourced value (whatever actually triggered this fire —
/// `NetworkIngress`'s body, or `Clock`'s current time) plus, if this deployment carries state,
/// every key currently in `state` sourced as `StateRead(key)` — then, after firing, apply any
/// `StateWrite(key)` that was performed back into `state`. The same three steps
/// `holon-host`'s own `StateHost::round` uses internally (snapshot → fire → apply) —
/// deliberately **not** routed through `StateHost` itself, though: `round()` only ever keeps
/// `StateWrite` from what gets performed and quietly discards everything else, which is wrong
/// here — a state-bearing deployment that also sends an egress needs that egress reported back
/// to the caller, not silently dropped. `RecordingHost` already captures everything performed;
/// this just adds the one extra step `round()` would otherwise hide.
///
/// Takes the deployment's own `Arc<Mutex<State>>` (cloned out from under the table lock, which
/// is never held here), and holds it only to copy the state and, at the end, to commit: runs of
/// one deployment proceed side by side, each committing only if what it read is unchanged and
/// running again otherwise (`fire_with_state`).
///
/// A `store_read` for a key that's never been written simply isn't in `sourced` at all, so it
/// evaluates to nothing — the same honest-absence behavior any other unsupplied sourced
/// capability already has (`fire_sourced`'s own doc). No special-casing needed for a
/// deployment's first ever fire.
/// Fire `root_unit` with whatever sourced values this fire can honestly supply — always
/// including every `StateRead(key)` this deployment's own state currently holds, plus
/// `extra_sourced`: the driver capabilities the caller can actually answer for this fire.
/// A slice, not one pair: `Clock` (the wall clock is always knowable) and `Random` (a fresh
/// draw is always makeable) are cheap and honest to supply on *every* fire regardless of what
/// specifically triggered it — a unit combining `ingress` and `random`, say, needs both
/// available at once. `SecretAccess` is deliberately never in this list: there is
/// no addressing mechanism in the wire surface today (a leaf declaring `SecretAccess` doesn't say
/// *which* secret; `secret` and `file_read` name theirs, and are answered elsewhere), so there is
/// nothing honest to supply — a real, separate design question, not
/// something to paper over with a placeholder value.
///
/// Returns every settled output slot, not just one — `fire_sourced` itself now carries
/// `eval`'s real `Vec<Option<Value>>` end to end, and this just passes it through. A flow that
/// produces a genuine data response *and* performs a genuine side effect are two separate
/// things; forcing them into one artificial `list(...)` to satisfy an old single-output
/// requirement doesn't just add unrelated wiring, it makes the settled value redundantly
/// echo the effect inside what's supposed to be the plain answer, since nothing ever removes
/// it from there. `perform_effects` already walks every non-`None` slot, so a state-write and
/// a text response left as two separate exposed outputs are both correctly handled now,
/// without combining them into anything.
/// What a run read out of the replies that sent a secret back (R70). A far side that answers
/// with the secret it was sent hands the flow the secret again, in a reply the walk of the
/// secret takes as clean. So, once the run is over: the calls whose reply held a secret whole
/// (`secrets::echoing`), and what the flow read out of those replies (`SecretFed::echoed_at`),
/// up to each step the run saw give only a number, a true or false or a short text
/// (`secrets::short_steps`): a balance read out of such a reply is a balance. What is still
/// on that trail is the secret's: an answer made of it needs the approval an answer with the
/// secret does, and a write of it is refused. By where a value came from and what kind it is,
/// never by comparing it with the secret: a caller who chose a text in the run learns nothing
/// of the secret's characters from a refusal. (Its record alone is written by them:
/// `secrets::echoed_parts`.)
#[derive(Clone, Default)]
pub(crate) struct Echoed {
    /// The secrets a reply held, by name.
    pub(crate) names: Vec<String>,
    /// The hosts whose reply held one.
    pub(crate) hosts: Vec<String>,
    /// What the flow read out of those replies.
    pub(crate) fed: taint::SecretFed,
}

impl Echoed {
    /// The secrets the run's output `port` (a request's answer is its first) was read out of a
    /// reply holding: none where it wasn't read out of one.
    pub(crate) fn answered(&self, port: usize) -> &[String] {
        if self.fed.reaches_output(port) { &self.names } else { &[] }
    }

    /// Why an answer read out of a reply that held the secret `name` isn't given, for the
    /// flow's author: what happened, and the way on that there is. Only the one: a flow
    /// approved to answer its callers with that secret (`SecretAnswer`, asked at deploy where a
    /// route answers with the secret itself) is never refused this, so naming that approval
    /// here would point at nothing this flow can do.
    pub(crate) fn refusal(&self, name: &str) -> String {
        echo_refused(&self.hosts, name)
    }
}

/// What a run's record says where its answer, read out of a reply from `hosts` that held the
/// secret `name`, was refused ([`Echoed::refusal`]): the run's error, as `holon verify` holds a
/// line to it.
pub(crate) fn echo_refused(hosts: &[String], name: &str) -> String {
    let from = match hosts {
        [] => "the service".to_string(),
        hosts => hosts.join(" and "),
    };
    format!(
        "refused to answer with what {from} sent back: its reply held the secret {name:?}, and a text of six characters or more read from such a reply is taken as the secret's. Change the flow so this route doesn't answer with what {from} sent back; a number, a true or false, or a text shorter than six characters from it may be answered"
    )
}

/// What a run's record says where its answer held the secret `name` and the deployment wasn't
/// approved to answer its callers with it (`SecretAnswer`): the run's error, on a route and on a
/// WebSocket, as `holon verify` holds a line to it.
pub(crate) fn secret_answer_refused(name: &str) -> String {
    format!("refused to answer with the secret {name:?}: this deployment wasn't approved to answer its callers with it")
}

/// A fired run: its outputs, the effects performed, the state it read, and when each step ran
/// (the last two for the flow log).
pub(crate) struct FiredRun {
    pub(crate) outputs: Vec<Option<Value>>,
    pub(crate) performed: Vec<(Capability, Value)>,
    /// The lines it wrote to its log, each its level and its value (logs.rs).
    pub(crate) lines: Vec<(String, Value)>,
    /// The effects it held and didn't make, with why (skipped.rs), and those the host refused.
    pub(crate) skipped: Vec<recorder::Skipped>,
    pub(crate) timeline: Vec<recorder::NodeTiming>,
    /// The outbound requests it made, round by round.
    pub(crate) rounds: Vec<Round>,
    /// Where each of its limits ran out, for a run one stopped (`holon_host::RunOutcome::stops`):
    /// its record's `stopped`.
    pub(crate) stops: Vec<holon_host::Stop>,
    /// Where the server dropped what it did, past a limit it holds a run's writes and sends to once
    /// it is over ([`past_its_limits`]), or the packs a part that settled waiting settled: its
    /// record's `dropped`.
    pub(crate) dropped: Option<recorder::LoggedDrop>,
    /// Why it failed (a run budget), if it did: then nothing was performed.
    pub(crate) error: Option<String>,
    /// The run's id (hex): its deployment and the Merkle root of what it started from.
    pub(crate) run_id: String,
    /// The deployment version it ran on: the deployment's unit then (hex).
    pub(crate) unit: String,
    /// The host nonce (hex) in that input, so the id can be recomputed from the log entry.
    pub(crate) nonce: String,
    /// The grant (hash, hex) it was held to.
    pub(crate) grant: String,
    /// The waiting points it settled waiting at: then it performed nothing (durable.rs parks it).
    pub(crate) waiting: Vec<Waiting>,
    /// For a run that settled waiting: the packs that didn't wait, sent as it parks.
    pub(crate) progress: Vec<(Capability, Value)>,
    /// The state it started from (the live state, or a resumed run's recorded one): what its log
    /// entry says it found.
    pub(crate) start_state: Option<State>,
    /// The collection reads it made, and what each answered.
    pub(crate) reads: Vec<collections::Read>,
    /// How many times it ran again because what it read changed before it could commit.
    pub(crate) retries: u32,
    /// The keys it claimed before calling out (claims.rs), over every attempt.
    pub(crate) claims: Vec<claims::ClaimRecord>,
    /// How long each part of its save took (`commit`, `keep_state`); none for a run that saved
    /// nothing.
    pub(crate) saving: Option<recorder::LoggedSaving>,
    /// The nodes a secret reaches (taint.rs): what its log entry keeps none of, or withholds.
    pub(crate) secret_fed: taint::SecretFed,
    /// What it read out of the replies that sent a secret back.
    pub(crate) echoed: Echoed,
    /// The secrets it was given, by name: the version and fingerprint of each (`v3 #a1b2c3d4`).
    pub(crate) secrets: BTreeMap<String, String>,
    /// What each of those is held to: where it is kept, and a commitment to its value
    /// (`recorder::Committed`).
    pub(crate) committed: BTreeMap<String, recorder::Committed>,
    /// The credentials its calls answered to requests that held a secret (`secrets::answered_tokens`).
    pub(crate) answered: recorder::AnswerTokens,
    /// What it computed from its secrets, as its record marks it (`secrets::born`), and whether
    /// that is all of it.
    pub(crate) born: recorder::Born,
    /// The state it left, once committed: a snapshot's hash (`restore::save_snapshot`).
    pub(crate) state_after: Option<String>,
    /// The commit to its state it began after, and its own once it lands (`recorder::Commit`).
    pub(crate) commit: Option<recorder::Commit>,
    /// It holds a stopping server's door open until it drops, after its log line (stopping.rs).
    pub(crate) running: Option<stopping::Held>,
    /// Which of its outputs is its handler's uncaught failure (`templates::UNCAUGHT`, S2 2f): a
    /// handler that answers no request and has a line that can fail outside a `try`.
    pub(crate) uncaught_at: Option<usize>,
    /// Where it stopped at one of its limits (`RunError::is_limit`), and nothing before that
    /// failed it: its error's words, which its caller is answered with ([`FiredRun::limit_said`]).
    pub(crate) limit: Option<String>,
}

/// How many times a run is tried without holding its state's lock before it runs holding it.
const OPTIMISTIC_ATTEMPTS: u32 = 4;

/// What one attempt at a run produced, before it is committed (or found stale and tried again).
struct Attempt {
    run: FiredRun,
    /// What it started from (and validates against at commit).
    start: Option<State>,
    /// It found what it read changed as it claimed it: run it again, nothing was sent.
    overtaken: bool,
}

/// Whether `live` is another state than `start`: a key added, gone, or holding another value. The
/// same answer as comparing their snapshots' hashes (`restore::snapshot_hash`), since a snapshot is
/// each key's value hash and nothing else, without hashing either (docs/L4s/request-path-L4.md,
/// C3 a; interpreter-path-L4.md, step 2). A run that only read, or wrote back what was there,
/// changed nothing.
fn changed_from(start: &State, live: &State) -> bool {
    start.len() != live.len() || start.iter().zip(live.iter()).any(|((a, _), (b, _))| a != b || start.hash_of(a) != live.hash_of(b))
}

/// What the record of a run that crashed says first ([`panicked`]): a panic in Holon's own code.
pub(crate) const CRASHED: &str = "it crashed: ";

/// What the record of a run that crashed said first, before records said [`CRASHED`]: read, never
/// written.
pub(crate) const PANICKED: &str = "it panicked: ";

/// Whether a run's error is a crash's ([`panicked`]). New records open with [`CRASHED`] (the owner's
/// answer 2, 2026-12-27: "Yes, crashed"), and records kept before keep their [`PANICKED`]: both are
/// read, so a crash recorded before still reads as one (a 500 to its caller, no state it began
/// from or left, and `holon verify` failing to check it, not saying it differs).
pub(crate) fn crashed(error: &str) -> bool {
    error.starts_with(CRASHED) || error.starts_with(PANICKED)
}

/// What the error of a run turned away before it began ends with ([`turned_away`]): it did
/// nothing. It begins `busy: `, as a claim's that waited past claim_wait does, of a run that ran.
pub(crate) const TURNED_AWAY: &str = "(its run lock) past claim_wait";

/// What a run whose state's writes were refused at its commit says ([`commit`]): none of them
/// landed, so the state it left is the one it began with.
pub(crate) const STATE_NOT_WRITTEN: &str = "so none of its state's writes landed";

/// Why a run's writes and sends are past a limit the server holds them to once the run is over
/// ([`past_its_limits`]), and which: past one, nothing it did commits or goes out. Its record keeps
/// the limit, the number it was set to and, for a queue's largest message, the queue
/// (`recorder::LoggedDrop`); its error says `why` after the words of the kind of thing it held
/// back (`said`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Past {
    /// As a grant or the server names it: `max_file_write_bytes`, `max_files_per_run`,
    /// `max_packs_per_run`, `max_pack_bytes`, `pack_json`, `max_mails_per_run`,
    /// `max_queue_sends`, `queue_message`, `queue_largest`.
    pub(crate) limit: &'static str,
    pub(crate) max: Option<u64>,
    pub(crate) queue: Option<String>,
    pub(crate) why: String,
    /// The limit is the server's own, the same for every deployment (a run's mails and queue
    /// messages, a pack's and a message's shape), not one its deployment or its queue sets.
    pub(crate) own: bool,
    /// For a queue's message: how many of the run's messages come before it.
    pub(crate) after: usize,
    pub(crate) said: &'static str,
    /// `why` as records kept before said it, for the same limit and numbers, where its words
    /// changed since (`channels::past_pack_limits`): never written, only read ([`Past::says`]).
    pub(crate) older: Option<String>,
}

impl Past {
    /// What its run's record keeps of it.
    pub(crate) fn logged(&self) -> recorder::LoggedDrop {
        recorder::LoggedDrop { limit: self.limit.to_string(), max: self.max, queue: self.queue.clone() }
    }

    /// Its run's error.
    pub(crate) fn error(&self) -> String {
        format!("{}{}", self.said, self.why)
    }

    /// Whether `error` is its run's error: in the words this Holon writes, or in the older words
    /// (`older`) for the same limit and the same numbers, so a record kept before the words
    /// changed still checks (the owner's answer 3, 2026-12-27: "Yes, reword"). Nothing else
    /// passes.
    pub(crate) fn says(&self, error: &str) -> bool {
        error == self.error() || self.older.as_deref().is_some_and(|older| error.strip_prefix(self.said) == Some(older))
    }
}

/// Whether what a run did (`performed`) is past a limit the server holds a run's writes and
/// sends to once it is over, in this order, the first that is saying why: its file writes (with
/// the `read` files it read, `folders::reads_a_file`), its packs, its mails, and its queues'
/// messages, each held to its queue's `largest` (its binding's). The server holds them to its
/// deployment's limits; `holon verify` to the number its record keeps (`verify::rerun`).
pub(crate) fn past_its_limits(
    performed: &[(Capability, Value)],
    read: u64,
    files: &crate::permissions::FileLimits,
    channels: &channels::ChannelLimits,
    largest: impl Fn(&str) -> Option<u64>,
) -> Option<Past> {
    folders::past_write_limits(performed, read, files)
        .or_else(|| channels::past_pack_limits(performed, channels))
        .or_else(|| mails::past_limit(performed))
        .or_else(|| queues::past_limit(performed, largest))
}

/// The kind of thing a run failed to write, named where the failure is born (each place that
/// says a write didn't land gives its kind; none falls to a default): the run's error starts with
/// the kind's words ([`Unwritten::said`]), and a request's caller is told the kind's sentence
/// ([`Unwritten::told`], listeners.rs), read back from those words. Failures of more than one kind
/// in one run are [`Unwritten::Several`], which names none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unwritten {
    /// A file in a bound folder: one that didn't land, a run past its file limits, or one it
    /// read that changed before it could commit.
    File,
    /// A bound database: a statement refused, a commit that failed, or the database held by
    /// another program past commit_wait.
    Database,
    /// The flow's own state: a state or collection write refused, or the state it left (its
    /// snapshot, or the head naming it) not kept.
    State,
    /// More than one of the above in one run.
    Several,
}

/// What the error of a run whose state's writes, or the state it left, didn't land starts with.
pub(crate) const STATE_WRITE_FAILED: &str = "a state write didn't land: ";

/// What the error of a run whose writes of more than one kind didn't land starts with.
pub(crate) const WRITES_FAILED: &str = "writes of more than one kind didn't land: ";

impl Unwritten {
    pub(crate) const ALL: [Unwritten; 4] = [Unwritten::File, Unwritten::Database, Unwritten::State, Unwritten::Several];

    /// What the run's error starts with.
    pub(crate) fn said(self) -> &'static str {
        match self {
            Unwritten::File => folders::WRITE_FAILED,
            Unwritten::Database => databases::WRITE_FAILED,
            Unwritten::State => STATE_WRITE_FAILED,
            Unwritten::Several => WRITES_FAILED,
        }
    }

    /// What a request's caller is told (a 500): the kind, and that the run log says why.
    pub(crate) fn told(self) -> &'static str {
        match self {
            Unwritten::File => "a file this flow writes couldn't be written: its run log says why",
            Unwritten::Database => "a database this flow writes couldn't be written: its run log says why",
            Unwritten::State => "this flow's state couldn't be written: its run log says why",
            Unwritten::Several => "more than one kind of thing this flow writes couldn't be written: its run log says why",
        }
    }

    /// The kind a run's error says didn't land, if it says one did.
    pub(crate) fn of(error: &str) -> Option<Unwritten> {
        Unwritten::ALL.into_iter().find(|k| error.starts_with(k.said()))
    }

    /// The kind of every failure in `failed`: theirs if they are all of one, else `Several`.
    fn of_all(failed: &[(Unwritten, String)]) -> Unwritten {
        match failed.first() {
            Some((kind, _)) if failed.iter().all(|(k, _)| k == kind) => *kind,
            _ => Unwritten::Several,
        }
    }
}

/// One run, whatever started it: a request, an action, a clock, a file, a message, a mail, or a
/// waiting run going on. Everything a run is held to arrives here, so it takes them all.
///
/// A panic in it ends the run and nothing else. It is a fault in Holon's own code (a flow has no
/// way to ask for one), and it is caught here because every run passes here: a route's was
/// already answered 500 where its request is answered (dataplane.rs), but a clock's ended the
/// thread that ticks every deployment's clocks and expires every waiting run, and a feed's, a
/// queue's or a mailbox's ended the thread that reads it, for good and without a word. Now it is
/// a run that failed like another ([`panicked`]): logged, counted, and the next one runs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_with_state(
    root_unit: &Unit,
    inputs: &[Option<Value>],
    resolver: &impl Resolver,
    store: &SharedStore,
    state: Option<&Arc<claims::StateCell>>,
    extra_sourced: &[(Capability, Value)],
    permit: &Permit,
    clock: bool,
    secrets: &Vault,
    waits: &mut RunWaits,
    resumed: Option<Resumed>,
) -> FiredRun {
    // Counted before it does anything: a server stopping waits for it, or it never starts.
    let running = stopping::run();
    // A resumed run keeps the nonce it started with: it is the same run.
    let nonce = resumed.as_ref().map_or_else(new_nonce, |r| r.nonce);
    let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fire_run(root_unit, inputs, resolver, store, state, extra_sourced, permit, clock, secrets, waits, resumed, nonce)));
    let mut run = fired.unwrap_or_else(|_| panicked(permit, secrets, inputs, extra_sourced, &nonce));
    run.running = Some(running);
    run
}

#[allow(clippy::too_many_arguments)]
fn fire_run(
    root_unit: &Unit,
    inputs: &[Option<Value>],
    resolver: &impl Resolver,
    store: &SharedStore,
    state: Option<&Arc<claims::StateCell>>,
    extra_sourced: &[(Capability, Value)],
    permit: &Permit,
    clock: bool,
    secrets: &Vault,
    waits: &mut RunWaits,
    resumed: Option<Resumed>,
    nonce: [u8; 16],
) -> FiredRun {
    #[cfg(test)]
    if let Some(slug) = &waits.slug {
        crate::listeners::panic_for_tests::check(&format!("a run of {slug}"));
    }
    // Its time, as its flow reads it: what each database it reads or writes is told it is.
    let now = run_time(extra_sourced);
    let attempt = |start: Option<State>, nonce: &[u8; 16], prior: Vec<Round>, tried: &[Round], waits: &mut RunWaits, claim: Option<(&Arc<claims::StateCell>, Vec<claims::ClaimRecord>, bool)>| {
        run_attempt(root_unit, inputs, resolver, store, start, extra_sourced, permit, clock, secrets, waits, nonce, prior, tried, claim, now)
    };
    let limits = if clock { &permit.clock_limits } else { &permit.request_limits };
    // The resources an admin set to `run` it holds from before it starts until it returns (it
    // commits, fails or waits); one held by others' runs past its claim_wait turns it away.
    let _run_locked = match RunLocked::take(waits.folders.as_deref(), permit, format!("run:{}", hex_bytes(&nonce)), std::time::Instant::now() + limits.claim_wait) {
        Ok(held) => held,
        Err(resource) => return turned_away(permit, secrets, inputs, extra_sourced, &nonce, &resource),
    };
    // A resumed run is the same run it started as: pinned to the state it first read (its own
    // deployment's cells and collections), its writes landing on the live state when it finishes,
    // its earlier parts' requests answered from its record (`base`). What it shares with other
    // deployments, files and databases, it reads as they are now, and checks at its commit as any
    // run does (§7.4).
    let (pinned, base) = match resumed {
        Some(r) => (Some(r.state_before), r.prior),
        None => (None, Vec::new()),
    };
    let Some(cell) = state else {
        return attempt(None, &nonce, base, &[], waits, None).run;
    };
    // Optimistic: run on a copy, no lock held, so runs of one deployment proceed side by side;
    // then commit only if everything it could have read is still as it found it. Otherwise run
    // again from the state as it now is (a resumed run: from where it last waited, with fresh
    // reads): the requests it already made are answered from its own record (`sent`), not sent
    // again, and nothing it did is kept but its answer. A run about to call out first claims the
    // keys it read and may write (claims.rs): one that finds them changed as it claims them runs
    // again having sent nothing, and its commit never lands under another run's claim. A call its
    // record doesn't answer, from a node an earlier try called out from (`sent`), isn't sent a
    // second time with other contents: the run fails, keeping nothing (R115, `run_rounds`). Nor
    // is one from a node its earlier parts called out from, before a wait (`base`): a run that
    // goes on after a wait and has to run again never sends again from a place it already sent
    // from. Its first try after the wait does, built from what changed while it waited (the
    // resume design's stage 1 takes that one).
    let mut sent: Vec<Round> = Vec::new();
    let mut records = Vec::new();
    let prior = |sent: &[Round]| base.iter().chain(sent).cloned().collect::<Vec<Round>>();
    for retries in 0..OPTIMISTIC_ATTEMPTS {
        // Its resume tokens are derived from its id, which a fresh start changes; a resumed run's
        // is its first's (and an old one's tokens are only in its record).
        if pinned.is_none() {
            waits.tokens.clear();
        }
        // Copied in its own statement: a lock taken inside the call's arguments would be held
        // until the call returns, the whole run long. The commit it begins after is read with it.
        let (start, after) = match &pinned {
            Some(s) => (s.clone(), None),
            None => {
                let live = cell.state.lock().unwrap();
                (live.clone(), Some(cell.commits()))
            }
        };
        // A retry holds back what its earlier parts sent too; a first try what its own did (none).
        let asked = prior(&sent);
        let tried: &[Round] = if retries > 0 { &asked } else { &sent };
        let mut a = attempt(Some(start), &nonce, asked.clone(), tried, waits, Some((cell, records, pinned.is_none())));
        a.run.commit = Some(recorder::Commit { cell: cell.id.clone(), after, n: None });
        sent.append(&mut a.run.rounds);
        a.run.rounds = sent.clone();
        if !a.overtaken {
            let written = claims::written_keys(&a.run.performed);
            if !cell.claims.wait_free(&written, &a.run.run_id, std::time::Instant::now() + limits.claim_wait) {
                eprintln!("holon: run {} commits over a key another run still holds (claim_wait passed)", a.run.run_id);
            }
            // The same for the rows and files it writes, which a run of another deployment (or of
            // another server, on a Postgres or MySQL database) may hold: it holds them itself until
            // it has committed, so none calls out over them meanwhile.
            let shared_folders = waits.folders.clone();
            let _writing = shared_folders.as_deref().and_then(|f| {
                let shared = claims::shared_written_keys(f, &a.run.performed);
                if shared.is_empty() {
                    return None;
                }
                claims::Hold::take(&f.all, shared, a.run.run_id.clone(), std::time::Instant::now() + limits.claim_wait)
                    .map_err(|key| eprintln!("holon: run {} commits over {key}, which another run still holds (claim_wait passed)", a.run.run_id))
                    .ok()
            });
            // Its files are written beside their names before any lock is taken: under the locks,
            // what is left is the check and a rename.
            let staged = folders::stage(waits.folders.as_ref(), &a.run.performed);
            let mut live = cell.state.lock().unwrap();
            // The shared resources it read or writes are locked from the check to the last write,
            // so a run of another deployment can't write them in between. One it can't lock in
            // time counts as changed: it runs again.
            match commit_locks(waits.folders.as_deref(), &a.run.reads, &a.run.performed, limits) {
                Ok(_held) if still_as_read(a.start.as_ref().expect("a stateful run's start"), &live, &a.run.reads, permit, store, waits.folders.as_ref(), pinned.is_some()) => {
                    // Its databases' writes first, each in a transaction that checks what it read
                    // there; the rest lands while those are open.
                    let mut saving = recorder::LoggedSaving::default();
                    let landed = databases::commit(waits.folders.as_deref(), &a.run.run_id, &a.run.reads, &a.run.performed, permit, limits, now, true, || {
                        commit(&mut live, &store.batching(), staged, &a.run.performed, &mut saving)
                    });
                    a.run.saving = Some(saving);
                    let done = match landed {
                        databases::Commit::Done(mut failed, db) => {
                            failed.extend(db.into_iter().map(|e| (Unwritten::Database, e)));
                            not_all_written(&mut a.run, failed);
                            true
                        }
                        databases::Commit::Refused(why) => {
                            refused(&mut a.run, &why);
                            true
                        }
                        databases::Commit::Again(why) => {
                            eprintln!("holon: run {}: {why}: it runs again", a.run.run_id);
                            false
                        }
                    };
                    if done {
                        keep_state(cell, &mut a.run, &live, store, waits.lazy);
                        count_commit(cell, &mut a.run);
                        a.run.retries = retries;
                        if let Some(c) = waits.claiming.take() {
                            a.run.claims = c.finish();
                        }
                        return a.run;
                    }
                }
                Ok(_) => {}
                Err((_, resource)) => eprintln!("holon: run {} waited past commit_wait for {resource}: it runs again", a.run.run_id),
            }
        }
        records = match waits.claiming.take() {
            Some(c) => c.finish(),
            None => a.run.claims,
        };
    }
    // Contended that long: run once more holding the lock, so it can't be overtaken again. It
    // claims nothing (it owns everything), once every claim before it is let go (a resumed run's
    // own state is pinned: no claim on it can change what it reads).
    if pinned.is_none() {
        waits.tokens.clear();
        if !cell.claims.wait_until_empty(std::time::Instant::now() + limits.claim_wait) {
            eprintln!("holon: a run runs holding the state while a key is still claimed (claim_wait passed)");
        }
    }
    // A run of another deployment may hold a row, table, file or folder it may touch: it holds
    // them all, whole, for its whole run, once those are let go, so none calls out over them
    // meanwhile.
    let shared = waits.folders.clone();
    let holder = format!("last:{}", holon_core::hex(nonce));
    let _claimed = shared.as_deref().and_then(|f| {
        let keys = claims::whole_of(f, permit);
        if keys.is_empty() {
            return None;
        }
        claims::Hold::take(&f.all, keys, holder, std::time::Instant::now() + limits.claim_wait)
            .map_err(|key| eprintln!("holon: a run runs holding the state while {key} is still claimed (claim_wait passed)"))
            .ok()
    });
    let mut live = cell.state.lock().unwrap();
    // Nothing of its own deployment changes under it, but a shared folder or database can: it holds
    // every one it may read or write for its whole length too, as a claim is waited for.
    let whole_run = waits.folders.as_deref().and_then(|f| {
        let mut wanted = f.run_locks(&permit.folders_read(), &permit.folders_written());
        wanted.extend(f.all.databases.locks_on(&f.deployment, permit.databases_named()));
        f.all.locks.take(wanted, std::time::Instant::now() + limits.claim_wait).ok()
    });
    let is_pinned = pinned.is_some();
    let after = (!is_pinned).then(|| cell.commits());
    let start = pinned.unwrap_or_else(|| live.clone());
    // A retry: it holds back what its earlier parts sent too.
    let asked = prior(&sent);
    let mut a = attempt(Some(start), &nonce, asked.clone(), &asked, waits, None);
    a.run.commit = Some(recorder::Commit { cell: cell.id.clone(), after, n: None });
    sent.append(&mut a.run.rounds);
    a.run.rounds = sent;
    let staged = folders::stage(waits.folders.as_ref(), &a.run.performed);
    // Its reads are checked under the folders' locks (taken now, if it couldn't hold them all
    // along), and one changed fails it: it is the last try.
    let commit_held = match whole_run {
        Some(held) => Ok(held),
        None => commit_locks(waits.folders.as_deref(), &a.run.reads, &a.run.performed, limits),
    };
    match commit_held {
        Ok(_held) if still_as_read(a.start.as_ref().expect("a stateful run's start"), &live, &a.run.reads, permit, store, waits.folders.as_ref(), is_pinned) => {
            let mut saving = recorder::LoggedSaving::default();
            let landed = databases::commit(waits.folders.as_deref(), &a.run.run_id, &a.run.reads, &a.run.performed, permit, limits, now, true, || {
                commit(&mut live, &store.batching(), staged, &a.run.performed, &mut saving)
            });
            a.run.saving = Some(saving);
            match landed {
                databases::Commit::Done(mut failed, db) => {
                    failed.extend(db.into_iter().map(|e| (Unwritten::Database, e)));
                    not_all_written(&mut a.run, failed);
                    keep_state(cell, &mut a.run, &live, store, waits.lazy);
                    count_commit(cell, &mut a.run);
                }
                databases::Commit::Refused(why) => refused(&mut a.run, &why),
                databases::Commit::Again(why) => nothing_written(&mut a.run, Unwritten::Database, &why),
            }
        }
        // In this last try only a file read can have changed: its state was held all along.
        Ok(_) => nothing_written(&mut a.run, Unwritten::File, "a file it read was changed by another deployment's run as it ran"),
        Err((kind, resource)) => nothing_written(&mut a.run, kind, &format!("its commit waited for {resource} past commit_wait_ms")),
    }
    a.run.retries = OPTIMISTIC_ATTEMPTS;
    a.run.claims = records;
    a.run
}

/// The run locks (§7.3) a run holds for its whole length: on each resource it touches that an
/// admin set to `run`, shared if it only reads it and exclusive if it may write it, in the server's
/// table (and a shared folder's file), and in each Postgres or MySQL database among them, for the
/// runs of other servers. Let go when dropped.
struct RunLocked {
    _guards: Vec<locks::Guard>,
    remote: Vec<(databases::Shared, bool)>,
    holder: String,
}

impl RunLocked {
    /// Take every one the grant's resources need, in the order of their addresses, waiting until
    /// `deadline` at most: past it, none is held, and the error names the resource it waited for.
    /// None to take: none held.
    fn take(folders: Option<&folders::Scoped>, permit: &Permit, holder: String, deadline: std::time::Instant) -> Result<Option<RunLocked>, String> {
        let Some(f) = folders else { return Ok(None) };
        let mut wanted = f.whole_run_locks(&permit.folders_handed(), &permit.folders_written());
        let databases = |tables: BTreeSet<String>| tables.into_iter().map(|t| t.split('/').next().unwrap_or(&t).to_string()).collect::<BTreeSet<String>>();
        let (in_databases, remote) = f.all.databases.whole_run_locks(&f.deployment, &databases(permit.tables_read()), &databases(permit.tables_written()));
        wanted.extend(in_databases);
        if wanted.is_empty() {
            return Ok(None);
        }
        let mut held = RunLocked { _guards: f.all.locks.take(wanted, deadline)?, remote: Vec::new(), holder };
        for (database, exclusive, label) in remote {
            let mut waiting = None;
            while !database.hold_run(&held.holder, exclusive) {
                if std::time::Instant::now() + claims::POLL >= deadline {
                    return Err(label);
                }
                waiting.get_or_insert_with(|| f.all.locks.waiters.enter());
                std::thread::sleep(claims::POLL);
            }
            held.remote.push((database, exclusive));
        }
        Ok(Some(held))
    }
}

impl Drop for RunLocked {
    fn drop(&mut self) {
        for (database, exclusive) in &self.remote {
            database.let_go_run(&self.holder, *exclusive);
        }
    }
}

/// A run turned away before it started: `resource`, which an admin set to `run`, was held by other
/// runs past its `claim_wait`. It did nothing, and says so as a busy claim does: a request answers
/// 503, a clock tick is skipped, both logged.
fn turned_away(permit: &Permit, secrets: &Vault, inputs: &[Option<Value>], extra_sourced: &[(Capability, Value)], nonce: &[u8; 16], resource: &str) -> FiredRun {
    let mut run = FiredRun::nothing();
    run.run_id = to_hex(&run_id_of(permit.deployment, inputs, None, extra_sourced, nonce, Some(&id_marks(permit, secrets, inputs, None, extra_sourced))));
    run.unit = to_hex(&permit.deployment);
    run.nonce = hex_bytes(nonce);
    run.grant = permit.grant.clone();
    run.error = Some(format!("busy: {resource} is held by another run for its whole length {TURNED_AWAY}"));
    eprintln!("holon: run {} turned away: {resource} is run-locked by another run past claim_wait", run.run_id);
    run
}

/// A run that panicked: nothing of what it computed is kept, and its record says that what it
/// had sent or written by then isn't in it (a panic past its first round, or in its commit, is
/// past things done). The panic itself is on the server's console, with where.
fn panicked(permit: &Permit, secrets: &Vault, inputs: &[Option<Value>], extra_sourced: &[(Capability, Value)], nonce: &[u8; 16]) -> FiredRun {
    let mut run = FiredRun::nothing();
    run.run_id = to_hex(&run_id_of(permit.deployment, inputs, None, extra_sourced, nonce, Some(&id_marks(permit, secrets, inputs, None, extra_sourced))));
    run.unit = to_hex(&permit.deployment);
    run.nonce = hex_bytes(nonce);
    run.grant = permit.grant.clone();
    run.error = Some(format!("{CRASHED}a fault in Holon, named on the server's console; what the run had sent or written by then is not in its record"));
    eprintln!("holon: run {} panicked (said above): it is logged as failed, and the next run goes on", run.run_id);
    run
}

/// What a run whose writes didn't all land says: the run happened, and these didn't, each with
/// the kind of thing it was.
fn not_all_written(run: &mut FiredRun, failed: Vec<(Unwritten, String)>) {
    if !failed.is_empty() && run.error.is_none() {
        let kind = Unwritten::of_all(&failed);
        let said: Vec<String> = failed.into_iter().map(|(_, why)| why).collect();
        run.error = Some(format!("{}{}", kind.said(), said.join("; ")));
    }
}

/// What a run that couldn't commit at all says: nothing it did was written, and why, for the kind
/// of thing that stopped it.
fn nothing_written(run: &mut FiredRun, kind: Unwritten, why: &str) {
    if run.error.is_none() && !run.performed.is_empty() {
        run.error = Some(format!("{}nothing it did was written: {why}", kind.said()));
    }
}

/// What a run whose database commit was refused says: nothing it did was written, and why (an
/// `expect` the data didn't meet says so first: databases::UNMET). Every refusal is a database's.
fn refused(run: &mut FiredRun, why: &str) {
    if run.error.is_some() {
        return;
    }
    if why.starts_with(databases::UNMET) {
        run.error = Some(format!("{why}: nothing it did was written"));
    } else {
        let why = why.strip_prefix(databases::WRITE_FAILED).unwrap_or(why);
        run.error = Some(format!("{}nothing it did was written: {why}", Unwritten::Database.said()));
    }
}

/// The commit locks on the shared resources a run read or writes (locks.rs), taken in order and
/// waiting `commit_wait` at most: the error names the one it waited for, and its kind (a
/// database's, or a folder's or file's).
fn commit_locks(
    folders: Option<&folders::Scoped>,
    reads: &[collections::Read],
    performed: &[(Capability, Value)],
    limits: &holon_host::Limits,
) -> Result<Vec<locks::Guard>, (Unwritten, String)> {
    let Some(f) = folders else { return Ok(Vec::new()) };
    let in_databases = f.all.databases.commit_locks(&f.deployment, reads, performed);
    let databases: BTreeSet<String> = in_databases.iter().map(|w| w.label.clone()).collect();
    let mut wanted = f.commit_locks(reads, performed);
    wanted.extend(in_databases);
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    f.all.locks.take(wanted, std::time::Instant::now() + limits.commit_wait).map_err(|label| {
        let kind = if databases.contains(&label) { Unwritten::Database } else { Unwritten::File };
        (kind, label)
    })
}

/// Whether `live` still holds everything a run that started from `start` could have read: each
/// state cell it was granted (by its hash), and each collection and file read it made (asked
/// again; a file as it now is on disk). A `pinned` run (a resumed one) is held to its first
/// start's cells and collections, whatever they now are: only its file reads are checked.
#[allow(clippy::too_many_arguments)]
fn still_as_read(
    start: &State,
    live: &State,
    reads: &[collections::Read],
    permit: &Permit,
    store: &SharedStore,
    folders: Option<&Arc<folders::Scoped>>,
    pinned: bool,
) -> bool {
    let cells: BTreeSet<&String> = start.iter().chain(live.iter()).map(|(k, _)| k).collect();
    let cells_unchanged = pinned
        || cells
            .into_iter()
            .filter(|k| !k.starts_with('#') && permit.allows(&Capability::StateRead((*k).clone())))
            .all(|k| start.hash_of(k) == live.hash_of(k));
    if !cells_unchanged {
        return false;
    }
    // Nothing read but its cells: nothing more to ask (interpreter-path-L4.md, step 2).
    if reads.is_empty() {
        return true;
    }
    let granted = permit.collections_read();
    // A collection read of one whose root is the one the run read it at is answered the same:
    // the root names its contents. Asked again only when the root moved.
    let same_root = |request: &Value| match request {
        Value::Record(q) => match q.get("collection") {
            Some(Value::Text(name)) if granted.contains(name) => {
                let key = collections::cell_key(name);
                start.hash_of(&key) == live.hash_of(&key)
            }
            _ => false,
        },
        _ => false,
    };
    let mut now: Option<collections::Readable> = None;
    let mut files = folders.map(|f| folders::Readable::new(Arc::clone(f), permit));
    reads.iter().all(|r| {
        // A database's reads are checked in its own commit transaction (databases.rs); one it
        // couldn't do by what the run or server decided isn't asked again (`Read::rechecked`).
        if matches!(&r.request, Value::Record(q) if q.contains_key("database")) || !r.rechecked() {
            return true;
        }
        if !matches!(&r.request, Value::Record(q) if q.contains_key("folder")) {
            if pinned || same_root(&r.request) {
                return true;
            }
            let now = now.get_or_insert_with(|| collections::Readable { store: store.clone(), roots: collections::roots(live), granted: granted.clone() });
            return r.same_now(now.answer(&r.request));
        }
        files.as_mut().is_none_or(|files| r.same_now(files.answer(&r.request, false).map(|(answer, _)| answer)))
    })
}

/// The state a run left, kept as a snapshot (its hash), taken under the state's lock as it commits:
/// the cells it changed since `start` go into the content store, then the snapshot. A store that
/// can't take it leaves the run without one (it can't be restored to), and says so.
/// Count `run`'s commit among its state's, the cell's lock held: its number goes in its log entry.
fn count_commit(cell: &claims::StateCell, run: &mut FiredRun) {
    if let Some(c) = &mut run.commit {
        c.n = Some(cell.count_commit());
    }
}

/// Keep the state `run` left, the cell's lock held as it commits: its snapshot (`state_after`)
/// into the store, then, when it changed the state, the deployment's head (C3 b), so heads land
/// in commit order and a run that changed nothing writes no head of its own. A run whose change
/// wasn't kept fails, as one whose file didn't land does: its state is in place, but the server
/// starts again from the one before. One that changed nothing loses only a snapshot to restore
/// to, and says so. Either way its line names the state it left, by the hash its snapshot would
/// have: every commit counted names one (`holon verify` holds it to that, audit R26), and a
/// restore to it says its snapshot isn't in the store.
///
/// How, by its level (`lazy`: its handler is marked `log: "lazy"`, as its log line is kept,
/// `RunWaits::recorded_at`). A strict run's values are kept on disk with one sync (the store's
/// journal), then its head is written, which replaces a head a lazy run of its deployment left
/// held. One that changed nothing writes the head a lazy run of its deployment left held, if one
/// is (claims.rs's `Head`): it began from that state, so it never answers on a state of its own
/// deployment that isn't on disk. It writes no other deployment's: a strict run is strict for its
/// own writes, and doesn't make a lazy route it called strict. (The journal's sync puts on disk every
/// value lazy runs of its deployment put before it, which its snapshot may name: for its own
/// deployment a promise; for other deployments' values only a side effect.) A lazy run's values are put, not
/// synced, and its head held, all written within a second (recorder.rs's `sync_logs`) or by the
/// next strict run of its deployment, whichever is first.
pub(crate) fn keep_state(cell: &claims::StateCell, run: &mut FiredRun, live: &State, store: &SharedStore, lazy: bool) {
    let changed = run.start_state.as_ref().is_some_and(|start| changed_from(start, live));
    // While its deployment can't put its state on disk (the last try failed: claims.rs's
    // `cant_keep`), a lazy run saves as a strict one does, and fails as one does: held, its state
    // would only pile up in memory, each run answered 200. The first try that goes through ends it.
    let lazy = lazy && cell.cant_keep().is_none();
    // Its values (the run's commit's, and the snapshot's) are put as a run's, then, for a strict
    // run, kept on disk with one sync before the head names them (holon-host's journal.rs).
    let batch = store.batching();
    // Each part timed apart, beside what its commit timed (`commit`): what a slow save is read by.
    let mut saving = run.saving.take().unwrap_or_default();
    // Every try to put it on disk says how it went (claims.rs's `tried`), once: a failure at the
    // step it fails, a success at its last step (one try, one outcome: review R3).
    let began = std::time::Instant::now();
    let put = cell.put_failed(cell.save(live, &batch));
    saving.values_ms += ms_since(began);
    let began = std::time::Instant::now();
    let saved = put.and_then(|hex| if lazy { Ok(hex) } else { cell.failed(batch.end_batch().map(|()| hex).map_err(|e| format!("{e:?}"))) });
    saving.sync_ms = ms_since(began);
    let began = std::time::Instant::now();
    match saved {
        Ok(hex) => {
            // The commit it is (`count_commit` counts it after this, under the same lock), which
            // its head names: a start tells by it which lines came after the head on disk.
            let n = cell.commits() + u64::from(run.commit.is_some());
            let head = match (changed, lazy) {
                // Its last step: a head held written, or none; either way said here.
                (false, false) => cell.tried(cell.flush_head().map_err(|e| format!("the state it began from, a lazy run's: {e}"))),
                (false, true) => Ok(()),
                (true, false) => cell.write_head(&hex, n, &batch).map_err(|e| format!("the state it left: {e}")),
                (true, true) => cell.hold_head(&hex, n, &batch).map_err(|e| format!("the state it left: {e}")),
            };
            saving.head_ms = ms_since(began);
            if let Err(e) = head {
                not_all_written(run, vec![(Unwritten::State, e)]);
            }
            run.state_after = Some(hex);
        }
        Err(e) => {
            match changed {
                true => not_all_written(run, vec![(Unwritten::State, format!("the state it left wasn't kept: {e}"))]),
                false => eprintln!("holon: run {}: the state it left wasn't kept: {e}", run.run_id),
            }
            run.state_after = crate::restore::snapshot_hash(live).ok();
        }
    }
    run.saving = Some(saving);
}

/// The milliseconds since `began`.
fn ms_since(began: std::time::Instant) -> f64 {
    began.elapsed().as_secs_f64() * 1000.0
}

/// Apply a run's writes to the live state: each state write, then each collection put and delete,
/// in the order the run made them (worked out together, `collections::Writes`), all or none (on a copy, put in place once every one took);
/// then each file written or deleted, in its order (`staged`: their bytes are beside their names
/// already). What didn't land, and why: its state's writes, or a file that couldn't be written
/// (the others still are).
fn commit(live: &mut State, store: &SharedStore, staged: folders::Staged, performed: &[(Capability, Value)], saving: &mut recorder::LoggedSaving) -> Vec<(Unwritten, String)> {
    let began = std::time::Instant::now();
    let mut next = live.clone();
    let mut refused = Vec::new();
    for (cap, payload) in performed {
        if let Capability::StateWrite(key) = cap {
            match next.insert(key.clone(), payload.clone()) {
                Ok(()) => {}
                Err(InsertError::NotData) => refused.push(format!("the state key {key:?} would hold an effect request")),
                Err(InsertError::Unencodable(e)) => refused.push(format!("the state key {key:?}: {e}")),
            }
        }
    }
    // Its collection writes worked out together, in its order, and stored only if all of its
    // writes are taken: a refused run stores nothing of them.
    let mut store = store.clone();
    let mut writes = collections::Writes::default();
    for (cap, payload) in performed {
        if let Capability::CollectionWrite(name) = cap
            && let Err(e) = writes.apply(&next, &store, name, payload)
        {
            refused.push(format!("the collection {name:?}: {e}"));
        }
    }
    saving.writes_ms = ms_since(began);
    if refused.is_empty() {
        let began = std::time::Instant::now();
        refused.extend(writes.store(&mut next, &mut store).into_iter().map(|(name, e)| format!("the collection {name:?}: {e}")));
        saving.values_ms = ms_since(began);
    }
    let mut failed = Vec::new();
    if refused.is_empty() {
        *live = next;
    } else {
        failed.push((Unwritten::State, format!("{}, {STATE_NOT_WRITTEN}", refused.join("; "))));
    }
    failed.extend(staged.land().into_iter().map(|e| (Unwritten::File, e)));
    for (_, e) in &failed {
        eprintln!("holon: {e}");
    }
    failed
}

/// One run of `root_unit` from `start`, nothing committed: its outputs, what it would perform
/// (refused effects already dropped), and what it read.
#[allow(clippy::too_many_arguments)]
fn run_attempt(
    root_unit: &Unit,
    inputs: &[Option<Value>],
    resolver: &impl Resolver,
    store: &SharedStore,
    start: Option<State>,
    extra_sourced: &[(Capability, Value)],
    permit: &Permit,
    clock: bool,
    secrets: &Vault,
    waits: &mut RunWaits,
    nonce: &[u8; 16],
    prior: Vec<Round>,
    tried: &[Round],
    claim: Option<(&Arc<claims::StateCell>, Vec<claims::ClaimRecord>, bool)>,
    now: f64,
) -> Attempt {
    // What its record is known to mark before it takes a step: what its id hashes each started
    // value as, and what its timer measures a step as (below). Made once.
    let start_marks = id_marks(permit, secrets, inputs, start.as_ref(), extra_sourced);
    let run_id = run_id_of(permit.deployment, inputs, start.as_ref(), extra_sourced, nonce, Some(&start_marks));
    // Its resume tokens are derived from its id (durable.rs).
    // Hex once: its resume tokens, its claims and its entry all name it so.
    let run_hex = to_hex(&run_id);
    waits.run_id = Some(run_hex.clone());
    // Its collections, as it found them, for the reads it was granted.
    waits.reads.clear();
    waits.collections = Some(collections::Readable {
        store: store.clone(),
        roots: start.as_ref().map(collections::roots).unwrap_or_default(),
        granted: permit.collections_read(),
    });
    // Its folders, for the reads it was granted: read as it finds them.
    waits.files = waits.folders.as_ref().map(|f| folders::Readable::new(Arc::clone(f), permit));
    waits.databases = waits.folders.as_ref().map(|f| databases::Readable::new(Arc::clone(f), permit, now));

    // The secrets it was granted. Not part of the run's input record (nor its id): a log never
    // holds them, and a replay stands a placeholder in.
    let mut given = BTreeMap::new();
    let mut committed = BTreeMap::new();
    let mut granted = Vec::new();
    let vault = secrets.lock().unwrap();
    // What its requests are told apart by: each with the values its record marks as a secret's
    // written as their names, so one its record answers isn't sent again with another value of
    // the same secret (R113).
    let keys = secrets::Named::of(&vault);
    for (name, value) in vault.current.iter() {
        let cap = Capability::SecretRead(name.clone());
        if permit.allows(&cap) {
            granted.push((cap, Value::Text(value.to_string())));
            given.extend(vault.shown.get(name).map(|shown| (name.clone(), shown.clone())));
            committed.extend(vault.committed.get(name).map(|c| (name.clone(), c.clone())));
        }
    }
    // What its marks for the values it computes from them are made under: their salts.
    let born_key = secrets::derived_key(vault.salts.iter().filter(|(name, _)| committed.contains_key(*name)).map(|(name, salt)| (name.as_str(), &**salt)));
    drop(vault);
    // Only the state keys the deployment was granted are read, each lent as the state holds it.
    let sourced: Vec<(Capability, &Value)> = start
        .iter()
        .flat_map(State::iter)
        .map(|(key, value)| (Capability::StateRead(key.clone()), value))
        .filter(|(cap, _)| permit.allows(cap))
        .chain(extra_sourced.iter().chain(&granted).map(|(cap, value)| (cap.clone(), value)))
        .collect();

    // Which nodes compute with a secret it was granted, for its log entry.
    let secret_fed = if sourced.iter().any(|(c, _)| matches!(c, Capability::SecretRead(_))) {
        taint::SecretFed::of(root_unit, resolver)
    } else {
        taint::SecretFed::default()
    };
    // And where each may be sent: a request holding one's value goes only there.
    let secret_sends = (!secret_fed.is_empty()).then(|| folders::SecretSends { vault: secrets, sent: holon_core::sent_itself(root_unit, resolver) });

    let mut host = RecordingHost::new();
    // One that keeps nothing notes each step's kind where it may have to follow a reply that
    // sent a secret back (`secrets::short_steps`): as far as a kept run would, logged or not.
    let mut timer = match (waits.unrecorded, secret_fed.is_empty()) {
        (false, _) => recorder::Timer::new(),
        (true, true) => recorder::Timer::off(),
        (true, false) => recorder::Timer::off().noting_kinds(),
    };
    // A step that may hold a secret's value, or what is computed from one, kept when it fits as
    // its record writes it, each such value as its mark: whether it is kept, and so whether the
    // record withholds, doesn't say how long the secret is (R63).
    // A value its flow never keeps is measured as its mark too, where it stands and, found so in
    // what started the run, by its text, in each step that holds one, with a secret or not:
    // whether a step is kept doesn't say how long it was.
    if (!secret_fed.is_empty() || !permit.never_keep.is_empty()) && !waits.unrecorded {
        timer = timer.measured(Box::new(secrets::Measured::new(secret_fed.clone(), born_key.clone(), run_hex.clone(), start_marks)));
    }
    // Outbound requests go only where the grant allows, within its limits.
    let limits = if clock { &permit.clock_limits } else { &permit.request_limits };
    // What this attempt will hold before it sends anything: the keys it reads that it may write,
    // in its collections and in the folders and databases other deployments share.
    let shared = waits.folders.as_ref().map(|f| claims::SharedReads {
        folders: Arc::clone(f),
        tables_written: permit.tables_written(),
        folders_written: permit.folders_written(),
        files: folders::Readable::new(Arc::clone(f), permit),
        databases: databases::Readable::new(Arc::clone(f), permit, now),
    });
    // A resumed run claims only what it shares (`own` false): its own collections it reads as
    // they were when it started, which no claim on them now can change.
    waits.claiming = claim.map(|(cell, records, own)| {
        claims::Claiming::new(
            Arc::clone(cell),
            store.clone(),
            if own { permit.collections_written() } else { BTreeSet::new() },
            permit.collections_read(),
            shared,
            run_hex.clone(),
            limits.claim_wait,
            records,
            (!secret_fed.is_empty()).then(|| secret_fed.clone()),
        )
    });
    // A file as a request's body is sent from a folder the deployment reads.
    let forward = waits.forward.clone();
    let (slug, run, chain) = (waits.slug.clone().unwrap_or_default(), waits.run_id.clone().unwrap_or_default(), waits.chain.clone());
    let started_by = waits.started_by.clone();
    let caller = calls::Caller {
        store,
        fed: &secret_fed,
        permit,
        vault: secrets,
        slug: &slug,
        run: &run,
        chain: &chain,
        unrecorded: waits.unrecorded,
        started_by: started_by.as_deref(),
        #[cfg(test)]
        fixed: fixed::peek(),
    };
    let sender = folders::Sender {
        outbound: &permit.outbound,
        folders: waits.folders.clone(),
        granted: permit.folders_handed(),
        forward: forward.as_ref(),
        channels: waits.channels.clone(),
        sends: permit.channels_sent(),
        calls: Some(&caller),
        secret_sends,
    };
    let outcome = run_rounds(root_unit, inputs, &sourced, resolver, &mut host, &sender, limits, &mut timer, waits, &prior, tried, &keys);
    let overtaken = outcome.error == Some(holon_host::RunError::Overtaken);
    // A read the host couldn't do (a file too big, or not text; a folder not bound) fails its
    // line, as any step that fails does (S2 step 4): caught, the catch runs; uncaught, the
    // handler ends there, and what the lines above it did stays done. Why, in the host's words,
    // is only in the run's record of the read (`LoggedRead::failed`), withheld there where a
    // secret reached what it asked by.
    // The credentials the calls that sent a secret were answered with: kept out of the log by
    // their value, and out of what is written, as the secret is.
    let answered = secrets::answered_tokens(&outcome.rounds, secrets, &secret_fed);
    let holds_answered = |payload: &Value| answered.iter().find(|(_, v)| secrets::value_holds(payload, &|s: &str| secrets::holds_spelled(s, v.as_str()))).map(|(name, _)| name.clone());
    // What it read out of the replies that sent a secret back: the secret's again ([`Echoed`]).
    let echoed = match secret_fed.is_empty() {
        true => Echoed::default(),
        false => {
            let (at, names, hosts) = secrets::echoing(prior.iter().chain(&outcome.rounds), secrets);
            let fed = if at.is_empty() { taint::SecretFed::default() } else { taint::SecretFed::echoed_at(root_unit, resolver, &at, &secrets::short_steps(&timer)) };
            Echoed { names, hosts, fed }
        }
    };
    // An effect the grant doesn't cover is refused, whatever the graph says; so is a write
    // carrying a secret's value, or something computed from one (taint.rs), which would put it on
    // disk and in every later snapshot, and a copy from a folder the deployment doesn't read (a
    // handle is only a record: one can be made up).
    let reads_folders = permit.folders_handed();
    let mails_granted = if host.performed.iter().any(|(c, _)| matches!(c, Capability::MailSend(_))) { permit.mails_sent() } else { Default::default() };
    // Each one refused is said in the run's record too, by the rule that refused it, in fixed
    // words and with no value (skipped.rs).
    let mut refused: Vec<(Capability, &'static str)> = Vec::new();
    host.performed.retain(|(cap, payload)| {
        let mut refuse = |rule: &'static str| refused.push((cap.clone(), rule));
        // A mail's recipients are in its payload: each one the grant names, or a `*` for any.
        if let Capability::MailSend(mail) = cap {
            if let Some(why) = mails::ungranted(mail, payload, &mails_granted) {
                eprintln!("holon: refused a mail through {mail:?}: {why}");
                refuse("a recipient its grant doesn't name");
                return false;
            }
        } else if !permit.allows(cap) {
            eprintln!("holon: refused {cap:?}: not granted to this deployment");
            refuse("not granted");
            return false;
        }
        if let Some(from) = folders::copied_from(payload).filter(|f| !reads_folders.contains(*f))
            && matches!(cap, Capability::FileWrite(_))
        {
            eprintln!("holon: refused {cap:?}: a copy from the folder {from:?}, which this deployment doesn't read");
            refuse("a copy from a folder it doesn't read");
            return false;
        }
        // A value its flow never keeps, under its key (never_keep.rs), beside a secret's: read off
        // the payload as the run made it, before anything of it is marked.
        if let Some(why) = never_keep::refused(cap, payload, &permit.never_keep) {
            eprintln!("holon: {why}");
            refuse(skipped::NEVER_KEPT);
            return false;
        }
        // A file too: another deployment that reads it logs its text, redacted only of its own
        // secrets, and a part of it read is kept as it is.
        // The kinds `holon check` says the host refuses a secret to (core's `refuses_a_secret`):
        // one list, so the approval and the host can't say two things.
        if holon_core::taint::refuses_a_secret(cap) {
            let key = cap;
            if let Some(name) = secrets::secret_in(payload, secrets) {
                eprintln!("holon: refused to store or send secret {name:?} in {key:?}");
                refuse(skipped::SECRET_VALUE);
                return false;
            }
            if taint::refuses(&secret_fed, cap, None) {
                eprintln!("holon: refused to store or send in {key:?} what is computed from a secret");
                refuse(skipped::DERIVED);
                return false;
            }
            // Said too, as every refusal is: whether the reply sent the secret back is read off
            // the reply, and the write landing or not already shows it in the state.
            if echoed.fed.feeds_effect(cap) {
                eprintln!("holon: refused to store or send in {key:?} what was read from a reply that sent a secret back: store a number, a true or false, or a text shorter than six characters");
                refuse(skipped::ECHOED);
                return false;
            }
            if let Some(name) = holds_answered(payload) {
                eprintln!("holon: refused to store or send in {key:?} the credential a call answered ({name})");
                refuse("it holds a credential a call answered");
                return false;
            }
        }
        // A subscription and a served file are a route's answers, read from its response, never
        // performed.
        !matches!(cap, Capability::ChannelRead(_) | Capability::FileServe(_))
    });
    // Writes past the run's file limits, packs past its channel limits, mails past what a run may
    // send, messages a queue won't take (held to the largest its binding says): it fails before
    // anything it did commits, and its record says which limit (`dropped`).
    let files_read = waits.files.as_ref().map_or(0, |f| f.files);
    let largest = |queue: &str| waits.folders.as_ref().and_then(|f| f.all.queues.resolve(&f.deployment, queue)).map(|b| b.largest);
    let past = past_its_limits(&host.performed, files_read, &permit.files, &permit.channels, largest);
    if past.is_some() {
        host.performed.clear();
    }
    let mut dropped = past.as_ref().map(Past::logged);
    // A run that settled waiting performs nothing yet, but the packs it settled that didn't wait
    // go out as it parks, held to the same grant, secrets and limits as any run's.
    let mut progress = if outcome.waiting.is_empty() || outcome.error.is_some() { Vec::new() } else { channels::settled_sends(&outcome.outputs) };
    progress.retain(|(cap, payload)| {
        let sends = permit.allows(cap) && secrets::secret_in(payload, secrets).is_none() && !secret_fed.derives_effect(cap) && !echoed.fed.feeds_effect(cap) && holds_answered(payload).is_none();
        if !sends {
            eprintln!("holon: refused {cap:?} as the run waits: not granted, or carrying a secret or what is computed from one");
        }
        sends
    });
    // Its record says so too, with no error: the run goes on waiting.
    if let Some(past) = channels::past_pack_limits(&progress, &permit.channels) {
        eprintln!("holon: the packs a waiting run settled weren't sent: {}", past.why);
        progress.clear();
        dropped = dropped.or(Some(past.logged()));
    }

    // Its steps as its record keeps them: one that carries a file the log keeps by its hash left
    // out. And what it computed from its secrets, for its record to mark each by its value, read
    // off them: a step `holon verify` takes from the record (`SecretFed::taken`) left out there
    // makes its record withhold, as one too large to keep does (`secrets::born`, R66).
    // And the parts of a secret in what it read out of a reply that sent it back (a slice of
    // the reply, a field of it): each marked by its value too, as a text computed from the
    // secret is. Looked for where that trail goes: the steps on it, the run's outputs and the
    // requests it reaches. Without a key no mark can be made, as for what it computed.
    let parts = match &born_key {
        Some(_) if !echoed.names.is_empty() => {
            let on_it = |n: &&recorder::NodeTiming| n.outputs.as_ref().is_some_and(|outputs| (0..outputs.len()).any(|port| echoed.fed.output(&n.path, port) > taint::Taint::Clean));
            let leaving: Vec<SValue> = outcome
                .outputs
                .iter()
                .enumerate()
                .filter(|(port, _)| echoed.fed.reaches_output(*port))
                .filter_map(|(_, output)| output.as_ref())
                .chain(outcome.rounds.iter().flat_map(|round| &round.exchanges).filter(|x| echoed.fed.fed(&x.path) > taint::Taint::Clean).map(|x| &x.request))
                .map(SValue::from_core)
                .collect();
            let steps = timer.timeline.iter().filter(on_it).filter_map(|n| n.outputs.as_ref()).flatten().flatten();
            secrets::echoed_parts(steps.chain(&leaving), secrets, &echoed.names)
        }
        _ => BTreeSet::new(),
    };
    let reads = std::mem::take(&mut waits.reads);
    // A line that holds a value its flow never keeps, under its key, isn't written.
    let lines: Vec<_> = host
        .logs
        .into_iter()
        .filter(|(level, line)| match never_keep::refused(&Capability::Log(level.clone()), line, &permit.never_keep) {
            Some(why) => {
                eprintln!("holon: {why}");
                refused.push((Capability::Log(level.clone()), skipped::NEVER_KEPT));
                false
            }
            None => true,
        })
        .collect();
    // The effects it held and didn't make, with why, and those refused: for a run that settled
    // (one that waits makes nothing yet). Its steps are walked where an absence began in it, and
    // in every run of a flow that reads a secret, since whether one began can turn on the secret.
    // Before its steps are withheld of what a secret reaches: the walk reads whether a step gave
    // anything, and never one that may be computed from one. `holon verify` works them out again
    // (`verify::rerun`), by the same walk and the refusals it can tell.
    let not_made = if outcome.waiting.is_empty() && outcome.error.is_none() {
        let read = |path: &[u32]| reads.iter().position(|r| r.path == path);
        skipped::of(root_unit, resolver, &timer.timeline, &secret_fed, &read, &refused, timer.began_absent || !secret_fed.is_empty())
    } else {
        Vec::new()
    };
    let timeline = without_kept_files(timer.timeline, &reads, &host.performed);
    let mut born = secrets::born(&timeline, &secret_fed, born_key.as_ref().map(|k| k.as_slice()), &run_hex, !waits.unrecorded, &permit.never_keep);
    // The parts are marked as what it computed is. Not known to the start (`data::start_marks`):
    // one in what started the run (a caller sent it) is written marked where the run's id hashed
    // it as it was, and `holon verify` takes the log's id, as for any value computed from a
    // secret.
    if let Some(key) = born_key.as_ref().filter(|_| !parts.is_empty()) {
        born.values.extend(parts.into_iter().map(|part| (secrets::derived_hash(key, &run_hex, &part), part)));
        born.values.sort();
        born.values.dedup();
    }
    let limit = outcome.error.as_ref().filter(|e| e.is_limit()).map(holon_host::RunError::message);
    let error = past.as_ref().map(Past::error).or(outcome.error.map(|e| e.message()));
    let run = FiredRun {
        outputs: outcome.outputs,
        performed: host.performed,
        lines,
        skipped: not_made,
        timeline,
        rounds: outcome.rounds,
        stops: outcome.stops,
        dropped,
        limit: limit.filter(|l| error.as_ref() == Some(l)),
        error,
        run_id: run_hex,
        unit: to_hex(&permit.deployment),
        nonce: hex_bytes(nonce),
        grant: permit.grant.clone(),
        waiting: outcome.waiting,
        progress,
        start_state: start.clone(),
        reads,
        retries: 0,
        claims: waits.claiming.as_ref().map(|c| c.records.clone()).unwrap_or_default(),
        saving: None,
        secret_fed,
        echoed,
        secrets: given,
        committed,
        answered: recorder::AnswerTokens(answered),
        born,
        state_after: None,
        commit: None,
        running: None,
        uncaught_at: root_unit.outputs.iter().position(|p| p.name == holon_author::templates::UNCAUGHT),
    };
    Attempt { run, start, overtaken }
}

/// 128 bits from the operating system's secure generator.
fn new_nonce() -> [u8; 16] {
    let mut nonce = [0u8; 16];
    #[cfg(test)]
    if let Some(n) = fixed::next() {
        nonce[..8].copy_from_slice(&n.to_le_bytes());
        return nonce;
    }
    getrandom::fill(&mut nonce).expect("the OS has a secure random generator");
    nonce
}

/// A run's time, in seconds since the epoch: the clock it is sourced with, which its flow reads as
/// `now` (a resumed run's, the one it started with); the time it starts, if it has none.
fn run_time(sourced: &[(Capability, Value)]) -> f64 {
    sourced
        .iter()
        .find_map(|(cap, v)| match (cap, v) {
            (Capability::Clock, Value::Number(n)) => Some(*n),
            _ => None,
        })
        .unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64())
}

/// The clock a run is sourced with, in seconds since the epoch.
pub(crate) fn clock_seconds() -> u64 {
    #[cfg(test)]
    if let Some(n) = fixed::next() {
        return 1_800_000_000 + n;
    }
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// The random bytes a run is sourced with: 32 of them, from which `random` reads its number and
/// `pgp_encrypt` a message's randomness (host-capabilities L4 §5.1.11).
pub(crate) fn random_bytes() -> Value {
    #[cfg(test)]
    if let Some(n) = fixed::next() {
        return Value::Bytes(blake3::hash(&n.to_le_bytes()).as_bytes().to_vec());
    }
    Value::Bytes(rand::random::<[u8; 32]>().to_vec())
}

/// In a test, the sources made fixed: a counter, from which each run's clock, random bytes and
/// nonce follow (the server's golden runs, tests.rs). Unset, they are the system's.
#[cfg(test)]
pub(crate) mod fixed {
    use std::cell::Cell;

    thread_local! {
        static NEXT: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// Fix this thread's sources from `n` on; none, back to the system's.
    pub(crate) fn from(n: Option<u64>) {
        NEXT.with(|c| c.set(n));
    }

    /// This thread's next one, not taken: what a run's calls start from on their own threads.
    pub(crate) fn peek() -> Option<u64> {
        NEXT.with(|c| c.get())
    }

    pub(super) fn next() -> Option<u64> {
        NEXT.with(|c| {
            let n = c.get()?;
            c.set(Some(n + 1));
            Some(n)
        })
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    holon_core::hex(bytes)
}

/// A run's id (§4.4): its deployment, and the Merkle root of what it started from: the host
/// nonce, each input, the state (by its root), and each sourced value, each by its hash. Each as
/// the run's record writes it (`marks`, [`Redactor::logged_value`]), never as a value the record
/// leaves out: the id is in the record beside its nonce and the rest of what it hashes, so an id
/// of a guarded value itself would be that value a few guesses away (a CVC a thousand, a weak
/// password under `authorization`, a card's number whose first six are a bank's and last four
/// answered, a secret a caller sent), as a hash of a text holding one would be (`secrets::born`,
/// audit R80). One rule for every level: a secret by its text, a tainted key (those every run
/// taints included) and a credential's parts, a key its flow never keeps. A short tainted value
/// the record still keeps in clear is hashed as kept. `marks` is what is known of the record
/// before the run takes a step (`data::start_marks`). None: the values are the record's own,
/// written so already (`holon verify` makes the id again from them as they are: writing them
/// again would escape their marks as look-alikes).
pub(crate) fn run_id_of(
    deployment: Hash,
    inputs: &[Option<Value>],
    state: Option<&State>,
    sourced: &[(Capability, Value)],
    nonce: &[u8; 16],
    marks: Option<&Redactor>,
) -> Hash {
    let h =|v: &Value| match marks {
        Some(marks) => hash_value(&marks.logged_value(v)),
        None => hash_value(v),
    }
    .unwrap_or([0xff; 32]);
    let mut entries: BTreeMap<String, Hash> = BTreeMap::new();
    entries.insert("nonce".into(), h(&Value::Text(hex_bytes(nonce))));
    for (i, input) in inputs.iter().enumerate() {
        if let Some(v) = input {
            entries.insert(format!("input:{i}"), h(v));
        }
    }
    if let Some(state) = state {
        // Its root as it is where the record writes each cell as it is (the root its snapshot
        // has); else the root of the cells as the record writes them.
        let logged: Vec<(&String, std::borrow::Cow<Value>)> = match marks {
            Some(marks) => state.iter().map(|(k, v)| (k, marks.logged_value(v))).collect(),
            None => Vec::new(),
        };
        let root = match logged.iter().all(|(_, v)| matches!(v, std::borrow::Cow::Borrowed(_))) {
            true => state.root(),
            false => State::from_values(logged.into_iter().map(|(k, v)| (k.clone(), v.into_owned())).collect()).map_or([0xff; 32], |s| s.root()),
        };
        entries.insert("state".into(), root);
    }
    for (cap, v) in sourced {
        entries.insert(format!("sourced:{cap:?}"), h(v));
    }
    let root = state_root(entries.iter().map(|(k, v)| (k.as_str(), v))).unwrap_or([0xff; 32]);
    run_id(&deployment, &root)
}

/// What a run's record is known to mark of what started it before it takes a step
/// (`data::start_marks`): of its inputs, its sourced values and its state.
fn id_marks(permit: &Permit, secrets: &Vault, inputs: &[Option<Value>], state: Option<&State>, sourced: &[(Capability, Value)]) -> Redactor {
    let started: Vec<&Value> = inputs.iter().flatten().chain(sourced.iter().map(|(_, v)| v)).chain(state.into_iter().flat_map(|s| s.iter().map(|(_, v)| v))).collect();
    data::start_marks(secrets, &permit.taint, &permit.never_keep, started.iter().copied())
}

/// Add a run to `slug`'s flow log, in its current session: redacted of its secrets and of
/// `tokens` (the run's), in one pass, so that the log's marks are only ever its own.
///
/// The table is held only to take what the entry needs; the entry is redacted with no lock held,
/// then numbered, chained and written under the deployment's own log lock, so a run of one
/// deployment never waits on another's log (docs/L4s/request-path-L4.md, C2).
///
/// How the run is recorded is its handler's level (`declared`, C5), as its grant holds it
/// (`Permit::log_level`): a strict run returns once its entry is on disk, sharing the sync with
/// the runs around it (C2 e); a lazy one is synced within `SYNC_EVERY`; an unrecorded one is
/// counted in its handler's tally and leaves no entry, failed or not (resilience-audit-L4.md,
/// §2.8, which reversed §8 Q10). Answers the seq the entry got (none for an unrecorded run that left none),
/// and whether it is known kept.
///
/// Its packs go out once its record is on disk (channels.rs): a strict run's, with those of every
/// run before it, once its sync is done; a lazy one's with the next sync (`sync_logs`). Either
/// sync first writes the state head a lazy run left held, so no run's line, or what it sends,
/// is out before the state it left is on disk.
pub(crate) fn log_run(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, entry: LogEntry, tokens: Redactor, declared: holon_core::LogLevel) -> Option<Logged> {
    // Held while it writes, so a server stopping never cuts its line (stopping.rs).
    let _writing = stopping::hold();
    let Some(Pushed { log, seq, level, channels, permit, folders, unsent, state }) = push_run(deployments, slug, entry, tokens, declared)? else {
        return Some(Logged { seq: None, kept: Ok(()), unsent: None });
    };
    let kept = match level {
        // The lines before it may be lazy runs', whose sends its sync lets go: the state they left
        // is written first (claims.rs's `Head`), as the sync every second does (`sync_logs`).
        holon_core::LogLevel::Strict => state.as_ref().map_or(Ok(()), |s| s.flush_head()).and_then(|()| log.sync_through(seq)),
        holon_core::LogLevel::Lazy | holon_core::LogLevel::Unrecorded => return Some(Logged { seq: Some(seq), kept: Ok(()), unsent }),
    };
    if kept.is_ok() {
        channels.release(seq + 1, &permit.channels);
        folders.all.mails.release(slug, seq + 1);
        folders.all.feeds.release(slug, seq + 1);
        folders.all.queues.release(slug, seq + 1);
    }
    Some(Logged { seq: Some(seq), kept, unsent })
}

/// Put a run's line (`seq`) on disk with the state it left: its deployment's held head written
/// (claims.rs's `Head`), then its log synced through it. For a lazy run whose trigger is taken as
/// soon as the run returns and isn't given again (a mail moved out of its folder: inbox.rs), so a
/// crash doesn't lose the run with its trigger gone. What it spooled is let go at the next sync.
pub(crate) fn landed(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, seq: u64) -> Result<(), String> {
    let (log, state) = {
        let table = deployments.lock().unwrap();
        let Some(dep) = table.get(slug) else { return Ok(()) };
        (Arc::clone(&dep.log), dep.state.clone())
    };
    state.as_ref().map_or(Ok(()), |s| s.flush_head()).and_then(|()| log.sync_through(seq))
}

/// The tally a request that ran nothing is counted in (no route took it, or its body wasn't
/// text): such a request is never logged (release audit D10). Not a route's label, which starts
/// with its method.
pub(crate) const RAN_NOTHING: &str = "(ran nothing)";

/// What counting an unrecorded run takes: its route (none: no route took it), when it ran, how
/// long it took, its answer's status, its error, if any, and whether it waits at a waiting point.
pub(crate) struct Counted<'a> {
    pub(crate) route: Option<&'a str>,
    pub(crate) at_ms: u64,
    pub(crate) duration_ms: f64,
    pub(crate) status: u16,
    pub(crate) error: Option<&'a str>,
    pub(crate) waits: bool,
}

impl Counted<'_> {
    /// The one rule ([`recorder::Ending::failed`]): an error (a line that failed outside a `try`
    /// is given as one), or a 5xx it answered unless it waits.
    fn failed(&self) -> bool {
        recorder::Ending { error: self.error.is_some(), status: Some(self.status), waits: self.waits, ..recorder::Ending::default() }.failed()
    }
}

/// [`log_run`], the entry (and the tokens it is redacted of) made only if it is logged: a run its
/// grant has unrecorded is counted under the table's lock, as `log_run` counts it, and nothing more
/// is made of it (docs/L4s/interpreter-path-L4.md, the per-request bookkeeping), unless it `sends`
/// packs, which go out live ([`send_unlogged`]). Otherwise `log_run`, which reads the level again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn log_or_count(
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    slug: &str,
    counted: Counted,
    entry: impl FnOnce() -> LogEntry,
    tokens: impl Fn() -> Redactor,
    declared: holon_core::LogLevel,
    sends: bool,
) -> Option<Logged> {
    // Held from before its run's `FiredRun` is let go (in `entry`) until its line is written.
    let _writing = stopping::hold();
    // A run that failed with an error keeps it in its tally if it is only counted, redacted as its
    // entry would be: its entry is made first, to know what of (once: it is logged if it is).
    let mut entry = Some(entry);
    let mut made = None;
    let failure = match counted.error {
        Some(_) => {
            let (secrets, taint, never_keep) = keys_of(deployments, slug)?;
            let mut e = (entry.take().expect("not made yet"))();
            let lines = e.lines.clone();
            let redactor = redactor_with(&mut e, &lines, tokens(), &secrets, &taint, &never_keep);
            made = Some(e);
            Some(redactor)
        }
        None => None,
    };
    let entry = move || made.unwrap_or_else(|| (entry.expect("made once"))());
    let sending = {
        let mut table = deployments.lock().unwrap();
        let dep = table.get_mut(slug)?;
        let redact = |e: &str| failure.as_ref().map_or_else(|| e.to_string(), |r| r.text(e));
        if !count_if_unrecorded(dep, &counted, declared, redact).1 {
            None
        } else if sends {
            Some((Arc::clone(&dep.channels), Arc::clone(&dep.secrets), Arc::clone(&dep.folders), tainted_keys(dep), never_kept_keys(dep)))
        } else {
            return Some(Logged { seq: None, kept: Ok(()), unsent: None });
        }
    };
    if let Some((channels, secrets, folders, taint, never_keep)) = sending {
        send_unlogged(&channels, &folders, entry(), |e| redactor_with(e, &[], tokens(), &secrets, &taint, &never_keep));
        return Some(Logged { seq: None, kept: Ok(()), unsent: None });
    }
    log_run(deployments, slug, entry(), tokens(), declared)
}

/// The keys `dep`'s flow taints (`holon_core::Server::taint`).
fn tainted_keys(dep: &Deployment) -> Vec<String> {
    dep.server.as_ref().map(|s| s.taint.clone()).unwrap_or_default()
}

/// The keys `dep`'s flow never keeps (`holon_core::Server::never_keep`).
fn never_kept_keys(dep: &Deployment) -> Vec<String> {
    dep.server.as_ref().map(|s| s.never_keep.clone()).unwrap_or_default()
}

/// What redacting `slug`'s runs takes: its secrets and the keys its flow taints. None: no such
/// deployment. (A run that waits, whose redaction this is for, is of a flow that never keeps no
/// key: one that does can't wait.)
pub(crate) fn redaction_of(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Option<(Arc<Mutex<secrets::Resolved>>, Vec<String>)> {
    keys_of(deployments, slug).map(|(secrets, taint, _)| (secrets, taint))
}

/// A deployment's secrets, the keys its flow taints and those it never keeps.
type Keys = (Arc<Mutex<secrets::Resolved>>, Vec<String>, Vec<String>);

/// [`redaction_of`], and the keys its flow never keeps.
fn keys_of(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Option<Keys> {
    let table = deployments.lock().unwrap();
    let dep = table.get(slug)?;
    Some((Arc::clone(&dep.secrets), tainted_keys(dep), never_kept_keys(dep)))
}

/// What `entry` is logged redacted of: the run's own values (`tokens`), the deployment's secrets,
/// the credentials its calls answered, what it computed from its secrets, and the values of the
/// keys its flow taints (`taint`, and those every run does) wherever it or its `lines` hold them
/// (`data::tainted`), each as its mark. One taken for a secret or a token stays marked as that:
/// of two marks for one value, the one named first here is written.
pub(crate) fn redactor_of(entry: &mut LogEntry, lines: &[(String, Value)], tokens: Redactor, secrets: &Arc<Mutex<secrets::Resolved>>, taint: &[String]) -> Redactor {
    redactor_with(entry, lines, tokens, secrets, taint, &[])
}

/// [`redactor_of`], and the values of the keys its flow never keeps (`never_keep`): each where it
/// stands under its key, at any length, and each as long as a secret may be by its text too
/// (`Redactor::never_kept`), as `‹never_keep:key›`. Joined to the same redactor (`and`), so
/// the entry is marked in one pass: each value under such a key is stood in for while the entry
/// is as the run had it (`never_keep::Places`, before the pass may write a JSON text again), and
/// the pass writes the stand-in as its mark, never as a run's look-alike of one.
pub(crate) fn redactor_with(entry: &mut LogEntry, lines: &[(String, Value)], tokens: Redactor, secrets: &Arc<Mutex<secrets::Resolved>>, taint: &[String], never_keep: &[String]) -> Redactor {
    let marked = tokens.and(Redactor::of(secrets)).and(Redactor::answers(&entry.answered.0, secrets)).and(Redactor::born(&entry.born));
    let never = data::never_kept(never_keep, entry, lines, &marked);
    let found = data::tainted(taint, entry, lines, &marked);
    marked.and(Redactor::tainted(&found)).and(Redactor::never_kept(crate::never_keep::Places::new(never_keep), &never))
}

/// An unrecorded run's packs (channels.rs): what it sent, or for a part that settled waiting what
/// it settled, redacted as a logged run's are (by what `redactor` makes of it), but sent live,
/// with no id, and never kept. A pack's id is its run's log seq and the kept packs are rebuilt
/// from the log, which doesn't hold the run: a subscriber there now gets them, and one that
/// reconnects, or comes after a restart, doesn't. Its mails and its queues' messages are spooled
/// and sent (mails.rs, queues.rs).
fn send_unlogged(channels: &channels::Channels, folders: &folders::Scoped, mut entry: LogEntry, redactor: impl FnOnce(&mut LogEntry) -> Redactor) {
    let mails = std::mem::take(&mut entry.mails);
    folders.all.mails.send_unlogged(&folders.deployment, &entry, mails);
    let queued = std::mem::take(&mut entry.queued);
    folders.all.queues.send_unlogged(&folders.deployment, &entry, queued);
    if entry.performed.iter().chain(&entry.progress).any(|p| p.capability.starts_with("ChannelSend(")) {
        redactor(&mut entry).entry(&mut entry);
    }
    // Through `packs_of` all the same: a parked run's earlier parts' sends aren't sent again, and
    // a finished run lets go of them.
    for (name, pack) in channels.packs_of(&entry, 0) {
        channels.send_live(&name, pack.json);
    }
}

/// [`count_if_unrecorded`] for a test, the handler declared unrecorded, `run` what its run's entry
/// would be redacted of: whether it was counted only.
#[cfg(test)]
pub(crate) fn count_for_tests(dep: &mut Deployment, counted: &Counted, run: &Redactor) -> bool {
    count_if_unrecorded(dep, counted, holon_core::LogLevel::Unrecorded, |e| run.text(e)).1
}

/// The level `dep`'s grant logs a run at now, and, for an unrecorded run, the run counted in its
/// route's tally, a failure with its status and its error (redacted as its entry would be: of the
/// run's own values by `run`, then of the deployment's secrets; cut short); with whether that is
/// all there is to do, which for an unrecorded run it always is: its handler was declared so, and
/// its runs are never logged, failed or not (resilience-audit-L4.md, §2.8). The one rule
/// `push_run` and `log_or_count` both keep (D2). Called with the table's lock held.
fn count_if_unrecorded(dep: &mut Deployment, counted: &Counted, declared: holon_core::LogLevel, run: impl FnOnce(&str) -> String) -> (holon_core::LogLevel, bool) {
    let level = dep.permit.log_level(counted.route, declared);
    if level != holon_core::LogLevel::Unrecorded {
        return (level, false);
    }
    let failure = counted.failed().then(|| wire::Failure {
        at_ms: counted.at_ms,
        // A request that ran nothing keeps the status it was answered (404, 405, 400), its path
        // said in its error.
        status: if counted.route == Some(RAN_NOTHING) { counted.status } else { counted.status.max(if counted.error.is_some() { 500 } else { 0 }) },
        error: counted.error.map(|e| {
            const MOST: usize = 300;
            let e = Redactor::of(&dep.secrets).text(&run(e));
            match e.char_indices().nth(MOST) {
                Some((cut, _)) => format!("{}…", &e[..cut]),
                None => e,
            }
        }),
    });
    dep.tallies.entry(counted.route.unwrap_or_default().to_string()).or_default().add(counted.at_ms, counted.duration_ms, failure);
    dep.counts_changed = true;
    (level, true)
}

/// A run as `log_run` logged it: its entry's seq (none: unrecorded, so only counted), and, for
/// a strict run, whether the entry is on disk (an error says why not).
#[derive(Debug)]
pub(crate) struct Logged {
    pub(crate) seq: Option<u64>,
    pub(crate) kept: Result<(), String>,
    /// Why what the run sends isn't sent, if it isn't (`Pushed::unsent`): its caller is told it
    /// failed, as for a record not kept.
    pub(crate) unsent: Option<String>,
}

impl Logged {
    /// Said on the console when a strict run's record isn't known kept: for a run that answers
    /// nobody (a clock's, a file's, a resumed run's).
    pub(crate) fn said(self, slug: &str) {
        if let Err(e) = &self.kept {
            eprintln!("holon: {slug:?}: a run's record may not be on disk: {e}");
        }
        if let Some(e) = &self.unsent {
            eprintln!("holon: {slug:?}: a run failed, as what it sends couldn't be spooled: {e}");
        }
    }
}

/// A run's entry as `push_run` wrote it: the log it went to, its seq, its level, and the channels
/// its packs are held in until it is on disk, with the deployment's limits for them, and its
/// folders, beside which its mails are held.
struct Pushed {
    log: Arc<recorder::LogCell>,
    seq: u64,
    level: holon_core::LogLevel,
    channels: Arc<channels::Channels>,
    permit: Arc<Permit>,
    folders: Arc<folders::Scoped>,
    /// Why what it sends (a mail, a queue's message) isn't sent, if it isn't: one couldn't be
    /// spooled, and the run failed.
    unsent: Option<String>,
    /// The deployment's state, whose head a lazy run may have left held (claims.rs's `Head`).
    state: Option<Arc<claims::StateCell>>,
}

/// `log_run`'s write: the run's level as its grant holds it, and, unless it is an unrecorded run
/// (counted, its packs sent live, and nothing written: `Some(None)`), the entry pushed under the
/// deployment's log lock, its packs held. None: no such deployment.
fn push_run(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, mut entry: LogEntry, tokens: Redactor, declared: holon_core::LogLevel) -> Option<Option<Pushed>> {
    // The lines it wrote, kept beside its record and not in it (logs.rs).
    let lines = std::mem::take(&mut entry.lines);
    // What it is redacted of, made before the table's lock is taken: finding its tainted values
    // walks it.
    let (secrets, taint, never_keep) = keys_of(deployments, slug)?;
    let redactor = redactor_with(&mut entry, &lines, tokens, &secrets, &taint, &never_keep);
    let (log, channels, permit, folders, session, level, only_counted, state) = {
        let mut table = deployments.lock().unwrap();
        let dep = table.get_mut(slug)?;
        let counted = Counted { route: entry.route.as_deref(), at_ms: entry.at_ms, duration_ms: entry.duration_ms, status: entry.status.unwrap_or(200), error: entry.error.as_deref().or(entry.uncaught.as_deref().filter(|_| entry.says_uncaught())), waits: !entry.parked.is_empty() };
        let (level, only_counted) = count_if_unrecorded(dep, &counted, declared, |e| redactor.text(e));
        let session = dep.life.sessions.last().map_or(0, |s| s.number);
        (Arc::clone(&dep.log), Arc::clone(&dep.channels), Arc::clone(&dep.permit), Arc::clone(&dep.folders), session, level, only_counted, dep.state.clone())
    };
    if only_counted {
        send_unlogged(&channels, &folders, entry, |_| redactor);
        return Some(None);
    }
    // Its mails spooled before its record is written, and held with it (mails.rs): a restart
    // sends one whose record is on disk, and drops one whose record a crash lost.
    // One that can't be spooled fails the run, as a send past its limits does, so its record
    // never says it sent what it never will, and nothing else it sends goes out (release audit
    // O3): its caller is told so.
    let mut unsent = None;
    let mails = std::mem::take(&mut entry.mails);
    let mut spooled = folders.all.mails.spool_logged(slug, &entry, mails).unwrap_or_else(|e| {
        unsent = Some(format!("{}{e}", mails::SEND_FAILED));
        Vec::new()
    });
    entry.error = entry.error.take().or(unsent.clone());
    let (at_ms, unit) = (entry.at_ms, entry.unit.clone());
    // Its queues' messages likewise (queues.rs).
    let queued = std::mem::take(&mut entry.queued);
    let queued = folders.all.queues.spool_logged(slug, &entry, queued).unwrap_or_else(|e| {
        unsent = Some(format!("{}{e}", queues::SEND_FAILED));
        Vec::new()
    });
    if let Some(e) = &unsent
        && entry.error.is_none()
    {
        entry.error = Some(e.clone());
        folders.all.mails.drop_spooled(slug, std::mem::take(&mut spooled), "a message its run sends couldn't be spooled");
    }
    entry.answered = Default::default();
    entry.born = Default::default();
    entry.session = session;
    keep_body_by_hash(&mut entry, &redactor, &folders.all.blobs);
    // Its line made before the lock is taken, so runs of one deployment don't wait while another
    // run's is: under the lock only its seq and the line before's hash go in.
    // And its body sealed, for the same reason (at_rest.rs).
    let made = log.seal_ahead(redacted_line(&redactor, &mut entry));
    let (seq, unwritten) = log.with(|log| {
        // Its packs are held in the log's order, to go out once its record is on disk: the run is
        // over and its writes have landed, and what a subscriber gets is what the log holds, after
        // a power loss too, so no pack's id is given twice (channels.rs).
        let packs = channels.packs_of(&entry, log.next_seq());
        let seq = log.push_made(entry, made);
        // Its line not written (a full disk), nothing of it goes out: as after a crash that lost
        // its line, the log holds none of it (release audit D9).
        if !log.wrote(seq) {
            return (seq, Some((spooled, queued)));
        }
        channels.hold(seq, packs);
        folders.all.mails.hold(slug, seq, spooled);
        folders.all.queues.hold_sends(slug, seq, queued);
        (seq, None)
    });
    if let Some((spooled, queued)) = unwritten {
        folders.all.mails.drop_spooled(slug, spooled, "its run's record couldn't be written");
        folders.all.queues.drop_spooled(slug, queued, "its run's record couldn't be written");
    }
    // Each line redacted as its record is: a secret's value, or a tainted one, is not written.
    let lines: Vec<(String, String)> = lines.iter().map(|(level, v)| (level.clone(), redactor.text(&crate::logs::text_of(v)))).collect();
    folders.all.logs.write(slug, seq, &unit, at_ms, &lines);
    Some(Some(Pushed { log, seq, level, channels, permit, folders, unsent, state }))
}

/// A request body longer than [`recorder::BODY_INLINE`] taken out of `entry` and kept by hash in
/// `blobs`, redacted as the entry is (`Redactor::logged_text`): the entry names it
/// (`LogEntry::body`). A caller decides how big a body is, and the log holds none of it: a line is
/// as big as what the flow made of it (release audit D1). One that can't be kept is named by its
/// hash alone, and said on the console: the run is provable, not re-runnable.
fn keep_body_by_hash(entry: &mut LogEntry, redactor: &Redactor, blobs: &crate::blobs::Blobs) {
    let Some(body) = entry.take_body() else { return };
    let (body, escaped) = redactor.logged_text(body);
    entry.escaped |= escaped;
    let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
    let blob = match blobs.put(body.as_bytes()) {
        Ok(blob) => Some(blob),
        Err(e) => {
            eprintln!("holon: warning: a request body ({} bytes) couldn't be kept, and its run is logged by its hash alone: {e}", body.len());
            None
        }
    };
    entry.body = Some(recorder::LoggedFile { hash, size: body.len() as u64, blob, range: None });
}

/// `entry` redacted by `redactor`, and its line. With nothing to mark, redacting can only escape a
/// look-alike of a mark (text with a `‹`), an entry's records being in key order already
/// (`SValue::from_core`): a line without one is the line redaction would make, so it is made once
/// and looked at, not walked (docs/L4s/interpreter-path-L4.md, the per-request bookkeeping).
fn redacted_line(redactor: &Redactor, entry: &mut LogEntry) -> recorder::Made {
    if redactor.is_empty() {
        let made = recorder::Made::of(entry);
        if !made.may_hold_a_mark(entry) {
            // In a debug build (every test), checked against redacting first: the line and the
            // entry the same, or what the shortcut assumes stopped holding (D3).
            #[cfg(debug_assertions)]
            {
                let mut walked = entry.clone();
                redactor.entry(&mut walked);
                assert_eq!(made.line(1, ""), recorder::Made::of(&walked).line(1, ""), "the shortcut's line isn't the redacted one");
                assert_eq!(serde_json::to_value(&walked).ok(), serde_json::to_value(&*entry).ok(), "the shortcut's entry isn't the redacted one");
            }
            // Nothing in it to mark: it is as written already, and cut as such.
            return if cut_answer(entry) { recorder::Made::of(entry) } else { made };
        }
    }
    redactor.entry(entry);
    cut_answer(entry);
    recorder::Made::of(entry)
}

/// What a line keeps of the answer to a request or to a WebSocket's block, cut as the line
/// writes it (`secrets::cut_written`): here, after the entry is redacted, and nowhere before.
/// Whether it was cut.
fn cut_answer(entry: &mut LogEntry) -> bool {
    matches!(entry.kind.as_str(), "request" | "websocket") && entry.response_body.as_mut().is_some_and(secrets::cut_written)
}

/// The timeline, with the outputs of each node that carries the text or bytes of a file the log
/// keeps by hash (read, or written past the inline size) left out: they aren't in the log by
/// another way. What a run computed from its secrets is read off the steps left so
/// (`secrets::born`, R66).
fn without_kept_files(mut timeline: Vec<recorder::NodeTiming>, reads: &[collections::Read], performed: &[(Capability, Value)]) -> Vec<recorder::NodeTiming> {
    let read = reads.iter().filter(|r| r.file.as_ref().is_some_and(|f| !f.inline)).filter_map(|r| match &r.answer {
        Some(Value::Text(t)) => Some(t.as_str()),
        _ => None,
    });
    // A range's lines, as a node carries them: the list whole.
    let lines = reads.iter().filter(|r| r.file.as_ref().is_some_and(|f| !f.inline)).filter_map(|r| match &r.answer {
        Some(v @ Value::List(l)) if !l.is_empty() => serde_json::to_string(&SValue::from_core(v)).ok(),
        _ => None,
    });
    // A file read or written as bytes, as a node carries them: their base64, whole.
    let bytes = reads
        .iter()
        .filter(|r| r.file.as_ref().is_some_and(|f| !f.inline))
        .filter_map(|r| match &r.answer {
            Some(Value::Bytes(b)) if !b.is_empty() => Some(b.as_slice()),
            _ => None,
        })
        .chain(folders::written_bytes(performed))
        .filter_map(|b| holon_core::bytes_text(b, "base64"));
    let kept: Vec<String> = read
        .chain(folders::written_texts(performed))
        .filter(|t| !t.is_empty())
        .filter_map(|t| serde_json::to_string(t).ok().map(|q| q[1..q.len() - 1].to_string()))
        .chain(lines)
        .chain(bytes)
        .collect();
    if kept.is_empty() {
        return timeline;
    }
    for node in &mut timeline {
        let carries = node.outputs.as_ref().and_then(|o| serde_json::to_string(o).ok()).is_some_and(|json| kept.iter().any(|t| json.contains(t.as_str())));
        if carries {
            node.outputs = None;
        }
    }
    timeline
}

/// The timeline, with why each node that may produce something computed from a secret gave
/// nothing (a thrown message, a module's error) withheld; and, unless the run's record marks
/// every value it computed from one (`marked`, `recorder::Born::whole`), with those nodes'
/// outputs left out: redaction finds a secret's value, and what is computed from it only where
/// the run kept each such value (taint.rs, `secrets::born`). Its steps are all kept, those a
/// choice decided by a secret took too (`SecretFed::chosen`): a run's steps show which way a
/// choice went, a secret's included, as the owner decided; whoever approves the flow reads what
/// it chooses by, and reading a run's steps is a grant of its own.
fn without_secret_derived(mut timeline: Vec<recorder::NodeTiming>, fed: &taint::SecretFed, marked: bool) -> Vec<recorder::NodeTiming> {
    if !fed.is_empty() {
        for node in timeline.iter_mut().filter(|n| fed.derives(&n.path)) {
            if !marked {
                node.outputs = None;
            }
            if node.reason.is_some() {
                node.reason = Some(taint::WITHHELD.into());
            }
        }
    }
    timeline
}

/// `value` as the log keeps it, or the withheld mark when it may be computed from a secret.
fn withheld_or(derived: bool, value: &Value) -> SValue {
    if derived { SValue::from_core(&Value::Text(taint::WITHHELD.into())) } else { SValue::from_core(value) }
}

/// [`withheld_or`], the value made only when it is shown.
fn withheld_or_shown(derived: bool, shown: impl FnOnce() -> Value) -> SValue {
    if derived { withheld_or(true, &Value::Boolean(false)) } else { SValue::from_core(&shown()) }
}

/// A run's outputs as its log entry and history keep them (`shown`: how each looks there), each
/// that may be computed from a secret withheld (`FiredRun::withholds_output`). Whoever shows
/// them redacts them of what the run computed from its secrets too (`Redactor::born`).
/// Its handler's uncaught failure, where that is a secret's to say, is withheld in every run,
/// failed or not ([`FiredRun::uncaught_tied`]).
pub(crate) fn logged_outputs(run: &FiredRun, shown: impl Fn(&Value) -> Value) -> Vec<Option<SValue>> {
    run.outputs
        .iter()
        .enumerate()
        .map(|(port, o)| match o {
            _ if run.uncaught_at == Some(port) && run.uncaught_tied() => Some(withheld_or(true, &Value::Boolean(false))),
            Some(v) => Some(withheld_or_shown(run.withholds_output(port), || shown(v))),
            None => None,
        })
        .collect()
}

/// What a run performed as its log entry and history keep it (`shown`: how each payload looks
/// there), each payload that may be computed from a secret withheld, as its outputs are.
pub(crate) fn logged_performed(run: &FiredRun, shown: impl Fn(&Capability, &Value) -> Value) -> Vec<PerformedEntry> {
    run.performed
        .iter()
        .map(|(c, p)| PerformedEntry { capability: format!("{c:?}"), payload: withheld_or_shown(run.withholds_effect(c), || shown(c, p)) })
        .collect()
}

/// A round as the log keeps it: each request's parts computed from a secret withheld, unless
/// the run's record marks every value it computed from one (`marked`).
fn logged_round(round: &Round, fed: &taint::SecretFed, marked: bool) -> recorder::LoggedRound {
    if fed.is_empty() || marked {
        return recorder::LoggedRound::from_host(round);
    }
    let mut round = round.clone();
    for x in &mut round.exchanges {
        taint::withhold_request(&mut x.request, &x.path, fed);
    }
    recorder::LoggedRound::from_host(&round)
}

/// The parts every log entry shares, from what a run read and produced.
pub(crate) fn run_entry(
    kind: &'static str,
    started: (u64, std::time::Instant),
    sourced: &[(Capability, Value)],
    run: &FiredRun,
) -> LogEntry {
    entry_with(kind, started, sourced, run, run.timeline.clone())
}

/// [`run_entry`], its timeline moved out of `run` instead of copied: for a run nothing reads after
/// its entry is made (docs/L4s/interpreter-path-L4.md, the per-request bookkeeping).
pub(crate) fn run_entry_taking(
    kind: &'static str,
    started: (u64, std::time::Instant),
    sourced: &[(Capability, Value)],
    run: &mut FiredRun,
) -> LogEntry {
    let timeline = std::mem::take(&mut run.timeline);
    entry_with(kind, started, sourced, run, timeline)
}

/// A run's entry, with `timeline` as the run's timeline.
fn entry_with(
    kind: &'static str,
    started: (u64, std::time::Instant),
    sourced: &[(Capability, Value)],
    run: &FiredRun,
    timeline: Vec<recorder::NodeTiming>,
) -> LogEntry {
    LogEntry {
        seq: 0,
        prev: String::new(),
        lost_since: None,
        format: recorder::Format::default(),
        holon: recorder::Writer::default(),
        session: 0,
        at_ms: started.0,
        duration_ms: started.1.elapsed().as_secs_f64() * 1000.0,
        kind: kind.to_string(),
        route: None,
        method: None,
        url: None,
        status: None,
        request: None,
        body: None,
        sourced: sourced.iter().map(|(c, v)| (format!("{c:?}"), SValue::from_core(v))).collect(),
        state_before: run.start_state.iter().flat_map(State::iter).map(|(k, v)| (k.clone(), SValue::from_core(v))).collect(),
        state_after: run.state_after.clone(),
        commit: run.commit.clone(),
        outputs: logged_outputs(run, folders::loggable_output),
        performed: logged_performed(run, folders::loggable),
        // A run that failed made nothing for a reason of its own, and one that waits makes
        // nothing yet: neither says what it didn't make.
        skipped: if run.error.is_some() || !run.waiting.is_empty() { Vec::new() } else { run.skipped.clone() },
        response_body: None,
        error: run.error.clone(),
        uncaught: run.uncaught_said(),
        timeline: without_secret_derived(without_kept_files(timeline, &run.reads, &run.performed), &run.secret_fed, run.born.whole),
        rounds: run.rounds.iter().map(|r| logged_round(r, &run.secret_fed, run.born.whole)).collect(),
        stopped: run.stops.iter().map(recorder::LoggedStop::from_host).collect(),
        dropped: run.dropped.clone(),
        run_id: run.run_id.clone(),
        unit: run.unit.clone(),
        nonce: run.nonce.clone(),
        grant: run.grant.clone(),
        parked: vec![],
        progress: run
            .progress
            .iter()
            .map(|(c, p)| PerformedEntry { capability: format!("{c:?}"), payload: withheld_or(run.withholds_effect(c), p) })
            .collect(),
        events: BTreeMap::new(),
        retries: run.retries,
        saving: run.saving.clone(),
        claims: run
            .claims
            .iter()
            .map(|c| recorder::LoggedClaim {
                key: c.shown(),
                waited_ms: c.waited.as_secs_f64() * 1000.0,
                overtaken: c.overtaken,
                held_ms: c.held.map(|d| d.as_secs_f64() * 1000.0),
            })
            .collect(),
        by: None,
        secrets: run.secrets.clone(),
        committed: run.committed.clone(),
        derived: run.born.values.iter().map(|(hash, _)| hash.clone()).collect(),
        // As `without_secret_derived` withholds: what may be computed from a secret, where the
        // run computed with one and couldn't mark every value it made.
        withheld: !run.secret_fed.is_empty() && !run.born.whole,
        answered: run.answered.clone(),
        born: run.born.clone(),
        mails: mails::of(&run.performed),
        // A line computed from a secret is withheld, as an effect's payload is in `performed`.
        lines: run
            .lines
            .iter()
            .map(|(level, v)| (level.clone(), if run.withholds_effect(&Capability::Log(level.clone())) { Value::Text(taint::WITHHELD.into()) } else { v.clone() }))
            .collect(),
        queued: queues::of(&run.performed),
        escaped: false,
        reads: run
            .reads
            .iter()
            .map(|r| match run.withholds_read(&r.path) {
                // What it asked by may be computed from a secret: that, and what it found (but a
                // database's rows, which are the database's), withheld.
                true => {
                    let mut request = r.request.clone();
                    taint::withhold_read(&mut request);
                    let database = matches!(&r.request, Value::Record(q) if q.contains_key("database"));
                    recorder::LoggedRead {
                        path: r.path.clone(),
                        request: SValue::from_core(&request),
                        answer: r.answer.as_ref().filter(|_| database).map(SValue::from_core),
                        file: None,
                        withheld: true,
                        // That it failed, and its kind, a secret only steered (S2 2i): kept. Why
                        // names what it asked by: withheld with it.
                        failed: r.failed.as_ref().map(|f| recorder::LoggedReadFailed { kind: f.kind.into(), why: taint::WITHHELD.into() }),
                    }
                }
                false => recorder::LoggedRead {
                    path: r.path.clone(),
                    request: SValue::from_core(&r.request),
                    // A file's text past the inline size is kept by its hash, not in the entry; a range's
                    // answer is its text (or the lines of it), kept with the range.
                    answer: r.answer.as_ref().filter(|_| r.file.as_ref().is_none_or(|f| f.inline && f.range.is_none())).map(SValue::from_core),
                    file: r.file.as_ref().map(|f| recorder::LoggedFile {
                        hash: f.hash.clone(),
                        size: f.size,
                        blob: f.blob.clone(),
                        range: f.range.as_ref().map(|g| recorder::LoggedRange {
                            start: g.start,
                            end: g.end,
                            text: g.text.clone(),
                            before: ranges::hex(&g.before),
                            after: ranges::hex(&g.after),
                            proof: g.proof.iter().map(|cv| ranges::hex(cv)).collect(),
                        }),
                    }),
                    withheld: false,
                    failed: r.failed.as_ref().map(|f| recorder::LoggedReadFailed { kind: f.kind.into(), why: f.why.clone() }),
                },
            })
            .collect(),
    }
}

impl FiredRun {
    /// Whether its record withholds its output `port` whole: it may be computed from a secret,
    /// and the record doesn't mark every value the run computed from one (`recorder::Born`).
    /// Where it does, the output is kept, and redacted of those values as of a secret's
    /// (`Redactor::born`).
    pub(crate) fn withholds_output(&self, port: usize) -> bool {
        !self.born.whole && self.secret_fed.derives_output(port)
    }

    /// [`FiredRun::withholds_output`], for what an effect with `capability` carries.
    pub(crate) fn withholds_effect(&self, capability: &Capability) -> bool {
        !self.born.whole && self.secret_fed.derives_effect(capability)
    }

    /// Whether its record withholds what the read at `path` asked by and found: a secret may
    /// reach what it asks by (a key, a file's name, a range, a query's parameters), and the
    /// record doesn't mark every value the run computed from one. Where it does, the read is
    /// kept, redacted of those values.
    pub(crate) fn withholds_read(&self, path: &[u32]) -> bool {
        !self.born.whole && self.secret_fed.fed(path).carries()
    }

    /// [`FiredRun::withholds_output`], for what input `port` of the node at `path` was handed.
    pub(crate) fn withholds_input(&self, path: &[u32], port: usize) -> bool {
        !self.born.whole && self.secret_fed.input(path, port).is_derived()
    }

    /// No run at all: an unrouted request.
    pub(crate) fn nothing() -> FiredRun {
        FiredRun {
            outputs: vec![],
            performed: vec![],
            lines: vec![],
            skipped: vec![],
            timeline: vec![],
            rounds: vec![],
            stops: vec![],
            dropped: None,
            error: None,
            run_id: String::new(),
            unit: String::new(),
            nonce: String::new(),
            grant: String::new(),
            waiting: vec![],
            progress: vec![],
            start_state: None,
            reads: vec![],
            retries: 0,
            claims: vec![],
            saving: None,
            secret_fed: taint::SecretFed::default(),
            echoed: Echoed::default(),
            secrets: BTreeMap::new(),
            committed: BTreeMap::new(),
            answered: recorder::AnswerTokens::default(),
            born: recorder::Born::default(),
            state_after: None,
            commit: None,
            running: None,
            uncaught_at: None,
            limit: None,
        }
    }

    /// Whether its handler's uncaught failure (`uncaught_at`) is the secret's to hide: its message
    /// is computed from one (`throw new Error("bad " + k)`). Then its record says it in no run,
    /// failed or not: `uncaught` and the output both say [`taint::WITHHELD`] in every run of the
    /// handler, and its line isn't listed as failed. One a secret only decides (a step of it
    /// failing, fixed words; `if (test) throw new Error("no")`) is steered (S2 2i, the light way):
    /// listed as failed, with its reason, as `holon check` states it.
    pub(crate) fn uncaught_tied(&self) -> bool {
        self.uncaught_at.is_some_and(|port| self.secret_fed.derives_output(port))
    }

    /// Its handler's uncaught failure, `{name, message}`, where a line of it failed outside a
    /// `try` (S2, 2f): none for a route, whose respond answers it 500.
    pub(crate) fn uncaught(&self) -> Option<&Value> {
        self.uncaught_at.and_then(|port| self.outputs.get(port)).and_then(Option::as_ref)
    }

    /// What its record says of its uncaught failure: why it failed, `Name: message`, as a
    /// JavaScript runtime writes an uncaught error; [`taint::WITHHELD`] in every run where that is
    /// a secret's to say ([`FiredRun::uncaught_tied`]); none where it didn't fail.
    pub(crate) fn uncaught_said(&self) -> Option<String> {
        if self.uncaught_tied() {
            return Some(taint::WITHHELD.to_string());
        }
        self.uncaught().map(uncaught_words)
    }

    /// What its caller is told where it stopped at one of its limits: its record's words (`the
    /// run took more than 2000 steps in one round (max_steps)`), owner 2026-12-24 ("Yes, record's
    /// words"), instead of a handler that answered nothing. `error` is what its answer's checks
    /// took as its error (a secret it may not answer with comes first): the limit is said only
    /// where that is it. Said in every run: the words are the limit and the number the deployment
    /// set, and what a secret may decide, whether it ran out, isn't the secret's (the light way).
    pub(crate) fn limit_said(&self, error: Option<&str>) -> Option<&str> {
        self.limit.as_deref().filter(|l| error == Some(*l))
    }

    /// Whether a line of its handler failed outside a `try`, whatever its record says of it.
    pub(crate) fn failed_uncaught(&self) -> bool {
        self.uncaught().is_some()
    }

    /// How it ended, as its counts take it (`Deployment::count_run`): `ended` as its record says,
    /// and a failure outside a `try` its record withholds counted too.
    pub(crate) fn counted(&self, ended: recorder::Ending) -> recorder::Ending {
        recorder::Ending { uncaught: ended.uncaught || self.failed_uncaught(), ..ended }
    }
}

/// A failure as a JavaScript runtime writes an uncaught one: `Name: message`, or the name alone
/// for an empty message (`throw new Error()`).
pub(crate) fn uncaught_words(failure: &Value) -> String {
    let text = |k: &str| match failure {
        Value::Record(r) => match r.get(k) {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let (name, message) = (text("name"), text("message"));
    let name = if name.is_empty() { "Error".to_string() } else { name };
    if message.is_empty() { name } else { format!("{name}: {message}") }
}

pub(crate) fn started_now() -> (u64, std::time::Instant) {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    (ms, std::time::Instant::now())
}

/// The commit's checks made cheaper in step 2 (docs/L4s/interpreter-path-L4.md): each gives what
/// the work it replaces gave.
#[cfg(test)]
mod commit_checks {
    use super::*;

    /// Guards: the databases guide counts a contended run's tries as this code does:
    /// `OPTIMISTIC_ATTEMPTS`, then once more holding the lock.
    /// Why: the guide said the run runs again "four times", one try more than the code makes
    /// (audit R49).
    #[test]
    fn the_databases_guide_counts_a_runs_tries() {
        const WORDS: [&str; 11] = ["no", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/manual/guides/databases.md");
        let guide = std::fs::read_to_string(path).unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
        let said = format!("({} tries in all, then once more holding the database", WORDS[OPTIMISTIC_ATTEMPTS as usize]);
        assert!(guide.contains(&said), "docs/manual/guides/databases.md should say \"{said}\"");
    }

    fn state_of(pairs: &[(&str, f64)]) -> State {
        State::from_values(pairs.iter().map(|(k, v)| (k.to_string(), Value::Number(*v))).collect()).unwrap()
    }

    /// `changed_from` says what comparing the two states' snapshot hashes says.
    #[test]
    fn a_state_changed_exactly_when_its_snapshot_hash_moved() {
        let states = [
            state_of(&[]),
            state_of(&[("a", 1.0)]),
            state_of(&[("a", 2.0)]),
            state_of(&[("b", 1.0)]),
            state_of(&[("a", 1.0), ("b", 1.0)]),
            state_of(&[("a", 1.0), ("b", 2.0)]),
            state_of(&[("a", 2.0), ("b", 1.0)]),
        ];
        for x in &states {
            for y in &states {
                let by_hash = crate::restore::snapshot_hash(x).unwrap() != crate::restore::snapshot_hash(y).unwrap();
                assert_eq!(changed_from(x, y), by_hash, "{:?} → {:?}", x.values(), y.values());
            }
        }
    }

    /// A collection read whose collection's root is still the one it was read at isn't asked again,
    /// and comes out as asking again would have; one whose root moved is asked again, and holds
    /// only when its answer is still the same.
    #[test]
    fn a_collection_read_is_asked_again_only_when_its_root_moved() {
        let store = SharedStore::new(Box::new(MemStore::new()));
        let mut writer = store.clone();
        let put = |key: &str, value: &str| Value::Record(BTreeMap::from([("key".to_string(), Value::Text(key.into())), ("value".to_string(), Value::Text(value.into()))]));
        let mut start = State::new();
        collections::apply(&mut start, &mut writer, "notes", &put("a", "one")).unwrap();
        let grant: permissions::Grant = serde_json::from_value(serde_json::json!({
            "manifest": "", "items": ["CollectionRead(\"notes\")"], "requirements": {}, "granted_at": 0, "by": "deploy",
        }))
        .unwrap();
        let permit = Permit::new([0; 32], &grant, &Policy::parse("").unwrap());
        let request = Value::Record(BTreeMap::from([("collection".to_string(), Value::Text("notes".into())), ("get".to_string(), Value::Text("a".into()))]));
        let read = |answer: &str| collections::Read { path: vec![0], request: request.clone(), answer: Some(Value::Text(answer.into())), file: None, failed: None };
        let asked = |live: &State, r: &collections::Read| {
            let now = collections::Readable { store: store.clone(), roots: collections::roots(live), granted: permit.collections_read() };
            r.same_now(now.answer(&r.request))
        };
        let check = |live: &State, r: collections::Read| {
            let held = still_as_read(&start, live, std::slice::from_ref(&r), &permit, &store, None, false);
            assert_eq!(held, asked(live, &r), "the same as asking again");
            held
        };

        // The same root: held, as asking again holds it.
        assert!(check(&start.clone(), read("one")));
        // Another item changed: the root moved, it is asked again, and its answer still holds.
        let mut other = start.clone();
        collections::apply(&mut other, &mut writer, "notes", &put("b", "two")).unwrap();
        assert!(check(&other, read("one")));
        // Its item changed: asked again, and found changed.
        let mut changed = start.clone();
        collections::apply(&mut changed, &mut writer, "notes", &put("a", "uno")).unwrap();
        assert!(!check(&changed, read("one")));
        // Nothing read: held.
        assert!(still_as_read(&start, &changed, &[], &permit, &store, None, false));
    }

    /// A line made without walking the entry (`redacted_line`, nothing to mark and no `‹` in it) is
    /// the line redacting it first makes, and the entry is the one redaction leaves; with a `‹`
    /// anywhere, or something to mark, it is redacted.
    #[test]
    fn a_line_with_nothing_to_redact_is_the_redacted_line() {
        let text = |s: &str| Value::Text(s.into());
        let request = |body: &str| {
            Value::Record(BTreeMap::from([
                ("method".to_string(), text("GET")),
                ("headers".to_string(), Value::Record(BTreeMap::from([("x-b".to_string(), text("2")), ("x-a".to_string(), text("1"))]))),
                ("body".to_string(), text(body)),
            ]))
        };
        let entry_with = |body: &str, random: &[u8]| {
            let sourced = [(Capability::Clock, Value::Number(1.0)), (Capability::Random, Value::Bytes(random.to_vec()))];
            let mut e = run_entry("request", (0, std::time::Instant::now()), &sourced, &FiredRun::nothing());
            e.request = Some(SValue::from_core(&request(body)));
            e.response_body = Some(body.to_string());
            e.duration_ms = 0.0;
            e
        };
        let tokens = |pairs: &[(&str, &str)]| Redactor::tokens(&pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        // A run's random bytes as every run has them (none of `‹`), then bytes that hold a `‹`
        // where redaction would escape it: alone, as a mark, beside bytes that aren't UTF-8, and
        // `E2 80` cut short of one; and bytes holding a token, which only a filled redactor masks.
        let mut randoms: Vec<Vec<u8>> = vec![(0..32).collect(), vec![0xFF; 32], vec![], "tok-1".into()];
        randoms.extend(["‹", "‹token:paid›", "‹‹secret:x›"].map(|s| s.as_bytes().to_vec()));
        randoms.extend([vec![0xFF, 0xE2, 0x80, 0xB9, 0xC3], vec![0xE2, 0x80, 0xE2, 0x80, 0xB9], vec![0xE2, 0x80, 0xBA, 0xE2, 0x80]]);
        for body in ["plain", "with ‹ in it", "‹token:paid›", "‹‹secret:x›", "a {\"‹k\": 1}", ""] {
            for random in &randoms {
                for redactor in [tokens(&[]), tokens(&[("paid", "tok-1")])] {
                    let (mut fast, mut walked) = (entry_with(body, random), entry_with(body, random));
                    let line = redacted_line(&redactor, &mut fast);
                    redactor.entry(&mut walked);
                    let line_walked = recorder::Made::of(&walked);
                    assert_eq!(line.line(1, ""), line_walked.line(1, ""), "body {body:?}, bytes {random:?}");
                    // The entry the log keeps in memory too: as redaction leaves it.
                    assert_eq!(serde_json::to_value(&fast).unwrap(), serde_json::to_value(&walked).unwrap(), "body {body:?}, bytes {random:?}");
                }
            }
        }
    }

    #[test]
    fn a_run_whose_bytes_hold_no_mark_makes_its_line_once() {
        // Every run's entry holds its random bytes; with nothing to mark, those alone don't make
        // the line twice: the shortcut takes it when no byte run holds `‹`, and only then.
        let entry = |random: &[u8], payload: Option<SValue>| {
            let sourced = [(Capability::Random, Value::Bytes(random.to_vec()))];
            let mut e = run_entry("request", (0, std::time::Instant::now()), &sourced, &FiredRun::nothing());
            e.request = payload;
            e
        };
        let nested = |b: &[u8]| SValue::List(vec![SValue::Record(vec![("k".into(), SValue::Bytes(b.to_vec()))])]);
        for (random, payload, holds) in [
            (&[1u8, 2, 3][..], None, false),
            (&[0xE2, 0x80][..], None, false),
            (&[0xE2, 0x80, 0xBA][..], None, false),
            ("‹".as_bytes(), None, true),
            (&[0xFF, 0xE2, 0x80, 0xB9][..], None, true),
            (&[1u8][..], Some(nested(b"plain")), false),
            (&[1u8][..], Some(nested("a‹b".as_bytes())), true),
        ] {
            let mut e = entry(random, payload);
            let made = recorder::Made::of(&e);
            assert_eq!(e.bytes_hold_a_mark(), holds, "{random:?}");
            assert_eq!(made.may_hold_a_mark(&mut e), holds, "{random:?}");
        }
    }

    /// A store that fails every read while `failing` is set.
    struct Flaky {
        inner: MemStore,
        failing: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Store for Flaky {
        fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError> {
            self.inner.put(unit)
        }
        fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
            self.inner.get(key)
        }
        fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError> {
            self.inner.put_value(value)
        }
        fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(StoreError::Io(std::io::Error::other("the disk is away")));
            }
            self.inner.get_value(key)
        }
    }

    /// The store failing as a run commits: a run whose collection didn't move commits on what it
    /// read, where asking again would have failed and sent it round again for nothing; a run whose
    /// collection moved is asked again as before, and a read that fails then counts as changed,
    /// so it runs again, whether or not its item changed. Once the store is back, a moved root
    /// whose item is unchanged holds.
    #[test]
    fn a_store_failing_at_the_commit_check_fails_only_a_run_whose_collection_moved() {
        let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // In memory: the store keeps no values beside it, so a failing read fails.
        let store = SharedStore::new(Box::new(Flaky { inner: MemStore::new(), failing: Arc::clone(&failing) }));
        let mut writer = store.clone();
        let put = |key: &str, value: &str| Value::Record(BTreeMap::from([("key".to_string(), Value::Text(key.into())), ("value".to_string(), Value::Text(value.into()))]));
        let mut start = State::new();
        collections::apply(&mut start, &mut writer, "notes", &put("a", "one")).unwrap();
        let mut moved = start.clone();
        collections::apply(&mut moved, &mut writer, "notes", &put("b", "two")).unwrap();
        let mut changed = start.clone();
        collections::apply(&mut changed, &mut writer, "notes", &put("a", "uno")).unwrap();
        let grant: permissions::Grant = serde_json::from_value(serde_json::json!({
            "manifest": "", "items": ["CollectionRead(\"notes\")"], "requirements": {}, "granted_at": 0, "by": "deploy",
        }))
        .unwrap();
        let permit = Permit::new([0; 32], &grant, &Policy::parse("").unwrap());
        let request = Value::Record(BTreeMap::from([("collection".to_string(), Value::Text("notes".into())), ("get".to_string(), Value::Text("a".into()))]));
        // What the run read, at its start, while the store answered.
        let answer = collections::Readable { store: store.clone(), roots: collections::roots(&start), granted: permit.collections_read() }.answer(&request).unwrap();
        assert_eq!(answer, Some(Value::Text("one".into())));
        let reads = [collections::Read { path: vec![0], request: request.clone(), answer, file: None, failed: None }];
        let held = |live: &State| still_as_read(&start, live, &reads, &permit, &store, None, false);

        failing.store(true, std::sync::atomic::Ordering::SeqCst);
        let asked_again = collections::Readable { store: store.clone(), roots: collections::roots(&start), granted: permit.collections_read() }.answer(&request).map_err(|e| e.kind);
        assert_eq!(asked_again, Err("io"), "the store fails: asking again fails, by the disk or the store");
        assert!(held(&start.clone()), "its collection didn't move: it commits on what it read");
        assert!(!held(&moved), "its collection moved: asked again, the failed read counts as changed");
        assert!(!held(&changed), "its item changed: it runs again");

        failing.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(held(&moved), "the store back: the moved root still holds its item");
        assert!(!held(&changed));
    }

    /// A store that takes nothing new: a full disk.
    struct Full(MemStore);

    impl Store for Full {
        fn put(&mut self, _: &Unit) -> Result<Hash, StoreError> {
            Err(StoreError::Io(std::io::Error::other("the disk is full")))
        }
        fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
            self.0.get(key)
        }
        fn put_value(&mut self, _: &Value) -> Result<Hash, StoreError> {
            Err(StoreError::Io(std::io::Error::other("the disk is full")))
        }
        fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
            self.0.get_value(key)
        }
    }

    /// A run's writes land, or it fails and says what didn't: its state's writes all together or
    /// none of them, wherever the one that can't land is among them (a value no state holds, a
    /// put a collection can't take, a store that takes nothing), and the state it changed kept
    /// on disk or the run fails (a head that can't be written, a store that takes nothing). A run
    /// that changed nothing fails for neither.
    ///
    /// Guards: `commit` and `keep_state`, the last step of every run with a state.
    /// Why: each only printed what didn't land: a run was answered as done with half its state
    /// written, or with a state the server starts again without.
    /// If it fails: a caller is told a write landed that didn't, or that is gone at the next start,
    /// and a deployment's state holds part of one run.
    #[test]
    fn a_runs_writes_land_or_it_fails_and_its_state_is_all_or_none() {
        let memory = || SharedStore::new(Box::new(MemStore::new()));
        let full = || SharedStore::new(Box::new(Full(MemStore::new())));
        let put = |key: &str, value: Value| Value::Record(BTreeMap::from([("key".to_string(), Value::Text(key.into())), ("value".to_string(), value)]));
        let effect = Value::Effect { sink: "egress".into(), payload: Box::new(Value::Text("x".into())) };
        let deep = (0..300).fold(Value::Number(1.0), |v, _| Value::List(vec![v]));
        let start = state_of(&[("a", 1.0)]);
        let hash = |s: &State| crate::restore::snapshot_hash(s).unwrap();
        let goods = vec![
            (Capability::StateWrite("a".into()), Value::Number(2.0)),
            (Capability::StateWrite("b".into()), Value::Text("two".into())),
            (Capability::CollectionWrite("notes".into()), put("k", Value::Text("v".into()))),
        ];
        let land = |performed: &[(Capability, Value)], store: &SharedStore| {
            let mut live = start.clone();
            let failed = commit(&mut live, store, folders::stage(None, performed), performed, &mut recorder::LoggedSaving::default());
            (live, failed)
        };

        let (live, failed) = land(&goods, &memory());
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!((live.get("a"), live.get("b")), (Some(&Value::Number(2.0)), Some(&Value::Text("two".into()))));
        assert!(collections::roots(&live).contains_key("notes"));

        let bads = [
            ("an effect in a state key", (Capability::StateWrite("e".into()), effect.clone())),
            ("a value nested past what a load reads back", (Capability::StateWrite("e".into()), deep)),
            ("a put with no value", (Capability::CollectionWrite("notes".into()), Value::Record(BTreeMap::from([("key".to_string(), Value::Text("k2".into()))])))),
            ("an effect put in a collection", (Capability::CollectionWrite("notes".into()), put("k2", effect))),
            ("neither a put nor a delete", (Capability::CollectionWrite("notes".into()), Value::Number(1.0))),
        ];
        for (what, bad) in bads {
            for at in 0..=goods.len() {
                let mut performed = goods.clone();
                performed.insert(at, bad.clone());
                let (live, failed) = land(&performed, &memory());
                assert!(failed.len() == 1 && failed[0].0 == Unwritten::State && failed[0].1.contains("none of its state's writes landed"), "{what}, at {at}: {failed:?}");
                assert_eq!(hash(&live), hash(&start), "{what}, at {at}: the state as it was");
            }
        }
        let (live, failed) = land(&goods, &full());
        assert!(failed.len() == 1 && failed[0].0 == Unwritten::State && failed[0].1.contains("none of its state's writes landed"), "a full store: {failed:?}");
        assert_eq!(hash(&live), hash(&start), "a full store: the state as it was");

        // Keeping the state it left: its head, a file, or a folder in the way of one.
        let dir = std::env::temp_dir().join(format!("holon-keep-{}-{}", std::process::id(), rand::random::<u32>()));
        let (writable, blocked) = (dir.join("ok").join("head"), dir.join("blocked"));
        std::fs::create_dir_all(&blocked).unwrap();
        let changed = state_of(&[("a", 2.0)]);
        for (head, store, live, fails) in [
            (&writable, memory(), &changed, false),
            (&blocked, memory(), &changed, true),
            (&writable, full(), &changed, true),
            (&blocked, memory(), &start, false),
            (&writable, full(), &start, false),
        ] {
            let cell = claims::StateCell::kept_at(live.clone(), Some(head.clone()));
            let mut run = FiredRun::nothing();
            run.start_state = Some(start.clone());
            keep_state(&cell, &mut run, live, &store, false);
            let said = run.error.clone().unwrap_or_default();
            assert_eq!(said.starts_with(STATE_WRITE_FAILED) && said.contains("the state it left"), fails, "{head:?}, changed: {}: {said:?}", !std::ptr::eq(live, &start));
            if !fails && std::ptr::eq(live, &changed) {
                assert_eq!(crate::persist::read_state_head(head).ok().flatten(), run.state_after, "its head names the snapshot it left");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A store whose puts fail while `.1` is set: a disk full for a while.
    struct FullAWhile(MemStore, Arc<std::sync::atomic::AtomicBool>);

    impl Store for FullAWhile {
        fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError> {
            self.0.put(unit)
        }
        fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
            self.0.get(key)
        }
        fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError> {
            if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(StoreError::Io(std::io::Error::other("the disk is full")));
            }
            self.0.put_value(value)
        }
        fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
            self.0.get_value(key)
        }
    }

    /// **Guards:** `StateCell::save`, which every run's commit keeps its state by: the values it
    /// puts, and the head after.
    ///
    /// **Why:** a snapshot put only the values that differ from the state its run began with,
    /// taking the rest to be in the store. A run whose save failed leaves its state in place with
    /// a value never put; the next run, begun from that state, changes another key, and its head
    /// names the value the store doesn't have.
    ///
    /// **If it fails:** the server refuses to start (a deployment's state head names a value the
    /// store doesn't have), after nothing worse than a disk full for a moment.
    #[test]
    fn the_state_a_head_names_loads_whatever_saves_failed_before_it() {
        // A key written, another, the first again, and back to a value it had.
        let steps = [("a", 1.0), ("b", 2.0), ("a", 3.0), ("b", 4.0), ("a", 1.0)];
        let dir = std::env::temp_dir().join(format!("holon-saves-{}-{}", std::process::id(), rand::random::<u32>()));
        for failing in 0..1u32 << steps.len() {
            let full = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let store = SharedStore::new(Box::new(FullAWhile(MemStore::new(), Arc::clone(&full))));
            let head = dir.join(format!("{failing}")).join("head");
            let cell = claims::StateCell::kept_at(State::new(), Some(head.clone()));
            let mut live = State::new();
            for (i, (key, value)) in steps.into_iter().enumerate() {
                let start = live.clone();
                live.insert(key.into(), Value::Number(value)).unwrap();
                full.store(failing >> i & 1 == 1, std::sync::atomic::Ordering::SeqCst);
                let mut run = FiredRun::nothing();
                run.start_state = Some(start);
                keep_state(&cell, &mut run, &live, &store, false);
                full.store(false, std::sync::atomic::Ordering::SeqCst);
                let Ok(Some(hex)) = crate::persist::read_state_head(&head) else { continue };
                let loaded = crate::restore::load_snapshot(&hex, &store).unwrap_or_else(|e| panic!("failing {failing:05b}, after step {i}: the head doesn't load: {e}"));
                if run.error.is_none() {
                    assert_eq!(crate::restore::snapshot_hash(&loaded), crate::restore::snapshot_hash(&live), "failing {failing:05b}, step {i}: the head names the state it left");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
