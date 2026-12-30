//! # holon-host — the imperative shell (deploy-mode firing + state)
//!
//! **Marks:** docs/engineering/components/holon-host.md#5
//!
//! The first and only impurity. `holon-core` settles a graph to a *request* (Fork B: a
//! sink purely constructs its payload, so the request is ordinary output data); this
//! crate **performs** it. The crate dependency `holon-host → holon-core` (never the
//! reverse) *is* the purity boundary — `holon-core` carries no IO, async, or network
//! dependency, ever. The only impure function in the system is `Host::perform`.
//!
//! Deploy firing is **eager**: `eval` returns the settled value before anything is
//! performed, so no sink ever acts on a mid-propagation transient. For an acyclic graph
//! the fixed point is one `eval` pass, so each effect is performed once with its
//! committed payload.
//!
//! [`StateHost`] adds the fenced state cell (`P2.6.1`, keyed — see the
//! keyed-state-capability L4): its storage is the `Model`, now a `BTreeMap<String, Value>`
//! rather than one anonymous slot; a `store_read` sources one key, a `store_write` (a
//! Fork-B sink, capability `StateWrite`) commits to one key. The feedback that looked
//! like a graph cycle is broken by storage *between rounds* — no `validate` change, no
//! `eval` change.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Counts the bytes each thread holds in this crate's tests, as the server does, so a test of a
/// round's memory budget sees what the round holds.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: holon_core::memory::Counting<std::alloc::System> = holon_core::memory::Counting(std::alloc::System);

pub mod collection;
pub mod journal;
pub mod packs;
mod rounds;
mod state;
pub use rounds::{run_rounds, run_rounds_stopping, Claim, Exchange, Keys, Limit, Limits, NoWaits, Performer, Recorded, Round, RunError, RunOutcome, Stop, StopAt, Waiting, Waits, Whole, HELD_BACK, STEP_BUDGET};
pub use state::{InsertError, LoadError, State};

use holon_core::{
    capabilities, capabilities_of, child_refs, decode_preimage, decode_value, design_eval, encode_preimage, encode_value,
    eval, eval_observed, hash_value,
    entry_key, hash_unit, memo_key, refork, verify_entry, adoption_counts, CacheEntry,
    MapResolver, NoObserver, Observer, Refork, Capability, DecodeError, EncodeError, Hash, Param, Resolver,
    Unit, UnitBody, Value,
};

/// The platform: the one place IO happens. A real host sends the mail / writes the file
/// / stores the value; a test host records. `holon-core` never sees this trait.
pub trait Host {
    /// Perform one settled request — the **only** impure operation in the system.
    fn perform(&mut self, capability: Capability, payload: &Value);
}

/// Deploy-mode firing: settle the graph (core — the one decider), then perform the
/// effect(s) its output *carries* (host — the only impurity). `eval` is *called*, never
/// re-implemented (`I5`). Under representation **B** an output is a self-describing
/// `Effect { sink, payload }`, so performance is driven by the **output** (what actually
/// reached the boundary), not the manifest — the manifest stays the trust disclosure.
///
/// Calls core's `eval` directly now, returning its own `Vec<Option<Value>>` unchanged — no
/// longer narrowed through `eval_one`. That narrowing was named, when it was written, as
/// deliberately deferred rather than permanent: "not the multi-output data-composite case
/// P4.7 exists for" — a scoping choice made before a real need for it existed, not a ruling
/// against it. The need since showed up concretely: a deployed flow that produces a genuine
/// data response *and* performs a genuine side effect are two separate things, and forcing
/// them into one artificial `list(...)` just to satisfy a single-output requirement doesn't
/// just add an unrelated wiring step — the settled value it produces redundantly echoes the
/// effect inside what's supposed to be the plain answer, since `perform_effects` reads a
/// value without removing anything from it. `perform_effects` is called once per output slot
/// (skipping any that settled to `None`), so a genuinely multi-output root now performs
/// every effect any of its outputs carries — not fewer, not more, and never a silent pick of
/// just one, which `eval_one` refused for the identical reason.
pub fn fire(root: &Unit, inputs: &[Option<Value>], resolver: &impl Resolver, host: &mut impl Host) -> Vec<Option<Value>> {
    fire_observed(root, inputs, resolver, host, &mut NoObserver)
}

/// [`fire`], reporting each composite child's evaluation to `observer` (core's `eval_observed`):
/// how the server times every step of a run for the flow log.
pub fn fire_observed(
    root: &Unit,
    inputs: &[Option<Value>],
    resolver: &impl Resolver,
    host: &mut impl Host,
    observer: &mut impl Observer,
) -> Vec<Option<Value>> {
    let outputs = eval_observed(root, inputs, resolver, observer).into_vec();
    for output in outputs.iter().flatten() {
        perform_effects(output, host);
    }
    outputs
}

/// Parse a settled `Effect`'s `sink` string back into `(primitive name, synthetic params)` —
/// the exact inverse of how `primitives.rs`'s `store_write` arm encodes its own `"key"` param
/// into the sink string (`"store_write:var1"`), since the leaf's real params don't survive
/// evaluation into the output value — this string is the only thing that does. A bare name
/// with no `:` (every non-keyed sink — `egress`, and `store_write` itself before this feature
/// existed) parses as itself with no params, unchanged from before. Reused by
/// `capabilities_of` below rather than adding a second function that answers a similar
/// question a different way.
fn parse_sink(sink: &str, payload: &Value) -> (String, Vec<Param>) {
    match sink.split_once(':') {
        // A collection's writes name the collection, a folder's the folder; a state write, its key.
        Some((name, collection)) if name.starts_with("collection_") => {
            (name.to_string(), vec![Param::frozen("collection", collection)])
        }
        Some((name, folder)) if name.starts_with("file_") => (name.to_string(), vec![Param::frozen("folder", folder)]),
        // A document database's write names the database; its collection and templates are the
        // payload's, as the leaf built it (`{update: <collection>, filter, change, …}`).
        Some((name, database)) if matches!(name, "db_insert" | "db_update" | "db_delete") => {
            let Value::Record(write) = payload else { return (name.to_string(), Vec::new()) };
            let text = |k: &str| match write.get(k) {
                Some(Value::Text(t)) => t.as_str(),
                _ => "",
            };
            let mut params = vec![Param::frozen("database", database), Param::frozen("collection", text(name.trim_start_matches("db_")))];
            for (param, field) in [("document", "document"), ("filter", "filter"), ("update", "change")] {
                if write.contains_key(field) {
                    params.push(Param::frozen(param, text(field)));
                }
            }
            if let Some(Value::Number(n)) = write.get("expect") {
                params.push(Param::frozen("expect", n.to_string()));
            }
            (name.to_string(), params)
        }
        // A database's write names the database; the tables are its statement's, which the
        // payload carries as the leaf built it.
        Some((name, database)) if name.starts_with("db_") => {
            let sql = match payload {
                Value::Record(exec) => match exec.get("sql") {
                    Some(Value::Text(sql)) => sql.as_str(),
                    _ => "",
                },
                _ => "",
            };
            (name.to_string(), vec![Param::frozen("database", database), Param::frozen("sql", sql)])
        }
        Some((name, channel)) if name.starts_with("channel_") => (name.to_string(), vec![Param::frozen("channel", channel)]),
        // A mail names the mail resource; its recipients are the payload's, held to the grant by
        // the host as it sends.
        Some((name, mail)) if name == "mail_send" => (name.to_string(), vec![Param::frozen("mail", mail)]),
        Some((name, queue)) if name == "queue_send" => (name.to_string(), vec![Param::frozen("queue", queue)]),
        Some((name, level)) if name == "log" => (name.to_string(), vec![Param::frozen("level", level)]),
        Some((name, key)) => (name.to_string(), vec![Param::frozen("key", key)]),
        None => (sink.to_string(), Vec::new()),
    }
}

/// Perform the effect(s) a settled output carries. A single `Effect`, or a `List` of them
/// (and nested lists) — the **computed fan-out**: `map(egress, xs)` yields a `List[Effect]`,
/// performed in order. Pure data carries nothing. The capability is *derived* from the sink's
/// name (and, for keyed sinks, the key `parse_sink` recovers from that same string), so the
/// `Host` trait is unchanged and a graph can only perform a capability it structurally
/// declares — the effect was constructed by a leaf that has it. A server also walks a waiting
/// run's settled outputs with it, to find the packs that didn't wait (its progress).
pub fn perform_effects(value: &Value, host: &mut impl Host) {
    match value {
        Value::Effect { sink, payload } => {
            let (name, params) = parse_sink(sink, payload);
            if let Some(caps) = capabilities_of(&name, &params) {
                for cap in caps.iter() {
                    if !cap.is_sourced() {
                        host.perform(cap, payload);
                    }
                }
            }
        }
        Value::List(items) => {
            for item in items {
                perform_effects(item, host); // flatten lists of effects (and nested lists)
            }
        }
        _ => {} // pure data at the root carries nothing to perform
    }
}

// ── Drive: source the world (and state) at sourced leaves ──────────────────────────

/// Fire a graph with its **sourced** inputs supplied: each `(capability, value)` injects
/// `value` at every leaf carrying that sourced capability — `Clock`, ingress, `StateRead(key)`,
/// … This is the one entry every mode funnels through; a leaf with no pure `compute` (a
/// driver, a state read) gets its value here, or — if unsupplied — evaluates to nothing
/// (deploy's honest asymmetry with design mode, which substitutes a default).
pub fn fire_sourced(
    root: &Unit,
    sourced: &[(Capability, Value)],
    real: &impl Resolver,
    host: &mut impl Host,
) -> Vec<Option<Value>> {
    fire_sourced_with(root, &[], sourced, real, host)
}

/// [`fire_sourced`] for a root that also takes inputs: an endpoint, whose one input is the
/// request record.
pub fn fire_sourced_with(
    root: &Unit,
    inputs: &[Option<Value>],
    sourced: &[(Capability, Value)],
    real: &impl Resolver,
    host: &mut impl Host,
) -> Vec<Option<Value>> {
    fire_sourced_observed(root, inputs, sourced, real, host, &mut NoObserver)
}

/// [`fire_sourced_with`], reporting each composite child's evaluation to `observer`.
pub fn fire_sourced_observed(
    root: &Unit,
    inputs: &[Option<Value>],
    sourced: &[(Capability, Value)],
    real: &impl Resolver,
    host: &mut impl Host,
    observer: &mut impl Observer,
) -> Vec<Option<Value>> {
    let resolver = SourcedResolver::new(sourced, real);
    fire_observed(root, inputs, &resolver, host, observer)
}

/// The two firing modes the host offers over one graph. The **core never learns about them** —
/// both call the same `eval`; the mode only chooses what the resolver injects and whether effects
/// are performed.
pub enum Mode {
    /// Drivers substituted by mocks — the whole graph goes pure, so the run is deterministic,
    /// replayable, and **performs nothing**. A safe preview: a sink still *constructs* its request
    /// (visible in the settled output), but no effect is ever performed.
    Design,
    /// Drivers sourced from the world, effects **performed** for real.
    Deploy,
}

/// Run a graph in `Design` (mocked, performs nothing) or `Deploy` (real, performs), returning the
/// settled output(s) either way. Design substitutes mocks at resolve time (`design_eval`); deploy
/// supplies real sourced values (`fire_sourced`) — the same `eval` underneath both, and now the
/// same multi-output shape underneath both too.
pub fn run(
    mode: Mode,
    graph: &Unit,
    drivers: &[(Capability, Value)],
    real: &impl Resolver,
    host: &mut impl Host,
) -> Vec<Option<Value>> {
    match mode {
        Mode::Design => design_eval(graph, &[], real), // host untouched — nothing performed
        Mode::Deploy => fire_sourced(graph, drivers, real, host),
    }
}

// ── State: keyed cells threaded across rounds (P2.6.1, keyed) ──────────────────────

/// A host that threads keyed state across firing rounds. Storage is the `Model`: a
/// `store_read(key)` sources that key's round-start snapshot, a `store_write(key)` commits
/// a new value at that key, applied at the end of the round — Elm's `update(old) → (new,
/// cmds)`, atomically, now per-key rather than for one anonymous cell.
///
/// Every round snapshots **every** key currently in storage into the sourced set, whether or
/// not the fired graph actually reads all of them — harmless (`SourcedResolver` only hands a
/// leaf the value of its own key), and far simpler than pre-deriving which keys a
/// given graph touches before firing it.
pub struct StateHost {
    storage: BTreeMap<String, Value>,
    pending: Vec<(Capability, Value)>,
}

impl StateHost {
    pub fn new(initial: BTreeMap<String, Value>) -> Self {
        StateHost { storage: initial, pending: Vec::new() }
    }

    pub fn storage(&self) -> &BTreeMap<String, Value> {
        &self.storage
    }

    /// One firing round: source every keyed `StateRead` from storage (internal, threaded) and
    /// the given `drivers` from the world (external, this event's inputs), fire, then apply
    /// every `StateWrite(key)` in what was performed back to that same key in storage. Reads
    /// see the round-start values; writes land at round-end and loop back. With `drivers`
    /// empty this is the pure state loop.
    pub fn round(&mut self, graph: &Unit, drivers: &[(Capability, Value)], real: &impl Resolver) {
        // Sourced inputs: every stored key (threaded), the world for the drivers. The resolver
        // injects both uniformly, matching each leaf's own key exactly; only `StateWrite` is
        // committed back below — drivers have no write-back.
        let mut sourced: Vec<(Capability, Value)> = self
            .storage
            .iter()
            .map(|(key, value)| (Capability::StateRead(key.clone()), value.clone()))
            .collect();
        sourced.extend_from_slice(drivers);
        self.pending.clear();
        fire_sourced(graph, &sourced, real, self);
        for (cap, payload) in std::mem::take(&mut self.pending) {
            if let Capability::StateWrite(key) = cap
                && is_storable(&payload)
            {
                self.storage.insert(key, payload); // the Model-out (loops back to next round's read)
            }
        }
    }
}

/// Whether `value` may be committed to a state cell. A cell holds data, never an effect
/// *request*: `store_write` is `Any`-typed, so `store_write(egress(x))` reaches the host with an
/// `Effect` as its payload, and committing it would put a request into storage that no later
/// round can source back. Recursive — an effect nested in a list or sum is no more data. The one
/// rule both stores apply: `StateHost::round` here, and [`State`], whose every write and load
/// refuses what isn't data.
pub fn is_storable(value: &Value) -> bool {
    match value {
        Value::Effect { .. } => false,
        Value::List(xs) => xs.iter().all(is_storable),
        Value::Sum { payload, .. } => is_storable(payload),
        Value::Record(fields) => fields.values().all(is_storable),
        Value::Number(_) | Value::Boolean(_) | Value::Text(_) | Value::Bytes(_) => true,
    }
}

impl Host for StateHost {
    fn perform(&mut self, capability: Capability, payload: &Value) {
        self.pending.push((capability, payload.clone()));
    }
}

/// A resolver that supplies a host's value at every **sourced** leaf (`holon_core::SOURCED`:
/// `store_read`, `clock`, `secret`, …), which the leaf produces as it is (`Resolver::sourced`);
/// every unit it hands out is the real resolver's, so a composite keeps its children whatever the
/// run reads. Matching is by full `Capability` equality, which — now that `StateRead`/`StateWrite`
/// carry a key — already does correct per-key routing with no new logic: two leaves reading
/// different keys derive different `Capability` values (via `capabilities_of` reading each leaf's
/// own `params`), so a leaf only ever matches a sourced entry for its *own* key. Performed leaves
/// (sinks, `store_write`) are never sourced, so the effect manifest is intact.
struct SourcedResolver<'a, R: Resolver> {
    /// Each sourced value, and whether it is data ([`is_storable`]), found the first time a leaf
    /// reads it, or known from the start.
    sourced: Vec<(&'a Capability, &'a Value, OnceCell<bool>)>,
    real: &'a R,
}

impl<'a, R: Resolver> SourcedResolver<'a, R> {
    fn new(sourced: &'a [(Capability, Value)], real: &'a R) -> Self {
        SourcedResolver { sourced: sourced.iter().map(|(cap, value)| (cap, value, OnceCell::new())).collect(), real }
    }

    /// Values held elsewhere and known to be data (a run's: a [`State`] holds nothing else), lent
    /// as they are, and never looked at.
    fn lent(sourced: impl IntoIterator<Item = (&'a Capability, &'a Value)>, real: &'a R) -> Self {
        SourcedResolver { sourced: sourced.into_iter().map(|(cap, value)| (cap, value, OnceCell::from(true))).collect(), real }
    }
}

