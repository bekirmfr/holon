//! `holon`: one command for Holon. `holon serve` runs the server (below); `new`/`check`/`show`/
//! `fmt`/`types` handle flow files (flowcmd.rs); `deploy`, `call`, `grant` and the rest talk to a
//! running server (the `*cmd.rs` files, cmdline.rs, local.rs); `editor` is the terminal editor
//! (workbench/), `mcp` the agent's tools (mcp.rs), `lsp` the language server (lsp.rs); and
//! `version`, `update`, `uninstall` and `migrate` look after the installation (selfmanage.rs,
//! migrate.rs). `holon-server`, the name releases before 0.1.0-rc.4 installed, is an alias kept
//! for scripts (src/bin/holon-server.rs).
//!
//! **Marks:** docs/engineering/components/holon.md#5
//!
//! The server has two planes. The control plane is the API the editor and the commands use, on
//! `rouille` at `--at` (routed by http.rs); the data plane is one listener per deployed server
//! flow, on its own port, on `hyper` over `tokio` (dataplane.rs, listeners.rs). Every run goes
//! through the same path (firing.rs) and is recorded (recorder.rs). It adds no trust of its own
//! to what content addressing gives: every unit and value read from the store is checked against
//! its hash (`Store::get`, holon-host; docs/L4s/P4.5-P4.6-transport-scoping-L4.md). What it adds
//! is who may ask (access.rs, can.rs) and what a run may do (permissions.rs).
//! docs/engineering/components/holon.md maps the modules, what `serve` builds and the locks; the
//! steps that built it are in docs/JOURNAL.md.
//!
//! Binds `127.0.0.1` unless told another address (`--at`), and answers only a `Host` and an
//! `Origin` it knows (localhost, or a name given with `--allow-host` / `--allow-origin`): CORS
//! never `*`. CORS alone never stopped a request from *running*, so every request first passes
//! `reject_untrusted` (Host, Origin, Content-Type), bodies are capped at `MAX_BODY_BYTES`, and
//! no more than `MAX_IN_FLIGHT` are answered at once, `MAX_FROM_ONE` from one client (its
//! address, or behind a proxy given with `--trust-proxy` the one it forwarded for). Everyone signs
//! in (access.rs): accounts with roles, API tokens, an identity provider, or this machine's own
//! user through the run file (local.rs); docs/engineering/themes/security.md says what each guards
//! and what it doesn't.

/// Counts the bytes each thread holds, so a round is held to the memory it is granted
/// (`max_memory`, holon_core::memory), and the server to what it may hold in all (`--max-memory`).
#[global_allocator]
static ALLOCATOR: holon_core::memory::Counting<std::alloc::System> = holon_core::memory::Counting(std::alloc::System);

mod access;
mod access_proposals;
mod accesscmd;
mod accounts;
mod accountscmd;
mod decidecmd;
mod waitcmd;
mod deploycmd;
mod replaycmd;
mod activity;
mod arrivals;
mod at_rest;
mod auth;
mod bindings;
mod blobs;
mod bounds;
mod calls;
mod can;
mod changes;
mod channels;
mod claims;
mod cmdline;
mod oidc;
mod opscmd;
mod collections;
mod data;
mod databases;
mod dataplane;
mod mails;
mod smtp;
mod imap;
mod oauth;
mod inbox;
mod sse;
mod ws;
mod feeds;
mod listen;
mod subscriptions;
mod sigv4;
mod sqs;
mod spools;
mod queues;
mod dequeue;
mod deploy;
mod editor;
mod durable;
mod engines;
mod events;
mod failing;
mod faults;
mod mongo;
mod firing;
// The test unit the tests stage.
#[cfg(test)]
mod fixtures;
mod grantcmd;
mod floors;
mod grants;
mod heads;
mod history;
mod jsonedit;
mod keys;
mod flowcmd;
mod flows;
mod flowscmd;
mod folders;
mod http;
mod lifecycle;
mod listeners;
mod logs;
mod logscmd;
mod load;
mod locks;
mod local;
mod logincmd;
mod lsp;
mod migrate;
mod mcp;
mod mcphosts;
mod outbound;
mod paths;
mod permissions;
mod persist;
mod proposals;
mod pick;
mod never_keep;
mod ranges;
mod recorder;
mod restore;
mod scheduler;
mod storage;
mod summary;
// The table of every surface that reaches a server (R60): its tests, and the manual's page.
#[cfg(test)]
mod surfaces;
mod sweep;
mod sealing;
mod stopping;
mod sync;
mod secret_sources;
mod secretcmd;
mod settingscmd;
mod secrets;
mod selfmanage;
mod skipped;
mod taint;
mod touches;
#[cfg(test)]
mod tests;
mod units;
mod verify;
mod websockets;
mod wire;
mod workbench;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use crate::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use holon_core::{
    capabilities, child_refs, decode_preimage, encode_preimage, hash_unit, hash_value, parse_hash, run_id,
    state_root,
    read_server, Capability, Server, Hash, MapResolver, Param, Resolver, Unit, UnitBody,
    Value,
};
// The tests' units (fixtures.rs, tests.rs), through `use crate::*`.
#[cfg(test)]
use holon_core::{Port, Type};
use holon_host::{
    is_storable, FileStore, Host, InsertError, MemStore,
    run_rounds, Waiting, Round, State, Store, StoreError,
};
use lifecycle::{Lifecycle, RunFrom, Session, Status};
use recorder::{Log, LogCell, LogEntry};
use rouille::{Request, Response};
use serde::{Deserialize, Serialize};

// Every module's items, so the handlers keep calling each other by bare name, as when this was
// one file (each module does `use crate::*` for the same reason).
use deploy::*;
use firing::*;
#[cfg(test)]
use fixtures::*;
use flows::*;
use http::*;
use listeners::*;
use paths::{HostPath, Place};
use permissions::{Grant, Manifest, Permit, Policy, Requirements};
use secrets::{Redactor, SecretStore, Vault};
use durable::{ParkedRun, Resumed, RunWaits};
use persist::*;
use scheduler::*;
use units::*;
use wire::*;

/// The server's own files, which no folder may be or hold: those it was given (`files`), what it
/// keeps beside its deployments file (`BESIDE_DEPLOYMENTS`) and beside its secrets file (their
/// audit), the `.env` it reads secrets from, and the root key's file.
fn server_files(files: &[&String], deployments: &str, secrets: &str, dotenv: Option<&str>, key: Option<&sealing::KeySource>) -> Vec<PathBuf> {
    let mut own: Vec<PathBuf> = files.iter().filter(|p| p.as_str() != ":memory:").map(PathBuf::from).collect();
    if deployments != ":memory:" {
        own.extend(BESIDE_DEPLOYMENTS.iter().map(|(beside, _)| Path::new(deployments).with_extension(beside)));
    }
    if secrets != ":memory:" {
        own.push(Path::new(secrets).with_extension("audit.jsonl"));
    }
    own.extend(dotenv.map(PathBuf::from));
    if let Some(sealing::KeySource::File(path)) = key {
        own.push(path.clone());
    }
    own
}

/// Any concrete `Store` backend, boxed so the server picks one at startup without the rest of
/// the file branching on which. `Store`'s own trait shape (no generics, no `Self`-returning
/// methods) is already object-safe — this isn't a new abstraction, just `dyn` over the one
/// that exists.
type DynStore = Box<dyn Store + Send>;

/// A cheap-to-clone handle onto one shared `DynStore`. Implements `Store` itself by locking and
/// delegating, so each clone (a run's, the server's for `/unit`) locks the same underlying
/// `Mutex` and sees the same data.
/// The second part is the hub through which flows call each other (calls.rs); the third notes
/// the values put lately, for a sweep to spare (sweep.rs); the fourth keeps
/// the closures runs have loaded (units.rs's `FlowCache`); the fifth the values runs have read
/// from disk or put (units.rs's `ValueCache`).
/// The sixth says whether this handle puts its values as a run's (`batching`): kept on disk once
/// `end_batch` returns, all with one sync (holon-host's journal.rs).
#[derive(Clone)]
struct SharedStore(Arc<Mutex<DynStore>>, Arc<calls::Hub>, Arc<sweep::Puts>, Arc<units::FlowCache>, Arc<units::ValueCache>, bool);

impl SharedStore {
    /// A handle onto `backend`, which no run can yet reach the other deployments through: the
    /// server connects that once its table of deployments exists (`calls::Hub::connect`).
    fn new(backend: DynStore) -> SharedStore {
        // In memory already: nothing to keep beside it.
        SharedStore(Arc::new(Mutex::new(backend)), Arc::default(), Arc::default(), Arc::default(), Arc::new(units::ValueCache::with_budget(0)), false)
    }

    /// The same onto a `FileStore` keeping its values in `values`, which a sweep may clear.
    fn on_disk(backend: DynStore, values: PathBuf) -> SharedStore {
        SharedStore(Arc::new(Mutex::new(backend)), Arc::default(), Arc::new(sweep::Puts::at(values, at_rest::store())), Arc::default(), Arc::default(), false)
    }
}

impl SharedStore {
    /// Put `value` (as a run's when `batched`), then note it for the sweep (sweep.rs's `Puts`) and
    /// keep it in memory (units.rs's `ValueCache`), all with the store held: a sweep holds it too
    /// while it looks at a value and removes it, and lets go of what it removed from memory after,
    /// so it sees the whole put or none of it, never a put whose value it then removes. The one
    /// form both kinds of put take.
    fn put_held(&self, value: &Value, batched: bool) -> Result<Hash, StoreError> {
        let mut store = self.0.lock().unwrap();
        let hash = if batched { store.put_value_batched(value)? } else { store.put_value(value)? };
        #[cfg(test)]
        between_put_and_note();
        self.2.put(hash);
        // Kept as one read is: the next write's walk of a collection finds the nodes this one
        // just put in memory, not in their files. The cache's lock is a leaf, taken under this.
        self.4.keep(hash, value);
        Ok(hash)
    }
}

#[cfg(test)]
thread_local! {
    /// What a test runs as a put on this thread has its value in the store but isn't yet noted:
    /// where a sweep must not come between.
    static BETWEEN_PUT_AND_NOTE: std::cell::RefCell<Option<Box<dyn FnMut()>>> = std::cell::RefCell::new(None);
}

/// Run `hook` at each put on this thread between the store's taking the value and its note, until
/// it is set to none.
#[cfg(test)]
fn at_each_put(hook: Option<Box<dyn FnMut()>>) {
    BETWEEN_PUT_AND_NOTE.with(|h| *h.borrow_mut() = hook);
}

#[cfg(test)]
fn between_put_and_note() {
    BETWEEN_PUT_AND_NOTE.with(|h| {
        if let Some(hook) = h.borrow_mut().as_mut() {
            hook()
        }
    });
}