impl<R: Resolver> Resolver for SourcedResolver<'_, R> {
    fn resolve(&self, hash: &Hash) -> Option<&Unit> {
        self.real.resolve(hash)
    }

    fn shape(&self, unit: &holon_core::Unit) -> Option<&holon_core::Shape> {
        self.real.shape(unit)
    }

    fn resolved(&self, unit: &holon_core::Unit) -> Option<&holon_core::Resolved> {
        self.real.resolved(unit)
    }

    /// The value for `unit`'s capability. One that isn't data (an `Effect`, which a caller's
    /// storage may hold: see `is_storable`) isn't handed out, which is the seam `fire_sourced`'s
    /// doc already names for an unsupplied capability: "evaluates to nothing", never a request a
    /// read could carry to the output and have performed.
    fn sourced(&self, unit: &Unit) -> Option<&Value> {
        let UnitBody::Primitive { name } = &unit.body else { return None };
        let caps: Vec<Capability> = capabilities_of(name, &unit.params)?.iter().collect();
        self.sourced
            .iter()
            .filter(|(cap, ..)| caps.contains(cap))
            .find(|(_, value, data)| *data.get_or_init(|| is_storable(value)))
            .map(|(_, value, _)| *value)
    }

    fn run_module(&self, bytes: &[u8], limits: &holon_core::ModuleLimits, inputs: &[Option<Value>]) -> holon_core::ModuleRun {
        self.real.run_module(bytes, limits, inputs)
    }
}

// ── P3.8.1 · Content-addressed store (local CAS) ─────────────────────────────
//
// Where units live, keyed by their 32-byte hash. A `Store` is **not** a
// `Resolver`: a `Resolver` hands out `&Unit` for the in-memory eval hot path,
// whereas a store persists and returns *owned* units — so evaluation never
// reaches for disk (IO stays out of the core). The stored bytes are exactly the
// hash preimage (`encode_preimage`), so verify-on-read is pure content-
// addressing: decode the blob, re-hash the decoded unit, and refuse it unless it
// equals the key it was filed under. No `blake3` in the host; the proof is the
// hash itself.

/// What can go wrong putting or getting a unit. Holds an `io::Error`, so it is
/// deliberately not `PartialEq` — match on the variant.
pub enum StoreError {
    /// Disk IO failed.
    Io(io::Error),
    /// The unit could not be encoded (a field over the 32-bit budget).
    Encode(EncodeError),
    /// The stored bytes are not a well-formed preimage.
    Decode(DecodeError),
    /// The blob's bytes do not hash to the key it was filed under — corruption,
    /// tampering, or a key/blob mismatch. The store refuses it.
    Corrupt { key: Hash, actual: Hash },
}

/// Written by hand: an `Io` is said as its io::Error's Display, so a `{e:?}` of a store error
/// says what the store's [`AtRest::failed`] made of the disk's error and no more (a server's:
/// what whoever asked may be told; holon's StoreKeys, audit R87), never the io::Error's inside.
impl std::fmt::Debug for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "{e}"),
            StoreError::Encode(e) => f.debug_tuple("Encode").field(e).finish(),
            StoreError::Decode(e) => f.debug_tuple("Decode").field(e).finish(),
            StoreError::Corrupt { key, actual } => f.debug_struct("Corrupt").field("key", key).field("actual", actual).finish(),
        }
    }
}

/// A content-addressed store: persist a unit by its hash, fetch it back by that
/// hash. Implementations differ only in the byte backend (memory, disk, and
/// later a networked CAS, `P3.8.2`); the encode / key / verify / decode path is
/// shared, so the content-addressing guarantee is identical across all of them.
///
/// Values are stored the same way, by their content hash (`holon_core::hash_value`), kept apart
/// from units: a deployment's state and its session snapshots hold value hashes, so a value
/// shared by several snapshots is stored once.
pub trait Store {
    /// Persist `unit`; returns the hash it is filed under (its identity). Storing a unit that is
    /// already there, and reads back as itself, is a no-op; one stored damaged is stored again,
    /// and an error if it still doesn't read back.
    fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError>;
    /// Fetch the unit filed under `key`. `Ok(None)` if absent; `Err(Corrupt)` if
    /// the stored bytes do not hash to `key`.
    fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError>;
    /// Persist `value`; returns its content hash. Storing a value that is already there is a
    /// no-op.
    fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError>;
    /// Fetch the value filed under `key`, verified against it like a unit.
    fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError>;
    /// Persist `value` as one of a run's: kept on disk only once `commit_batch` returns (until
    /// then a crash may lose it), so a run's values cost one sync together (journal.rs). A store
    /// with nothing to gain puts it as `put_value` does.
    fn put_value_batched(&mut self, value: &Value) -> Result<Hash, StoreError> {
        self.put_value(value)
    }
    /// Keep on disk every value put with `put_value_batched` so far: before anything durable names
    /// one of them.
    fn commit_batch(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
    /// Write what its journal has noted and close the segment being written, to be settled
    /// (`journal_settle`) with no lock held: quick, it syncs one file at most.
    fn close_journal(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
    /// What settles its journal's closed segments (journal.rs's `Settle`): none for a store with
    /// no journal.
    fn journal_settle(&self) -> Option<journal::Settle> {
        None
    }
    /// Write back what a crash left in its journal (`FileStore::write_back`): how many records;
    /// none for a store with no journal.
    fn write_back(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }
    /// Make the names of the units put so far last a power loss: what a caller of `put` asks once
    /// it has put what it puts (a deploy, its text's units), before it says they are stored. A
    /// put that writes a file syncs its folder itself; one that finds the file there doesn't, and
    /// a file read whole may have a name not yet made durable (its put's folder sync failed, or
    /// the process ended between its rename and that sync). Nothing to do where nothing is kept
    /// on disk.
    fn sync(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
}

/// A value's canonical bytes and its content hash.
fn encode_value_keyed(value: &Value) -> Result<(Hash, Vec<u8>), StoreError> {
    let bytes = encode_value(value).map_err(StoreError::Encode)?;
    Ok((hash_value(value).map_err(StoreError::Encode)?, bytes))
}

/// Decode a fetched value and verify it against its key: the bytes must hash to it.
fn decode_value_verified(key: &Hash, bytes: &[u8]) -> Result<Value, StoreError> {
    let value = decode_value(bytes).map_err(StoreError::Decode)?;
    let actual = hash_value(&value).map_err(StoreError::Encode)?;
    if &actual != key {
        return Err(StoreError::Corrupt { key: *key, actual });
    }
    Ok(value)
}

/// Encode a unit to its canonical bytes and the key they must be filed under.
fn encode_keyed(unit: &Unit) -> Result<(Hash, Vec<u8>), StoreError> {
    let bytes = encode_preimage(unit).map_err(StoreError::Encode)?;
    let key = hash_unit(unit).map_err(StoreError::Encode)?;
    Ok((key, bytes))
}

/// Decode a fetched blob and verify it against the key it was filed under — the
/// content-addressing guarantee: the bytes are trusted only because they hash to
/// their own name.
fn decode_verified(key: &Hash, bytes: &[u8]) -> Result<Unit, StoreError> {
    let unit = decode_preimage(bytes).map_err(StoreError::Decode)?;
    let actual = hash_unit(&unit).map_err(StoreError::Encode)?;
    if &actual != key {
        return Err(StoreError::Corrupt { key: *key, actual });
    }
    Ok(unit)
}

#[cfg(test)]
fn hex(key: &Hash) -> String {
    holon_core::hex(key)
}

/// In-memory content-addressed store. For tests and any in-process need; shares
/// the exact encode / verify / decode path with the on-disk store.
#[derive(Default)]
pub struct MemStore {
    blobs: BTreeMap<Hash, Vec<u8>>,
    values: BTreeMap<Hash, Vec<u8>>,
}

impl MemStore {
    pub fn new() -> Self {
        MemStore::default()
    }

    /// How many values it holds: what a test counts to see how much a write stored.
    pub fn value_count(&self) -> usize {
        self.values.len()
    }
}

impl Store for MemStore {
    fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError> {
        let (key, bytes) = encode_keyed(unit)?;
        self.blobs.insert(key, bytes);
        Ok(key)
    }
    fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
        match self.blobs.get(key) {
            Some(bytes) => decode_verified(key, bytes).map(Some),
            None => Ok(None),
        }
    }
    fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError> {
        let (key, bytes) = encode_value_keyed(value)?;
        self.values.entry(key).or_insert(bytes);
        Ok(key)
    }
    fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
        match self.values.get(key) {
            Some(bytes) => decode_value_verified(key, bytes).map(Some),
            None => Ok(None),
        }
    }
}

/// How the store keeps what it writes at rest (docs/L4s/at-rest-encryption-L4.md §5.4): each file
/// sealed for what it is, and named by a keyed hash of its content hash, so neither its bytes nor
/// its name tell what it holds (a guess at a small value can't be checked against the names).
/// The server's keyring implements it (holon's at_rest.rs); holon-host holds no keys. Inside, the
/// store still speaks hashes: a read opens the bytes, then checks them against the hash asked for.
pub trait AtRest: Send + Sync {
    /// `plain` sealed for `role`.
    fn seal(&self, role: &'static str, plain: &[u8]) -> io::Result<Vec<u8>>;
    /// Bytes sealed for `role`, opened: an error if they don't (changed, sealed for another role,
    /// or plain where sealed bytes belong).
    fn open(&self, role: &'static str, sealed: &[u8]) -> io::Result<Vec<u8>>;
    /// What the unit or value hashed `hash` is named on disk: 64 lowercase hex, keyed, so what
    /// recognises a store file by its name's shape still does.
    fn name(&self, hash: &Hash) -> String;
    /// Asked before the store reads or writes its file at `path` on a request's path: an error
    /// fails that read or write as the disk's own would. `Ok(())` but where the server's tests
    /// make its data folder fail (holon's at_rest.rs, audit R87); nothing here keeps a fault. What
    /// is kept above the disk (the server's value cache, a pack's blocks in memory) isn't read
    /// from it, so it doesn't fail, as with a real disk's fault; nor the packs' listing and
    /// indexes, read once as the store opens.
    fn data_folder(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }
    /// What the store's error `e`, on its file at `path`, is passed on as: here the disk's own
    /// words (the command line's store says them to whoever runs it); a server's says only what
    /// whoever asked may be told, and where and why to its admin (holon's StoreKeys, audit R87).
    /// Every error of a file of the store's own goes through it.
    fn failed(&self, _path: &Path, e: io::Error) -> io::Error {
        e
    }
}

/// What each of the store's files is, bound into it as it is sealed: one renamed to another role
/// doesn't open.
pub mod role {
    pub const UNIT: &str = "store: unit";
    pub const VALUE: &str = "store: value";
    pub const PACK_BLOCK: &str = "pack block";
    pub const PACK_INDEX: &str = "pack index";
    pub const JOURNAL: &str = "store: journal record";
}

/// On-disk content-addressed store: one file per unit, sealed, named by a keyed hash of its hash
/// (`AtRest::name`), under a single root directory. Where units actually live on a machine.
pub struct FileStore {
    root: PathBuf,
    /// Its long-lived values, packed (packs.rs): read when a value's own file isn't there.
    packs: std::sync::Arc<packs::Packs>,
    at_rest: std::sync::Arc<dyn AtRest>,
    /// The values runs put lately, kept with one sync a run (journal.rs).
    journal: journal::Journal,
    /// What a crash left in the journal, until it is written back (`write_back`): read through
    /// meanwhile (`get_value`).
    replay: Option<journal::Replay>,
    /// Values whose own file this process made durable itself: wrote (kept by the journal or
    /// synced), or read back whole and then kept so (`value_file`). A put of one whose file is
    /// still there trusts it without reading it again. Emptied whole past `KNOWN_MAX`, after
    /// which each value is read back once more.
    known: std::collections::HashSet<Hash>,
}

/// How many values a store remembers as made durable: at most about 4.3 MB (the set's table,
/// 131,072 buckets of a 32-byte hash and a control byte, at its 7/8 load). Not counted against
/// the server's `--max-memory`, which counts what runs hold; a fixed cost, as the caches' tables.
const KNOWN_MAX: usize = 1 << 16;

/// What a put finds of a value's own file (`FileStore::value_file`).
enum Found {
    /// One this process made durable, still there: trusted, nothing read.
    Kept,
    /// Read back whole, its sealed bytes these, but not made durable by this process: whole in
    /// the system's memory, it may not be on disk (a process killed before its run's commit).
    Whole(Vec<u8>),
    /// None, or not whole: to be written.
    Not,
}

impl FileStore {
    /// Open (creating if needed) a store rooted at `root`, its files sealed and named by
    /// `at_rest`: given now, since opening reads the packs' indexes.
    pub fn new(root: impl Into<PathBuf>, at_rest: std::sync::Arc<dyn AtRest>) -> io::Result<Self> {
        let root = root.into();
        create_private_dir(&root)?;
        let mut store = FileStore::open(root, at_rest)?;
        store.write_back()?;
        Ok(store)
    }

    /// The store rooted at `root` as it is, nothing made and nothing written: one whose folder
    /// isn't there holds nothing, and the folder is whoever opened it's to make before the first
    /// write ([`create_private_dir`]). What a crash left only in the journal (journal.rs) is read
    /// through until [`FileStore::write_back`], which whoever opens it calls once nothing can
    /// refuse what it is doing (a start: main.rs), and its first write calls if it hasn't. For who
    /// must read a store before it may write anything (a server as it starts).
    pub fn open(root: impl Into<PathBuf>, at_rest: std::sync::Arc<dyn AtRest>) -> io::Result<Self> {
        let root = root.into();
        let values = root.join("values");
        let packs = packs::Packs::shared(&values, std::sync::Arc::clone(&at_rest))?;
        // Each record a crash left is checked now, so a damaged one refuses before anything is
        // written: it must open as its hash's value.
        let (journal, replay) = journal::Journal::open(&values, std::sync::Arc::clone(&at_rest), |hash, bytes| {
            let whole = at_rest.open(role::VALUE, bytes).ok().is_some_and(|opened| decode_value_verified(&hash, &opened).is_ok());
            match whole {
                true => Ok(()),
                // Damaged, not a disk that can't be read: the journal says which (and never the
                // hash, which is sealed in the journal as in a value's file name).
                false => Err(io::Error::new(io::ErrorKind::InvalidData, "a saved value isn't the one its record names")),
            }
        })?;
        let replay = (!replay.is_empty()).then_some(replay);
        Ok(FileStore { root, packs, at_rest, journal, replay, known: std::collections::HashSet::new() })
    }

    /// Write back what a crash left only in the journal, and remove its segments: each value
    /// whose own file isn't whole by its hash written from the journal's copy, synced, one whole
    /// synced (`journal_or_file`, the rule a read before then follows too). How many records; none
    /// a second time.
    pub fn write_back(&mut self) -> io::Result<usize> {
        let Some(replay) = self.replay.take() else { return Ok(0) };
        let (values, packs, at_rest) = (self.values_dir(), std::sync::Arc::clone(&self.packs), std::sync::Arc::clone(&self.at_rest));
        let written = replay.write_back(at_rest.as_ref(), |hash, bytes| {
            if packs.contains(&hash) {
                return Ok(());
            }
            let path = values.join(at_rest.name(&hash));
            at_rest.data_folder(&path)?;
            match whole_by_its_hash(at_rest.as_ref(), &path, &hash) {
                Some(_) => fs::OpenOptions::new().write(true).open(&path)?.sync_all(),
                None => {
                    create_private_dir(&values)?;
                    write_atomically(&path, bytes)
                }
            }
        });
        if written.is_err() {
            // Not written back: still read through, and tried again by the next write.
            self.replay = journal::Journal::open(&values, std::sync::Arc::clone(&self.at_rest), |_, _| Ok(())).ok().map(|(_, r)| r).filter(|r| !r.is_empty());
        }
        written
    }

    /// Before a write: what a crash left written back first, so nothing is put over it.
    fn written_back(&mut self) -> Result<(), StoreError> {
        let at = self.values_dir().join("journal");
        self.write_back().map(|_| ()).map_err(|e| StoreError::Io(self.at_rest.failed(&at, e)))
    }

    /// Its packs, shared with whoever packs its values (the server's sweep).
    pub fn packs(&self) -> std::sync::Arc<packs::Packs> {
        std::sync::Arc::clone(&self.packs)
    }
    fn path(&self, key: &Hash) -> PathBuf {
        self.root.join(self.at_rest.name(key))
    }
    /// Where its values live: `values/` under the root, apart from units, one file each named by
    /// its keyed name (the server sweeps the ones nothing names).
    pub fn values_dir(&self) -> PathBuf {
        self.root.join("values")
    }
    fn value_path(&self, key: &Hash) -> PathBuf {
        self.values_dir().join(self.at_rest.name(key))
    }
}

/// Whether `e`, from asking for `path`, says nothing is there: not found, or "not a directory"
/// with nothing at `path` itself, so a folder on its way is a file (what Linux and macOS answer
/// where Windows says not found) and nothing can be there. What a missing folder gives, a path
/// through a file gives too, on every system. A file at `path` where a folder is asked for (a
/// listing of it) is something there that can't be read: an error, as before. The one way the
/// server tells "nothing there" from what it can't read: a sweep (holon's
/// tests::source::a_file_not_there_is_told_one_way) holds every other check of `NotFound` out.
pub fn no_file_at(path: impl AsRef<Path>, e: &io::Error) -> bool {
    match e.kind() {
        io::ErrorKind::NotFound => true,
        io::ErrorKind::NotADirectory => fs::symlink_metadata(path).is_err(),
        _ => false,
    }
}

/// A folder's listing (what `fs::read_dir` gave), each entry: none for a folder that isn't there,
/// and an error for one that is but can't be listed, or an entry that can't be read. Never fewer
/// entries than the folder holds taken as all of them: what lists a folder to tell what is kept
/// (the packs, a log's segments, the values a sweep looks at) would take what it couldn't list as
/// gone (release audit R92).
pub fn listed<T>(folder: &Path, listing: io::Result<impl Iterator<Item = io::Result<T>>>) -> io::Result<Vec<T>> {
    match listing {
        Ok(entries) => entries.collect(),
        Err(e) if no_file_at(folder, &e) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Replace `path` with `bytes` so a crash leaves either the old file or the new one, never a
/// truncated mix: write a sibling temp file, flush it to disk, then rename it over `path` (an
/// atomic replace on Unix and Windows alike). The temp name is unique per process and call, so
/// two threads writing the same path never share one.
/// Make `path` and any folder above it that isn't there, each it makes open to its owner only
/// (`0o700` where the system has modes); folders there already are left as they are.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Make `path` readable and writable by its owner only.
#[cfg(unix)]
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Make `path` readable and writable by its owner only: a protected DACL (nothing inherited from
/// the folder) granting full control to the owner and to SYSTEM, and nobody else.
#[cfg(windows)]
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SetFileSecurityW};

    let sddl: Vec<u16> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)".encode_utf16().chain(Some(0)).collect();
    let wide: Vec<u16> = verbatim(path)?.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: both strings are NUL-terminated and outlive the calls; `sd` is allocated by the
    // first call and freed with LocalFree, as its documentation asks.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let ok = SetFileSecurityW(wide.as_ptr(), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, sd);
        let error = io::Error::last_os_error();
        LocalFree(sd as _);
        if ok == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// `path` as Windows takes a name of any length (`\\?\C:\…`, `\\?\UNC\server\share\…`): a call
/// given the plain name refuses one past 260 characters, as Rust's own file calls don't.
#[cfg(windows)]
pub fn verbatim(path: &Path) -> io::Result<std::path::PathBuf> {
    let full = std::path::absolute(path)?;
    let s = full.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return Ok(full);
    }
    let mut out = std::ffi::OsString::from(if s.starts_with(r"\\") { r"\\?\UNC\" } else { r"\\?\" });
    out.push(if let Some(share) = s.strip_prefix(r"\\") { std::ffi::OsStr::new(share) } else { full.as_os_str() });
    Ok(out.into())
}

#[cfg(not(any(unix, windows)))]
pub fn restrict_to_owner(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether `path` is its owner's alone: no permission for group or others (`mode & 0o077 == 0`),
/// or on Windows a protected DACL (nothing inherited from the folder) whose every entry is the
/// file's owner or SYSTEM, as [`restrict_to_owner`] leaves it.
#[cfg(unix)]
pub fn is_owners_alone(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::metadata(path)?.permissions().mode() & 0o077 == 0)
}

/// Whether `path` is its owner's alone: no permission for group or others (`mode & 0o077 == 0`),
/// or on Windows a protected DACL (nothing inherited from the folder) whose every entry is the
/// file's owner or SYSTEM, as [`restrict_to_owner`] leaves it.
#[cfg(windows)]
pub fn is_owners_alone(path: &Path) -> io::Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, GetFileSecurityW, OWNER_SECURITY_INFORMATION};

    let wide: Vec<u16> = verbatim(path)?.as_os_str().encode_wide().chain(Some(0)).collect();
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a first call with no buffer asks for the size; the second is given a buffer of it.
    // The SDDL string is allocated by the conversion and freed with LocalFree, as it asks.
    let sddl = unsafe {
        GetFileSecurityW(wide.as_ptr(), what, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut sd = vec![0u8; needed as usize];
        if GetFileSecurityW(wide.as_ptr(), what, sd.as_mut_ptr().cast(), needed, &mut needed) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSecurityDescriptorToStringSecurityDescriptorW(sd.as_mut_ptr().cast(), SDDL_REVISION_1, what, &mut text, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as _);
        s
    };
    Ok(sddl_is_owners_alone(&sddl))
}

/// What [`is_owners_alone`] reads in a descriptor written as SDDL: `O:<owner>D:P(…)(…)`, the DACL
/// protected and each entry allowing the owner (its SID, or `OW`, OWNER RIGHTS, as
/// [`restrict_to_owner`] writes it) or SYSTEM only.
#[cfg_attr(not(windows), allow(dead_code))]
fn sddl_is_owners_alone(sddl: &str) -> bool {
    let Some(rest) = sddl.strip_prefix("O:") else { return false };
    let Some((owner, dacl)) = rest.split_once("D:") else { return false };
    let Some(flags_end) = dacl.find('(') else { return false };
    if !dacl[..flags_end].contains('P') {
        return false;
    }
    dacl[flags_end..]
        .split(['(', ')'])
        .filter(|ace| !ace.is_empty())
        .all(|ace| {
            let fields: Vec<&str> = ace.split(';').collect();
            fields.len() >= 6 && fields[0] == "A" && (fields[5] == owner || fields[5] == "OW" || fields[5] == "SY")
        })
}

#[cfg(not(any(unix, windows)))]
pub fn is_owners_alone(_path: &Path) -> io::Result<bool> {
    Ok(true)
}

pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        // Readable by its owner only, whatever the umask: what the server writes this way (the
        // store's units and values, file texts, flows, backups, its policy) is its own.
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        // Where there are no modes, a DACL: else the file inherits its folder's.
        #[cfg(not(unix))]
        restrict_to_owner(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        sync_dir_of(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Replace `path` with `bytes` as [`write_atomically`] does, but with no sync: a crash may lose
/// it, so only what something else keeps on disk is written so (a journal's value, journal.rs).
fn write_unsynced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}-u{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(not(unix))]
        restrict_to_owner(&tmp)?;
        file.write_all(bytes)?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Sync the folder holding `path`, so a file just renamed or linked into it is still there after a
/// power loss: its name is the folder's, which syncing the file doesn't reach. An error: the file
/// is in place, but may not be once the machine starts again. Where the system has no folders to
/// sync, nothing (NTFS journals the rename itself).
pub fn sync_dir_of(path: &Path) -> io::Result<()> {
    match path.parent() {
        // A bare name's folder is the current one.
        Some(dir) if dir.as_os_str().is_empty() => sync_dir(Path::new(".")),
        Some(dir) => sync_dir(dir),
        None => Ok(()),
    }
}

/// Sync the folder `dir`: the names in it, as [`sync_dir_of`] does.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

impl FileStore {
    /// A value that is in none of its files it could read: none, unless a pack couldn't be read
    /// as it opened ([`Packs::unreadable`]), which may hold it. Then it can't be told, and that is
    /// an error, never none (release audit R92): taken as none, a restore's preview would say a
    /// key it brings back is absent, a kept text that it is no longer kept.
    ///
    /// It costs a read that finds what it asks for nothing: only a hash something names is asked
    /// for (a state's or a collection's, a document's, a text a run kept), so a key never set, a
    /// flow's `state.x ?? default`, never comes here. A server whose packs all opened answers none.
    fn not_there(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
        match self.packs.unreadable().first() {
            None => Ok(None),
            Some((pack, why)) => {
                let said = format!("the value {} isn't in a file it could read, and may be in a pack it couldn't read as it opened: {why}", holon_core::hex(key));
                let e = io::Error::other(MayBePacked { said, why: std::sync::Arc::clone(why) });
                Err(StoreError::Io(self.at_rest.failed(pack, e)))
            }
        }
    }
}

/// A value not found while a pack couldn't be read as the store opened: what is said of it, and
/// that pack's own error as its source, so `AtRest::failed` reads the same kind from it that it
/// reads from an error of a file opened now.
#[derive(Debug)]
struct MayBePacked {
    said: String,
    why: std::sync::Arc<io::Error>,
}

impl std::fmt::Display for MayBePacked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for MayBePacked {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.why)
    }
}

impl FileStore {
    /// What is there of the value's own file: kept by this process, whole, or not. Its name alone
    /// says nothing: a value file is written without a sync and kept by the journal (journal.rs),
    /// so a power loss may leave one named but empty or cut short, its record gone with the
    /// journal settled, or one may be damaged since. One that holds `bytes` (its canonical
    /// encoding, so its hash), opened as a read opens it, is whole; the put then makes it
    /// durable itself before trusting it (one rule: a file this process hasn't made durable isn't
    /// trusted as durable), and one not whole is written again.
    ///
    /// One this process made durable, and whose file is still there, is trusted without a read,
    /// so a stop saving an unchanged state reads nothing, as before the journal. A sweep removing
    /// it shows as its file gone.
    fn value_file(&self, key: &Hash, path: &Path, bytes: &[u8]) -> Found {
        if self.known.contains(key) && path.exists() {
            return Found::Kept;
        }
        let Ok(sealed) = self.at_rest.data_folder(path).and_then(|()| fs::read(path)) else { return Found::Not };
        match self.at_rest.open(role::VALUE, &sealed) {
            Ok(plain) if plain == bytes => Found::Whole(sealed),
            _ => Found::Not,
        }
    }

    fn know(&mut self, key: Hash) {
        if self.known.len() >= KNOWN_MAX {
            self.known.clear();
        }
        self.known.insert(key);
    }
}

/// Which copy of a value a crash left in the journal is the one: its own file, if that is whole by
/// its hash (opens, and decodes as the value its hash names), its bytes opened; else none, and the
/// journal's. The one rule for a read before the write-back (`get_value`) and the write-back
/// itself (`FileStore::write_back`), so the two can't differ.
fn whole_by_its_hash(at_rest: &dyn AtRest, path: &Path, hash: &Hash) -> Option<Vec<u8>> {
    let sealed = at_rest.data_folder(path).and_then(|()| fs::read(path)).ok()?;
    let plain = at_rest.open(role::VALUE, &sealed).ok()?;
    decode_value_verified(hash, &plain).is_ok().then(|| plain.to_vec())
}

impl Store for FileStore {
    fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError> {
        self.written_back()?;
        let (key, bytes) = encode_keyed(unit)?;
        let path = self.path(&key);
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&path, e));
        self.at_rest.data_folder(&path).map_err(failed)?;
        // A file there is read and checked as this unit, as any read checks it: one that checks
        // is left (a deploy puts every unit of its text, each write synced on its own, and most
        // are there already; a read of a settled file costs a tenth of a millisecond, a write ten).
        // One that doesn't (changed, cut short, emptied since), or none, is written, and read back
        // once: still not this unit, the put fails. That read is most likely answered from the
        // system's cache of what was just written: it catches what was written wrong (a seal
        // that spoils its bytes, a file put in its place meanwhile), not a disk that damages
        // what it keeps, which only a later read finds. Without the first read, a server holding
        // the flow in memory would run it on over a damaged file, and the next start find it.
        if !matches!(self.get(&key), Ok(Some(_))) {
            let sealed = self.at_rest.seal(role::UNIT, &bytes).map_err(failed)?;
            write_atomically(&path, &sealed).map_err(failed)?;
            // Every way it doesn't read back said as the store's own failure of this file: a read's
            // error passed through `failed` there already, a file that opens to another unit or
            // none (Corrupt, Decode) through it here, never as the raw hashes.
            match self.get(&key) {
                Ok(Some(_)) => {}
                Err(StoreError::Io(e)) => return Err(StoreError::Io(e)),
                Err(e) => return Err(failed(io::Error::other(format!("written, it doesn't read back as the unit {}: {e:?}", holon_core::hex(key))))),
                Ok(None) => return Err(failed(io::Error::other("written, it isn't there"))),
            }
        }
        Ok(key)
    }
    fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
        let path = self.path(key);
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&path, e));
        let bytes = match self.at_rest.data_folder(&path).and_then(|()| fs::read(&path)) {
            Ok(b) => b,
            Err(e) if no_file_at(&path, &e) => return Ok(None),
            Err(e) => return Err(failed(e)),
        };
        // Opened, then checked against its hash as ever.
        decode_verified(key, &self.at_rest.open(role::UNIT, &bytes).map_err(failed)?).map(Some)
    }
    fn sync(&mut self) -> Result<(), StoreError> {
        // One folder sync for every unit put before it: one a unit would cost a deploy a sync for
        // each of its units again (a no-op on Windows, where NTFS journals the rename).
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&self.root, e));
        self.at_rest.data_folder(&self.root).and_then(|()| sync_dir(&self.root)).map_err(failed)
    }
    fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError> {
        self.written_back()?;
        let (key, bytes) = encode_value_keyed(value)?;
        let path = self.value_path(&key);
        // A file of a batch not yet committed may be the one there (written unsynced): it is
        // kept on disk before this put says the value is.
        if self.journal.has_pending() {
            self.commit_batch()?;
        }
        if self.packs.contains(&key) {
            return Ok(key);
        }
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&path, e));
        match self.value_file(&key, &path, &bytes) {
            Found::Kept => return Ok(key),
            // Whole: synced, and its name, before this put says it is kept.
            Found::Whole(_) => fs::OpenOptions::new().write(true).open(&path).and_then(|f| f.sync_all()).and_then(|()| sync_dir_of(&path)).map_err(failed)?,
            Found::Not => {
                self.at_rest.data_folder(&path).map_err(failed)?;
                create_private_dir(&self.values_dir()).map_err(failed)?;
                let sealed = self.at_rest.seal(role::VALUE, &bytes).map_err(failed)?;
                write_atomically(&path, &sealed).map_err(failed)?;
            }
        }
        self.know(key);
        Ok(key)
    }
    fn put_value_batched(&mut self, value: &Value) -> Result<Hash, StoreError> {
        self.written_back()?;
        let (key, bytes) = encode_value_keyed(value)?;
        let path = self.value_path(&key);
        // As put_value, but its file written without a sync: kept by the journal's, at commit.
        if self.packs.contains(&key) {
            return Ok(key);
        }
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&path, e));
        match self.value_file(&key, &path, &bytes) {
            Found::Kept => return Ok(key),
            // Whole but not made durable by this process: noted as if written, so the commit
            // keeps it and the settle syncs it and its name; nothing written, no sync here.
            Found::Whole(sealed) => self.journal.note(&key, &sealed, path.clone()).map_err(failed)?,
            Found::Not => {
                self.at_rest.data_folder(&path).map_err(failed)?;
                create_private_dir(&self.values_dir()).map_err(failed)?;
                let sealed = self.at_rest.seal(role::VALUE, &bytes).map_err(failed)?;
                // Noted first: a file written and not noted would be whole, unsynced and kept by
                // nothing. A record whose file didn't get written is harmless: replay writes it.
                self.journal.note(&key, &sealed, path.clone()).map_err(failed)?;
                write_unsynced(&path, &sealed).map_err(failed)?;
            }
        }
        self.know(key);
        Ok(key)
    }
    fn commit_batch(&mut self) -> Result<(), StoreError> {
        let at = self.values_dir().join("journal");
        self.journal.commit().map_err(|e| StoreError::Io(self.at_rest.failed(&at, e)))
    }
    fn close_journal(&mut self) -> Result<(), StoreError> {
        self.written_back()?;
        let at = self.values_dir().join("journal");
        self.journal.commit().map_err(|e| StoreError::Io(self.at_rest.failed(&at, e)))?;
        self.journal.close();
        Ok(())
    }
    fn journal_settle(&self) -> Option<journal::Settle> {
        Some(self.journal.settle())
    }
    fn write_back(&mut self) -> Result<usize, StoreError> {
        // The system's reason as it is: said by a start that can't write (holon's main.rs, a late
        // write), to whoever runs the server. Every record opened as the store did, so a disk
        // that can't be written is all this meets.
        FileStore::write_back(self).map_err(StoreError::Io)
    }
    fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
        let path = self.value_path(key);
        let failed = |e: io::Error| StoreError::Io(self.at_rest.failed(&path, e));
        // Before the write-back: its own file if whole by its hash, else the journal's copy.
        if let Some(replay) = &self.replay
            && let Some(sealed) = replay.read(key, self.at_rest.as_ref()).map_err(failed)?
        {
            let plain = match whole_by_its_hash(self.at_rest.as_ref(), &path, key) {
                Some(plain) => plain,
                None => self.at_rest.open(role::VALUE, &sealed).map_err(failed)?.to_vec(),
            };
            return decode_value_verified(key, &plain).map(Some);
        }
        let bytes = match self.at_rest.data_folder(&path).and_then(|()| fs::read(&path)) {
            Ok(b) => self.at_rest.open(role::VALUE, &b).map_err(failed)?,
            // Not a file of its own: packed, or not there. A pack's error is its file's, passed
            // through `failed` there.
            Err(e) if no_file_at(&path, &e) => match self.packs.get(key).map_err(StoreError::Io)? {
                Some(b) => b,
                None => return self.not_there(key),
            },
            Err(e) => return Err(failed(e)),
        };
        decode_value_verified(key, &bytes).map(Some)
    }
}