impl SharedStore {
    /// A handle putting its values as one run's: none kept on disk until `end_batch` (a run's
    /// commit, firing.rs's keep_state, before its state head is written).
    fn batching(&self) -> SharedStore {
        SharedStore(Arc::clone(&self.0), Arc::clone(&self.1), Arc::clone(&self.2), Arc::clone(&self.3), Arc::clone(&self.4), true)
    }
    /// Keep on disk every value put as a run's so far.
    fn end_batch(&self) -> Result<(), holon_host::StoreError> {
        self.0.lock().unwrap().commit_batch()
    }
    /// Empty the store's journal (holon-host's journal.rs): the segment being written closed under
    /// the store's lock, then every value its segments list synced to its own file with no lock
    /// held. Every two seconds, before a sweep (which packs and removes value files: none left in
    /// a journal to replay), and as the server stops.
    /// Its error is in plain words, never a debug form: a disk's error as the store says it (a
    /// `StoreError`'s Debug is its Display, holon-host's lib.rs) or the system's reason
    /// (`unsettled`'s row: tests/held.rs).
    fn settle_journal(&self) -> Result<(), String> {
        let settle = {
            let mut store = self.0.lock().unwrap();
            store.close_journal().map_err(|e| format!("{e:?}"))?;
            store.journal_settle()
        };
        settle.map_or(Ok(()), |s| s.settle().map(|_| ()).map_err(|e| e.to_string()))
    }
}

/// When the store's journal couldn't be emptied (`SharedStore::settle_journal`): every two
/// seconds, as the server stops, or before a storage clean-up.
#[derive(Clone, Copy)]
pub(crate) enum Settling {
    Tick,
    Stop,
    Sweep,
}

/// The line the server prints when the store's journal couldn't be emptied, `e` its error in plain
/// words: one place for the three.
pub(crate) fn unsettled(when: Settling, e: &str) -> String {
    match when {
        Settling::Tick => format!("holon: some recently saved data couldn't be moved into its own files yet ({e}). It is safe in the journal, and Holon tries again in a moment. {}.", holon_host::journal::WRITABLE),
        Settling::Stop => format!("holon: stopping: some recently saved data couldn't be moved into its own files. It is safe in the journal, and the next start finishes moving it: {e}"),
        Settling::Sweep => format!("holon: some recently saved data couldn't be moved into its own files before the storage clean-up. It is safe in the journal; the clean-up goes ahead: {e}"),
    }
}

impl Store for SharedStore {
    fn put(&mut self, unit: &Unit) -> Result<Hash, StoreError> {
        self.0.lock().unwrap().put(unit)
    }
    fn get(&self, key: &Hash) -> Result<Option<Unit>, StoreError> {
        self.0.lock().unwrap().get(key)
    }
    fn put_value(&mut self, value: &Value) -> Result<Hash, StoreError> {
        self.put_held(value, self.5)
    }
    fn put_value_batched(&mut self, value: &Value) -> Result<Hash, StoreError> {
        self.put_held(value, true)
    }
    fn commit_batch(&mut self) -> Result<(), StoreError> {
        self.0.lock().unwrap().commit_batch()
    }
    fn close_journal(&mut self) -> Result<(), StoreError> {
        self.0.lock().unwrap().close_journal()
    }
    fn write_back(&mut self) -> Result<usize, StoreError> {
        self.0.lock().unwrap().write_back()
    }
    fn journal_settle(&self) -> Option<holon_host::journal::Settle> {
        self.0.lock().unwrap().journal_settle()
    }
    fn sync(&mut self) -> Result<(), StoreError> {
        self.0.lock().unwrap().sync()
    }
    fn get_value(&self, key: &Hash) -> Result<Option<Value>, StoreError> {
        // A value is its hash's forever, so one read from disk once is the same one kept.
        if let Some(value) = self.4.get(key) {
            return Ok(Some(value));
        }
        let value = self.0.lock().unwrap().get_value(key)?;
        if let Some(v) = &value {
            self.4.keep(*key, v);
        }
        Ok(value)
    }
}

/// Everything a request handler needs. `deployments` is its own `Mutex` (not folded into
/// `SharedStore`'s locking) since it needs its own lock scope distinct from a single store
/// put/get.
struct AppState {
    store: SharedStore,
    /// slug → deployment. `Arc` (not just `Mutex`) because the clock scheduler thread
    /// (`spawn_clock_scheduler`) needs its own independent handle onto the same table, cloned
    /// before `AppState` is built — the same `Send`-shared-handle shape `SharedStore` already
    /// uses for the store itself. It is persisted write-through to `deployments_path` (see
    /// `persist_deployments`/`load_deployments`): a deployment definition surviving a restart
    /// is the whole point of "standing."
    deployments: Arc<Mutex<BTreeMap<String, Deployment>>>,
    /// Where `deployments` is persisted, or nowhere (`--deployments :memory:`, matching
    /// `--store`'s own convention) to opt out entirely.
    deployments_path: Place,
    /// name → saved flow, as its text. A flow is a *workspace file*, saved and re-opened by name,
    /// deliberately NOT a content-addressed unit: a draft is saved before it compiles, and saving
    /// over a name is what "save" means in any editor. Deploying stays the content-addressed path:
    /// the server compiles the text it is sent (docs/L4s/text-deploy-plan.md). Plain `Mutex`, no
    /// `Arc` — deployments needed a second handle for the clock scheduler thread; nothing but HTTP
    /// handlers ever touches flows.
    flows: Mutex<BTreeMap<String, FlowRecord>>,
    /// Where `flows` is persisted (write-through, same discipline as `deployments_path`), or
    /// nowhere to opt out.
    flows_path: Place,
    /// The versions proposed for a person to deploy, and what became of each (proposals.rs): kept
    /// beside `flows`.
    proposals: proposals::Proposals,
    /// Who may use the control plane: tokens, and hosts and origins beyond loopback (access.rs).
    access: access::Access,
    /// The port this server listens on — the one a request's `Host` must name
    /// (`reject_untrusted`).
    port: u16,
    /// slug → (port, stop signal) for each running data-plane listener, kept in line with the
    /// deployments table by `sync_listeners`. `None` turns listening off (the tests, which call
    /// `serve_data` directly instead of opening sockets).
    listeners: Option<Mutex<Listeners>>,
    /// slug → (port, socket) for a port a deploy or a settings change opened under the deployments
    /// lock (deploy.rs `port_tried`), until `sync_listeners` starts its listener on that very
    /// socket: no gap between the try and the listener for another program to take the port.
    bound: Mutex<BTreeMap<String, (u16, std::net::TcpListener)>>,
    /// What the data plane holds every connection and request to, and the address it binds
    /// (dataplane.rs).
    data_limits: dataplane::DataLimits,
    /// The host operator's policy (`--policy`, default `holon.toml`): limits, ceilings, what
    /// is granted without asking. Read at startup, and again on `POST /permissions/reload`.
    policy: crate::sync::RwLock<Arc<Policy>>,
    /// Where the policy is read from: nowhere, the defaults (the tests).
    policy_path: Place,
    /// Held from reading the policy file to putting what it says in force, so a setting written
    /// into it (storage.rs's `set_storage`) and a reload go one at a time (R75): two admins'
    /// settings each kept, and what is in force what the file says. Taken as
    /// [`AppState::hold_policy_file`].
    policy_file: Mutex<()>,
    /// Every deployment's secrets (`--secrets`, secrets.rs): written over the control plane,
    /// never returned.
    secrets: Arc<SecretStore>,
    /// The folders an admin bound (`--folders`, folders.rs): flows read and write them by name.
    folders: Arc<folders::Folders>,
    /// What was done on the control plane, by whom (activity.rs).
    activity: activity::Activity,
    /// The editor, served at `/` (editor.rs): built in, or a folder; none without either.
    editor: Option<editor::Source>,
    /// The server's own sweeps, on `[storage] sweep_every`'s schedule (storage.rs).
    sweeps: storage::Sweeps,
    /// What the last check of every run log found, since the server started (summary.rs).
    checked: Mutex<Option<summary::Check>>,
    /// The replays running, how many at once and for how long (verify/replay.rs).
    replays: verify::Replays,
}

/// The policy file held (R75). Only [`AppState::hold_policy_file`] makes one, and a reload
/// (grants.rs's `reload_policy`) asks for one: it can't be written to hold a lock of its own, and
/// so put a policy it read before a setting's write in force after it.
mod policy_file {
    pub(crate) struct Held<'a> {
        _file: std::sync::MutexGuard<'a, ()>,
    }

    impl crate::AppState {
        /// The policy file, held until what is returned is dropped (`AppState::policy_file`).
        pub(crate) fn hold_policy_file(&self) -> Held<'_> {
            Held { _file: self.policy_file.lock().unwrap() }
        }
    }
}

impl AppState {
    /// The policy in force.
    fn policy(&self) -> Arc<Policy> {
        Arc::clone(&self.policy.read().unwrap())
    }
}

impl Deployment {
    /// Fire each of its clocks on the scheduler's next pass.
    fn arm_clocks(&mut self, now: SystemTime) {
        self.clock_due = self.server.as_ref().map(|s| vec![now; s.clocks.len()]).unwrap_or_default();
    }

    /// Whether a trigger may start a run of it now: it runs, and its server (`store`'s) isn't
    /// stopping (stopping.rs). Every trigger asks before it starts one.
    fn takes_runs(&self, store: &SharedStore) -> bool {
        self.life.status == Status::Running && !store.1.stopping()
    }
}

/// slug → (port, stop signal) of each running data-plane listener.
type Listeners = BTreeMap<String, (u16, dataplane::Stop)>;

/// One deployment's keyed state, shared between its fires and persistence (see `Deployment::state`).
type DeploymentState = Arc<claims::StateCell>;

/// `server` as read from its unit, answering on its deployment's `port` if it listens (has a route
/// or a websocket): a unit holds no port of its own (`holon_core::Server::port`).
fn serve_on(mut server: Server, port: Option<u16>) -> Server {
    server.port = port.filter(|_| !server.routes.is_empty() || !server.websockets.is_empty());
    server
}