// ── P3.1.1 The registry — the publish boundary ───────────────────────────────
/// The first **permanent public commitment** of a hash. Publishing a unit moves it from a
/// private working artifact to one others may depend on, so its meaning is a single
/// invariant: **closure-completeness** (I6 at the boundary). A composite references its
/// children by hash (I3); a higher-order unit references its `fn` by hash in a param (I6).
/// [`Registry::publish`] walks that closure and **fails closed** on any reference the store
/// cannot resolve — a dangling hash would be fetchable yet un-evaluable, poisoning the trust
/// root the instant it is committed. The store's verify-on-read means every resolved
/// reference is, by construction, the right bytes, so the walk integrity-checks for free.
///
/// Scope (P3.1.1): hash-only (no names — hash *is* identity); the published record lives in
/// memory (the *units* are persisted by the store; persisting the record is a short
/// follow-on); no networking. The closure walk uses the shared [`holon_core::child_refs`]
/// (P3.2.1) — children plus the `fn`-named param — the one definition of "what a unit
/// references" that capability classification, design-mode mocking, and this publish path all
/// agree on, so none can disagree about what must be present.
#[derive(Debug)]
pub enum PublishError {
    /// The store failed to read or write.
    Store(StoreError),
    /// A referenced hash (a child, or a `fn` param) is absent from the store. Publishing it
    /// would commit a dangling reference — refused.
    DanglingReference(Hash),
}

/// Why a [`Registry::fork`] failed.
#[derive(Debug)]
pub enum ForkError {
    /// The store failed to read or write.
    Store(StoreError),
    /// A re-pinned unit could not be encoded for the resolver (input too large).
    Encode(EncodeError),
    /// Publishing the forked root failed (e.g. a dangling reference).
    Publish(PublishError),
    /// No unit is stored at the given root hash.
    RootNotFound(Hash),
    /// `target` is not referenced anywhere in the root's closure — nothing to fork.
    TargetNotInClosure(Hash),
    /// The root's own closure was incomplete in the store (a reference did not resolve). A
    /// published root cannot hit this; an unpublished/partial one can.
    DanglingInClosure(Hash),
}

/// A published catalog backed by a content-addressed [`Store`].
pub struct Registry<S: Store> {
    store: S,
    published: BTreeSet<Hash>,
}

impl<S: Store> Registry<S> {
    /// A registry over `store`, nothing published yet.
    pub fn new(store: S) -> Self {
        Registry { store, published: BTreeSet::new() }
    }

    /// Publish `root`: verify its whole closure is present (else fail closed), then commit it
    /// to the store and record its hash. Verify-first-then-commit means a refused publish
    /// leaves nothing extra. Idempotent — re-publishing returns the same hash.
    pub fn publish(&mut self, root: &Unit) -> Result<Hash, PublishError> {
        verify_closure(root, &self.store)?; // every reference resolves, or DanglingReference
        let h = self.store.put(root).map_err(PublishError::Store)?;
        self.published.insert(h);
        Ok(h)
    }

    /// Whether `h` is an explicitly published entry. (Dependencies inside a published closure
    /// are verified-present and resolvable, but are not themselves listed unless published.)
    pub fn is_published(&self, h: &Hash) -> bool {
        self.published.contains(h)
    }

    /// The published entries, in hash order.
    pub fn published(&self) -> impl Iterator<Item = &Hash> {
        self.published.iter()
    }

    /// The backing store (read-only) — for resolving a published unit's closure.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Fork a published unit: re-pin every reference to `target` → `replacement` in the unit at
    /// `root_hash`, then store the re-pinned spine and **publish** the new root. The new root's
    /// closure is complete by construction (minted spine ∪ shared-unchanged ∪ the replacement),
    /// so publishing reuses [`Registry::publish`]'s dangling gate verbatim. Returns the new
    /// root's hash — a clean, independent identity (no provenance link; see the L4).
    pub fn fork(
        &mut self,
        root_hash: &Hash,
        target: &Hash,
        replacement: &Unit,
    ) -> Result<Hash, ForkError> {
        let root = self
            .store
            .get(root_hash)
            .map_err(ForkError::Store)?
            .ok_or(ForkError::RootNotFound(*root_hash))?;
        let replacement_hash = self.store.put(replacement).map_err(ForkError::Store)?;

        // The store yields owned units (`get`); `refork` wants a `Resolver`. Materialize the
        // root's bounded closure into one. (For a published root this is always complete.)
        let mut resolver = MapResolver::new();
        self.materialize(&root, &mut resolver)?;

        let Refork { new_root, minted } = refork(&root, target, &replacement_hash, &resolver)
            .ok_or(ForkError::TargetNotInClosure(*target))?;

        for unit in minted.values() {
            self.store.put(unit).map_err(ForkError::Store)?;
        }
        // `new_root` is always a key in `minted`; publishing it reuses the closure gate.
        let new_root_unit = minted.get(&new_root).ok_or(ForkError::TargetNotInClosure(*target))?;
        self.publish(new_root_unit).map_err(ForkError::Publish)?;
        Ok(new_root)
    }

    /// Load a unit's transitive closure from the store into `resolver` (via the shared
    /// `child_refs`). A published root's closure is complete, so this never finds a gap.
    fn materialize(&self, unit: &Unit, resolver: &mut MapResolver) -> Result<(), ForkError> {
        for h in child_refs(unit) {
            if resolver.resolve(&h).is_some() {
                continue; // already materialized (a DAG can reach a node by many paths)
            }
            let u = self
                .store
                .get(&h)
                .map_err(ForkError::Store)?
                .ok_or(ForkError::DanglingInClosure(h))?;
            resolver.insert(u.clone()).map_err(ForkError::Encode)?;
            self.materialize(&u, resolver)?;
        }
        Ok(())
    }

    /// Adoption over the **published universe** (every unit in any published root's closure): for
    /// each unit, how many *distinct* units cite it. **Derived fresh from the store on every call —
    /// never a stored tally** (I8), so adoption cannot be inflated except by publishing real,
    /// inspectable units. The marketplace's discovery signal: which units are widely built upon.
    /// (Flat citation count — not Sybil-resistant; recursive weighting is deferred, see the L4.)
    pub fn adoption(&self) -> Result<BTreeMap<Hash, usize>, StoreError> {
        let mut corpus = BTreeMap::new();
        for root in &self.published {
            self.collect_closure(root, &mut corpus)?;
        }
        Ok(adoption_counts(corpus.values()))
    }

    /// Collect a hash's transitive closure (it + everything it reaches) from the store into `acc` —
    /// the `verify_closure` walk, collecting instead of checking. A published root's closure is
    /// complete (P3.1.1), so this never finds a gap.
    fn collect_closure(&self, h: &Hash, acc: &mut BTreeMap<Hash, Unit>) -> Result<(), StoreError> {
        if acc.contains_key(h) {
            return Ok(()); // a DAG reaches the same unit by many paths
        }
        if let Some(u) = self.store.get(h)? {
            let refs = child_refs(&u);
            acc.insert(*h, u);
            for r in refs {
                self.collect_closure(&r, acc)?;
            }
        }
        Ok(())
    }
}

/// Walk a unit's transitive closure via the shared [`holon_core::child_refs`] (children +
/// the `fn` param), requiring every reference to resolve in `store`. `None` ⇒
/// `DanglingReference`. Terminates for free: content-addressing forbids a cycle.
fn verify_closure<S: Store>(unit: &Unit, store: &S) -> Result<(), PublishError> {
    for h in child_refs(unit) {
        let referenced = store
            .get(&h)
            .map_err(PublishError::Store)?
            .ok_or(PublishError::DanglingReference(h))?;
        verify_closure(&referenced, store)?;
    }
    Ok(())
}

// ── P3.3.1 Local memoization — the cache thesis, made real ───────────────────
/// A memoizing evaluator: a content-addressed cache of pure units' results. The thesis (§8)
/// is that a pure, content-pinned unit is a function from inputs to output that never changes,
/// so its result is cacheable and re-servable, keyed by `(unit-hash, inputs)`. The cache *is*
/// a state cell keyed by a content hash ([`memo_key`]) — the recursion the design points at:
/// the OS's universal donor (a state cell) storing the language's pure results.
///
/// **Soundness guard:** only [`is_pure`](holon_core::Capabilities::is_pure) units (∅
/// capabilities) are cached. A driver (`clock`/`random`) is not a function of its inputs (it
/// varies per call); a sink (`egress`/`store_write`) *performs* — serving a cached value would
/// skip the effect. Impure units fall through to ordinary [`eval`], uncached.
///
/// Scope (P3.3.1): in-memory (no persistence); top-level only (the root pure unit, not every
/// pure sub-node within one eval); no networking (the shared cache, P3.3.2, is the actual
/// differentiator, still deferred). The purity walk and the re-hash per call are honest
/// overhead — this inch is about correctness, not yet speed.
#[derive(Default)]
pub struct Memo {
    cache: BTreeMap<Hash, Vec<Option<Value>>>,
}

impl Memo {
    /// An empty cache.
    pub fn new() -> Self {
        Memo::default()
    }

    /// Evaluate `unit` on `inputs`, serving a cached result when the unit is pure and this
    /// `(unit-hash, inputs)` key has been seen. Impure units are never cached. Behaviourally
    /// identical to [`eval`] — memoization is a pure optimization, so this mirrors `eval`'s
    /// own `Vec<Option<Value>>` shape exactly (P4.7), not `Option<Value>` narrowed to one
    /// output: a multi-output composite is exactly as cacheable as a single-output one, and
    /// narrowing this to `eval_one` would silently refuse to cache any pure multi-output unit
    /// even though `eval` itself computes it fine — breaking the "identical to eval" promise
    /// this function makes. A result with some (or all) slots `None` is still cached: for a
    /// *pure* unit, "this output is always absent for these inputs" is exactly as stable and
    /// deterministic a fact as any concrete value, the same reasoning `CacheEntry`'s own
    /// `outputs: Vec<Option<Value>>` already applies in the shared cache below.
    pub fn eval(
        &mut self,
        unit: &Unit,
        inputs: &[Option<Value>],
        resolver: &impl Resolver,
    ) -> Vec<Option<Value>> {
        if !capabilities(unit, resolver).is_pure() {
            return eval(unit, inputs, resolver).into_vec(); // impure ⇒ never cached
        }
        // Un-keyable (un-hashable unit, or an input too large to encode) ⇒ just evaluate.
        let key = match hash_unit(unit).ok().and_then(|h| memo_key(&h, inputs).ok()) {
            Some(k) => k,
            None => return eval(unit, inputs, resolver).into_vec(),
        };
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let out = eval(unit, inputs, resolver).into_vec();
        self.cache.insert(key, out.clone());
        out
    }

    /// Number of cached results.
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

/// A shared, **trustless** memo cache (P3.3.2): portable [`CacheEntry`]s filed under their
/// universal [`entry_key`]. The cache itself is *untrusted* — `put` is a dumb insert, and trust is
/// established on **read** via [`SharedCache::get_verified`], never assumed. This is what turns the
/// private local [`Memo`] (bare values it trusts because it computed them) into something a result
/// one party computed another can look up and *check*. (Local in-memory now; a networked backing is
/// P3.8.2, where the cheap `entry_key` integrity check earns its keep against a peer-supplied key.)
#[derive(Default)]
pub struct SharedCache {
    entries: BTreeMap<Hash, CacheEntry>,
}

impl SharedCache {
    pub fn new() -> Self {
        SharedCache { entries: BTreeMap::new() }
    }

    /// File an entry under its derived universal key (returned). **Dumb on purpose:** the store
    /// makes no correctness claim — readers verify. (Key integrity holds by construction here,
    /// since the key is *derived* from the entry, not taken on a peer's word.)
    pub fn put(&mut self, entry: CacheEntry) -> Result<Hash, EncodeError> {
        let key = entry_key(&entry)?;
        self.entries.insert(key, entry);
        Ok(key)
    }

    /// Fast path: the raw entry as filed, **unverified**. The caller is choosing to trust the
    /// source (or will verify separately).
    pub fn get(&self, key: &Hash) -> Option<&CacheEntry> {
        self.entries.get(key)
    }

    /// Trustless path: the outputs, returned **only if they re-execute correctly** against
    /// `resolver`. A liar — wrong output(s) filed under the right key — yields `None`. Returns
    /// the whole `Vec<Option<Value>>` (P4.7), mirroring `CacheEntry.outputs` exactly rather than
    /// narrowing to one value — a cached multi-output composite is exactly as verifiable as a
    /// single-output one, and this is a general-purpose cache read, not something inherently
    /// about single-output service graphs (unlike `fire`, which genuinely is).
    pub fn get_verified(&self, key: &Hash, resolver: &impl Resolver) -> Option<Vec<Option<Value>>> {
        let entry = self.entries.get(key)?;
        if verify_entry(entry, resolver) {
            Some(entry.outputs.clone())
        } else {
            None
        }
    }

    /// Trustless **ingest** of a peer-supplied entry claimed to live at `claimed_key` (P3.8.2 —
    /// the network boundary `entry_key` was built for). The cheap *structural* check: does the
    /// entry actually hash to the key it's offered under? Rejects a peer lying about *which
    /// computation* an entry is for — the cache's analogue of the `Store`'s verify-on-read.
    /// Semantic correctness (the *output*) remains the consumer's `get_verified` (re-execution):
    /// `ingest` is the cheap admission gate, not the trust decision, so a structurally-valid but
    /// wrong-output entry is admitted here and caught there. (Local `put` derives the key, so it
    /// can't model a claimed key; `ingest` is how an entry from *elsewhere* enters — a peer, or a
    /// cache dump.)
    pub fn ingest(&mut self, claimed_key: Hash, entry: CacheEntry) -> Result<(), CacheIngestError> {
        let actual = entry_key(&entry).map_err(CacheIngestError::Encode)?;
        if actual != claimed_key {
            return Err(CacheIngestError::KeyMismatch { claimed: claimed_key, actual });
        }
        self.entries.insert(claimed_key, entry);
        Ok(())
    }
}

/// Why a [`SharedCache::ingest`] was refused.
#[derive(Debug)]
pub enum CacheIngestError {
    /// The entry could not be encoded to derive its key (input too large).
    Encode(EncodeError),
    /// The entry does not hash to the key it was offered under — the peer mis-keyed it (lied about
    /// which computation it is for). The cache's analogue of `StoreError::Corrupt`.
    KeyMismatch { claimed: Hash, actual: Hash },
}

/// A sealing for holon-host's tests: what the server's keyring does, in shape (a header naming
/// the role, the bytes not as put, names keyed), with no keys to keep.
#[cfg(test)]
pub(crate) mod test_seal {
    use super::*;

    pub(crate) const MAGIC: &[u8] = b"TS1";

    pub(crate) struct Sealing;

    pub(crate) fn sealing() -> std::sync::Arc<dyn AtRest> {
        std::sync::Arc::new(Sealing)
    }

    impl AtRest for Sealing {
        fn seal(&self, role: &'static str, plain: &[u8]) -> io::Result<Vec<u8>> {
            let mut out = MAGIC.to_vec();
            out.push(role.len() as u8);
            out.extend_from_slice(role.as_bytes());
            out.extend(plain.iter().map(|b| b ^ 0x5a));
            let tag = tag(&out);
            out.extend_from_slice(&tag);
            Ok(out)
        }
        fn open(&self, role: &'static str, sealed: &[u8]) -> io::Result<Vec<u8>> {
            let short = || io::Error::other("cut short");
            let (sealed, said_tag) = sealed.split_at_checked(sealed.len().checked_sub(16).ok_or_else(short)?).ok_or_else(short)?;
            if tag(sealed) != said_tag {
                return Err(io::Error::other("changed, or not sealed"));
            }
            let rest = sealed.strip_prefix(MAGIC).ok_or_else(|| io::Error::other("not sealed"))?;
            let (&len, rest) = rest.split_first().ok_or_else(short)?;
            let (said, body) = rest.split_at_checked(len as usize).ok_or_else(short)?;
            if said != role.as_bytes() {
                return Err(io::Error::other("sealed for another role"));
            }
            Ok(body.iter().map(|b| b ^ 0x5a).collect())
        }
        fn name(&self, hash: &Hash) -> String {
            blake3::keyed_hash(&[7; 32], hash).to_hex().to_string()
        }
    }

    /// What a changed file fails: 16 bytes of a keyed hash over the rest.
    fn tag(bytes: &[u8]) -> [u8; 16] {
        blake3::keyed_hash(&[9; 32], bytes).as_bytes()[..16].try_into().unwrap()
    }
}

#[cfg(test)]
mod memo_tests {
    use super::*;
    use holon_core::{MapResolver, Port, Type};

    fn prim(name: &str, n_in: usize, out: Type) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.into() },
            params: vec![],
            inputs: (0..n_in).map(|i| Port { name: format!("in{i}"), ty: Type::Any }).collect(),
            outputs: vec![Port { name: "out".into(), ty: out }],
        }
    }
    fn num(n: f64) -> Value {
        Value::Number(n)
    }

    #[test]
    fn pure_unit_is_cached() {
        let add = prim("add", 2, Type::Number);
        let r = MapResolver::new();
        let mut memo = Memo::new();
        assert!(memo.is_empty());
        assert_eq!(memo.eval(&add, &[Some(num(2.0)), Some(num(3.0))], &r), vec![Some(num(5.0))]);
        assert_eq!(memo.len(), 1); // result cached
        assert_eq!(memo.eval(&add, &[Some(num(2.0)), Some(num(3.0))], &r), vec![Some(num(5.0))]);
        assert_eq!(memo.len(), 1); // a hit — no new entry
    }

    #[test]
    fn different_inputs_make_different_entries() {
        let add = prim("add", 2, Type::Number);
        let r = MapResolver::new();
        let mut memo = Memo::new();
        memo.eval(&add, &[Some(num(2.0)), Some(num(3.0))], &r);
        memo.eval(&add, &[Some(num(2.0)), Some(num(4.0))], &r);
        assert_eq!(memo.len(), 2);
    }

    #[test]
    fn impure_unit_is_not_cached() {
        // `egress` is a sink (NetworkEgress): it *performs*, so serving a cached value would
        // skip the effect. It evaluates (constructs an Effect) but is never cached.
        let egress = prim("egress", 1, Type::Effect);
        let r = MapResolver::new();
        let mut memo = Memo::new();
        let out = memo.eval(&egress, &[Some(Value::Text("hi".into()))], &r);
        assert!(matches!(out.as_slice(), [Some(Value::Effect { .. })]));
        assert!(memo.is_empty()); // impure ⇒ not cached, regardless of result
    }
}