/// A registered deployment. `triggers` is derived **once**, at deploy time, from the unit's
/// own capability closure (`capabilities()`) — safe to cache rather than re-derive on every
/// `GET /deployments`, since a unit's hash is its whole identity: the same hash can never later
/// have different capabilities. `clock_due`/`history` are its clocks'; empty for a deployment
/// with none.
struct Deployment {
    unit: Hash,
    triggers: Vec<String>,
    /// When each of its server's clocks (`server.clocks`, in order) fires next: due at deploy,
    /// at load and when it runs again, then a period after each tick.
    clock_due: Vec<SystemTime>,
    /// A bounded ring buffer (last 20) of clock ticks — see the L4's Fork 2: logged to stdout
    /// *and* kept here, retrievable via `GET /deployments/<slug>/history`, so a standing
    /// deployment is checkable after the fact, not just while someone happens to be watching
    /// the console.
    history: Vec<TickEntry>,
    /// This deployment's own keyed state, present iff its derived capabilities include
    /// `StateRead`/`StateWrite` — `None` for a capability-free deployment, nothing to
    /// allocate or thread. `Arc<Mutex<...>>`, not a bare map: a fire needs to lock this
    /// specific deployment's state for the *whole* round (read snapshot → fire → apply
    /// write) to stay correct under two near-simultaneous triggers of the *same* slug —
    /// clone-then-overwrite would lose whichever update finished last. Cloning the `Arc` out
    /// under a brief table lock, then locking just this mutex for the round itself, means the
    /// table lock is never held during a fire at all, so one deployment's slow state round
    /// still never blocks any other deployment — only two triggers of the *same* deployment
    /// ever wait on each other, which is the actual granularity of the contention. A freshly
    /// deployed slug starts with an empty map; a redeploy keeps the existing one (see
    /// `handle_post_deploy`). A `store_read` for a key that's never been
    /// written simply evaluates to nothing, the same honest-absence behavior any other
    /// unsupplied sourced capability already has (see `fire_with_state`) — no special-casing
    /// needed for "first ever fire." Persisted write-through alongside the rest of
    /// `Deployment`, since surviving a restart is the whole point of giving a flow its own
    /// durable state.
    state: Option<DeploymentState>,
    /// Every trigger attempt for this deployment, success or failure — ingress calls and
    /// clock ticks alike.
    trigger_count: u64,
    /// Those of them that failed, by the one rule every kind of run is counted by
    /// (`recorder::Ending::failed`, which its runs list reads too): one that never started, one
    /// that ended with an error, a 5xx answered unless it waits, a line failed outside a `try`. A
    /// settle that evaluates to nothing (an unmet guard, an unsupplied capability) is not one.
    error_count: u64,
    /// The runs of its unrecorded handlers, counted, by label: what the log doesn't hold of them.
    /// Persisted with the deployments file, as the counts above are.
    tallies: BTreeMap<String, wire::Tally>,
    /// A count the deployments file keeps changed since the file was last written: its runs and
    /// failures above, its session's, or a tally (`Deployment::count_run`, `count_if_unrecorded`).
    /// A run doesn't write the file; the logs' periodic sync does, and the stop's last sync, so a
    /// restart keeps them, the last second's at most lost to a crash (an unrecorded handler's
    /// failures are in its tally alone, resilience-audit-L4.md §2.8). Never persisted.
    counts_changed: bool,
    /// The routes, when the unit is a server declaration (`holon_core::read_server`): such a
    /// deployment is answered on its own port by the data plane (`data.rs`), not by `/trigger` or
    /// the clock. Derived from the unit at deploy and load time, never persisted; its `port` is
    /// set from [`Deployment::port`] whenever it is read ([`serve_on`]), so what reads
    /// `server.port` reads the deployment's.
    server: Option<Server>,
    /// The port it answers on, its record's (`DeploymentRecord::port`): the deployment's, never
    /// its unit's. Kept by a version without routes, unserved until one has them again.
    port: Option<u16>,
    /// The kinds of step its unit holds (`units::kinds_of_steps`), from its closure at deploy and
    /// load, a paused one's too. Never persisted.
    kinds_of_steps: Vec<String>,
    /// When this deployment was first created. Persisted, so a restart doesn't reset it to
    /// "now" and quietly lie about how long it's actually been running.
    deployed_at: SystemTime,
    /// Who deployed it, when the server knows (access.rs).
    deployed_by: Option<String>,
    /// The saved flows its version places as nodes (wire.rs's `HolonUse`), when the editor said.
    uses: Option<Vec<HolonUse>>,
    /// The web pages it answers from other sites (wire.rs's `browsers`; listeners.rs).
    browsers: Vec<String>,
    /// What was asked for it beyond its graph, before its unit's additions (wire.rs's
    /// `DeploymentRecord::asked`): the deployment's, kept by a deploy that doesn't say them.
    asked: Requirements,
    /// Running, paused or stopped, and every run session so far with its end-of-session state
    /// snapshot (lifecycle.rs). Persisted.
    life: Lifecycle,
    /// What the host granted it (permissions.rs). Persisted.
    grant: Grant,
    /// The grant applied to the policy in force: what every run is held to. Derived at deploy
    /// and load, never persisted.
    permit: Arc<Permit>,
    /// Why it can't run until it is deployed again, when its grant no longer covers what it
    /// needs (found at load). It is paused meanwhile.
    attention: Option<String>,
    /// Why a server deployment isn't answering on its port (it couldn't listen there, say another
    /// program holds it), until a deploy or run listens there again (listeners.rs). Never persisted.
    listen_error: Option<String>,
    /// Its secrets (the store's vault for its slug): runs read the ones it was granted, and
    /// everything it logs or answers has their values redacted.
    secrets: Vault,
    /// The folders bound on this server, as this deployment sees them (folders.rs): runs read and
    /// write the ones it was granted.
    folders: Arc<folders::Scoped>,
    /// The folders whose new files start its runs, and what it has seen of them (arrivals.rs).
    /// Derived from its unit at deploy and load; what it saw is kept beside its log.
    arrivals: Arc<arrivals::Watch>,
    /// Its runs waiting for an event, by run id (durable.rs). Persisted; kept across redeploys,
    /// each pinned to the unit it started on.
    parked: BTreeMap<String, ParkedRun>,
    /// Every run, with what it read and produced (recorder.rs): the newest in memory, kept beside
    /// the deployments file so a restart reads them back. Behind a lock of its own, so a run's
    /// entry is written without holding the table (docs/L4s/request-path-L4.md, C2).
    log: Arc<LogCell>,
    /// Its channels, with their kept packs and subscribers (channels.rs): kept across redeploys,
    /// rebuilt from the log at load.
    channels: Arc<channels::Channels>,
    /// Its open WebSocket connections (websockets.rs): kept across redeploys, closed when it is
    /// paused, stopped or removed. Never persisted: a restart ends them.
    sockets: Arc<websockets::Sockets>,
    /// A person turned off agents proposing its versions (proposals.rs). Persisted.
    agents_propose_off: bool,
    /// A person who may approve its deploys let an agent's versions of it deploy without them,
    /// as long as they ask for nothing more (deploy.rs; off unless one turns it on, and only where
    /// the host lets them, `[agents] deploy_at_once`). Persisted.
    agents_deploy_at_once: bool,
    /// Every version deployed, oldest first, the current one last (`wire::Version`): a run
    /// logged on an earlier version is shown on its own canvas, and any version with its request
    /// kept can be deployed again (`holon restore`). Kept for good. Persisted.
    versions: Vec<wire::Version>,
    /// What was done to it, by whom (events.rs): deploys, restores, grant changes, secrets,
    /// bindings, pausing and running. Kept for good beside the log.
    events: events::Events,
    /// Why it is held, not started, if it is: something of its own on disk couldn't be loaded as
    /// the server started (persist.rs, `Held`).
    held: Option<persist::Held>,
    /// What of its record named a state as the last save that went through wrote it
    /// (persist.rs's `names_states`): a save writes its head held first when that changed.
    states_saved: Option<[u8; 32]>,
    /// Its record as the deployments file had it and its unit's port, while what its start said
    /// of it waits to be written (persist.rs's `load_one`, `Events::hold`): one whose lines can't
    /// be is held with them (`made_ready`). None once written, and for one not loaded so.
    start_record: Option<serde_json::Value>,
}

const USAGE: &str = "usage: holon <command>

  serve [options]                    run the server, and the editor at its address
  new <file> [--sample <name>]       write a starter flow (or a sample: holon new --help)
  check <file>                       compile a flow: its routes, what it may do, or each mistake
  show <file>                        an outline: routes, nodes and what feeds them
  fmt <file>                         rewrite a flow in the canonical form
  types [dir]                        write holon.d.ts, for an editor's TypeScript
  deploy <file> [--server PORT|URL]  compile and deploy a flow to a running server (--approve)
  replay <file> [--on SLUG]          a new version run offline on a deployment's recent runs:
                                     which it answers the same, and how the others differ
  editor [file|slug] [--server …]    the editor in this terminal: flows, runs, approvals, and
                                     flows' text in tabs, checked as you type
  deployments [<slug>]               what is deployed; one's details and its waiting runs
  runs <slug> [--last N]             its runs: what started each, its answer, how long it took
                                     (--waiting, --run N: one run's steps, --json)
  run|pause|stop|remove <slug>       start (--fresh, --session N), hold, end or delete one
  call <slug> METHOD PATH            send a deployed flow a request (-H, --body)
  load <slug> [--for SECONDS]        its routes under load, one after another: requests a second,
                                     latency, and the runs the server recorded, synced, counted
  action <slug> <name>               run one of a deployment's actions (--input JSON)
  tick <slug> CLOCK                  fire one of a flow's clocks now
  state <slug>                       its live state (--collection NAME, --sessions)
  decide <slug> [<run> <name>]       approve, or decline with --reason, an approval a run waits
                                     at (--approve|--decline); the slug alone lists what waits
  logs <slug>                        what its flow wrote with console.log, apart from its runs
                                     (--level, --run N, --until N, --limit N, --follow)
  wait <slug> [--timeout SECONDS]    hold until a person decides the flow's proposal: how, and why
                                     (for an agent to run in the background after it proposes)
  settings <slug>                    its deployment's settings (limits, what agents may run and
                                     read, its web pages); --limit, --agent, --browsers change them
  grant <slug>                       what it is granted; --revoke, --grant, --lower LIMIT=N
  grants | policy [--reload]         who holds what (admin); the host's policy
  secret list|history|set|rollback|remove|bind|cap|bound|unbind|env
                                     a deployment's secrets, and the server's own (a value is
                                     piped in, never shown)
  flows [list|show|save|remove]      the flows saved on the server
  activity [--last N]                what was done on the server, by whom
  login | logout [--server URL]      sign in to a server elsewhere as you, a person, for the other
                                     commands; end that session
  people | oidc                      people, agents and services, and their tokens; signing in
                                     through a provider (admin)
  roles | groups                     the roles principals are bound, and groups of them (admin)
  bind | unbind                      a role to a principal or a group, on the host, a flow, a tag
                                     or an approval point, until a time if you say
  access [versions|show|approvals|local|proposals|approve|decline]
                                     who may do what, every version of it (for an audit); who
                                     decides approvals, the run file's account, changes proposed
  export <slug> [--to DIR] [--as N]  write a deployment's runs to a file, for holon verify
  verify <export> [--head HEX]       check a deployment's exported runs, offline: run each again
                                     (--files DIR: files they read that the log keeps by hash)
  history <slug> [--last N]          a deployment's timeline: its runs, and what was done to it
                                     (--cell NAME: the runs that changed one value)
  restore <slug> [--to N --code]     a deployment's versions; an earlier one's code or state back
  folder add|list|remove|sweep       bind a name flows use to a folder on this machine (admin)
  database add|list|remove|tables    bind a name flows use to a database on this machine (admin)
  mail add|list|remove               bind a name flows send mail through to an SMTP server (admin)
  feed add|list|remove               bind a name flows listen to to a feed of server-sent events (admin)
  queue add|list|remove              bind a name flows send to and listen to to an SQS queue (admin)
  store sweep [--dry-run]            clear the stored states no kept run, version or state names
  key status|rotate|forget|export    the keys the server seals its data under: where the root is,
                                     a new data key, the root rotated, a copy of it (admin)
  host                               what the host holds: memory, its disks, what it keeps (admin)
  mcp [--server PORT|URL]            tools for an agent (MCP, on stdin and stdout): check, deploy,
                                     call and explain flows; it never approves what they may do
  mcp setup [HOST…|--all]            add holon mcp to an agent host's settings (hosts: which)
  lsp                                a language server for editors (LSP, on stdin and stdout):
                                     mistakes as you type, hover, formatting
  version                            this build's version
  update [--check] [--to VERSION]    install the newest release (or see if there is one)
  migrate [--yes] [--check]          move what an older release left elsewhere into ~/.holon
  uninstall [--purge] [--yes]        remove holon (and with --purge, all of ~/.holon)

  Each command says more, with examples: holon <command> --help.";