#[cfg(test)]
mod shared_cache_tests {
    use super::*;
    use holon_core::{MapResolver, Param, Port, Type};

    fn const_num(n: &str) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: "const".into() },
            params: vec![Param::frozen("value", n), Param::frozen("type", "Number")],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        }
    }

    #[test]
    fn put_files_under_the_universal_key_and_round_trips() {
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        let entry = CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(4.0))] };
        let mut cache = SharedCache::new();
        let key = cache.put(entry.clone()).unwrap();
        assert_eq!(cache.get(&key), Some(&entry));
    }

    #[test]
    fn get_verified_returns_an_honest_output() {
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        let mut cache = SharedCache::new();
        let key = cache
            .put(CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(4.0))] })
            .unwrap();
        assert_eq!(cache.get_verified(&key, &r), Some(vec![Some(Value::Number(4.0))]));
    }

    #[test]
    fn get_verified_catches_a_liar() {
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        // right computation key, wrong output.
        let mut cache = SharedCache::new();
        let key = cache
            .put(CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(999.0))] })
            .unwrap();
        assert!(cache.get(&key).is_some()); // the lie *is* stored — the cache is untrusted
        assert_eq!(cache.get_verified(&key, &r), None); // but the trustless read refuses it
    }

    #[test]
    fn ingest_accepts_a_correctly_keyed_entry() {
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        let entry = CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(4.0))] };
        let key = entry_key(&entry).unwrap(); // the peer offers the honest key
        let mut cache = SharedCache::new();
        cache.ingest(key, entry).unwrap();
        assert_eq!(cache.get_verified(&key, &r), Some(vec![Some(Value::Number(4.0))])); // behaves like a put
    }

    #[test]
    fn ingest_rejects_a_mis_keyed_entry() {
        // a peer offers an entry under a key it does not hash to (lying about which computation).
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        let entry = CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(4.0))] };
        let wrong_key = [0u8; 32]; // not entry_key(&entry)
        let mut cache = SharedCache::new();
        match cache.ingest(wrong_key, entry) {
            Err(CacheIngestError::KeyMismatch { claimed, .. }) => assert_eq!(claimed, wrong_key),
            other => panic!("expected KeyMismatch, got {other:?}"),
        }
    }

    #[test]
    fn ingest_admits_structurally_valid_but_get_verified_catches_wrong_output() {
        // The two tiers: ingest is the cheap structural gate (right key), get_verified the expensive
        // semantic one (right output). A correctly-keyed entry with a wrong output passes ingest...
        let mut r = MapResolver::new();
        let h = r.insert(const_num("4")).unwrap();
        let entry = CacheEntry { unit_hash: h, inputs: vec![], outputs: vec![Some(Value::Number(999.0))] };
        let key = entry_key(&entry).unwrap(); // correctly keyed for the (unit, inputs)...
        let mut cache = SharedCache::new();
        cache.ingest(key, entry).unwrap(); // ...so ingest admits it
        assert_eq!(cache.get_verified(&key, &r), None); // ...but re-execution catches the wrong output
    }
}

/// Sourced values handed to the leaves that read them (`SourcedResolver`): two of them that are
/// lists and records, read in one run, each come back whole; one no leaf reads is never looked
/// at; one that isn't data reads as nothing; and a composite keeps its children whatever it reads.
#[cfg(test)]
mod sourced_tests {
    use super::*;
    use holon_core::{Edge, Port, Type, BOUNDARY};

    fn read(key: &str) -> Unit {
        Unit { params: vec![Param::frozen("key", key)], ..holon_core::interface_of("store_read").unwrap() }
    }

    #[test]
    fn two_sourced_lists_read_in_one_run_each_come_back_whole() {
        let mut real = MapResolver::new();
        let (a, b, c) = (real.insert(read("a")).unwrap(), real.insert(read("b")).unwrap(), real.insert(read("c")).unwrap());
        let root = Unit {
            body: UnitBody::Composite {
                children: vec![a, b, c],
                edges: (0..3).map(|i| Edge { from_child: i, from_port: 0, to_child: BOUNDARY, to_port: i }).collect(),
            },
            params: vec![],
            inputs: vec![],
            outputs: (0..3).map(|i| Port { name: format!("out{i}"), ty: Type::Any }).collect(),
        };
        let text = |s: &str| Value::Text(s.into());
        let list_a = Value::List(vec![text("x"), Value::Record(BTreeMap::from([("k".to_string(), Value::List(vec![Value::Number(1.0), Value::Number(2.0)]))])), Value::List(vec![])]);
        let list_b = Value::List(vec![Value::Record(BTreeMap::from([("n".to_string(), text("y")), ("m".to_string(), Value::Boolean(true))])), text("z")]);
        let effect = Value::Effect { sink: "egress".into(), payload: Box::new(text("no")) };
        let sourced = vec![
            (Capability::StateRead("unread".into()), Value::List(vec![text("never made")])),
            (Capability::StateRead("a".into()), list_a.clone()),
            (Capability::StateRead("b".into()), list_b.clone()),
            (Capability::StateRead("c".into()), effect),
        ];
        let resolver = SourcedResolver::new(&sourced, &real);
        let outputs = holon_core::eval(&root, &[], &resolver).into_vec();
        assert_eq!(outputs, vec![Some(list_a), Some(list_b), None], "each whole; one that isn't data reads as nothing");
        assert!(resolver.sourced[0].2.get().is_none(), "one no leaf reads is never looked at");
    }

    /// A resolver that keeps each composite's children resolved, as the server's does (holon's
    /// `units.rs`, `Loaded`).
    struct Keeping {
        units: BTreeMap<Hash, std::sync::Arc<Unit>>,
        shapes: holon_core::Shapes,
    }

    impl Keeping {
        fn of(units: Vec<Unit>) -> Keeping {
            let units: BTreeMap<Hash, std::sync::Arc<Unit>> = units.into_iter().map(|u| (hash_unit(&u).unwrap(), std::sync::Arc::new(u))).collect();
            let shapes = holon_core::Shapes::kept(units.values(), |h| units.get(h));
            Keeping { units, shapes }
        }
    }

    impl Resolver for Keeping {
        fn resolve(&self, hash: &Hash) -> Option<&Unit> {
            self.units.get(hash).map(|u| u.as_ref())
        }
        fn shape(&self, unit: &Unit) -> Option<&holon_core::Shape> {
            self.shapes.get(unit)
        }
        fn resolved(&self, unit: &Unit) -> Option<&holon_core::Resolved> {
            self.shapes.resolved(unit)
        }
    }