const SERVE_USAGE: &str = "usage: holon serve [options]

  Runs the server: the editor at its address, the API the other commands use, and each deployed
  flow's own port. A new server prints a one-time setup code for its first admin (or takes
  HOLON_SETUP_CODE). An option's environment variable, where it has one, is in brackets.

  --at [IP:]PORT           where the server and editor listen (default 127.0.0.1:7420; a port
                           alone means 127.0.0.1) [HOLON_SERVER_ADDR]
  --data DIR               keep everything below in DIR (default ~/.holon/data, or
                           HOLON_HOME/data) [HOLON_DATA]
  --data-host IP           where deployed flows' own ports listen (default 127.0.0.1)
  --allow-host HOST        a host name it answers to besides localhost, on its own port and each
                           flow's (repeatable): one a proxy in front forwards
  --allow-origin ORIGIN    an editor origin it answers besides localhost's (repeatable)
  --trust-proxy IP         a proxy in front, by the address it connects from, whose
                           X-Forwarded-For says whom it forwards for: each client is then
                           counted as itself, not as the proxy (repeatable)
  --keep-runs N            runs each deployment's log keeps (default 500) [HOLON_KEEP_RUNS]
  --log-stdout             also print each line a flow writes with console.log, as it is kept
                           [HOLON_LOG_STDOUT]
  --log-size SIZE          each file of a deployment's log lines: 64K, 2M, 1G (default 2M)
                           [HOLON_LOG_SIZE]
  --log-files N            files kept of them, 1 to 10 (default 3) [HOLON_LOG_FILES]
  --log-rate N             lines a second a deployment writes, the rest dropped and counted
                           (default 1000) [HOLON_LOG_RATE]
  --flow-cache SIZE        memory kept for loaded flows, such as 64M or 1G; 0 keeps none
                           (default 256M) [HOLON_FLOW_CACHE]
  --value-cache SIZE       memory kept for values runs read from disk, such as 64M; 0 keeps
                           none (default 64M) [HOLON_VALUE_CACHE]
  --max-memory SIZE        memory the server holds in all, such as 4G: past it, a run fails and
                           a request is answered 503 (default half the machine's, or 3/4 of its
                           container's) [HOLON_MAX_MEMORY]
  --export-heads URL       send each run's head to a witness [HOLON_EXPORT_HEADS; its token in
                           HOLON_EXPORT_HEADS_TOKEN]
  --stop-within TIME       how long a stop waits for the runs going on, 30s or 2m (default 1m):
                           past it, they are cut off as a crash cuts them [HOLON_STOP_WITHIN]
  --root-key SOURCE        where the root key is kept, which opens everything the server seals
                           in its data folder (keys.json): os, the OS key store (the default on
                           Windows and macOS); env:VAR; or file:PATH (the default elsewhere:
                           ~/.holon/keys/<id>.key). Never in the data folder; back it up apart
                           (holon key export)
  --new-root-key           print a fresh key for --root-key env:VAR, and exit
  --dotenv FILE            a .env file HOLON_SECRET_* values are also read from
  --editor DIR             serve the editor from DIR instead of the built-in one

  Where each part is kept, if not in the data folder:
  --store PATH|:memory:    the content store: units, values, packs (:memory: keeps it only
                           while the server runs)
  --deployments PATH|:memory:
                           the deployments file (:memory: too)
  --flows PATH             the saved flows
  --secrets PATH           the secrets file
  --folders PATH           the folders an admin bound (holon folder --help)
  --databases PATH         the databases an admin bound (holon database --help)
  --mails PATH             the mail resources an admin bound (holon mail --help); the mail on
                           its way waits in mail-spool beside it
  --feeds PATH             the feeds an admin bound (holon feed --help)
  --queues PATH            the queues an admin bound (holon queue --help); the messages on
                           their way wait in queue-spool beside it
  --accounts PATH          the accounts: who may sign in, and as what
  --policy PATH            the host's policy file
  --host-key PATH          the key the tokens it hands out are signed with

examples:
  holon serve
  holon serve --at 0.0.0.0:7420 --allow-host holon.example.com
  holon serve --data /srv/holon --keep-runs 5000 --flow-cache 1G
  holon serve --root-key env:HOLON_ROOT_KEY --dotenv .env";

/// Where `--at` (or HOLON_SERVER_ADDR) says to listen: `IP:PORT`, or a port alone on 127.0.0.1.
fn parse_at(v: &str) -> Result<std::net::SocketAddr, String> {
    let v = v.trim();
    if let Ok(port) = v.parse::<u16>() {
        return Ok(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    }
    v.parse().map_err(|_| format!("{v:?} isn't an address to listen on: give IP:PORT (127.0.0.1:8080, 0.0.0.0:8080, [::1]:8080) or a port"))
}

/// What `serve` warns when it listens beyond this machine: Holon speaks plain HTTP, and TLS ends
/// at the operator's ingress in front of it (the manual's guides/public-https.md). None when
/// both the server and deployed flows' ports stay on loopback.
fn plain_http_warning(server: std::net::SocketAddr, data_host: std::net::IpAddr) -> Option<String> {
    let open: Vec<String> = [
        (!server.ip().is_loopback()).then(|| format!("the server and editor ({server})")),
        (!data_host.is_loopback()).then(|| format!("deployed flows' ports ({data_host})")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if open.is_empty() {
        return None;
    }
    Some(format!(
        "holon: warning: {} take plain HTTP from the network. Holon has no TLS of its own: put it behind your ingress or a TLS proxy (the manual: \"A public HTTPS address\"), and keep the hop from there to Holon on this machine or a network you trust.",
        open.join(" and ")
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default().to_vec();
    match args.first().map(String::as_str) {
        Some("serve") => serve(rest),
        Some(cmd @ ("new" | "check" | "show" | "fmt" | "types")) => std::process::exit(flowcmd::run(cmd, &rest)),
        Some("deploy") => std::process::exit(deploycmd::run(&rest)),
        Some("replay") => std::process::exit(replaycmd::run(&rest)),
        Some("editor") => std::process::exit(workbench::run(&rest)),
        Some("verify") => std::process::exit(verify::run(&rest)),
        Some("export") => std::process::exit(verify::export(&rest)),
        Some("restore") => std::process::exit(restore::cli(&rest)),
        Some("history") => std::process::exit(history::cli(&rest)),
        Some("deployments") => std::process::exit(opscmd::deployments(&rest)),
        Some("runs") => std::process::exit(opscmd::runs(&rest)),
        Some(cmd @ ("run" | "pause" | "stop" | "remove")) => std::process::exit(opscmd::lifecycle(cmd, &rest)),
        Some("call") => std::process::exit(opscmd::call(&rest)),
        Some("load") => std::process::exit(load::cli(&rest)),
        Some("action") => std::process::exit(opscmd::action(&rest)),
        Some("tick") => std::process::exit(opscmd::tick(&rest)),
        Some("state") => std::process::exit(opscmd::state(&rest)),
        Some("decide") => std::process::exit(decidecmd::run(&rest)),
        Some("logs") => std::process::exit(logscmd::run(&rest)),
        Some("wait") => std::process::exit(waitcmd::run(&rest)),
        Some("grant") => std::process::exit(grantcmd::grant(&rest)),
        Some("settings") => std::process::exit(settingscmd::run(&rest)),
        Some("grants") => std::process::exit(grantcmd::grants(&rest)),
        Some("policy") => std::process::exit(grantcmd::policy(&rest)),
        Some("secret") => std::process::exit(secretcmd::cli(&rest)),
        Some("flows") => std::process::exit(flowscmd::flows(&rest)),
        Some("activity") => std::process::exit(flowscmd::activity(&rest)),
        Some("login") => std::process::exit(logincmd::login(&rest)),
        Some("logout") => std::process::exit(logincmd::logout(&rest)),
        Some("people") => std::process::exit(accountscmd::people(&rest)),
        Some("oidc") => std::process::exit(accountscmd::oidc(&rest)),
        Some("roles") => std::process::exit(accesscmd::roles(&rest)),
        Some("groups") => std::process::exit(accesscmd::groups(&rest)),
        Some("bind") => std::process::exit(accesscmd::bind(&rest)),
        Some("unbind") => std::process::exit(accesscmd::unbind(&rest)),
        Some("access") => std::process::exit(accesscmd::access(&rest)),
        Some("folder") => std::process::exit(folders::cli(&rest)),
        Some("store") => std::process::exit(sweep::cli(&rest)),
        Some("key") => std::process::exit(keys::cli(&rest)),
        Some("host") => std::process::exit(storage::cli(&rest)),
        Some("database") => std::process::exit(databases::cli(&rest)),
        Some("mail") => std::process::exit(mails::cli(&rest)),
        Some("feed") => std::process::exit(feeds::cli(&rest)),
        Some("queue") => std::process::exit(queues::cli(&rest)),
        // Not in the usage: the server runs it for the admin page's "browse…" (pick.rs).
        Some("pick-folder") => std::process::exit(pick::cli(&rest)),
        Some("mcp") => std::process::exit(mcp::run(&rest)),
        Some("lsp") => std::process::exit(lsp::run(&rest)),
        Some("migrate") => std::process::exit(migrate::run(&rest)),
        // `version`, `update`, `uninstall`: about this installation, not the server.
        _ => match selfmanage::dispatch(&args) {
            Some(code) => std::process::exit(code),
            None => {
                let asked = matches!(args.first().map(String::as_str), None | Some("help" | "--help" | "-h"));
                if asked {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                eprintln!("holon: no command {:?}

{USAGE}", args[0]);
                std::process::exit(2);
            }
        },
    }
}

/// A start refused for `e`: what it says, and what to do about it, picked in one place
/// (`persist::refused_start`), and the server stopped.
fn refuse_to_start(e: impl Into<at_rest::Unread>) -> ! {
    let (said, then) = persist::refused_start(&e.into());
    eprintln!("holon: {said}");
    if let Some(then) = then {
        eprintln!("holon: {then}");
    }
    std::process::exit(1);
}

/// A start that couldn't write what it writes once nothing can refuse it (the key file and its
/// new root, the storage folder, the host key), ended in one form: `what` it was doing, the place
/// in it, and the system's reason (`why`); what it `wrote` before, which the next start uses; and
/// what to do, the option naming the place said only where one was given (`flag`).
fn late_write_failed(what: &str, why: &str, wrote: &[String], flag: Option<&str>) -> ! {
    eprintln!("holon: The server did not start: it couldn't {what}: {}.", why.trim_end().trim_end_matches('.'));
    match wrote {
        [] => eprintln!("holon: Nothing else was written."),
        [one] => eprintln!("holon: Already written, and used by the next start: {one}."),
        // The last joined by "and", unless it holds one itself (the key file and its root key).
        [some @ .., last] => eprintln!("holon: Already written, and used by the next start: {}{} {last}.", some.join(", "), if last.contains(" and ") { "," } else { " and" }),
    }
    match flag {
        Some(flag) => eprintln!("holon: Make that place writable (or free some space), or start with {flag} set to another place, and start it again."),
        None => eprintln!("holon: Make that place writable (or free some space)."),
    }
    std::process::exit(1);
}

/// What a start's key file settle wrote, as [`late_write_failed`] lists it: the key file and its
/// new root together where both were, each alone where one was.
fn keys_written(wrote: &at_rest::Settled) -> Option<String> {
    let root = |source: &sealing::KeySource| match source {
        sealing::KeySource::File(path) => path.display().to_string(),
        other => format!("in {other}"),
    };
    match (&wrote.keys, &wrote.root) {
        (Some(keys), Some(source)) => Some(format!("the key file {} and its root key {} (back that up, as said above)", keys.display(), root(source))),
        (Some(keys), None) => Some(format!("the key file {}", keys.display())),
        (None, Some(source)) => Some(format!("the new root key {} (back that up, as said above)", root(source))),
        (None, None) => None,
    }
}

/// `holon serve`: the server, with `args` its options.
fn serve(args: Vec<String>) {
    // Where it listens (`--at [IP:]PORT`, or HOLON_SERVER_ADDR).
    let mut at: Option<String> = std::env::var("HOLON_SERVER_ADDR").ok().filter(|v| !v.trim().is_empty());

    // `--store <dir>` for an on-disk FileStore; `--store :memory:` for an in-process MemStore
    // (nothing persisted across restarts — useful for a quick local session or a test run).
    // Defaults to `store` in the data folder (`~/.holon/data`; see below).
    //
    // `--deployments <path>` for where the deployments table is persisted (write-through, on
    // every deploy/delete); `--deployments :memory:` opts out entirely, same convention as
    // `--store`. Defaults to `deployments.json` in the data folder.
    let mut args = args.into_iter();
    let mut store_arg = ".holon-store".to_string();
    let mut deployments_arg = ".holon-deployments.json".to_string();
    let mut flows_arg = ".holon-flows.json".to_string();
    let mut policy_arg = "holon.toml".to_string();
    let mut secrets_arg = ".holon-secrets.json".to_string();
    let mut folders_arg = ".holon-folders.json".to_string();
    let mut databases_arg = ".holon-databases.json".to_string();
    let mut mails_arg = ".holon-mails.json".to_string();
    let mut feeds_arg = ".holon-feeds.json".to_string();
    let mut queues_arg = ".holon-queues.json".to_string();
    let mut root_key_arg: Option<String> = None;
    let mut dotenv_arg: Option<String> = None;
    let mut accounts_arg = ".holon-accounts.json".to_string();
    // One folder for all of it (`--data DIR`, or HOLON_DATA): the defaults above move inside it.
    let mut data_dir: Option<String> = std::env::var("HOLON_DATA").ok().filter(|v| !v.trim().is_empty());
    // Whether --data was given: what a start that fails to write its key file names to change.
    let mut data_given = false;
    // The built editor, served at `/` (`--editor DIR`, or HOLON_EDITOR; editor.rs).
    let mut editor_dir: Option<String> = std::env::var("HOLON_EDITOR").ok().filter(|v| !v.trim().is_empty());
    let mut allow_hosts: Vec<String> = Vec::new();
    let mut allow_origins: Vec<String> = Vec::new();
    let mut trust_proxies: Vec<std::net::IpAddr> = Vec::new();
    let mut host_key_arg = ".holon-host-key".to_string();
    let mut data_limits = dataplane::DataLimits::default();
    // How many runs each deployment's log keeps (`--keep-runs N`, or HOLON_KEEP_RUNS; recorder.rs).
    let mut keep_runs: Option<String> = std::env::var("HOLON_KEEP_RUNS").ok().filter(|v| !v.trim().is_empty());
    // How long a stop waits for the runs going on (`--stop-within`, or HOLON_STOP_WITHIN; stopping.rs).
    let mut stop_within: Option<String> = std::env::var("HOLON_STOP_WITHIN").ok().filter(|v| !v.trim().is_empty());
    // What the flows' log lines are kept and said as (`--log-stdout`, `--log-size`, `--log-files`,
    // `--log-rate`, or HOLON_LOG_*; logs.rs).
    let mut log_stdout = std::env::var("HOLON_LOG_STDOUT").is_ok_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"));
    let mut log_size: Option<String> = std::env::var("HOLON_LOG_SIZE").ok().filter(|v| !v.trim().is_empty());
    let mut log_files: Option<String> = std::env::var("HOLON_LOG_FILES").ok().filter(|v| !v.trim().is_empty());
    let mut log_rate: Option<String> = std::env::var("HOLON_LOG_RATE").ok().filter(|v| !v.trim().is_empty());
    // How much memory loaded flows may keep (`--flow-cache SIZE`, or HOLON_FLOW_CACHE; units.rs).
    let mut flow_cache: Option<String> = std::env::var("HOLON_FLOW_CACHE").ok().filter(|v| !v.trim().is_empty());
    // How much memory values read from disk may keep (`--value-cache SIZE`, or HOLON_VALUE_CACHE;
    // units.rs's `ValueCache`).
    let mut value_cache: Option<String> = std::env::var("HOLON_VALUE_CACHE").ok().filter(|v| !v.trim().is_empty());
    // How much memory the whole server may hold for its runs to go on (`--max-memory SIZE`, or
    // HOLON_MAX_MEMORY; bounds.rs, holon_core::memory).
    let mut max_memory: Option<String> = std::env::var("HOLON_MAX_MEMORY").ok().filter(|v| !v.trim().is_empty());
    // A witness every run's head goes to (`--export-heads URL`, or HOLON_EXPORT_HEADS; heads.rs).
    let mut export_heads: Option<String> = std::env::var("HOLON_EXPORT_HEADS").ok().filter(|v| !v.trim().is_empty());
    while let Some(a) = args.next() {
        if a == "--help" || a == "-h" {
            println!("{SERVE_USAGE}");
            return;
        } else if a == "--at" {
            at = args.next();
            if at.is_none() {
                eprintln!("--at needs where to listen: IP:PORT, or a port");
                std::process::exit(2);
            }
        } else if a == "--export-heads" {
            export_heads = args.next();
            if export_heads.is_none() {
                eprintln!("--export-heads needs the witness's URL");
                std::process::exit(2);
            }
        } else if a == "--keep-runs" {
            keep_runs = args.next();
            if keep_runs.is_none() {
                eprintln!("--keep-runs needs a number of runs (at least 1)");
                std::process::exit(2);
            }
        } else if a == "--stop-within" {
            stop_within = args.next();
            if stop_within.is_none() {
                eprintln!("--stop-within needs how long a stop waits for the runs going on: 30s or 2m");
                std::process::exit(2);
            }
        } else if a == "--log-stdout" {
            log_stdout = true;
        } else if a == "--log-size" || a == "--log-files" || a == "--log-rate" {
            let Some(v) = args.next() else {
                eprintln!("{a} needs a value: a size (64K, 2M, 1G), a number of files (1 to 10), or lines a second");
                std::process::exit(2);
            };
            match a.as_str() {
                "--log-size" => log_size = Some(v),
                "--log-files" => log_files = Some(v),
                _ => log_rate = Some(v),
            }
        } else if a == "--flow-cache" {
            flow_cache = args.next();
            if flow_cache.is_none() {
                eprintln!("--flow-cache needs a size: 64M, 1G, or 0 to keep none");
                std::process::exit(2);
            }
        } else if a == "--value-cache" {
            value_cache = args.next();
            if value_cache.is_none() {
                eprintln!("--value-cache needs a size: 64M, 1G, or 0 to keep none");
                std::process::exit(2);
            }
        } else if a == "--max-memory" {
            max_memory = args.next();
            if max_memory.is_none() {
                eprintln!("--max-memory needs a size: 512M, 4G");
                std::process::exit(2);
            }
        } else if a == "--data-host" {
            // The address data-plane listeners bind (default 127.0.0.1): `0.0.0.0` opens every
            // deployed server to the network.
            match args.next().map(|v| v.parse()) {
                Some(Ok(host)) => data_limits.host = host,
                _ => {
                    eprintln!("--data-host needs an IP address (e.g. 127.0.0.1 or 0.0.0.0)");
                    std::process::exit(2);
                }
            }
        } else if a == "--host-key" {
            if let Some(v) = args.next() {
                host_key_arg = v;
            }
        } else if a == "--secrets" {
            if let Some(v) = args.next() {
                secrets_arg = v;
            }
        } else if a == "--folders" {
            if let Some(v) = args.next() {
                folders_arg = v;
            }
        } else if a == "--databases" {
            if let Some(v) = args.next() {
                databases_arg = v;
            }
        } else if a == "--mails" {
            if let Some(v) = args.next() {
                mails_arg = v;
            }
        } else if a == "--feeds" {
            if let Some(v) = args.next() {
                feeds_arg = v;
            }
        } else if a == "--queues" {
            if let Some(v) = args.next() {
                queues_arg = v;
            }
        } else if a == "--root-key" {
            // Where the root key is kept: `os` (the OS key store, the default where there is
            // one), `env:VAR` or `file:PATH` (sealing.rs, at_rest.rs).
            match args.next() {
                Some(v) => root_key_arg = Some(v),
                None => {
                    eprintln!("holon: --root-key needs a SOURCE: os, env:VAR or file:PATH");
                    std::process::exit(2);
                }
            }
        } else if a == "--data" || a == "--editor" {
            if let Some(v) = args.next() {
                if a == "--data" {
                    data_dir = Some(v);
                    data_given = true;
                } else {
                    editor_dir = Some(v)
                }
            }
        } else if a == "--accounts" {
            // Where the accounts are kept (accounts.rs): who may use the control plane.
            if let Some(v) = args.next() {
                accounts_arg = v;
            }
        } else if a == "--allow-host" || a == "--allow-origin" {
            // Hosts and editor origins it answers as besides loopback's (access.rs).
            if let Some(v) = args.next() {
                match a.as_str() {
                    "--allow-host" => allow_hosts.push(v),
                    _ => allow_origins.push(v),
                }
            }
        } else if a == "--trust-proxy" {
            // A proxy in front whose X-Forwarded-For says whom it forwards for (access.rs,
            // `client`): each of its clients is then counted as itself.
            let v = args.next().unwrap_or_default();
            match v.trim().parse::<std::net::IpAddr>() {
                Ok(ip) => trust_proxies.push(ip),
                Err(_) => {
                    eprintln!("holon: --trust-proxy takes the address the proxy connects from, such as 127.0.0.1 or 10.0.0.5, not {v:?}");
                    std::process::exit(2);
                }
            }
        } else if a == "--dotenv" {
            // A dotenv file `env:HOLON_SECRET_…` sources also read (secret_sources.rs): for
            // development; the real environment wins.
            if let Some(v) = args.next() {
                dotenv_arg = Some(v);
            }
        } else if a == "--new-root-key" {
            // A fresh root key, for `--root-key env:VAR`: keep it safe, and set the variable.
            println!("{}", sealing::to_hex(sealing::new_key().as_slice()));
            return;
        } else if a == "--policy" {
            if let Some(v) = args.next() {
                policy_arg = v;
            }
        } else if a == "--store" {
            if let Some(v) = args.next() {
                store_arg = v;
            }
        } else if a == "--deployments" {
            if let Some(v) = args.next() {
                deployments_arg = v;
            }
        } else if a == "--flows" {
            if let Some(v) = args.next() {
                flows_arg = v;
            }
        } else if a == "--secrets-key" || a == "--new-secrets-key" || a.starts_with("--secrets-key=") {
            // Gone with 0.1.0-rc.35: said, not just refused, since a start script from then has it.
            eprintln!(
                "holon serve: {a} is gone: this release seals its whole data folder, under a root key (--root-key, \
                 --new-root-key), not the secrets alone. It doesn't read a folder written by 0.1.0-rc.35 or earlier, \
                 which kept its secrets under that key: keep running that release on such a folder, or start over"
            );
            std::process::exit(2);
        } else {
            eprintln!("holon serve: no option {a:?}

{SERVE_USAGE}");
            std::process::exit(2);
        }
    }

    let bound = parse_at(at.as_deref().unwrap_or("127.0.0.1:7420")).unwrap_or_else(|e| {
        eprintln!("holon: --at {e}");
        std::process::exit(2);
    });
    let addr = bound.to_string();

    if let Some(v) = keep_runs {
        match v.trim().parse::<usize>() {
            Ok(n) if n >= 1 => recorder::set_keep(n),
            _ => {
                eprintln!("holon: --keep-runs (or HOLON_KEEP_RUNS) needs a number of runs, at least 1, not {v:?}");
                std::process::exit(2);
            }
        }
    }
    let stop_within = match stop_within {
        None => stopping::STOP_WITHIN,
        Some(v) => stopping::parse_within(&v).unwrap_or_else(|e| {
            eprintln!("holon: --stop-within (or HOLON_STOP_WITHIN): {e}");
            std::process::exit(2);
        }),
    };

    let mut log_caps = logs::Caps { stdout: log_stdout, ..logs::Caps::default() };
    if let Some(v) = log_size {
        match verify::budget_of(&v) {
            Some(bytes) if bytes >= logs::LEAST_FILE_BYTES => log_caps.file_bytes = bytes,
            _ => {
                eprintln!("holon: --log-size (or HOLON_LOG_SIZE) needs a size of at least 64K: 65536, 64K, 2M or 1G, not {v:?}");
                std::process::exit(2);
            }
        }
    }
    if let Some(v) = log_files {
        match v.trim().parse::<usize>() {
            Ok(n) if (1..=logs::MOST_FILES).contains(&n) => log_caps.files = n,
            _ => {
                eprintln!("holon: --log-files (or HOLON_LOG_FILES) needs a number of files, 1 to {}, not {v:?}", logs::MOST_FILES);
                std::process::exit(2);
            }
        }
    }
    if let Some(v) = log_rate {
        match v.trim().parse::<u64>() {
            Ok(n) if n >= 1 => log_caps.per_second = n,
            _ => {
                eprintln!("holon: --log-rate (or HOLON_LOG_RATE) needs a number of lines a second, at least 1, not {v:?}");
                std::process::exit(2);
            }
        }
    }

    // Whatever wasn't named on its own goes in the data folder: `--data`, else HOLON_DATA, else
    // ~/.holon/data (docs/L4s/holon-home-L4.md). The folder it was started from doesn't matter.
    let dir = match data_dir.map(PathBuf::from).or_else(|| local::holon_home().map(|h| h.join("data"))).map(paths::normalize) {
        Some(d) => d,
        None => {
            eprintln!("holon: no home folder (USERPROFILE or HOME) to keep the server's data in: pass --data DIR");
            std::process::exit(1);
        }
    };
    // Which places were given (not the data folder's own): what a late write's failure names.
    let (store_given, host_key_given) = (store_arg != ".holon-store", host_key_arg != ".holon-host-key");
    let mut landed = false;
    let mut inside = |arg: &mut String, default: &str, name: &str| {
        if arg == default {
            *arg = dir.join(name).to_string_lossy().into_owned();
            landed = true;
        }
    };
    inside(&mut store_arg, ".holon-store", "store");
    inside(&mut deployments_arg, ".holon-deployments.json", "deployments.json");
    inside(&mut flows_arg, ".holon-flows.json", "flows.json");
    inside(&mut policy_arg, "holon.toml", "holon.toml");
    inside(&mut secrets_arg, ".holon-secrets.json", "secrets.json");
    inside(&mut folders_arg, ".holon-folders.json", "folders.json");
    inside(&mut databases_arg, ".holon-databases.json", "databases.json");
    inside(&mut mails_arg, ".holon-mails.json", "mails.json");
    inside(&mut feeds_arg, ".holon-feeds.json", "feeds.json");
    inside(&mut queues_arg, ".holon-queues.json", "queues.json");
    inside(&mut accounts_arg, ".holon-accounts.json", "accounts.json");
    inside(&mut host_key_arg, ".holon-host-key", "host.key");
    // Each in its platform's form, whole (paths.rs): as it is kept, joined, shown and compared.
    for arg in [&mut store_arg, &mut deployments_arg, &mut flows_arg, &mut policy_arg, &mut secrets_arg, &mut folders_arg, &mut databases_arg, &mut mails_arg, &mut feeds_arg, &mut queues_arg, &mut accounts_arg, &mut host_key_arg] {
        if arg.as_str() != ":memory:" {
            *arg = paths::normalize(&*arg).to_string_lossy().into_owned();
        }
    }
    let (deployments_at, flows_at, policy_at) = (Place::parse(&deployments_arg), Place::parse(&flows_arg), Place::parse(&policy_arg));
    if landed {
        // Its owner's only when it is made here: it holds every flow's state, logs and secrets.
        if let Err(e) = holon_host::create_private_dir(&dir) {
            eprintln!("holon: the data folder {}: {e}", dir.display());
            std::process::exit(1);
        }
        println!("holon: data in {}", dir.display());
        if let Some(warning) = open_to_others(&dir) {
            eprintln!("holon: warning: {warning}");
        }
    }
    if let Some(note) = migrate::left_here() {
        println!("holon: {note}");
    }
    // Where the heads go is checked now; they are sent from once nothing can refuse the start.
    if let Some(Err(e)) = export_heads.as_deref().map(heads::check_url) {
        eprintln!("holon: {e}");
        std::process::exit(2);
    }
    // The address first: a second server (one still running from before an update, say) stops
    // here, before its clock and listeners start beside the first one's. Requests wait for the
    // state, which is set before the server runs.
    let state_cell: Arc<std::sync::OnceLock<AppState>> = Arc::new(std::sync::OnceLock::new());
    let server = {
        let cell = Arc::clone(&state_cell);
        rouille::Server::new(&addr, move |request| {
            admitted(cell.get().expect("the server runs once its state is set"), request, &IN_FLIGHT)
        })
    }
    .unwrap_or_else(|e| {
        eprintln!("holon: can't listen on {addr}: {e}");
        eprintln!("holon: is another holon running there? Stop it, or pick another address with --at");
        std::process::exit(1);
    });
    // The policy first: it is in clear and needs no key, so one that doesn't parse refuses the
    // start before a key file is made in a folder that has none.
    let policy = Arc::new(Policy::load(&policy_at).unwrap_or_else(|e| refuse_to_start(e.for_the_admin().to_string())));
    // The keys everything the server seals is sealed under (at_rest.rs), opened before anything
    // that reads what they sealed: `keys.json` in the data folder, its root where --root-key
    // says. A server that keeps nothing keeps them in memory only.
    let kept_anywhere = [&store_arg, &deployments_arg, &secrets_arg, &host_key_arg].iter().any(|a| a.as_str() != ":memory:");
    // Where every file of the server's own is kept: what no key file is made over, and what the
    // start then opens (persist.rs `keys_at`, `opened`).
    let files = persist::Files {
        store: &store_arg,
        secrets: &secrets_arg,
        folders: &folders_arg,
        databases: &databases_arg,
        mails: &mails_arg,
        feeds: &feeds_arg,
        queues: &queues_arg,
        host_key: &host_key_arg,
        accounts: &accounts_arg,
        flows: &flows_at,
        deployments: &deployments_at,
        dotenv: dotenv_arg.clone().map(std::path::PathBuf::from),
    };
    let keys_path = dir.join("keys.json");
    let keys = Arc::new(if kept_anywhere {
        if let Err(e) = holon_host::create_private_dir(&dir) {
            refuse_to_start(format!("the data folder {}: {e}", dir.display()));
        }
        // The folder looked at, locked, and its keys opened, in that order (persist.rs). Each
        // refusal says what to do itself: moving `keys.json` aside would lose everything.
        persist::keys_at(&dir, root_key_arg.as_deref(), &files).unwrap_or_else(|e| {
            eprintln!("holon: {e}");
            std::process::exit(1);
        })
    } else {
        at_rest::Keyring::memory()
    });
    // Every store seals through it from here (at_rest::keys).
    at_rest::install(Arc::clone(&keys)).unwrap_or_else(|e| refuse_to_start(e));
    let store = if store_arg == ":memory:" {
        println!("holon: in-memory store (nothing persists past this run)");
        SharedStore::new(Box::new(MemStore::new()))
    } else {
        // Opened as it is: its folder is made once nothing can refuse the start (below), so a
        // start refused for a storage folder that isn't there leaves none behind.
        let store = FileStore::open(&store_arg, at_rest::store())
            .unwrap_or_else(|e| panic!("could not open store at {store_arg:?}: {e}"));
        println!("holon: file store at {store_arg:?}");
        let values = store.values_dir();
        SharedStore::on_disk(Box::new(store), values)
    };
    if let Some(v) = flow_cache {
        match verify::budget_of(&v) {
            Some(bytes) => store.3.set_budget(bytes),
            None => {
                eprintln!("holon: --flow-cache (or HOLON_FLOW_CACHE) needs a size: 1048576, 64K, 64M or 1G, or 0 to keep none, not {v:?}");
                std::process::exit(2);
            }
        }
    }
    if let Some(v) = value_cache {
        match verify::budget_of(&v) {
            Some(bytes) => store.4.set_budget(bytes),
            None => {
                eprintln!("holon: --value-cache (or HOLON_VALUE_CACHE) needs a size: 1048576, 64K, 64M or 1G, or 0 to keep none, not {v:?}");
                std::process::exit(2);
            }
        }
    }
    // The most the server holds for its runs to go on: past it a round fails, as for its own
    // `max_memory`, and a request waits for none (bounds.rs). Half the machine by default.
    let cap = match max_memory {
        Some(v) => match verify::budget_of(&v) {
            Some(bytes) if bytes >= bounds::LEAST_MAX_MEMORY => Some(bytes),
            _ => {
                eprintln!("holon: --max-memory (or HOLON_MAX_MEMORY) needs a size of at least 64M: 512M or 4G, not {v:?}");
                std::process::exit(2);
            }
        },
        None => bounds::default_max_memory(),
    };
    if let Some(bytes) = cap {
        holon_core::memory::set_process_cap(bytes);
        println!("holon: holds itself to {} of memory (--max-memory)", folders::size_text(bytes));
    }
    data_limits.max_connections_total = bounds::max_connections_total();
    data_limits.connections = Arc::new(tokio::sync::Semaphore::new(data_limits.max_connections_total));
    // The folders an admin bound (folders.rs): never the server's own files, nor what holds them.
    let mut own = server_files(
        &[&store_arg, &deployments_arg, &flows_arg, &policy_arg, &secrets_arg, &folders_arg, &databases_arg, &mails_arg, &feeds_arg, &queues_arg, &accounts_arg, &host_key_arg],
        &deployments_arg,
        &secrets_arg,
        dotenv_arg.as_deref(),
        keys.source().as_ref(),
    );
    if kept_anywhere {
        own.push(keys_path.clone());
    }
    own.extend(local::holon_home());
    // The access document beside the accounts (bindings.rs), and its versions.
    if accounts_arg != ":memory:" {
        let access = bindings::beside(Path::new(&accounts_arg));
        own.extend([bindings::history(&access), access]);
    }
    // Every file of the server's own is opened, then the list of flows loaded, before anything is
    // written, sent or started: a start either may refuse has changed nothing (persist.rs `opened`).
    // Whether the server before stopped with every line on disk (the third value): after a crash,
    // a run may have been cut off between its commit and its line, and each deployment it left a
    // state says so.
    let (opened, mut initial_deployments, stop_mark) = persist::opened(&files, &own, &keys, &store, &policy).unwrap_or_else(|e| refuse_to_start(e));
    // Nothing read can refuse the start any more but the key file's settle, which reads the
    // root's place again before it keeps a new root there (another start may have kept one
    // meanwhile), and so comes first: refused there, the start has written nothing. What it had
    // to write, send or start waited for this, and is done here, in this order. The three writes
    // that can fail first, each ending the start if it does (a full disk, no rights): what the
    // key file's opening held back; the storage folder, made if it isn't there; the host key,
    // where there is none (sealed under the keys, so after them). Then the heads' sender; each flow's log mended and cut back for its
    // age (after the sender, so the witness is told of the trim); the mark of the last stop
    // taken away, last, so a start that failed to write leaves a clean stop read as one; and
    // the secrets' values, which asks Vault and may write a new value's salt to the secrets file.
    // What a write that fails here says it wrote before (late_write_failed): only what was.
    let mut wrote = Vec::new();
    // Said once, when the root is made, and only once it is kept: it is never in the data
    // folder, and without it a copy of the folder opens nothing. Said before anything after it
    // can fail, which then asks to back it up "as said above".
    let new_root = |source: &sealing::KeySource| {
        println!("holon: a new root key, which opens everything this server seals in {}, is kept in {source}", dir.display());
        println!("holon: back it up apart from the data folder, which it is never in: holon key export --to file:PATH");
    };
    match keys.settle() {
        Ok(settled) => {
            if let Some(source) = &settled.root {
                new_root(source);
            }
            wrote.extend(keys_written(&settled));
        }
        // Refused for what it read again (a root another start kept meanwhile): worded where
        // every refusal is.
        Err(at_rest::Unsettled::Refused(e)) => refuse_to_start(e),
        Err(at_rest::Unsettled::Unwritten { what, why, root, wrote: settled }) => {
            if let Some(source) = &settled.root {
                new_root(source);
            }
            let flag = match root {
                true => root_key_arg.is_some().then_some("--root-key"),
                false => data_given.then_some("--data"),
            };
            late_write_failed(&what, &why, &Vec::from_iter(keys_written(&settled)), flag);
        }
    }
    if store_arg != ":memory:" && !Path::new(&store_arg).is_dir() {
        if let Err(e) = holon_host::create_private_dir(Path::new(&store_arg)) {
            late_write_failed(&format!("make the storage folder {store_arg}"), &e.to_string(), &wrote, store_given.then_some("--store"));
        }
        // Listed first: the root's line, which asks to back it up, ends the list.
        wrote.insert(0, format!("the storage folder {store_arg}"));
    }
    // What the last crash left only in the store's journal, read through until now, written back
    // to its own files (holon-host's journal.rs): a write, so here, not as the store opened.
    if store_arg != ":memory:" {
        match store.clone().write_back() {
            Ok(0) => {}
            Ok(_) => wrote.insert(0, format!("recently saved data moved from the journal into its own files in the storage folder {store_arg}")),
            Err(e) => late_write_failed(&format!("move recently saved data from the journal into its own files in the storage folder {store_arg}"), &format!("{e:?}"), &wrote, store_given.then_some("--store")),
        }
        // The values runs put, synced in the background so their journal's segments go.
        let settling = store.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if let Err(e) = settling.settle_journal() {
                eprintln!("{}", unsettled(Settling::Tick, &e));
            }
        });
    }
    if opened.no_host_key
        && let Err(why) = durable::make_host_key(&host_key_arg, &keys)
    {
        late_write_failed(&format!("write the host key at {host_key_arg}"), &why, &wrote, host_key_given.then_some("--host-key"));
    }
    // A last line cut short in a file kept a line at a time (being written when the server
    // stopped): taken off, so the next line is never joined onto it, and said once.
    for (called, path) in &files.record_lines() {
        match at_rest::cut_short_line(path) {
            Ok(0) => {}
            Ok(_) => println!("holon: the last line of {called} ({}) was unfinished: the server stopped while writing it. It was removed, and what it recorded is lost; every other line is kept.", path.display()),
            Err(e) => late_write_failed(&format!("remove the unfinished last line of {called} at {}", path.display()), &e.to_string(), &wrote, None),
        }
    }
    let export = || {
        let Some(url) = &export_heads else { return Ok(()) };
        // The token stays out of the command line: HOLON_EXPORT_HEADS_TOKEN.
        let token = std::env::var("HOLON_EXPORT_HEADS_TOKEN").ok();
        heads::start(url, token, heads::dir_for(&deployments_at), Duration::from_secs(5))?;
        println!("holon: each run's head goes to the witness at {url}");
        Ok(())
    };
    if let Err(e) = persist::export_then_settle(export, || persist::settle_logs(&initial_deployments)) {
        eprintln!("holon: {e}");
        std::process::exit(2);
    }
    stop_mark.take_away();
    opened.secrets.resolve_now();
    let secrets = Arc::new(opened.secrets);
    {
        // References are read again every minute: a value changed or revoked where it is kept
        // reaches the runs without a restart.
        let secrets = Arc::clone(&secrets);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(secret_sources::REFRESH);
                secrets.refresh();
            }
        });
    }
    // The lines flows write to their logs, in a folder beside the deployments file (logs.rs).
    let folders = opened.folders.with_logs(logs::Logs::beside(&deployments_at, log_caps));
    // The texts of files runs read are kept beside the content store (blobs.rs).
    let folders = Arc::new(if store_arg == ":memory:" { folders } else { folders.with_blobs(blobs::Blobs::at(Path::new(&store_arg).join("blobs"))) });
    let ended_cut_off = persist::made_ready(&mut initial_deployments, &deployments_at, &secrets, &folders, stop_mark.cleanly(), &policy);
    let flows = Mutex::new(opened.flows);
    let proposals = opened.proposals;
    let deployments: Arc<Mutex<BTreeMap<String, Deployment>>> = Arc::new(Mutex::new(initial_deployments));
    if ended_cut_off {
        let _ = persist_deployments(&deployments_at, &deployments, None);
    }
    folders.mails.serve(Arc::clone(&deployments));
    folders.queues.serve(Arc::clone(&deployments));
    spawn_clock_scheduler(store.clone(), Arc::clone(&deployments), deployments_at.clone());
    arrivals::spawn_watcher(store.clone(), Arc::clone(&deployments), deployments_at.clone());
    inbox::spawn_watcher(store.clone(), Arc::clone(&deployments), deployments_at.clone());
    subscriptions::spawn(store.clone(), Arc::clone(&deployments), deployments_at.clone());
    dequeue::spawn(store.clone(), Arc::clone(&deployments), deployments_at.clone());
    {
        // The run logs and event logs are synced to disk every second, so a power loss loses at most
        // the last second of them (recorder.rs's `sync_logs`), the witness's queue with them; and
        // before each batch of heads goes to a witness, so a witness never holds a head whose line
        // the disk lacks. A log a run found past what it keeps is cut back here too, so no run
        // waits for it.
        let syncing = Arc::clone(&deployments);
        let kept_at = deployments_at.clone();
        std::thread::spawn(move || {
            let mut failing = false;
            loop {
                std::thread::sleep(recorder::SYNC_EVERY);
                match sync_to_disk(&syncing, &kept_at) {
                    Ok(()) if failing => {
                        println!("holon: the run logs are synced to disk again");
                        failing = false;
                    }
                    Ok(()) => {}
                    Err(e) if !failing => {
                        eprintln!("holon: {e} (tried again every second)");
                        failing = true;
                    }
                    Err(_) => {}
                }
            }
        });
        let before = Arc::clone(&deployments);
        heads::before_send(Box::new(move || recorder::sync_logs(&before)));
    }
    let port = bound.port();
    // Everyone signs in (access.rs); a new server first needs its admin, set up with the code
    // it prints here.
    let accounts = Arc::new(opened.accounts);
    accounts.find_provider();
    // The tags each flow is deployed with, for a binding on a tag to cover it (bindings.rs).
    for (slug, dep) in deployments.lock().unwrap().iter() {
        accounts.set_tags(slug, dep.server.as_ref().map(|s| s.tags.as_slice()).unwrap_or_default());
    }
    if let Some(code) = accounts.setup_code() {
        println!("holon: no accounts yet. Open the editor and set up the first admin with this code: {code}");
    }
    // The names a flow's port answers to as well (dataplane.rs `host_allowed`).
    data_limits.names = allow_hosts.clone();
    let access = access::Access::new(Arc::clone(&accounts), allow_hosts, allow_origins).trusting(trust_proxies);
    let activity = activity::Activity::beside(&deployments_at);
    store.1.connect(Arc::clone(&deployments), deployments_at.clone());
    let state = AppState {
        store,
        deployments,
        deployments_path: deployments_at,
        flows,
        proposals,
        flows_path: flows_at,
        port,
        listeners: Some(Mutex::new(BTreeMap::new())),
        bound: Mutex::new(BTreeMap::new()),
        data_limits,
        policy: crate::sync::RwLock::new(policy),
        policy_path: policy_at,
        policy_file: Mutex::new(()),
        secrets,
        folders,
        activity,
        access,
        editor: editor::Source::pick(editor_dir.map(paths::normalize)),
        sweeps: storage::Sweeps::default(),
        checked: Default::default(),
        replays: Default::default(),
    };
    sync_listeners(&state);

    let gate = match accounts.principals().len() {
        0 => "waiting to be set up".to_string(),
        n => format!("{n} principal(s); signing in required"),
    };
    if let Some(source) = &state.editor {
        println!("holon: the editor ({}) at http://{addr}/", source.describe());
    }
    println!("holon: listening on http://{addr} ({gate}; see access.rs)");
    if let Some(warning) = plain_http_warning(bound, state.data_limits.host) {
        eprintln!("{warning}");
    }
    // Commands this user runs on this machine find it, and sign in, from here (local.rs), an
    // agent's shell among them: said once, as the run file is written.
    if local::publish(bound, &accounts.new_local(&local::user())).is_some() {
        println!("{}", local::shell_note(&local::user()));
    }
    if state_cell.set(state).is_err() {
        unreachable!("the state is set once");
    }
    // The store's values and the folders' texts no kept run names any more are swept (storage.rs).
    storage::start(Arc::clone(&state_cell));
    // Told to stop, it finishes the runs it started and syncs them before it exits (stopping.rs).
    stopping::install();
    std::thread::spawn(move || server.run());
    stopping::wait_until_told();
    let state = state_cell.get().expect("set above");
    state.store.1.stop();
    println!(
        "holon: stopping: no new runs, {} going on, waited for up to {} (ctrl+c again stops at once)",
        stopping::DOOR.runs(),
        stopping::within_text(stop_within)
    );
    let drained = stopping::drain(&stopping::DOOR, Duration::from_secs(5), stop_within, |left| println!("holon: stopping: {left} run(s) still going on"));
    // The values its runs put, each synced to its own file, so the next start has none to replay.
    if let Err(e) = state.store.settle_journal() {
        eprintln!("{}", unsettled(Settling::Stop, &e));
    }
    // The state heads lazy runs left held are written by the sync below, each deployment's before
    // its log (recorder.rs's `sync_logs`, claims.rs's `Head`).
    match sync_to_disk(&state.deployments, &state.deployments_path) {
        // Runs went on past the wait: what is written is on disk, and no mark is left, so the
        // next start takes the runs cut off as a crash's (stopping.rs).
        Ok(()) if !drained => {
            eprintln!(
                "holon: stopped after {}: {} run(s) still going on were cut off, as a crash cuts them; the next start says which deployments they may have left part-done (--stop-within waits longer)",
                stopping::within_text(stop_within),
                stopping::DOOR.runs()
            );
            std::process::exit(1);
        }
        Ok(()) => {
            // Every line on disk: the next start takes this for a stop, not a crash.
            if let Err(e) = stopping::mark_stopped(&state.deployments_path) {
                eprintln!("holon: the mark of this stop wasn't left ({e}): the next start takes it for a crash");
            }
            println!("holon: stopped");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("holon: stopped, but {e}: the last second of runs may not be on disk");
            std::process::exit(1);
        }
    }
}

/// The counts changed since the deployments file was last written (runs, failures, sessions',
/// tallies), written (every flag cleared, not only up to the first one set), then the run logs and
/// event logs synced to disk, each deployment's after the state a lazy run of it left (its values
/// synced, then its head: recorder.rs's `sync_logs`), and the witness's queue: every second, and
/// as the server stops.
fn sync_to_disk(deployments: &Mutex<BTreeMap<String, Deployment>>, kept_at: &Place) -> Result<(), String> {
    let mut counted = false;
    for d in deployments.lock().unwrap().values_mut() {
        counted |= std::mem::take(&mut d.counts_changed);
    }
    let saved = if counted { persist_deployments(kept_at, deployments, None) } else { Ok(()) };
    let synced = recorder::sync_logs(deployments).and_then(|()| heads::sync());
    // A warning to an admin, and /health "not ok", until a sync goes through (failing.rs).
    failing::note(kept_at, failing::Writer::Logs, &synced);
    synced.and(saved)
}

/// Why the data folder `dir` is a warning, if it is: other users of this machine may read it
/// (its mode lets the group or others in). A folder the server makes is its owner's only
/// (`create_private_dir`), and so is every file it writes; one made before, or by someone else,
/// is left as it is and said, since what it already holds (the store's values) isn't written
/// again. None where the system has no modes.
fn open_to_others(dir: &std::path::Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir).ok()?.permissions().mode() & 0o777;
        (mode & 0o077 != 0).then(|| format!("the data folder {} can be read by other users of this machine (mode {mode:o}): it holds every flow's state and logs; make it yours alone: chmod 700 {}", dir.display(), dir.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// The control plane's requests being answered now, in all and from each client, and how many may
/// be at once: past `most` in all, or `from_one` from one client (`Access::client`: the address it
/// connected from, or the one a proxy the server trusts forwarded for), one more is answered 503 at
/// once (`Admitted::take`). A flood takes threads that end at once, not work (a run, a sign-in's
/// hash), and one client's bodies that trickle in hold its share of the places, not all of them
/// (each also gives its place back by `http::BODY_DEADLINE`). A stream's answer, once its handler
/// has returned, isn't counted.
pub(crate) struct Slots {
    places: crate::sync::Mutex<Taken>,
    most: usize,
    from_one: usize,
}

/// The places `Slots` has given out: in all, and to each client that holds one.
struct Taken {
    all: usize,
    from: std::collections::BTreeMap<String, usize>,
}

impl Slots {
    pub(crate) const fn new(most: usize, from_one: usize) -> Slots {
        Slots { places: crate::sync::Mutex::new(Taken { all: 0, from: std::collections::BTreeMap::new() }), most, from_one }
    }

    /// Requests being answered now.
    #[cfg(test)]
    pub(crate) fn taken(&self) -> usize {
        self.places.lock().unwrap().all
    }
}

static IN_FLIGHT: Slots = Slots::new(MAX_IN_FLIGHT, MAX_FROM_ONE);
const MAX_IN_FLIGHT: usize = 512;
const MAX_FROM_ONE: usize = MAX_IN_FLIGHT / 8;
// Under these, the connections (vendor/tiny_http, limits.rs): each request needs one, so there
// are at least as many in all, and from one address too, since behind a proxy it trusts every
// request comes from the proxy's (each client it forwarded for counted as itself). A connection
// waits for its client no longer than the idle limit, which is past a body's deadline, so a body
// that stops is told 408 by the deadline, not cut by the limit. A request's head, and a body of
// 1 KiB or less (read by tiny_http, before the request reaches Holon), arrive by tiny_http's own
// deadline, the same as a larger body's: one time for a request to arrive, whoever reads it.
const _: () = assert!(
    tiny_http::limits::CONNECTIONS >= MAX_IN_FLIGHT && tiny_http::limits::FROM_ONE >= MAX_IN_FLIGHT,
    "the connections let in hold every request let in"
);
const _: () = assert!(tiny_http::limits::IDLE.as_secs() > http::BODY_DEADLINE.as_secs(), "a body is cut off by its deadline, not by the idle limit");
const _: () = assert!(tiny_http::limits::REQUEST.as_secs() == http::BODY_DEADLINE.as_secs(), "a request arrives by one deadline, whoever reads it");
// What is left of a body Holon didn't read (a request refused before its body, or one past the
// cap) is read off by its connection before the next request, at most as much as a body may be;
// past it, the connection ends once its answer is out (tiny_http's `limits::Leftover`).
const _: () = assert!(tiny_http::limits::LEFTOVER as u64 == http::MAX_BODY_BYTES, "what is left of a body is read off up to the cap on a body");

/// A control-plane request, answered if it is admitted. Each has a thread of its own (rouille's):
/// past what `slots` admit at once, in all or from its client, one more is told to try again
/// rather than given work, signed in or not. Its body is read by a deadline
/// (`http::BODY_DEADLINE`), so a slow one gives its place back. Every answer, a refusal too, goes
/// out with CORS's headers and the guards (http.rs `guarded`).
pub(crate) fn admitted(state: &AppState, request: &Request, slots: &Slots) -> Response {
    guarded(with_cors(&state.access, request, answer(state, request, slots)))
}

/// `admitted`'s answer, before its headers.
fn answer(state: &AppState, request: &Request, slots: &Slots) -> Response {
    // A server stopping (stopping.rs) takes no more work: a run, a deploy, a decision.
    if state.store.1.stopping() {
        return rouille::Response::json(&serde_json::json!({ "error": stopping::REFUSED })).with_status_code(503).with_additional_header("Retry-After", "5");
    }
    let _admitted = match Admitted::take(slots, &state.access.client(request)) {
        Ok(admitted) => admitted,
        Err(full) => return rouille::Response::json(&serde_json::json!({ "error": full })).with_status_code(503).with_additional_header("Retry-After", "1"),
    };
    route(state, request)
}

/// What a request past `Slots` is told: past all it admits, or past one client's share.
pub(crate) const TOO_MANY: &str = "the server is answering too many requests at once: try again in a moment";
pub(crate) const TOO_MANY_FROM_ONE: &str = "the server is answering too many requests from your address at once: try again once some have ended";

/// One request counted in `Slots` while it is answered, for its client.
pub(crate) struct Admitted<'a> {
    slots: &'a Slots,
    from: String,
}

impl<'a> Admitted<'a> {
    /// Count one more from `from`, unless `slots.from_one` from it, or `slots.most` in all, are
    /// there already: then what it is told.
    pub(crate) fn take(slots: &'a Slots, from: &str) -> Result<Admitted<'a>, &'static str> {
        let mut taken = slots.places.lock().unwrap();
        let mine = taken.from.get(from).copied().unwrap_or(0);
        if mine >= slots.from_one {
            return Err(TOO_MANY_FROM_ONE);
        }
        if taken.all >= slots.most {
            return Err(TOO_MANY);
        }
        taken.all += 1;
        taken.from.insert(from.to_string(), mine + 1);
        Ok(Admitted { slots, from: from.to_string() })
    }
}

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        let mut taken = self.slots.places.lock().unwrap();
        taken.all -= 1;
        if let Some(n) = taken.from.get_mut(&self.from) {
            *n -= 1;
            if *n == 0 {
                taken.from.remove(&self.from);
            }
        }
    }
}