    /// The real resolver keeps a composite's children, one of them a read the run sources: the
    /// wrapper hands them on, and each run's read is that run's value, never one an earlier run
    /// read; with nothing sourced, the read is nothing.
    #[test]
    fn a_sourced_value_reaches_a_composite_whose_children_are_kept() {
        let one = Unit {
            body: UnitBody::Primitive { name: "const".into() },
            params: vec![Param::frozen("type", "Number"), Param::frozen("value", "1")],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        };
        let inner = Unit {
            body: UnitBody::Composite { children: vec![hash_unit(&one).unwrap()], edges: vec![Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }] },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        };
        let root = Unit {
            body: UnitBody::Composite {
                children: vec![hash_unit(&read("a")).unwrap(), hash_unit(&inner).unwrap()],
                edges: (0..2).map(|i| Edge { from_child: i, from_port: 0, to_child: BOUNDARY, to_port: i }).collect(),
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "read".into(), ty: Type::Any }, Port { name: "one".into(), ty: Type::Number }],
        };
        let (root_hash, inner_hash) = (hash_unit(&root).unwrap(), hash_unit(&inner).unwrap());
        let keeping = Keeping::of(vec![read("a"), one, inner, root]);
        let (root, inner) = (keeping.resolve(&root_hash).unwrap(), keeping.resolve(&inner_hash).unwrap());
        assert!(keeping.resolved(root).is_some(), "the real resolver keeps the root's children");
        for held in [Value::Text("held".into()), Value::Record(BTreeMap::from([("n".to_string(), Value::Number(2.0))])), Value::Number(3.0)] {
            let sourced = vec![(Capability::StateRead("a".into()), held.clone())];
            let resolver = SourcedResolver::new(&sourced, &keeping);
            assert!(std::ptr::eq(resolver.resolved(root).unwrap(), keeping.resolved(root).unwrap()), "handed on as kept");
            assert!(resolver.resolved(inner).is_some());
            assert_eq!(eval(root, &[], &resolver).into_vec(), vec![Some(held), Some(Value::Number(1.0))], "this run's value");
        }
        let nothing = SourcedResolver::new(&[], &keeping);
        assert_eq!(eval(root, &[], &nothing).into_vec(), vec![None, Some(Value::Number(1.0))]);
        assert_eq!(eval(root, &[], &nothing).into_vec(), eval(root, &[], &keeping).into_vec());
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use holon_core::{Edge, Port, Type, BOUNDARY};

    fn num_const(v: &str) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: "const".into() },
            params: vec![Param::frozen("type", "Number"), Param::frozen("value", v)],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        }
    }
    fn passthrough(child: Hash) -> Unit {
        Unit {
            body: UnitBody::Composite {
                children: vec![child],
                edges: vec![Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        }
    }

    #[test]
    fn publishes_a_leaf() {
        let mut reg = Registry::new(MemStore::new());
        let h = reg.publish(&num_const("5")).expect("leaf has empty closure");
        assert!(reg.is_published(&h));
        assert!(reg.store().get(&h).unwrap().is_some()); // committed to the store
    }

    #[test]
    fn publishes_a_composite_whose_children_are_stored() {
        let mut store = MemStore::new();
        let ch = store.put(&num_const("7")).unwrap(); // child present first
        let comp = passthrough(ch);
        let mut reg = Registry::new(store);
        let h = reg.publish(&comp).expect("closure is complete");
        assert!(reg.is_published(&h));
    }

    #[test]
    fn dangling_child_is_refused() {
        // a composite referencing a child that was never stored
        let absent = hash_unit(&num_const("99")).unwrap();
        let comp = passthrough(absent);
        let mut reg = Registry::new(MemStore::new());
        match reg.publish(&comp) {
            Err(PublishError::DanglingReference(h)) => assert_eq!(h, absent),
            other => panic!("expected DanglingReference, got {other:?}"),
        }
        assert!(!reg.is_published(&hash_unit(&comp).unwrap())); // nothing committed
    }

    #[test]
    fn dangling_fn_param_is_refused() {
        // a `map` whose `fn` hash was never stored — the I6 subtlety a children-only walk misses
        let absent = hash_unit(&num_const("1")).unwrap();
        let map = Unit {
            body: UnitBody::Primitive { name: "map".into() },
            params: vec![Param::frozen("fn", hex(&absent))],
            inputs: vec![Port { name: "list".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let mut reg = Registry::new(MemStore::new());
        match reg.publish(&map) {
            Err(PublishError::DanglingReference(h)) => assert_eq!(h, absent),
            other => panic!("expected DanglingReference, got {other:?}"),
        }
    }

    #[test]
    fn republish_is_idempotent() {
        let mut reg = Registry::new(MemStore::new());
        let leaf = num_const("3");
        let h1 = reg.publish(&leaf).unwrap();
        let h2 = reg.publish(&leaf).unwrap();
        assert_eq!(h1, h2);
        assert_eq!(reg.published().count(), 1); // one entry, not two
    }

    fn two_child(a: Hash, b: Hash) -> Unit {
        Unit {
            body: UnitBody::Composite {
                children: vec![a, b],
                edges: vec![Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        }
    }
    fn children_of(u: &Unit) -> Vec<Hash> {
        match &u.body {
            UnitBody::Composite { children, .. } => children.clone(),
            _ => vec![],
        }
    }

    #[test]
    fn fork_repins_and_republishes() {
        let mut store = MemStore::new();
        let ca = store.put(&num_const("1")).unwrap();
        let cb = store.put(&num_const("2")).unwrap();
        let root = two_child(ca, cb);
        let root_hash = store.put(&root).unwrap();
        let mut reg = Registry::new(store);
        reg.publish(&root).unwrap();

        // fork: replace child A with a new const.
        let cc = num_const("3");
        let new_root = reg.fork(&root_hash, &ca, &cc).unwrap();

        assert_ne!(new_root, root_hash); // a new identity
        assert!(reg.is_published(&new_root)); // and it's published
        let nr = reg.store().get(&new_root).unwrap().unwrap();
        let cc_hash = hash_unit(&cc).unwrap();
        // Child order is canonicalized in the encoder, so assert the fork's effect set-wise:
        // A was replaced by C, B is shared, A is gone.
        let kids = children_of(&nr);
        assert_eq!(kids.len(), 2);
        assert!(kids.contains(&cc_hash)); // A → C
        assert!(kids.contains(&cb)); // B shared
        assert!(!kids.contains(&ca)); // A gone
    }

    #[test]
    fn fork_target_not_in_closure_errors() {
        let mut store = MemStore::new();
        let ca = store.put(&num_const("1")).unwrap();
        let root = passthrough(ca);
        let root_hash = store.put(&root).unwrap();
        let mut reg = Registry::new(store);
        reg.publish(&root).unwrap();

        let absent = hash_unit(&num_const("99")).unwrap();
        let repl = num_const("3");
        match reg.fork(&root_hash, &absent, &repl) {
            Err(ForkError::TargetNotInClosure(h)) => assert_eq!(h, absent),
            other => panic!("expected TargetNotInClosure, got {other:?}"),
        }
    }

    // ── P3.4.1: adoption over the published universe ──

    #[test]
    fn a_published_root_cites_its_child() {
        let mut store = MemStore::new();
        let ch = store.put(&num_const("1")).unwrap();
        let root = passthrough(ch);
        store.put(&root).unwrap();
        let mut reg = Registry::new(store);
        reg.publish(&root).unwrap();
        assert_eq!(reg.adoption().unwrap().get(&ch), Some(&1));
    }

    #[test]
    fn two_roots_citing_one_child_sum() {
        let mut store = MemStore::new();
        let ch = store.put(&num_const("1")).unwrap();
        let ch2 = store.put(&num_const("2")).unwrap();
        let r1 = passthrough(ch); // cites ch
        let r2 = two_child(ch, ch2); // cites ch and ch2 — a distinct root
        store.put(&r1).unwrap();
        store.put(&r2).unwrap();
        let mut reg = Registry::new(store);
        reg.publish(&r1).unwrap();
        reg.publish(&r2).unwrap();
        let adoption = reg.adoption().unwrap();
        assert_eq!(adoption.get(&ch), Some(&2)); // r1 and r2
        assert_eq!(adoption.get(&ch2), Some(&1)); // r2 only
    }

    #[test]
    fn a_deep_library_unit_is_counted() {
        // root → lib → leaf. The leaf is cited by `lib` (an intermediate, not the root). Adoption
        // is over the whole published universe, so that citation still counts.
        let mut store = MemStore::new();
        let leaf = store.put(&num_const("1")).unwrap();
        let lib = store.put(&passthrough(leaf)).unwrap(); // lib cites leaf
        let root = passthrough(lib); // root cites lib
        store.put(&root).unwrap();
        let mut reg = Registry::new(store);
        reg.publish(&root).unwrap();
        let adoption = reg.adoption().unwrap();
        assert_eq!(adoption.get(&lib), Some(&1)); // cited by root
        assert_eq!(adoption.get(&leaf), Some(&1)); // cited by a non-root — still counted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder's listing is all of it or an error: one not there is empty; one that can't be
    /// listed, or that has an entry that can't be read, is an error, never the entries it could
    /// read taken as all (release audit R92).
    #[test]
    fn a_listing_is_whole_or_an_error() {
        let entries = |items: Vec<io::Result<u8>>| -> io::Result<std::vec::IntoIter<io::Result<u8>>> { Ok(items.into_iter()) };
        let nowhere = Path::new("holon-a-folder-nowhere/at-all");
        assert_eq!(listed(nowhere, entries(vec![Ok(1), Ok(2)])).unwrap(), vec![1, 2]);
        let none: io::Result<std::vec::IntoIter<io::Result<u8>>> = Err(io::ErrorKind::NotFound.into());
        assert_eq!(listed(nowhere, none).unwrap(), Vec::<u8>::new(), "a folder not there holds nothing");
        let unlisted: io::Result<std::vec::IntoIter<io::Result<u8>>> = Err(io::ErrorKind::PermissionDenied.into());
        assert_eq!(listed(nowhere, unlisted).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let entry = listed(nowhere, entries(vec![Ok(1), Err(io::Error::other("an entry that can't be read")), Ok(3)]));
        assert!(entry.is_err(), "an entry that can't be read: {entry:?}");
        let gone_inside = listed(nowhere, entries(vec![Ok(1), Err(io::ErrorKind::NotFound.into())]));
        assert!(gone_inside.is_err(), "only the folder itself not there is none: {gone_inside:?}");
        // On disk: a file where the folder is can't be listed, and isn't taken as an empty one;
        // a folder under a file (Linux and macOS: "not a directory") is one not there.
        let dir = std::env::temp_dir().join(format!("holon-listed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a"), b"1").unwrap();
        let list = |at: PathBuf| listed(&at, fs::read_dir(&at));
        assert_eq!(list(dir.clone()).unwrap().len(), 1);
        assert!(list(dir.join("a")).is_err(), "a file where a folder is");
        assert!(list(dir.join("none")).unwrap().is_empty(), "a folder not there");
        assert!(list(dir.join("a").join("b")).unwrap().is_empty(), "a folder under a file");
        // A file read the same way: through a file is none there, the file itself is there.
        for (at, none) in [(dir.join("a").join("x"), true), (dir.join("none").join("x"), true), (dir.join("a"), false)] {
            let e = fs::read_dir(&at).err().or_else(|| fs::read(at.join("x")).err()).unwrap();
            assert_eq!(no_file_at(&at, &e), none, "{}: {e}", at.display());
        }
        assert!(!no_file_at(nowhere, &io::ErrorKind::PermissionDenied.into()));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A descriptor as `restrict_to_owner` leaves it is its owner's alone; one that inherits, or
    /// lets anyone else in, is not.
    /// A store error's Debug is its io::Error's Display, so what the store's `failed` made of
    /// it is all a `{e:?}` says (a server's: what whoever asked may be told, audit R87); the
    /// default `failed` keeps the disk's own words, for whoever runs the command line.
    #[test]
    fn a_store_errors_debug_says_what_failed_made_of_it() {
        struct Plain;
        impl AtRest for Plain {
            fn seal(&self, _: &'static str, plain: &[u8]) -> io::Result<Vec<u8>> {
                Ok(plain.to_vec())
            }
            fn open(&self, _: &'static str, sealed: &[u8]) -> io::Result<Vec<u8>> {
                Ok(sealed.to_vec())
            }
            fn name(&self, hash: &Hash) -> String {
                format!("{hash:?}")
            }
        }
        let e = Plain.failed(Path::new("x"), io::Error::other("the disk's words"));
        assert_eq!(e.to_string(), "the disk's words", "the default keeps them");
        let said = format!("{:?}", StoreError::Io(e));
        assert_eq!(said, "the disk's words", "no Custom {{ kind, error }} around it");
    }

    #[test]
    fn an_owner_only_descriptor_is_told_from_one_that_lets_others_in() {
        let me = "S-1-5-21-1-2-3-1001";
        assert!(sddl_is_owners_alone(&format!("O:{me}D:P(A;;FA;;;{me})(A;;FA;;;SY)")));
        assert!(sddl_is_owners_alone("O:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)"), "an owner SDDL writes short");
        assert!(sddl_is_owners_alone(&format!("O:{me}D:P(A;;FA;;;OW)(A;;FA;;;SY)")), "as restrict_to_owner writes it");
        assert!(!sddl_is_owners_alone(&format!("O:{me}D:AI(A;ID;FA;;;{me})(A;ID;FA;;;SY)")), "inherited from the folder");
        assert!(!sddl_is_owners_alone(&format!("O:{me}D:P(A;;FA;;;{me})(A;;FR;;;BU)")), "users may read");
        assert!(!sddl_is_owners_alone(&format!("O:{me}D:P(A;;FA;;;{me})(D;;FA;;;BU)")), "a deny entry is not ours");
        assert!(!sddl_is_owners_alone(&format!("O:{me}D:")), "no DACL entries and not protected");
    }
    use holon_core::{Edge, MapResolver, Port, Type, BOUNDARY};

    /// A recording host: captures what *would* be performed, so the loop is testable
    /// without touching the world.
    #[derive(Default)]
    struct Recorder {
        performed: Vec<(Capability, Value)>,
    }
    impl Host for Recorder {
        fn perform(&mut self, capability: Capability, payload: &Value) {
            self.performed.push((capability, payload.clone()));
        }
    }

    fn egress() -> Unit {
        Unit {
            body: UnitBody::Primitive { name: "egress".into() },
            params: vec![],
            inputs: vec![Port { name: "msg".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        }
    }
    fn nport(name: &str) -> Port {
        Port { name: name.into(), ty: Type::Number }
    }
    fn prim(name: &str, inputs: Vec<Port>, output: Type) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.into() },
            params: vec![],
            inputs,
            outputs: vec![Port { name: "out".into(), ty: output }],
        }
    }
    /// A `store_read`/`store_write` primitive carrying a real `"key"` param — both now
    /// require one to classify or (for `store_write`) even construct an effect at all.
    fn keyed_state_prim(name: &str, key: &str, inputs: Vec<Port>, output: Type) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.into() },
            params: vec![Param::frozen("key", key)],
            inputs,
            outputs: vec![Port { name: "out".into(), ty: output }],
        }
    }
    fn number(n: &str) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: "const".into() },
            params: vec![Param::frozen("type", "Number"), Param::frozen("value", n)],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Number }],
        }
    }
    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }
    fn num(n: f64) -> Value {
        Value::Number(n)
    }

    #[test]
    fn bare_sink_is_performed_once_with_settled_payload() {
        let r = MapResolver::new();
        let mut host = Recorder::default();
        fire(&egress(), &[Some(text("hi"))], &r, &mut host);
        assert_eq!(host.performed, vec![(Capability::NetworkEgress, text("hi"))]);
    }

    #[test]
    fn sink_in_a_composite_is_performed() {
        let mut r = MapResolver::new();
        let eh = r.insert(egress()).unwrap();
        let comp = Unit {
            body: UnitBody::Composite {
                children: vec![eh],
                edges: vec![
                    Edge { from_child: BOUNDARY, from_port: 0, to_child: 0, to_port: 0 },
                    Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 },
                ],
            },
            params: vec![],
            inputs: vec![Port { name: "msg".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };
        let mut host = Recorder::default();
        fire(&comp, &[Some(text("ship it"))], &r, &mut host);
        assert_eq!(host.performed, vec![(Capability::NetworkEgress, text("ship it"))]);
    }

    #[test]
    fn pure_graph_performs_nothing() {
        let r = MapResolver::new();
        let constant = number("5");
        let mut host = Recorder::default();
        fire(&constant, &[], &r, &mut host);
        assert!(host.performed.is_empty());
    }

    #[test]
    fn state_write_is_performed() {
        // A store_write is now an output-side effect (`!is_sourced`): fire performs it, with
        // its key threaded through the settled sink string (`primitives.rs`'s own encoding).
        let mut r = MapResolver::new();
        let wh = r.insert(keyed_state_prim("store_write", "var1", vec![nport("v")], Type::Effect)).unwrap();
        let comp = Unit {
            body: UnitBody::Composite {
                children: vec![wh],
                edges: vec![
                    Edge { from_child: BOUNDARY, from_port: 0, to_child: 0, to_port: 0 },
                    Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 },
                ],
            },
            params: vec![],
            inputs: vec![nport("v")],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };
        let mut host = Recorder::default();
        fire(&comp, &[Some(num(42.0))], &r, &mut host);
        assert_eq!(host.performed, vec![(Capability::StateWrite("var1".to_string()), num(42.0))]);
    }

    /// store_read → +1 → store_write, both at key `"counter"`: the canonical counter, now
    /// keyed. Shared by the state and fork tests.
    fn counter_graph() -> (MapResolver, Unit) {
        let mut r = MapResolver::new();
        let rd = r.insert(keyed_state_prim("store_read", "counter", vec![], Type::Number)).unwrap();
        let one = r.insert(number("1")).unwrap();
        let add = r.insert(prim("add", vec![nport("a"), nport("b")], Type::Number)).unwrap();
        let wr = r.insert(keyed_state_prim("store_write", "counter", vec![nport("v")], Type::Effect)).unwrap();
        let counter = Unit {
            body: UnitBody::Composite {
                children: vec![rd, one, add, wr],
                edges: vec![
                    Edge { from_child: 0, from_port: 0, to_child: 2, to_port: 0 }, // read → add.a
                    Edge { from_child: 1, from_port: 0, to_child: 2, to_port: 1 }, // one  → add.b
                    Edge { from_child: 2, from_port: 0, to_child: 3, to_port: 0 }, // add  → write.v
                    Edge { from_child: 3, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // write → out
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };
        (r, counter)
    }

    #[test]
    fn counter_remembers_across_firings() {
        // store_read → +1 → store_write, at key "counter". The host threads that one key's
        // storage through each round: reads see the prior write, and `eval` performed none of it.
        let (r, counter) = counter_graph();
        let mut host = StateHost::new(BTreeMap::from([("counter".to_string(), num(0.0))]));
        assert_eq!(host.storage().get("counter"), Some(&num(0.0)));
        host.round(&counter, &[], &r);
        assert_eq!(host.storage().get("counter"), Some(&num(1.0)));
        host.round(&counter, &[], &r);
        assert_eq!(host.storage().get("counter"), Some(&num(2.0)));
        host.round(&counter, &[], &r);
        assert_eq!(host.storage().get("counter"), Some(&num(3.0)));
    }

    /// Regression: a stored List read back as `[]` (a constant rebuilt from it was an empty `list`)
    /// and a stored Option read as absent. Every storable shape reads back exactly as stored, a
    /// sum that isn't an Option too, now that a read is handed the value itself; one holding an
    /// effect reads as absent.
    #[test]
    fn stored_values_read_back_exactly() {
        let mut r = MapResolver::new();
        let rd = r.insert(keyed_state_prim("store_read", "var1", vec![], Type::Any)).unwrap();
        let passthrough = Unit {
            body: UnitBody::Composite {
                children: vec![rd],
                edges: vec![Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        };
        let read_back = |held: Value| {
            let sourced = [(Capability::StateRead("var1".to_string()), held)];
            fire_sourced(&passthrough, &sourced, &r, &mut Recorder::default())
        };
        let some = |v: Value| Value::Sum { arm: 0, payload: Box::new(v) };
        let none = Value::Sum { arm: 1, payload: Box::new(Value::List(vec![])) };
        let list = Value::List;

        for held in [
            num(5.0),
            text("hi"),
            Value::Boolean(true),
            list(vec![]),
            list(vec![num(1.0), text("two"), Value::Boolean(false)]),
            list(vec![num(0.0); 12]), // 12 equal elements: fine, the pieces are never hashed
            list(vec![list(vec![num(1.0)]), list(vec![]), some(text("x"))]),
            some(num(5.0)),
            some(list(vec![num(1.0), num(2.0)])),
            none.clone(),
            some(none.clone()),
            Value::Record(BTreeMap::new()),
            Value::Record(
                [("id".to_string(), num(1.0)), ("done".to_string(), Value::Boolean(false)), ("tags".to_string(), list(vec![text("a")]))]
                    .into(),
            ),
            list(vec![Value::Record([("n".to_string(), some(num(2.0)))].into())]),
            Value::Sum { arm: 2, payload: Box::new(num(1.0)) },
            Value::Sum { arm: 1, payload: Box::new(num(1.0)) },
        ] {
            assert_eq!(read_back(held.clone()), vec![Some(held.clone())], "{held:?}");
        }

        // Not data: absent, never a request a read could carry to the output.
        assert_eq!(read_back(list(vec![num(1.0), Value::Effect { sink: "egress".into(), payload: Box::new(num(2.0)) }])), vec![None]);
    }

    /// Regression: `store_write(egress(x))` used to commit the `Effect` itself to the cell, and
    /// the next round, rebuilding the value as a constant, hit `unreachable!` — a panic while the
    /// caller held the state lock. Writes now refuse effects, and an effect already in storage
    /// reads as absent.
    #[test]
    fn effect_is_never_stored_and_never_panics() {
        let mut r = MapResolver::new();
        let msg = r.insert(number("1")).unwrap();
        let eg = r.insert(prim("egress", vec![Port { name: "msg".into(), ty: Type::Any }], Type::Effect)).unwrap();
        let wr = r
            .insert(keyed_state_prim("store_write", "cell", vec![Port { name: "value".into(), ty: Type::Any }], Type::Effect))
            .unwrap();
        let rd = r.insert(keyed_state_prim("store_read", "cell", vec![], Type::Any)).unwrap();
        // out0 = store_write(cell, egress(1)); out1 = store_read(cell)
        let graph = Unit {
            body: UnitBody::Composite {
                children: vec![msg, eg, wr, rd],
                edges: vec![
                    Edge { from_child: 0, from_port: 0, to_child: 1, to_port: 0 },
                    Edge { from_child: 1, from_port: 0, to_child: 2, to_port: 0 },
                    Edge { from_child: 2, from_port: 0, to_child: BOUNDARY, to_port: 0 },
                    Edge { from_child: 3, from_port: 0, to_child: BOUNDARY, to_port: 1 },
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![
                Port { name: "write".into(), ty: Type::Effect },
                Port { name: "read".into(), ty: Type::Any },
            ],
        };

        let mut host = StateHost::new(BTreeMap::new());
        host.round(&graph, &[], &r);
        assert_eq!(host.storage().get("cell"), None, "an effect request is not data");
        host.round(&graph, &[], &r); // used to panic here

        // Storage that already holds an effect (persisted before the write gate existed).
        let held = Value::Effect { sink: "egress".into(), payload: Box::new(num(1.0)) };
        let read = fire_sourced(&graph, &[(Capability::StateRead("cell".into()), held.clone())], &r, &mut Recorder::default());
        assert_eq!(read[1], None);
        let mut host = StateHost::new(BTreeMap::from([("cell".to_string(), held)]));
        host.round(&graph, &[], &r);

        assert!(!is_storable(&Value::List(vec![num(1.0), Value::Effect { sink: "egress".into(), payload: Box::new(num(2.0)) }])));
        assert!(is_storable(&Value::Sum { arm: 0, payload: Box::new(Value::List(vec![num(1.0)])) }));
    }

    // ── slice 2: computed fan-out ──────────────────────────────────────────────
    #[test]
    fn map_fans_out_one_egress_per_element() {
        // map(egress, [a,b,c]) ⇒ List[Effect{egress,a}, …] ⇒ three sends, in order. The
        // one-effect ceiling is lifted: a single graph performs many effects.
        let mut r = MapResolver::new();
        let eh = r.insert(egress()).unwrap();
        let mapper = Unit {
            body: UnitBody::Primitive { name: "map".into() },
            params: vec![Param::frozen("fn", hex(&eh))],
            inputs: vec![Port { name: "xs".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let xs = Value::List(vec![text("a"), text("b"), text("c")]);
        let mut host = Recorder::default();
        fire(&mapper, &[Some(xs)], &r, &mut host);
        assert_eq!(
            host.performed,
            vec![
                (Capability::NetworkEgress, text("a")),
                (Capability::NetworkEgress, text("b")),
                (Capability::NetworkEgress, text("c")),
            ]
        );
    }

    #[test]
    fn heterogeneous_effects_fire_in_one_round() {
        // One output carrying two *different* effects — a state write AND a send — both fire,
        // with no multi-output composite: the self-describing List[Effect] is enough.
        let mut r = MapResolver::new();
        let sw = r.insert(keyed_state_prim("store_write", "var1", vec![nport("v")], Type::Effect)).unwrap();
        let em = r.insert(egress()).unwrap();
        let lst = r
            .insert(prim(
                "list",
                vec![
                    Port { name: "x".into(), ty: Type::Effect },
                    Port { name: "y".into(), ty: Type::Effect },
                ],
                Type::list_any(),
            ))
            .unwrap();
        let comp = Unit {
            body: UnitBody::Composite {
                children: vec![sw, em, lst],
                edges: vec![
                    Edge { from_child: BOUNDARY, from_port: 0, to_child: 0, to_port: 0 }, // v   → store_write
                    Edge { from_child: BOUNDARY, from_port: 1, to_child: 1, to_port: 0 }, // msg → egress
                    Edge { from_child: 0, from_port: 0, to_child: 2, to_port: 0 },        // write → list.x
                    Edge { from_child: 1, from_port: 0, to_child: 2, to_port: 1 },        // egress → list.y
                    Edge { from_child: 2, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // list → out
                ],
            },
            params: vec![],
            inputs: vec![nport("v"), Port { name: "msg".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let mut host = Recorder::default();
        fire(&comp, &[Some(num(7.0)), Some(text("hi"))], &r, &mut host);
        assert_eq!(
            host.performed,
            vec![
                (Capability::StateWrite("var1".to_string()), num(7.0)),
                (Capability::NetworkEgress, text("hi")),
            ]
        );
    }

    // ── drive: source the world ────────────────────────────────────────────────
    /// clock (Clock) → store_write at key "counter": read the clock, commit it. A graph whose
    /// driver leaf (`clock`) has no pure compute — it must be sourced.
    fn timer_to_store() -> (MapResolver, Unit) {
        let mut r = MapResolver::new();
        let th = r.insert(prim("clock", vec![], Type::Number)).unwrap();
        let wh = r.insert(keyed_state_prim("store_write", "counter", vec![nport("v")], Type::Effect)).unwrap();
        let graph = Unit {
            body: UnitBody::Composite {
                children: vec![th, wh],
                edges: vec![
                    Edge { from_child: 0, from_port: 0, to_child: 1, to_port: 0 }, // clock → write.v
                    Edge { from_child: 1, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // write → out
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };
        (r, graph)
    }

    #[test]
    fn round_sources_a_driver() {
        // A driver (Clock) is sourced from the round's supply — the world flows in, through the
        // graph, and here lands in storage. One round threads state AND injects the world.
        let (r, graph) = timer_to_store();
        let mut host = StateHost::new(BTreeMap::from([("counter".to_string(), num(0.0))]));
        host.round(&graph, &[(Capability::Clock, num(99.0))], &r);
        assert_eq!(host.storage().get("counter"), Some(&num(99.0)));
    }

    #[test]
    fn an_undriven_driver_yields_nothing() {
        // Deploy's deliberate asymmetry with design mode: an undriven driver has no compute, so
        // the graph evaluates to None and nothing is performed — no silent default.
        let (r, graph) = timer_to_store();
        let mut host = Recorder::default();
        fire_sourced(&graph, &[], &r, &mut host); // no Clock supplied
        assert!(host.performed.is_empty());
    }

    #[test]
    fn forking_a_cells_state_is_copy_on_write() {
        // P2.6.3, the only sub-part with observable behavior. Fork = a new host over a *clone* of
        // the current state (now the whole keyed map, not one scalar); the two then diverge
        // independently. Copy-on-write falls out of storage living in the host (P2.6.1), not the
        // unit — no new mechanism. Identity is shared (both run the same `&counter`, one graph);
        // state is per-host.
        let (r, counter) = counter_graph();
        let mut original = StateHost::new(BTreeMap::from([("counter".to_string(), num(5.0))]));
        original.round(&counter, &[], &r); // original: 6

        let mut fork = StateHost::new(original.storage().clone()); // CoW: copy the whole map (6)
        original.round(&counter, &[], &r); // original: 7
        original.round(&counter, &[], &r); // original: 8
        fork.round(&counter, &[], &r); // fork: 7 (from its own 6, untouched by original)

        assert_eq!(original.storage().get("counter"), Some(&num(8.0)));
        assert_eq!(fork.storage().get("counter"), Some(&num(7.0))); // diverged — independent state
    }

    #[test]
    fn saturating_counter_is_one_atomic_conditional_update() {
        // P2.6.2 by dissolution. A conditional read-modify-write — write N+1 only while N < cap,
        // else hold — *composes* from store_read → compare → select → store_write, and the round
        // makes it atomic: the value written is computed from the value read with no gap, because
        // a round is snapshot → fire → apply and rounds are serialized (`&mut self`). The round
        // IS the transaction; no special primitive. Caps at 2: 0 → 1 → 2 → 2 → 2.
        let mut r = MapResolver::new();
        let rd = r.insert(keyed_state_prim("store_read", "counter", vec![], Type::Number)).unwrap();
        let one = r.insert(number("1")).unwrap();
        let cap = r.insert(number("2")).unwrap();
        let add = r.insert(prim("add", vec![nport("a"), nport("b")], Type::Number)).unwrap();
        let cmp = r
            .insert(Unit {
                body: UnitBody::Primitive { name: "compare".into() },
                params: vec![Param::frozen("op", "<")],
                inputs: vec![nport("a"), nport("b")],
                outputs: vec![Port { name: "out".into(), ty: Type::Boolean }],
            })
            .unwrap();
        let sel = r
            .insert(prim(
                "select",
                vec![Port { name: "cond".into(), ty: Type::Boolean }, nport("then"), nport("else")],
                Type::Number,
            ))
            .unwrap();
        let wr = r.insert(keyed_state_prim("store_write", "counter", vec![nport("v")], Type::Effect)).unwrap();
        let saturating = Unit {
            body: UnitBody::Composite {
                children: vec![rd, one, cap, add, cmp, sel, wr],
                edges: vec![
                    Edge { from_child: 0, from_port: 0, to_child: 3, to_port: 0 }, // N   → add.a
                    Edge { from_child: 1, from_port: 0, to_child: 3, to_port: 1 }, // 1   → add.b
                    Edge { from_child: 0, from_port: 0, to_child: 4, to_port: 0 }, // N   → cmp.a
                    Edge { from_child: 2, from_port: 0, to_child: 4, to_port: 1 }, // cap → cmp.b
                    Edge { from_child: 4, from_port: 0, to_child: 5, to_port: 0 }, // N<cap → sel.cond
                    Edge { from_child: 3, from_port: 0, to_child: 5, to_port: 1 }, // N+1 → sel.then
                    Edge { from_child: 0, from_port: 0, to_child: 5, to_port: 2 }, // N   → sel.else
                    Edge { from_child: 5, from_port: 0, to_child: 6, to_port: 0 }, // chosen → write.v
                    Edge { from_child: 6, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // write → out
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };

        let mut host = StateHost::new(BTreeMap::from([("counter".to_string(), num(0.0))]));
        let mut seen = vec![host.storage().get("counter").cloned().unwrap()];
        for _ in 0..4 {
            host.round(&saturating, &[], &r);
            seen.push(host.storage().get("counter").cloned().unwrap());
        }
        assert_eq!(seen, vec![num(0.0), num(1.0), num(2.0), num(2.0), num(2.0)]);
    }

    #[test]
    fn concurrent_requests_keep_their_tokens_no_crossing() {
        // P2.5.1: two requests, each `[token, data]`, processed by `map(egress, ·)`. Each reply
        // carries *its own* token because each flowed down its own pure path — non-crossing is
        // purity's theorem, not an engine feature. The token is just the boundary label the host
        // would route the reply on (real routing → platform host). Token 1 stays with "alpha",
        // token 2 with "beta"; neither crosses.
        let mut r = MapResolver::new();
        let egress = r
            .insert(Unit {
                body: UnitBody::Primitive { name: "egress".into() },
                params: vec![],
                inputs: vec![Port { name: "req".into(), ty: Type::list_any() }],
                outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
            })
            .unwrap();
        let mapper = Unit {
            body: UnitBody::Primitive { name: "map".into() },
            params: vec![Param::frozen("fn", hex(&egress))],
            inputs: vec![Port { name: "requests".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let batch = Value::List(vec![
            Value::List(vec![num(1.0), text("alpha")]), // [token=1, data="alpha"]
            Value::List(vec![num(2.0), text("beta")]),  // [token=2, data="beta"]
        ]);
        let mut host = Recorder::default();
        fire(&mapper, &[Some(batch)], &r, &mut host);
        assert_eq!(
            host.performed,
            vec![
                (Capability::NetworkEgress, Value::List(vec![num(1.0), text("alpha")])),
                (Capability::NetworkEgress, Value::List(vec![num(2.0), text("beta")])),
            ]
        );
    }

    /// Models the external system's idempotency: it remembers the keys it has performed and
    /// ignores a repeat. Dedup is on the key (`payload[0]` of a `[key, body]` pair), not the body.
    #[derive(Default)]
    struct DedupeHost {
        seen: Vec<Value>,
        performed: Vec<(Capability, Value)>,
    }
    impl Host for DedupeHost {
        fn perform(&mut self, capability: Capability, payload: &Value) {
            let key = match payload {
                Value::List(items) => items.first().cloned(),
                _ => None,
            };
            if let Some(k) = key {
                if self.seen.contains(&k) {
                    return; // already performed this key — the boundary ignores the double-fire
                }
                self.seen.push(k);
            }
            self.performed.push((capability, payload.clone()));
        }
    }

    #[test]
    fn an_idempotency_key_dedupes_a_refire() {
        // P2.5.2: the same intent fired twice reconstructs the *same* key — a pure graph is
        // deterministic (P1.4.4), so re-evaluation rebuilds an identical effect, key included.
        // The external system (modeled by DedupeHost) recognizes the repeated key and performs
        // once. Purity is both why the re-fire reproduces the effect AND why dedup works (the key
        // is stable). The engine carries the key; the user derives it from intent (here, the id).
        let mut r = MapResolver::new();
        let welcome = r
            .insert(Unit {
                body: UnitBody::Primitive { name: "const".into() },
                params: vec![Param::frozen("type", "Text"), Param::frozen("value", "welcome")],
                inputs: vec![],
                outputs: vec![Port { name: "out".into(), ty: Type::Text }],
            })
            .unwrap();
        let pair = r
            .insert(prim(
                "list",
                vec![
                    Port { name: "key".into(), ty: Type::Text },
                    Port { name: "body".into(), ty: Type::Text },
                ],
                Type::list_any(),
            ))
            .unwrap();
        let em = r
            .insert(Unit {
                body: UnitBody::Primitive { name: "egress".into() },
                params: vec![],
                inputs: vec![Port { name: "msg".into(), ty: Type::list_any() }],
                outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
            })
            .unwrap();
        let graph = Unit {
            body: UnitBody::Composite {
                children: vec![welcome, pair, em],
                edges: vec![
                    Edge { from_child: BOUNDARY, from_port: 0, to_child: 1, to_port: 0 }, // id → key (intent-derived)
                    Edge { from_child: 0, from_port: 0, to_child: 1, to_port: 1 },        // "welcome" → body
                    Edge { from_child: 1, from_port: 0, to_child: 2, to_port: 0 },        // [key,body] → egress
                    Edge { from_child: 2, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // egress → out
                ],
            },
            params: vec![],
            inputs: vec![Port { name: "id".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };

        let order = Value::Text("order-42".into());
        let mut host = DedupeHost::default();
        fire(&graph, &[Some(order.clone())], &r, &mut host); // first fire — performed
        fire(&graph, &[Some(order)], &r, &mut host); // re-fire, same intent — same key, deduped
        assert_eq!(
            host.performed,
            vec![(Capability::NetworkEgress, Value::List(vec![text("order-42"), text("welcome")]))]
        );
    }

    #[test]
    fn the_same_graph_previews_in_design_and_fires_in_deploy() {
        // P2.7.2: one graph, two modes. Design mocks the driver (whole graph pure) and performs
        // NOTHING — a safe preview: the egress Effect appears in the output but is never sent.
        // Deploy sources the driver for real and performs the send. The core never learns of modes.
        let mut r = MapResolver::new();
        let tk = r.insert(prim("clock", vec![], Type::Number)).unwrap();
        let em = r
            .insert(Unit {
                body: UnitBody::Primitive { name: "egress".into() },
                params: vec![],
                inputs: vec![Port { name: "msg".into(), ty: Type::Number }],
                outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
            })
            .unwrap();
        let graph = Unit {
            body: UnitBody::Composite {
                children: vec![tk, em],
                edges: vec![
                    Edge { from_child: 0, from_port: 0, to_child: 1, to_port: 0 }, // clock → egress
                    Edge { from_child: 1, from_port: 0, to_child: BOUNDARY, to_port: 0 }, // egress → out
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };

        // Design: driver mocked to 0, the egress Effect is *previewed*, nothing performed.
        let mut design = Recorder::default();
        let preview = run(Mode::Design, &graph, &[], &r, &mut design);
        assert_eq!(
            preview,
            vec![Some(Value::Effect { sink: "egress".into(), payload: Box::new(num(0.0)) })]
        );
        assert!(design.performed.is_empty()); // safe — design sends nothing

        // Deploy: driver sourced (42), the egress is performed for real.
        let mut deploy = Recorder::default();
        run(Mode::Deploy, &graph, &[(Capability::Clock, num(42.0))], &r, &mut deploy);
        assert_eq!(deploy.performed, vec![(Capability::NetworkEgress, num(42.0))]);
    }

    // ── P3.8.1 · content-addressed store ────────────────────────────────────

    fn unique_temp_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("holon-store-{nanos}-{n}"))
    }

    #[test]
    fn write_atomically_replaces_and_leaves_no_temp_files() {
        let dir = unique_temp_dir();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.json");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second, longer than the first").unwrap();
        write_atomically(&path, b"third").unwrap(); // shorter: no leftover tail from a truncate
        assert_eq!(fs::read(&path).unwrap(), b"third");
        let names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("doc.json")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// **Guards:** `sync_dir_of`, run after every rename the server commits by: a store value, a
    /// state head, the witness's queue, a file a run wrote.
    ///
    /// **Why:** a file's name is its folder's. A file synced and renamed into a folder that isn't
    /// can be the old one again after a power loss.
    ///
    /// **If it fails:** a write by a bare name fails (its folder is the current one, not ""), or a
    /// folder that couldn't be synced is taken as synced, and a run said done has its state or its
    /// file back as it was.
    #[test]
    fn a_renamed_files_folder_is_synced_and_a_bare_names_is_the_current_one() {
        assert!(sync_dir_of(Path::new("bare.json")).is_ok());
        let dir = unique_temp_dir();
        fs::create_dir_all(&dir).unwrap();
        assert!(sync_dir_of(&dir.join("doc.json")).is_ok());
        #[cfg(unix)]
        assert!(sync_dir_of(&dir.join("gone").join("doc.json")).is_err(), "a folder that isn't there isn't synced");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// What the store writes, and the folders it makes, are its owner's only, whatever the umask:
    /// they hold every state and value a flow keeps.
    #[cfg(unix)]
    #[test]
    fn the_store_writes_its_files_and_folders_for_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = unique_temp_dir().join("nested").join("store");
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        assert_eq!(mode(&dir), 0o700, "the store's folder");
        assert_eq!(mode(dir.parent().unwrap()), 0o700, "and one it made above it");
        let unit = store.put(&number("7")).unwrap();
        let value = store.put_value(&Value::Text("a secret-ish state".into())).unwrap();
        assert_eq!(mode(&store.path(&unit)), 0o600, "a unit");
        assert_eq!(mode(&store.values_dir()), 0o700, "the values' folder");
        assert_eq!(mode(&store.value_path(&value)), 0o600, "a value");
        // A file there already, readable by others, is written again for its owner only.
        let other = dir.join("doc.json");
        fs::write(&other, b"old").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomically(&other, b"new").unwrap();
        assert_eq!(mode(&other), 0o600);
        fs::remove_dir_all(dir.parent().unwrap().parent().unwrap()).unwrap();
    }

    /// Guards: a run's values, put as one batch and kept with one sync of the journal, are there
    /// after a crash that lost their own files (one gone, one cut short): opening the store writes
    /// them again from the journal; a record the crash cut short is left out, and the store still
    /// opens; the journal's segments are gone once replayed (journal.rs).
    /// Why: a run's values are written without a sync each, so a run costs one sync, not thirty
    /// (holon-hq's /add: 384 ms, 280 of them syncing values); the journal is what keeps them.
    /// If it fails: FileStore::new's replay, or Journal::commit, lost what a commit kept.
    #[test]
    fn values_a_run_kept_with_one_sync_survive_a_crash_that_lost_their_files() {
        let dir = unique_temp_dir().join("journal-crash");
        let (gone, cut, kept) = {
            let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
            let gone = store.put_value_batched(&Value::Text("its file lost".into())).unwrap();
            let cut = store.put_value_batched(&Value::Text("its file cut short".into())).unwrap();
            let kept = store.put_value_batched(&Value::Text("its file whole".into())).unwrap();
            store.commit_batch().unwrap();
            fs::remove_file(store.value_path(&gone)).unwrap();
            let whole = fs::read(store.value_path(&cut)).unwrap();
            fs::write(store.value_path(&cut), &whole[..whole.len() / 2]).unwrap();
            (gone, cut, kept)
        };
        // A record the crash cut short, after the whole ones.
        let journal = dir.join("values").join("journal");
        let segment = fs::read_dir(&journal).unwrap().flatten().map(|e| e.path()).next().expect("a segment");
        let mut f = fs::OpenOptions::new().append(true).open(&segment).unwrap();
        f.write_all(&[200, 0, 0, 0]).unwrap();
        f.write_all(&[5u8; 32]).unwrap();
        f.write_all(b"cut").unwrap();
        drop(f);
        let store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        for (hash, text) in [(gone, "its file lost"), (cut, "its file cut short"), (kept, "its file whole")] {
            assert_eq!(store.get_value(&hash).unwrap(), Some(Value::Text(text.into())), "{text}");
        }
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 0, "every segment replayed and removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Every file under `dir` and its bytes: what a row compares before and after.
    fn tree(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    out.insert(p.clone(), fs::read(&p).unwrap());
                }
            }
        }
        out
    }

    /// **Guards:** opening a store a crash left writes nothing (`FileStore::open`): every value
    /// reads whole meanwhile, from its own file where that is whole by its hash and from the
    /// journal's copy where it isn't (gone, or there but cut short); `write_back` then writes
    /// them, and removes the segments. A journal refusal (a file in it that isn't Holon's), after
    /// a segment whose values were left only in it, leaves every file as it was.
    ///
    /// **Why:** a start that is refused changes nothing (the owner, 2026-12-11): the journal is
    /// written back once nothing can refuse the start, and read through until then, since the
    /// flows' states are loaded before (holon's main.rs).
    ///
    /// **Break:** write back in `FileStore::open`: the tree after the opening differs. Prefer the
    /// value's own file without checking it by its hash in `get_value`: the value cut short isn't
    /// read. Write back in `Journal::open`'s loop: the refused opening has written a value.
    #[test]
    fn a_store_a_crash_left_is_read_through_and_written_back_only_when_asked() {
        let dir = unique_temp_dir().join("journal-later");
        let at_rest = test_seal::sealing();
        let (gone, cut, kept) = {
            let mut store = FileStore::new(&dir, std::sync::Arc::clone(&at_rest)).unwrap();
            let gone = store.put_value_batched(&Value::Text("its file lost".into())).unwrap();
            let cut = store.put_value_batched(&Value::Text("its file cut short".into())).unwrap();
            let kept = store.put_value_batched(&Value::Text("its file whole".into())).unwrap();
            store.commit_batch().unwrap();
            fs::remove_file(store.value_path(&gone)).unwrap();
            let whole = fs::read(store.value_path(&cut)).unwrap();
            fs::write(store.value_path(&cut), &whole[..whole.len() / 2]).unwrap();
            (gone, cut, kept)
        };
        let journal = dir.join("values").join("journal");
        let values = [(gone, "its file lost"), (cut, "its file cut short"), (kept, "its file whole")];
        // A later file in the journal that isn't Holon's: the opening refuses, having written nothing.
        let alien = journal.join("ffffffffffffffff-00000000.journal");
        fs::write(&alien, b"something else").unwrap();
        let before = tree(&dir);
        assert!(FileStore::open(&dir, std::sync::Arc::clone(&at_rest)).is_err(), "refused");
        assert_eq!(tree(&dir), before, "a refused opening wrote nothing");
        fs::remove_file(&alien).unwrap();
        // Opened: nothing written, every value read whole.
        let before = tree(&dir);
        let mut store = FileStore::open(&dir, std::sync::Arc::clone(&at_rest)).unwrap();
        for (hash, text) in values {
            assert_eq!(store.get_value(&hash).unwrap(), Some(Value::Text(text.into())), "{text}, before the write-back");
        }
        assert_eq!(tree(&dir), before, "the opening and its reads wrote nothing");
        // Written back: the segments gone, every value its own file's.
        assert_eq!(store.write_back().unwrap(), 3);
        assert_eq!(store.write_back().unwrap(), 0, "not a second time");
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 0, "every segment removed");
        drop(store);
        let store = FileStore::open(&dir, at_rest).unwrap();
        for (hash, text) in values {
            assert_eq!(store.get_value(&hash).unwrap(), Some(Value::Text(text.into())), "{text}, from its own file");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a closed segment is settled (each value file it lists synced, then it removed),
    /// the values still read; one value's file gone meanwhile (packed or swept) doesn't stop it.
    /// Why: a segment left would be replayed at each start, and the journal would only grow.
    /// If it fails: Settle::settle, or Journal::commit's closing of a full segment.
    #[test]
    fn a_full_segment_is_settled_and_removed() {
        let dir = unique_temp_dir().join("journal-settle");
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        let settle = store.journal_settle().unwrap();
        let mut hashes = Vec::new();
        for i in 0..5 {
            hashes.push(store.put_value_batched(&Value::Text(format!("{i}").repeat(300_000))).unwrap());
            store.commit_batch().unwrap();
        }
        fs::remove_file(store.value_path(&hashes[0])).unwrap();
        assert_eq!(settle.settle().unwrap(), 1, "the full segment");
        let journal = dir.join("values").join("journal");
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 1, "the one being written stays");
        for (i, h) in hashes.iter().enumerate().skip(1) {
            assert_eq!(store.get_value(h).unwrap(), Some(Value::Text(format!("{i}").repeat(300_000))));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a value's file there but not whole (emptied, cut short, another's bytes), as a
    /// power loss may leave one a process wrote without a sync, is written again by the next
    /// process's first put of that value, batched or not, and reads.
    /// Why: a put trusted a file by its name alone, so a head could name a value whose file was
    /// empty, and the flow pause as damaged (review of the journal, 2026-12-08).
    /// If it fails: FileStore::value_file_holds, or a put that skips on the file being there.
    #[test]
    fn a_value_file_there_but_not_whole_is_written_again_by_the_next_put() {
        let dir = unique_temp_dir().join("journal-mend");
        let other_file = {
            let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
            let other = store.put_value(&Value::Text("another value".into())).unwrap();
            fs::read(store.value_path(&other)).unwrap()
        };
        for (i, damage) in ["emptied", "cut short", "another's bytes"].into_iter().enumerate() {
            for batched in [false, true] {
                let value = Value::Text(format!("value {i} {batched}"));
                let (hash, path) = {
                    let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
                    let hash = store.put_value_batched(&value).unwrap();
                    // Kept and settled: no journal record left to write it back.
                    store.close_journal().unwrap();
                    store.journal_settle().unwrap().settle().unwrap();
                    (hash, store.value_path(&hash))
                };
                let whole = fs::read(&path).unwrap();
                fs::write(&path, match damage {
                    "emptied" => Vec::new(),
                    "cut short" => whole[..whole.len() / 2].to_vec(),
                    _ => other_file.clone(),
                })
                .unwrap();
                // As the machine starts again: a process that never wrote it.
                let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
                assert!(store.get_value(&hash).is_err(), "{damage}: damaged as set");
                if batched {
                    store.put_value_batched(&value).unwrap();
                    store.commit_batch().unwrap();
                } else {
                    store.put_value(&value).unwrap();
                }
                assert_eq!(store.get_value(&hash).unwrap(), Some(value), "{damage}, batched {batched}: mended");
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a value file a process left whole but never committed (killed before its run's
    /// commit) is made durable by the next process's put before it is trusted: a batched put notes
    /// it in the journal (nothing written), and its commit keeps it; one this process made
    /// durable itself is trusted after with nothing noted.
    /// Why: whole in the system's memory, such a file may not be on disk; trusted by its read
    /// alone, a head could name it and a power cut take it (second review of the journal).
    /// If it fails: FileStore::value_file's Whole isn't noted (put_value_batched), or Kept isn't.
    #[test]
    fn a_file_found_whole_but_never_kept_is_kept_before_it_is_trusted() {
        let dir = unique_temp_dir().join("journal-found");
        let value = Value::Text("left by a process killed before its commit".into());
        {
            let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
            store.put_value_batched(&value).unwrap();
            // Killed: no commit, the record lost with the process.
            store.journal.lose_pending();
        }
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        store.put_value_batched(&value).unwrap();
        assert!(store.journal.has_pending(), "found whole, not made durable by this process: noted");
        store.commit_batch().unwrap();
        store.put_value_batched(&value).unwrap();
        assert!(!store.journal.has_pending(), "made durable by this process: trusted, nothing noted");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a put not batched, of a value a batch still pending wrote, commits that batch
    /// before it returns: its file is kept on disk before that put says the value is.
    /// Why: the file of a batch not yet committed is whole but unsynced; a durable put (a claim,
    /// a deploy) skipping it would name a value a power loss can take.
    /// If it fails: FileStore::put_value doesn't commit the journal's pending records first.
    #[test]
    fn a_put_not_batched_commits_the_batch_still_pending() {
        let dir = unique_temp_dir().join("journal-pending");
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        let value = Value::Text("a batch's value".into());
        store.put_value_batched(&value).unwrap();
        assert!(store.journal.has_pending());
        store.put_value(&value).unwrap();
        assert!(!store.journal.has_pending(), "committed by the put");
        let journal = dir.join("values").join("journal");
        let segment = fs::read_dir(&journal).unwrap().flatten().map(|e| e.path()).next().expect("a segment");
        assert_eq!(journal::records(&fs::read(segment).unwrap()[journal::MAGIC.len()..]).len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a journal segment the server can't read stops the store from opening, saying
    /// so, and is kept: a record whole on disk (its CRC right) that doesn't open (as with other
    /// keys), or a file that isn't a segment; one cut short as it was begun (a part of MAGIC) is
    /// a crash's, removed, and the store opens.
    /// Why: replay removed every segment after reading what it could, so a start with the wrong
    /// keys threw away values nothing else held (review of the journal, 2026-12-08).
    /// If it fails: Journal::open takes what it can't read as a crash's.
    #[test]
    fn a_journal_segment_it_cant_read_stops_the_store_opening_and_is_kept() {
        let dir = unique_temp_dir().join("journal-refuse");
        let journal = dir.join("values").join("journal");
        {
            let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
            store.put_value_batched(&Value::Text("kept by the journal".into())).unwrap();
            store.commit_batch().unwrap();
        }
        let segment = fs::read_dir(&journal).unwrap().flatten().map(|e| e.path()).next().expect("a segment");
        let good = fs::read(&segment).unwrap();
        // The record changed inside its seal, its frame's CRC made right again: whole on disk.
        let mut bad = good.clone();
        let at = journal::MAGIC.len();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        let crc = journal::crc32(&bad[at..at + 4], &bad[at + 8..]);
        bad[at + 4..at + 8].copy_from_slice(&crc.to_le_bytes());
        // A record that opens, but whose value isn't the one it names: the key is right, so the
        // words don't send the person to another key file, and they name no hash.
        let at_rest = test_seal::sealing();
        let mut plain = at_rest.open(role::JOURNAL, &good[at + 8..]).unwrap();
        let named = holon_core::hex(Hash::try_from(&plain[..32]).unwrap());
        plain[0] ^= 1;
        let other = holon_core::hex(Hash::try_from(&plain[..32]).unwrap());
        let resealed = at_rest.seal(role::JOURNAL, &plain).unwrap();
        let mut mismatched = good[..at].to_vec();
        let len = (resealed.len() as u32).to_le_bytes();
        mismatched.extend_from_slice(&len);
        mismatched.extend_from_slice(&journal::crc32(&len, &resealed).to_le_bytes());
        mismatched.extend_from_slice(&resealed);
        for (what, bytes) in [("a record that doesn't open", bad), ("a record not its value", mismatched), ("not a segment", b"something else".to_vec())] {
            fs::write(&segment, &bytes).unwrap();
            let refused = FileStore::new(&dir, test_seal::sealing()).err().unwrap_or_else(|| panic!("{what}: the store opened"));
            assert!(refused.to_string().contains("can't open its storage folder"), "{what}: {refused}");
            let said = refused.to_string();
            assert!(!said.contains(&named) && !said.contains(&other), "{what}: names a hash: {said}");
            if what == "a record not its value" {
                assert!(said.contains("is damaged") && said.contains("report it") && !said.contains("key file"), "{what}: {said}");
            }
            assert_eq!(fs::read(&segment).unwrap(), bytes, "{what}: kept as it was");
        }
        fs::write(&segment, &journal::MAGIC[..3]).unwrap();
        FileStore::new(&dir, test_seal::sealing()).unwrap();
        assert!(!segment.exists(), "cut short as it was begun: removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: settling a segment already gone counts it settled, and the next settle has
    /// nothing left to do.
    /// Why: one gone was retried, and its error printed, every two seconds for good.
    /// If it fails: journal::remove counts a segment not found as a failure.
    #[test]
    fn a_segment_already_gone_is_settled() {
        let dir = unique_temp_dir().join("journal-gone");
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        let settle = store.journal_settle().unwrap();
        store.put_value_batched(&Value::Text("one".into())).unwrap();
        store.close_journal().unwrap();
        let journal = dir.join("values").join("journal");
        for segment in fs::read_dir(&journal).unwrap().flatten() {
            fs::remove_file(segment.path()).unwrap();
        }
        assert_eq!(settle.settle().unwrap(), 1);
        assert_eq!(settle.settle().unwrap(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Guards: a value in none of the store's files it could read is none while every pack
    /// opened, and an error, never none, while a pack it may be in couldn't be read as the store
    /// opened; a loose value, and another pack's, still read; the pack read again, none again
    /// (release audit R92).
    /// Why: taken as none, a restore's preview said a key it would bring back is absent, and a
    /// text a run kept that it is no longer kept, while their pack was only unreadable.
    /// If it fails: `FileStore::not_there` answers none past a pack it couldn't read.
    #[test]
    fn a_value_not_found_while_a_pack_is_unread_is_an_error_not_none() {
        let dir = unique_temp_dir().join("unread-pack");
        let mut store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        // A value put, then taken out of its file into a pack of its own, as the sweep packs.
        let packed = |store: &mut FileStore, text: &str| {
            let hash = store.put_value(&Value::Text(text.into())).unwrap();
            let sealed = fs::read(store.value_path(&hash)).unwrap();
            let bytes = store.packs().at_rest().open(role::VALUE, &sealed).unwrap();
            store.packs().pack(&[(hash, bytes)]).unwrap();
            fs::remove_file(store.value_path(&hash)).unwrap();
            hash
        };
        let packs = store.values_dir().join("packs");
        let first = packed(&mut store, "packed first");
        let first_pack = fs::read_dir(&packs).unwrap().flatten().map(|e| e.path()).next().unwrap();
        let second = packed(&mut store, "packed second");
        let loose = store.put_value(&Value::Text("loose".into())).unwrap();
        let never = [9u8; 32];
        assert_eq!(store.get_value(&never).unwrap(), None, "never put, every pack read: none");
        let whole = fs::read(&first_pack).unwrap();
        fs::write(&first_pack, &whole[..whole.len() - 10]).unwrap();
        // Dropped, so the store opened again opens its packs again (a process shares them).
        drop(store);
        let store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        assert_eq!(store.packs().unreadable().len(), 1, "the pack cut short, said");
        assert!(store.get_value(&first).is_err(), "its value, in the pack it couldn't read: an error");
        assert!(store.get_value(&never).is_err(), "one never put can't be told from those: an error too");
        assert_eq!(store.get_value(&second).unwrap(), Some(Value::Text("packed second".into())), "another pack's, read");
        assert_eq!(store.get_value(&loose).unwrap(), Some(Value::Text("loose".into())), "a loose one, read");
        fs::write(&first_pack, &whole).unwrap();
        drop(store);
        let store = FileStore::new(&dir, test_seal::sealing()).unwrap();
        assert_eq!(store.get_value(&first).unwrap(), Some(Value::Text("packed first".into())), "the pack read again");
        assert_eq!(store.get_value(&never).unwrap(), None, "and none is none again");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_put_then_get_round_trips() {
        let mut s = MemStore::new();
        let u = number("42");
        let key = s.put(&u).unwrap();
        assert_eq!(key, hash_unit(&u).unwrap()); // filed under its identity
        assert_eq!(s.get(&key).unwrap(), Some(u));
    }

    #[test]
    fn store_get_missing_is_none() {
        let s = MemStore::new();
        assert!(s.get(&[7u8; 32]).unwrap().is_none());
    }

    #[test]
    fn store_is_content_addressed() {
        let mut s = MemStore::new();
        let add = || prim("add", vec![nport("a"), nport("b")], Type::Number);
        let mul = || prim("multiply", vec![nport("a"), nport("b")], Type::Number);
        let k1 = s.put(&add()).unwrap();
        let k2 = s.put(&add()).unwrap();
        let k3 = s.put(&mul()).unwrap();
        assert_eq!(k1, k2); // same unit ⇒ same key
        assert_ne!(k1, k3); // different unit ⇒ different key
    }

    #[test]
    fn store_rejects_a_corrupted_blob() {
        let mut s = MemStore::new();
        let key = s.put(&number("1")).unwrap();
        s.blobs.get_mut(&key).unwrap()[2] ^= 0xff; // tamper with the stored bytes
        match s.get(&key) {
            Err(StoreError::Corrupt { .. }) | Err(StoreError::Decode(_)) => {}
            other => panic!("expected a tampered blob to be rejected, got {other:?}"),
        }
    }

    #[test]
    fn file_store_round_trips_on_disk() {
        let dir = unique_temp_dir();
        let u = number("7");
        let key = {
            let mut s = FileStore::new(&dir, test_seal::sealing()).unwrap();
            let key = s.put(&u).unwrap();
            // A file named by a keyed hash of its hash, never the hash itself, and sealed.
            assert!(!dir.join(hex(&key)).exists());
            let on_disk = fs::read(dir.join(test_seal::Sealing.name(&key))).unwrap();
            assert!(on_disk.starts_with(test_seal::MAGIC));
            key
        };
        // A fresh handle on the same root fetches it back, identical.
        let s2 = FileStore::new(&dir, test_seal::sealing()).unwrap();
        assert_eq!(s2.get(&key).unwrap(), Some(u.clone()));
        // A file that doesn't open (plain where a sealed one belongs, or sealed as a value) is an
        // error, not a unit.
        let (_, plain) = encode_keyed(&u).unwrap();
        fs::write(dir.join(test_seal::Sealing.name(&key)), &plain).unwrap();
        assert!(matches!(s2.get(&key), Err(StoreError::Io(_))));
        fs::write(dir.join(test_seal::Sealing.name(&key)), test_seal::Sealing.seal(role::VALUE, &plain).unwrap()).unwrap();
        assert!(matches!(s2.get(&key), Err(StoreError::Io(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}