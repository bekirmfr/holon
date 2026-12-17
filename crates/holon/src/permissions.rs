//! Manifests and permissions: the flow asks, the host grants (§4.2.1 of docs/PLATFORM_LAYOUT.md).
//!
//! - A **manifest** is what a deployment needs: the capabilities derived from its graph (exact,
//!   they can't be understated) plus the requirements its author declares (limits above the host
//!   defaults, exceptions to the outbound rules). It is content-addressed: its hash changes exactly
//!   when what the flow needs changes.
//! - The **policy** is the host operator's (`holon.toml`): each limit's default and ceiling, what is
//!   granted without asking, and which exceptions may ever be granted.
//! - A **grant** is what the host gave one deployment, persisted with it. Deploy is a request: what
//!   policy allows is granted, what needs approval must be acknowledged, what policy forbids is
//!   refused. A redeploy asks only for what the previous grant didn't cover.
//! - A **permit** is a grant applied to the policy in force: the limits, outbound hosts and
//!   exceptions every run of the deployment is held to. Effects outside it are refused at perform
//!   time, whatever the graph says.
//! - The host can **change a grant** at any time, without a redeploy: revoke an item, grant back
//!   one the manifest asks for, lower a limit. A grant that no longer covers its manifest pauses
//!   the deployment until it does again, unless the host chose to keep it running, revoked calls
//!   failing. Every change is recorded on the grant.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use holon_core::{hash_value, Capability, Hash, Value};
use holon_host::Limits;
use serde::{Deserialize, Serialize};

use crate::channels::ChannelLimits;
use crate::websockets::SocketLimits;
use crate::outbound::Outbound;
use crate::to_hex;

pub(crate) use holon_author::LIMIT_NAMES;

/// What no module may be granted past: a hundred times the default fuel, sixteen times the
/// default memory. A flow asking more is refused at deploy, like any limit over its ceiling.
pub(crate) const MODULE_FUEL_CEILING: u64 = 100 * holon_core::DEFAULT_MODULE_FUEL;
pub(crate) const MODULE_MEMORY_CEILING: u64 = 16 * holon_core::DEFAULT_MODULE_MEMORY;

/// What an editor reloading the policy is told when its file can't be read (`Policy::load`).
pub(crate) const UNREAD: &str = "the policy file couldn't be read";
/// ... and when it isn't TOML holon reads, with where in it.
pub(crate) const UNPARSED: &str = "the policy file doesn't parse";

/// Limits on durable runs (§4.3): how long one waiting point may wait, and how many runs may wait
/// at once; and how deep a chain of flows calling flows may go. The host's, like the request
/// limits; not part of a run (`holon_host::Limits`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DurableLimits {
    pub(crate) max_await_seconds: u64,
    pub(crate) max_waiting_runs: u64,
    /// How many bytes its waiting runs may keep, in all (what each keeps sealed: its inputs,
    /// requests and events): past it a run that would wait fails as one past `max_waiting_runs`
    /// does, and one parking again waits on as it was (release audit D4).
    pub(crate) max_waiting_bytes: u64,
    /// How many flows a run may call down a chain (`shop` calls `billing` calls `ledger` is two
    /// deep): past it a call answers `too_deep` (docs/L4s/triggers-L4.md §9).
    pub(crate) max_call_depth: u64,
    /// How many of a deployment's runs the data plane answers at once (a request's, a WebSocket's
    /// block): past it a request is answered 503 at once, and a WebSocket's message waits its turn.
    /// Its share of the threads every deployment's runs share, so a deployment flooded, or held
    /// on a slow upstream, leaves the others theirs (dataplane.rs, `Share`).
    pub(crate) max_concurrent_runs: u64,
}

impl DurableLimits {
    /// What a deployment gets without asking: a month's wait (a 7-day `await` fits), and as many
    /// waiting runs as before this was a limit.
    pub(crate) fn defaults() -> DurableLimits {
        DurableLimits { max_await_seconds: 30 * 24 * 3600, max_waiting_runs: 10_000, max_waiting_bytes: 64 << 20, max_call_depth: 3, max_concurrent_runs: 64 }
    }

    /// What no grant can exceed: core's longest wait, ten times the default number of waiting
    /// runs, 1 GiB of what they keep, and the data plane's runs at once, every deployment's
    /// together.
    pub(crate) fn ceilings() -> DurableLimits {
        DurableLimits { max_await_seconds: holon_core::MAX_AWAIT_SECONDS, max_waiting_runs: 100_000, max_waiting_bytes: 1 << 30, max_call_depth: 8, max_concurrent_runs: crate::dataplane::MAX_RUNS }
    }
}

/// Limits on a run's files (docs/L4s/named-folders-L4.md §9): the host's, like the durable-run
/// limits; not part of a run (`holon_host::Limits`). Sizes in bytes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileLimits {
    /// The largest file a run reads whole as text, and the largest range it reads of one.
    pub(crate) inline_file_bytes: u64,
    /// What a run reads from files, in all.
    pub(crate) max_file_read_bytes: u64,
    /// What a run writes and copies into files, in all.
    pub(crate) max_file_write_bytes: u64,
    /// The files a run reads, takes a handle to, writes, copies or deletes.
    pub(crate) max_files_per_run: u64,
    /// The largest file a route answers with (`site.serve(name)`), streamed as it is read.
    pub(crate) max_served_bytes: u64,
}

impl FileLimits {
    /// What a deployment gets without asking: a text up to 1 MiB, 64 MiB read; a gigabyte written,
    /// since a copy by handle is how a big file moves; a thousand files; a gigabyte served.
    pub(crate) fn defaults() -> FileLimits {
        FileLimits { inline_file_bytes: 1 << 20, max_file_read_bytes: 64 << 20, max_file_write_bytes: 1 << 30, max_files_per_run: 1000, max_served_bytes: 1 << 30 }
    }

    /// What no grant can exceed.
    pub(crate) fn ceilings() -> FileLimits {
        FileLimits { inline_file_bytes: 16 << 20, max_file_read_bytes: 1 << 30, max_file_write_bytes: 1 << 40, max_files_per_run: 100_000, max_served_bytes: 1 << 40 }
    }
}

/// Limits on a run's database reads and statements (`docs/L4s/databases-L4.md` §5): the host's,
/// like the file limits. A read past one fails the run; it is never cut short.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DbLimits {
    /// The rows a run's queries give, in all.
    pub(crate) max_db_rows: u64,
    /// The bytes of what they give, in all.
    pub(crate) max_db_read_bytes: u64,
    /// How long one statement may take.
    pub(crate) db_statement: Duration,
    /// The statements a run sends: its queries and its writes.
    pub(crate) max_db_statements: u64,
}

impl DbLimits {
    /// What a deployment gets without asking: ten thousand rows, 16 MiB, five seconds a
    /// statement, a hundred statements.
    pub(crate) fn defaults() -> DbLimits {
        DbLimits { max_db_rows: 10_000, max_db_read_bytes: 16 << 20, db_statement: Duration::from_secs(5), max_db_statements: 100 }
    }

    /// What no grant can exceed.
    pub(crate) fn ceilings() -> DbLimits {
        DbLimits { max_db_rows: 1_000_000, max_db_read_bytes: 256 << 20, db_statement: Duration::from_secs(60), max_db_statements: 10_000 }
    }
}

/// How long a deployment's log keeps its runs (`docs/L4s/history-L4.md` §7): the newest
/// `keep_runs`, none older than `keep_run_days`. It is the host's disk, so keeping more than the
/// default asks, and keeping less is the author's to choose. Deploys, restores and grant changes
/// are events, kept for good either way.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LogLimits {
    pub(crate) keep_runs: u64,
    pub(crate) keep_run_days: u64,
}

impl LogLimits {
    /// What a deployment gets without asking: the host's `--keep-runs` (500 without it), of any
    /// age (ten years is the most a log keeps).
    pub(crate) fn defaults() -> LogLimits {
        LogLimits { keep_runs: crate::recorder::keep() as u64, keep_run_days: LogLimits::ceilings().keep_run_days }
    }

    /// What no grant can exceed: a log is held in memory, so forty times the default runs (or the
    /// host's `--keep-runs`, when that is more).
    pub(crate) fn ceilings() -> LogLimits {
        LogLimits { keep_runs: 20_000.max(crate::recorder::keep() as u64), keep_run_days: 3650 }
    }

    /// What it keeps, as a person reads it: `the newest 500 runs`, `…, none older than 30 days`.
    pub(crate) fn kept(&self) -> String {
        match self.max_age_ms() {
            Some(_) => format!("the newest {} runs, none older than {} days", self.keep_runs, self.keep_run_days),
            None => format!("the newest {} runs", self.keep_runs),
        }
    }

    /// The age it keeps, in milliseconds: none when it is the most a log keeps.
    pub(crate) fn max_age_ms(&self) -> Option<u64> {
        (self.keep_run_days < LogLimits::ceilings().keep_run_days).then(|| self.keep_run_days * 24 * 3600 * 1000)
    }
}

/// `numbers` applied over `base`'s log limits.
fn numbers_to_log(base: &LogLimits, numbers: &BTreeMap<String, u64>) -> LogLimits {
    let n = |k: &str, d: u64| numbers.get(k).copied().unwrap_or(d);
    LogLimits { keep_runs: n("keep_runs", base.keep_runs), keep_run_days: n("keep_run_days", base.keep_run_days) }
}

/// `numbers` applied over `base`'s database limits.
fn numbers_to_databases(base: &DbLimits, numbers: &BTreeMap<String, u64>) -> DbLimits {
    let n = |k: &str, d: u64| numbers.get(k).copied().unwrap_or(d);
    DbLimits {
        max_db_rows: n("max_db_rows", base.max_db_rows),
        max_db_read_bytes: n("max_db_read_bytes", base.max_db_read_bytes),
        db_statement: Duration::from_millis(n("db_statement_ms", base.db_statement.as_millis() as u64)),
        max_db_statements: n("max_db_statements", base.max_db_statements),
    }
}

/// The limits as numbers by name: the request-run limits, the clock run's budget, the
/// durable-run limits, the file limits, the database limits, the channel limits, the WebSocket
/// limits and the log's.
#[allow(clippy::too_many_arguments)]
fn limits_to_numbers(
    request: &Limits,
    clock_budget: Duration,
    durable: &DurableLimits,
    files: &FileLimits,
    databases: &DbLimits,
    channels: &ChannelLimits,
    sockets: &SocketLimits,
    log: &LogLimits,
) -> BTreeMap<String, u64> {
    let ms = |d: Duration| d.as_millis() as u64;
    BTreeMap::from([
        ("connect_timeout_ms".into(), ms(request.connect_timeout)),
        ("request_timeout_ms".into(), ms(request.request_timeout)),
        ("claim_wait_ms".into(), ms(request.claim_wait)),
        ("commit_wait_ms".into(), ms(request.commit_wait)),
        ("run_budget_ms".into(), ms(request.run_budget)),
        ("clock_run_budget_ms".into(), ms(clock_budget)),
        ("max_requests".into(), request.max_requests as u64),
        ("per_host_concurrency".into(), request.per_host_concurrency as u64),
        ("max_request_bytes".into(), request.max_request_bytes as u64),
        ("max_response_bytes".into(), request.max_response_bytes as u64),
        ("max_header_bytes".into(), request.max_header_bytes as u64),
        ("max_redirects".into(), request.max_redirects as u64),
        ("max_steps".into(), request.max_steps),
        ("max_fuel".into(), request.max_fuel),
        ("max_memory".into(), request.max_memory),
        ("max_await_seconds".into(), durable.max_await_seconds),
        ("max_waiting_runs".into(), durable.max_waiting_runs),
        ("max_waiting_bytes".into(), durable.max_waiting_bytes),
        ("max_concurrent_runs".into(), durable.max_concurrent_runs),
        ("max_call_depth".into(), durable.max_call_depth),
        ("inline_file_bytes".into(), files.inline_file_bytes),
        ("max_file_read_bytes".into(), files.max_file_read_bytes),
        ("max_file_write_bytes".into(), files.max_file_write_bytes),
        ("max_files_per_run".into(), files.max_files_per_run),
        ("max_served_bytes".into(), files.max_served_bytes),
        ("max_db_rows".into(), databases.max_db_rows),
        ("max_db_read_bytes".into(), databases.max_db_read_bytes),
        ("db_statement_ms".into(), ms(databases.db_statement)),
        ("max_db_statements".into(), databases.max_db_statements),
        ("max_pack_bytes".into(), channels.max_pack_bytes),
        ("max_packs_per_run".into(), channels.max_packs_per_run),
        ("channel_keep".into(), channels.channel_keep),
        ("channel_buffer".into(), channels.channel_buffer),
        ("max_subscribers".into(), channels.max_subscribers),
        ("max_websockets".into(), sockets.max_websockets),
        ("max_message_bytes".into(), sockets.max_message_bytes),
        ("messages_per_second".into(), sockets.messages_per_second),
        ("keep_runs".into(), log.keep_runs),
        ("keep_run_days".into(), log.keep_run_days),
    ])
}

/// `numbers` applied over `base`'s channel limits.
fn numbers_to_channels(base: &ChannelLimits, numbers: &BTreeMap<String, u64>) -> ChannelLimits {
    let n = |k: &str, d: u64| numbers.get(k).copied().unwrap_or(d);
    ChannelLimits {
        max_pack_bytes: n("max_pack_bytes", base.max_pack_bytes),
        max_packs_per_run: n("max_packs_per_run", base.max_packs_per_run),
        channel_keep: n("channel_keep", base.channel_keep),
        channel_buffer: n("channel_buffer", base.channel_buffer),
        max_subscribers: n("max_subscribers", base.max_subscribers),
    }
}

/// `numbers` applied over `base`'s WebSocket limits.
fn numbers_to_sockets(base: &SocketLimits, numbers: &BTreeMap<String, u64>) -> SocketLimits {
    let n = |k: &str, d: u64| numbers.get(k).copied().unwrap_or(d);
    SocketLimits {
        max_websockets: n("max_websockets", base.max_websockets),
        max_message_bytes: n("max_message_bytes", base.max_message_bytes),
        messages_per_second: n("messages_per_second", base.messages_per_second),
    }
}

/// `numbers` applied over `base`'s file limits.
fn numbers_to_files(base: &FileLimits, numbers: &BTreeMap<String, u64>) -> FileLimits {
    let n = |k: &str, d: u64| numbers.get(k).copied().unwrap_or(d);
    FileLimits {
        inline_file_bytes: n("inline_file_bytes", base.inline_file_bytes),
        max_file_read_bytes: n("max_file_read_bytes", base.max_file_read_bytes),
        max_file_write_bytes: n("max_file_write_bytes", base.max_file_write_bytes),
        max_files_per_run: n("max_files_per_run", base.max_files_per_run),
        max_served_bytes: n("max_served_bytes", base.max_served_bytes),
    }
}

/// `numbers` applied over `base`'s durable-run limits.
fn numbers_to_durable(base: &DurableLimits, numbers: &BTreeMap<String, u64>) -> DurableLimits {
    DurableLimits {
        max_await_seconds: numbers.get("max_await_seconds").copied().unwrap_or(base.max_await_seconds),
        max_waiting_runs: numbers.get("max_waiting_runs").copied().unwrap_or(base.max_waiting_runs),
        max_waiting_bytes: numbers.get("max_waiting_bytes").copied().unwrap_or(base.max_waiting_bytes),
        max_call_depth: numbers.get("max_call_depth").copied().unwrap_or(base.max_call_depth),
        max_concurrent_runs: numbers.get("max_concurrent_runs").copied().unwrap_or(base.max_concurrent_runs),
    }
}

/// `numbers` applied over `base`, for a request run, or (`clock`) a clock run.
fn numbers_to_limits(base: &Limits, numbers: &BTreeMap<String, u64>, clock: bool) -> Limits {
    let mut l = base.clone();
    for (name, &n) in numbers {
        match name.as_str() {
            "connect_timeout_ms" => l.connect_timeout = Duration::from_millis(n),
            "request_timeout_ms" => l.request_timeout = Duration::from_millis(n),
            "claim_wait_ms" => l.claim_wait = Duration::from_millis(n),
            "commit_wait_ms" => l.commit_wait = Duration::from_millis(n),
            "run_budget_ms" if !clock => l.run_budget = Duration::from_millis(n),
            "clock_run_budget_ms" if clock => l.run_budget = Duration::from_millis(n),
            "max_requests" => l.max_requests = n as usize,
            "per_host_concurrency" => l.per_host_concurrency = n as usize,
            "max_request_bytes" => l.max_request_bytes = n as usize,
            "max_response_bytes" => l.max_response_bytes = n as usize,
            "max_header_bytes" => l.max_header_bytes = n as usize,
            "max_redirects" => l.max_redirects = n as u32,
            "max_steps" => l.max_steps = n,
            "max_fuel" => l.max_fuel = n,
            "max_memory" => l.max_memory = n,
            _ => {}
        }
    }
    l
}

/// What an author declares a flow needs beyond what its graph shows.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Requirements {
    /// Limits it needs set to something other than the host default, by name (`LIMIT_NAMES`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) limits: BTreeMap<String, u64>,
    /// Hosts it calls over plain HTTP: an exception to "HTTPS only".
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) plain_http: BTreeSet<String>,
    /// Whether it calls private addresses: an exception to "no private destinations".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) private_addresses: bool,
    /// Capabilities it can run without, in the author's word (as Chrome's `optional_permissions`
    /// or Android's `required="false"`): one not granted, or revoked, leaves it running with
    /// those calls refused, where a required one pauses it. Everything else is required, and its
    /// trigger ([`Manifest::trigger`]) is never optional.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) optional: BTreeSet<String>,
    /// The actions agents may run (`action reset`'s `reset`), each an item a person grants,
    /// `AgentRuns("reset")`: off unless asked for, and taken back like any grant.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) agents: BTreeSet<String>,
    /// The handlers declared `unrecorded`, by label (`GET /health`): each an item a person grants,
    /// `Unrecorded("GET /health")`, without which its runs are recorded (docs/L4s/request-path-L4.md,
    /// C5). Read from the unit (`with_declared`), never taken from what a client sends.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) unrecorded: BTreeSet<String>,
    /// Whether agents may read its log lines (`holon mcp`'s `logs`): an item a person grants,
    /// `AgentReadsLogs`; off unless asked for, and taken back like any grant (docs/L4s/logs-L4.md §6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) agent_logs: bool,
    /// The flow's tags, each an item a person approves, `Tag("payments")`: a binding on a tag
    /// covers every flow deployed with it, so who may act on the flow is part of what is approved
    /// (docs/L4s/roles-and-bindings-plan.md, D24). Read from the unit (`with_declared`), never
    /// taken from what a client sends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) tags: Vec<String>,
}

impl Requirements {
    /// These requirements with the budgets of the modules `root` places (`module_limits_of`):
    /// a flow with a module asks for `module_fuel` and `module_memory` at the largest its
    /// modules declare, whether or not its author wrote them, so the person approving sees how
    /// much it may compute per call and the policy's ceilings hold it.
    pub(crate) fn with_module_limits(mut self, root: &holon_core::Unit, resolver: &impl holon_core::Resolver) -> Requirements {
        for (name, n) in holon_core::module_limits_of(root, resolver) {
            let asked = self.limits.entry(name).or_insert(0);
            *asked = (*asked).max(n);
        }
        self
    }

    /// These requirements with the handlers of `root` declared `unrecorded`, by label, and the
    /// flow's tags, in place of any a client sent: what the unit says is what is asked.
    pub(crate) fn with_declared(mut self, root: &holon_core::Unit, resolver: &impl holon_core::Resolver) -> Requirements {
        let server = holon_core::read_server(root, resolver).ok();
        self.unrecorded = server.as_ref().map(|s| s.unrecorded()).unwrap_or_default();
        self.tags = server.map(|s| s.tags).unwrap_or_default();
        self
    }

    /// These requirements with what `root`'s calls say they need (docs/L4s/one-deploy-plan.md
    /// §3.1): plain HTTP to each host it calls written `http://`, and private addresses when a host
    /// it calls is written as one (`localhost`, `192.168.1.20`). Inferred from the code, as its
    /// hosts are, never only asked: a deploy that doesn't ask for them still needs them.
    pub(crate) fn with_inferred(mut self, root: &holon_core::Unit, resolver: &impl holon_core::Resolver) -> Requirements {
        let (plain, private) = holon_core::hosts_needs(root, resolver);
        self.plain_http.extend(plain);
        self.private_addresses |= private;
        self
    }

    /// [`with_module_limits`](Requirements::with_module_limits),
    /// [`with_declared`](Requirements::with_declared) and
    /// [`with_inferred`](Requirements::with_inferred): what the unit itself asks for.
    pub(crate) fn of_unit(self, root: &holon_core::Unit, resolver: &impl holon_core::Resolver) -> Requirements {
        self.with_module_limits(root, resolver).with_declared(root, resolver).with_inferred(root, resolver)
    }
}

/// What a deployment needs: its derived capabilities and its declared requirements.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Manifest {
    /// Each capability as consent names it (`StateRead("todos")`), sorted.
    pub(crate) capabilities: Vec<String>,
    pub(crate) requirements: Requirements,
}

impl Manifest {
    pub(crate) fn new(caps: impl Iterator<Item = Capability>, requirements: Requirements) -> Manifest {
        let mut capabilities: Vec<String> = caps.map(|c| holon_core::consent_name(&c)).collect();
        capabilities.sort();
        Manifest { capabilities, requirements }
    }

    /// Everything in it that can be granted, as consent names it (core's `manifest_items`, the
    /// rule the editor shows with too): each capability, each limit asked for
    /// (`Limit(request_timeout_ms=60000)`), each exception (`PlainHttp("a.com")`,
    /// `PrivateAddresses`).
    pub(crate) fn items(&self) -> BTreeSet<String> {
        let r = &self.requirements;
        holon_core::manifest_items(&self.capabilities, &r.limits, &r.plain_http, r.private_addresses, &r.agents, &r.unrecorded, r.agent_logs, &r.tags)
    }

    /// The manifest's content hash: equal manifests, equal hashes. Which items are optional is
    /// part of it once any are (so hashes from before optional items still match).
    pub(crate) fn hash(&self) -> Hash {
        let items = Value::List(self.items().into_iter().map(Value::Text).collect());
        if self.requirements.optional.is_empty() {
            return hash_value(&items).expect("a manifest is small text");
        }
        let optional = Value::List(self.requirements.optional.iter().cloned().map(Value::Text).collect());
        let record = Value::Record(BTreeMap::from([("items".to_string(), items), ("optional".to_string(), optional)]));
        hash_value(&record).expect("a manifest is small text")
    }

    /// What starts its runs, which it can't do without (core's `trigger`).
    pub(crate) fn trigger(&self) -> Option<&str> {
        holon_core::trigger(&self.capabilities)
    }

    /// Whether it can run without `item` (core's `permission_kind`): the author marked it
    /// optional, and it isn't the trigger.
    pub(crate) fn is_optional(&self, item: &str) -> bool {
        holon_core::permission_kind(item, &self.requirements.optional, self.trigger()) == holon_core::PermissionKind::Optional
    }

    /// Why its optional items don't hold, if they don't: one it doesn't need, or its trigger.
    pub(crate) fn optional_problem(&self) -> Option<String> {
        self.requirements.optional.iter().find_map(|item| {
            if Some(item.as_str()) == self.trigger() {
                Some(format!("{item} is what starts its runs, so it can't be optional"))
            } else if !self.capabilities.contains(item) {
                Some(format!("{item} is marked optional, but the flow doesn't use it"))
            } else {
                None
            }
        })
    }
}

/// The host operator's policy. Read from `holon.toml` at startup; built-in defaults without one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Policy {
    /// The limits a request run gets without asking.
    pub(crate) request: Limits,
    /// The run budget a clock run gets without asking (its other limits are `request`'s).
    pub(crate) clock_run_budget: Duration,
    /// The durable-run limits a deployment gets without asking.
    pub(crate) durable: DurableLimits,
    /// The file limits a deployment gets without asking.
    pub(crate) files: FileLimits,
    /// The database limits a deployment gets without asking.
    pub(crate) databases: DbLimits,
    /// The channel limits a deployment gets without asking.
    pub(crate) channels: ChannelLimits,
    /// The WebSocket limits a deployment gets without asking.
    pub(crate) sockets: SocketLimits,
    /// How long a deployment's log keeps its runs without asking.
    pub(crate) log: LogLimits,
    /// What no grant can exceed.
    pub(crate) ceilings: BTreeMap<String, u64>,
    /// Items granted without asking: exact (`HttpRequest("hooks.slack.com")`) or a whole kind
    /// (`StateRead(*)`).
    pub(crate) auto: Vec<String>,
    /// Whether a deployment may ever be granted plain HTTP, or private addresses.
    pub(crate) allow_plain_http: bool,
    pub(crate) allow_private_addresses: bool,
    /// Whether a handler's runs may ever be kept out of its log (`Unrecorded("GET /health")`): on
    /// by default, since its author chose it and a person approves each (docs/L4s/request-path-L4.md,
    /// §8 Q9).
    pub(crate) allow_unrecorded: bool,
    /// Whether an agent's version is kept as a proposal for a person (`[agents] propose`, on by
    /// default); off, it is refused, and nothing is saved.
    pub(crate) agents_propose: bool,
    /// Whether a person may let an agent's versions of a flow deploy without them, as long as
    /// they ask for nothing more (`[agents] deploy_at_once`, on by default: each flow's own
    /// setting decides, off unless a person turns it on); off, every agent's version waits for a
    /// person, whatever a flow's setting says (deploy.rs).
    pub(crate) agents_deploy_at_once: bool,
    /// How the host keeps what it stores (`[storage]`, docs/L4s/storage-L4.md).
    pub(crate) storage: Storage,
    /// The file's text as it was read, for a person to read it whole (`GET /permissions`); none
    /// without a file, when the defaults are in force.
    pub(crate) text: Option<String>,
}

/// `[storage]`: how the host keeps what it stores (docs/L4s/storage-L4.md).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Storage {
    /// How often the server sweeps its store and the folders' kept texts; none: only an admin's.
    pub(crate) sweep_every: Option<Duration>,
    /// When a disk the server keeps things on is full enough to warn of.
    pub(crate) warn_at: Threshold,
    /// When it is full enough for `when_full` to act, and what that does.
    pub(crate) full_at: Threshold,
    pub(crate) when_full: WhenFull,
    /// Where the runs a log lets go of go: not chosen yet, nowhere, or a folder (`Backup`).
    pub(crate) backup: Backup,
}

/// `[storage] backup`: where the runs a log lets go of (past its keep, or its age) go. Three
/// states, each its own, since the first is a question no one has answered yet:
/// - **not chosen**: no `backup` line. They are deleted for good, and the host warns its admins
///   until one chooses (storage.rs `warnings`; setup asks, the editor's AuthGate).
/// - **nowhere**: `backup = "none"`, chosen. They are deleted for good, on purpose; no warning.
/// - **a folder**: written there first, as gzipped exports `holon verify` checks (an external
///   drive, a folder a cloud client keeps in sync).
///
/// Only a line written makes a choice: `POST /admin/storage` writes the keys it is asked to and
/// leaves the others as they are, so setting another key never turns "not chosen" into one.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Backup {
    #[default]
    NotChosen,
    Nowhere,
    Folder(crate::paths::HostPath),
}

impl Backup {
    /// The folder they are written to, if one is chosen.
    pub(crate) fn dir(&self) -> Option<&crate::paths::HostPath> {
        match self {
            Backup::Folder(dir) => Some(dir),
            Backup::NotChosen | Backup::Nowhere => None,
        }
    }

    /// Whether an admin has chosen: a folder, or none on purpose.
    pub(crate) fn chosen(&self) -> bool {
        !matches!(self, Backup::NotChosen)
    }

    /// As `GET /permissions` gives it: the folder's whole path, `"none"`, or null while not chosen.
    pub(crate) fn json(&self) -> serde_json::Value {
        match self {
            Backup::NotChosen => serde_json::Value::Null,
            Backup::Nowhere => serde_json::json!("none"),
            Backup::Folder(dir) => serde_json::json!(dir.display().to_string()),
        }
    }
}

/// `[storage] backup` as written: a folder's whole path, or `none`. Written empty, it is neither:
/// a line is a choice, and an empty one would read as one no one made.
pub(crate) fn parse_backup(text: &str) -> Result<Backup, String> {
    let t = text.trim();
    if t == "none" {
        return Ok(Backup::Nowhere);
    }
    if t.is_empty() {
        return Err(format!("say where: a folder's whole path ({}), or \"none\" to delete them", crate::paths::EXAMPLE));
    }
    if t.starts_with("s3://") || t.contains("://") {
        return Err(format!("{t:?}: object storage is to come; for now a folder: an external drive, or a folder a cloud client keeps in sync (Dropbox, Google Drive, OneDrive)"));
    }
    if t == "holon-cloud" {
        return Err("Holon Cloud is coming; for now a folder: an external drive, or a folder a cloud client keeps in sync".into());
    }
    match crate::paths::HostPath::whole(t) {
        Some(path) => Ok(Backup::Folder(path)),
        None => Err(format!("{t:?}: the backup is a folder's whole path ({})", crate::paths::EXAMPLE)),
    }
}

impl Default for Storage {
    fn default() -> Storage {
        Storage { sweep_every: Some(Duration::from_secs(10 * 60)), warn_at: Threshold::Full(85), full_at: Threshold::Full(95), when_full: WhenFull::Warn, backup: Backup::NotChosen }
    }
}

/// What the server does when a disk it keeps things on is past `full_at` (docs/L4s/storage-L4.md
/// §2): nothing but warn; pause every deployment that records runs until there is room again;
/// or cut the oldest runs from the logs keeping the most.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WhenFull {
    Warn,
    Pause,
    Roll,
}

impl WhenFull {
    pub(crate) fn parse(text: &str) -> Result<WhenFull, String> {
        match text.trim() {
            "warn" => Ok(WhenFull::Warn),
            "pause" => Ok(WhenFull::Pause),
            "roll" => Ok(WhenFull::Roll),
            other => Err(format!("{other:?} isn't what to do when full: warn, pause or roll")),
        }
    }

    pub(crate) fn text(&self) -> &'static str {
        match self {
            WhenFull::Warn => "warn",
            WhenFull::Pause => "pause",
            WhenFull::Roll => "roll",
        }
    }
}

/// How full a disk is to be for something to happen: a percentage of it full for the server (what
/// isn't free to it), or space left, in bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Threshold {
    Full(u8),
    Free(u64),
}

impl Threshold {
    /// Whether a disk of `size` bytes with `free` of them free to the server is past it.
    pub(crate) fn past(&self, size: u64, free: u64) -> bool {
        match self {
            Threshold::Full(pct) => size > 0 && size.saturating_sub(free) * 100 >= size * *pct as u64,
            Threshold::Free(bytes) => free < *bytes,
        }
    }
}

/// A threshold as `[storage]` writes it: `85%` full, or `5G` (`500M`, `1T`) free.
pub(crate) fn parse_threshold(text: &str) -> Result<Threshold, String> {
    let t = text.trim();
    let wrong = || format!("{t:?} isn't a threshold: write how full, 85%, or how much free, 5G (500M, 1T)");
    if let Some(pct) = t.strip_suffix('%') {
        let n: u8 = pct.trim().parse().map_err(|_| wrong())?;
        return if (1..=99).contains(&n) { Ok(Threshold::Full(n)) } else { Err(format!("{t:?}: a percentage from 1% to 99%")) };
    }
    let unit = t.chars().last().unwrap_or(' ').to_ascii_uppercase();
    let scale: u64 = match unit {
        'K' => 1 << 10,
        'M' => 1 << 20,
        'G' => 1 << 30,
        'T' => 1 << 40,
        _ => return Err(wrong()),
    };
    let n: f64 = t[..t.len() - 1].trim().parse().map_err(|_| wrong())?;
    if n.is_nan() || n <= 0.0 {
        return Err(wrong());
    }
    Ok(Threshold::Free((n * scale as f64) as u64))
}

/// A threshold as `[storage]` writes it (`parse_threshold`'s other way).
pub(crate) fn threshold_text(t: Threshold) -> String {
    match t {
        Threshold::Full(n) => format!("{n}%"),
        Threshold::Free(b) => {
            // The largest unit it is a whole number of tenths of.
            for (scale, unit) in [(1u64 << 40, "T"), (1 << 30, "G"), (1 << 20, "M"), (1 << 10, "K")] {
                let tenths = b as f64 * 10.0 / scale as f64;
                if b >= scale && (tenths - tenths.round()).abs() < 1e-6 {
                    let n = tenths.round() / 10.0;
                    return if n.fract() == 0.0 { format!("{n:.0}{unit}") } else { format!("{n:.1}{unit}") };
                }
            }
            format!("{}K", b.div_ceil(1 << 10))
        }
    }
}

/// The least `sweep_every` may be: a sweep reads every log and lists the store, so one every few
/// seconds would cost more than it frees.
pub(crate) const SWEEP_EVERY_LEAST: Duration = Duration::from_secs(60);

/// A duration as `[storage]` writes it, `30s`, `10m`, `2h` or `1d`, or `off`: none.
pub(crate) fn parse_every(text: &str) -> Result<Option<Duration>, String> {
    let text = text.trim();
    if text == "off" {
        return Ok(None);
    }
    let unit = text.chars().last().unwrap_or(' ');
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        _ => return Err(format!("{text:?} isn't a duration: write it as 30s, 10m, 2h or 1d, or off")),
    };
    let n: u64 = text[..text.len() - 1].trim().parse().map_err(|_| format!("{text:?} isn't a duration: write it as 30s, 10m, 2h or 1d, or off"))?;
    let every = Duration::from_secs(n.saturating_mul(seconds));
    if every < SWEEP_EVERY_LEAST {
        return Err(format!("{text:?} is too often: at most one sweep a minute (or off)"));
    }
    Ok(Some(every))
}

/// A duration as `[storage]` writes it (`parse_every`'s other way): the largest unit it is whole in.
pub(crate) fn every_text(every: Option<Duration>) -> String {
    let Some(every) = every else { return "off".into() };
    let s = every.as_secs();
    match s {
        _ if s % 86_400 == 0 => format!("{}d", s / 86_400),
        _ if s % 3_600 == 0 => format!("{}h", s / 3_600),
        _ if s % 60 == 0 => format!("{}m", s / 60),
        _ => format!("{s}s"),
    }
}

impl Default for Policy {
    fn default() -> Policy {
        let mut ceilings = limits_to_numbers(&Limits::ceilings(), Limits::ceilings().run_budget, &DurableLimits::ceilings(), &FileLimits::ceilings(), &DbLimits::ceilings(), &ChannelLimits::ceilings(), &SocketLimits::ceilings(), &LogLimits::ceilings());
        ceilings.insert(holon_core::FUEL_LIMIT.into(), MODULE_FUEL_CEILING);
        ceilings.insert(holon_core::MEMORY_LIMIT.into(), MODULE_MEMORY_CEILING);
        Policy {
            request: Limits::request_run(),
            clock_run_budget: Limits::clock_run().run_budget,
            durable: DurableLimits::defaults(),
            files: FileLimits::defaults(),
            databases: DbLimits::defaults(),
            channels: ChannelLimits::defaults(),
            sockets: SocketLimits::defaults(),
            log: LogLimits::defaults(),
            ceilings,
            auto: Vec::new(),
            allow_plain_http: false,
            allow_private_addresses: false,
            allow_unrecorded: true,
            agents_propose: true,
            agents_deploy_at_once: true,
            storage: Storage::default(),
            text: None,
        }
    }
}

/// `holon.toml`'s shape. Every section and key is optional.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    #[serde(default)]
    limits: BTreeMap<String, u64>,
    #[serde(default)]
    ceilings: BTreeMap<String, u64>,
    #[serde(default)]
    grants: GrantsFile,
    #[serde(default)]
    storage: StorageFile,
    #[serde(default)]
    agents: AgentsFile,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct AgentsFile {
    /// Absent: on.
    #[serde(default)]
    propose: Option<bool>,
    /// Absent: on (a flow's own setting decides).
    #[serde(default)]
    deploy_at_once: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StorageFile {
    #[serde(default)]
    sweep_every: Option<String>,
    #[serde(default)]
    warn_at: Option<String>,
    #[serde(default)]
    full_at: Option<String>,
    #[serde(default)]
    when_full: Option<String>,
    #[serde(default)]
    backup: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct GrantsFile {
    #[serde(default)]
    auto: Vec<String>,
    #[serde(default)]
    allow_plain_http: bool,
    #[serde(default)]
    allow_private_addresses: bool,
    /// Absent: on (§8 Q9).
    #[serde(default)]
    allow_unrecorded: Option<bool>,
}

impl Policy {
    /// The policy in `path`, or the defaults when there is no such file. A file that exists but
    /// doesn't parse, names an unknown limit, or sets a default above its ceiling is an error:
    /// the server refuses to start rather than run under a policy nobody wrote.
    ///
    /// Why it isn't (where the file is, the read's error, TOML's message) is for whoever runs
    /// the server; an editor reloading it is told what is wrong without where the file is or the
    /// error's text, and, for a file that isn't TOML holon reads, the line and column alone:
    /// TOML's message can quote a line of the file or a value in it, which can name a secret's
    /// source (audit R71).
    pub(crate) fn load(path: &crate::paths::Place) -> Result<Policy, crate::failing::Failed> {
        use crate::failing::{line_and_column, Failed};
        let Some(path) = path.at() else { return Ok(Policy::default()) };
        let text = match crate::at_rest::disk::read_to_string(path) {
            Ok(t) => t,
            Err(e) if holon_host::no_file_at(path, &e) => return Ok(Policy::default()),
            Err(e) => return Err(Failed::new(UNREAD, format!("could not read {path:?}: {e}"))),
        };
        let policy = Policy::parse(&text).map_err(|e| {
            let why = format!("{path:?}: {e}");
            match toml::from_str::<PolicyFile>(&text) {
                Err(not_toml) => {
                    let (line, column) = line_and_column(&text, not_toml.span().map_or(0, |s| s.start));
                    Failed::at(UNPARSED, line, column, why)
                }
                Ok(_) => Failed::reason(e, why),
            }
        })?;
        Ok(Policy { text: Some(text), ..policy })
    }

    pub(crate) fn parse(text: &str) -> Result<Policy, String> {
        let file: PolicyFile = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut policy = Policy::default();
        for name in file.limits.keys().chain(file.ceilings.keys()) {
            if !LIMIT_NAMES.contains(&name.as_str()) {
                return Err(format!("unknown limit {name:?} (known: {})", LIMIT_NAMES.join(", ")));
            }
        }
        for name in [holon_core::FUEL_LIMIT, holon_core::MEMORY_LIMIT] {
            if file.limits.contains_key(name) {
                return Err(format!("{name} is a module's own budget, not a default a run gets: set its [ceilings] entry instead"));
            }
        }
        policy.ceilings.extend(file.ceilings);
        // `holon verify` runs a run again held to the built-in ceilings, not this host's: a run
        // granted more steps, fuel or memory than those would be read as failing where it
        // finished.
        let budgets = [("max_steps", holon_core::MAX_STEPS_CEILING, "steps"), ("max_fuel", holon_core::MAX_FUEL_CEILING, "fuel"), ("max_memory", holon_core::MAX_MEMORY_CEILING, "memory")];
        for (name, most, what) in budgets {
            if policy.ceilings[name] > most {
                return Err(format!("the ceiling {name} = {} is above {most}, the most {what} holon verify runs a run again with", policy.ceilings[name]));
            }
        }
        let mut defaults = policy.defaults();
        defaults.extend(file.limits);
        for (name, n) in &defaults {
            if n > &policy.ceilings[name] {
                return Err(format!("the default {name} = {n} is above its ceiling {}", policy.ceilings[name]));
            }
        }
        policy.request = numbers_to_limits(&policy.request, &defaults, false);
        policy.clock_run_budget = Duration::from_millis(defaults["clock_run_budget_ms"]);
        policy.durable = numbers_to_durable(&policy.durable, &defaults);
        policy.files = numbers_to_files(&policy.files, &defaults);
        policy.databases = numbers_to_databases(&policy.databases, &defaults);
        policy.channels = numbers_to_channels(&policy.channels, &defaults);
        policy.sockets = numbers_to_sockets(&policy.sockets, &defaults);
        policy.log = numbers_to_log(&policy.log, &defaults);
        policy.auto = file.grants.auto;
        policy.allow_plain_http = file.grants.allow_plain_http;
        policy.allow_private_addresses = file.grants.allow_private_addresses;
        policy.allow_unrecorded = file.grants.allow_unrecorded.unwrap_or(true);
        policy.agents_propose = file.agents.propose.unwrap_or(true);
        policy.agents_deploy_at_once = file.agents.deploy_at_once.unwrap_or(true);
        if let Some(every) = &file.storage.sweep_every {
            policy.storage.sweep_every = parse_every(every).map_err(|e| format!("storage.sweep_every: {e}"))?;
        }
        if let Some(at) = &file.storage.warn_at {
            policy.storage.warn_at = parse_threshold(at).map_err(|e| format!("storage.warn_at: {e}"))?;
        }
        if let Some(at) = &file.storage.full_at {
            policy.storage.full_at = parse_threshold(at).map_err(|e| format!("storage.full_at: {e}"))?;
        }
        if let Some(backup) = &file.storage.backup {
            policy.storage.backup = parse_backup(backup).map_err(|e| format!("storage.backup: {e}"))?;
        }
        if let Some(what) = &file.storage.when_full {
            policy.storage.when_full = WhenFull::parse(what).map_err(|e| format!("storage.when_full: {e}"))?;
        }
        // Acting at a point fuller than warning, so it warns first; measured the same way, that is.
        let (warn, full) = (policy.storage.warn_at, policy.storage.full_at);
        let before = match (warn, full) {
            (Threshold::Full(w), Threshold::Full(f)) => f > w,
            (Threshold::Free(w), Threshold::Free(f)) => f < w,
            _ => true,
        };
        if !before {
            return Err(format!("storage.full_at ({}) is to be past storage.warn_at ({}): fuller, or less free", threshold_text(full), threshold_text(warn)));
        }
        Ok(policy)
    }

    /// The defaults, by name.
    pub(crate) fn defaults(&self) -> BTreeMap<String, u64> {
        limits_to_numbers(&self.request, self.clock_run_budget, &self.durable, &self.files, &self.databases, &self.channels, &self.sockets, &self.log)
    }

    /// Whether `item` is granted without asking. Never a tag: the policy says what a flow may
    /// reach, not who may act on it (D24).
    pub(crate) fn is_auto(&self, item: &str) -> bool {
        !item.starts_with("Tag(") && self.auto.iter().any(|pattern| match pattern.strip_suffix("(*)") {
            Some(kind) => item.starts_with(&format!("{kind}(")),
            None => pattern == item,
        })
    }

    /// Why policy can't grant `manifest` at all, if it can't: a limit above its ceiling, an
    /// unknown limit, or an exception policy never grants.
    pub(crate) fn refuses(&self, manifest: &Manifest) -> Option<String> {
        manifest.optional_problem().or_else(|| manifest.items().iter().find_map(|item| self.refuses_item(item)))
    }

    /// Why policy can't grant `item`, if it can't.
    pub(crate) fn refuses_item(&self, item: &str) -> Option<String> {
        if let Some((name, n)) = parse_limit(item) {
            return match self.ceilings.get(&name) {
                None => Some(format!("unknown limit {name:?} (known: {})", LIMIT_NAMES.join(", "))),
                // By its plain label and its unit, as every sentence that names a limit.
                Some(ceiling) if n > *ceiling => {
                    use holon_author::{deployment::label, describe::limit_shown};
                    Some(format!("{} of {} is above this host's ceiling of {}", label(&name), limit_shown(&name, n), limit_shown(&name, *ceiling)))
                }
                _ => None,
            };
        }
        // The host by name: it comes from the deploy settings, not the flow.
        if let Some(host) = item.strip_prefix("PlainHttp(").and_then(|h| h.strip_suffix(')'))
            && !self.allow_plain_http
        {
            return Some(format!(
                "this host never grants plain HTTP, asked for {host} (the deploy settings' \"plain HTTP to\"; holon.toml: grants.allow_plain_http)"
            ));
        }
        if item == "PrivateAddresses" && !self.allow_private_addresses {
            return Some("this host never grants private addresses (holon.toml: grants.allow_private_addresses)".into());
        }
        if let Some(label) = item.strip_prefix("Unrecorded(\"").and_then(|l| l.strip_suffix("\")"))
            && !self.allow_unrecorded
        {
            return Some(format!("this host never lets a handler go unrecorded, asked for {label} (holon.toml: grants.allow_unrecorded)"));
        }
        None
    }

    /// The items of `manifest` someone must approve: everything but what policy grants without
    /// asking, what `previous` already granted, and limits at or below the default (lowering a
    /// limit needs nobody's permission).
    pub(crate) fn needs_approval(&self, manifest: &Manifest, previous: Option<&Grant>) -> BTreeSet<String> {
        let defaults = self.defaults();
        // A limit at or below what it is covered by asks nothing: the host's default, or a value of
        // it the deployment was granted (a granted limit covers any lower value of it, so lowering
        // one in its settings needs no one).
        let granted = |name: &str| previous.into_iter().flat_map(|g| g.items.iter()).filter_map(|i| parse_limit(i)).filter(|(n, _)| n == name).map(|(_, v)| v).max();
        let lowered: BTreeSet<String> = manifest
            .requirements
            .limits
            .iter()
            .filter(|(name, n)| defaults.get(*name).is_some_and(|d| *n <= d) || granted(name).is_some_and(|g| **n <= g))
            .map(|(name, n)| format!("Limit({name}={n})"))
            .collect();
        manifest
            .items()
            .into_iter()
            .filter(|item| !self.is_auto(item) && !lowered.contains(item))
            .filter(|item| previous.is_none_or(|g| !g.items.contains(item)))
            .collect()
    }
}

/// `Limit(name=n)` as its name and number.
fn parse_limit(item: &str) -> Option<(String, u64)> {
    let (name, n) = item.strip_prefix("Limit(")?.strip_suffix(')')?.split_once('=')?;
    Some((name.to_string(), n.parse().ok()?))
}

/// What the host granted one deployment. Persisted with it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Grant {
    /// The hash (hex) of the manifest it was granted for.
    pub(crate) manifest: String,
    /// Every item granted: the manifest's, whether approved or granted by policy, less what the
    /// host has revoked since.
    pub(crate) items: BTreeSet<String>,
    /// What the deployment asked for beyond its graph (its manifest's requirements); what of it
    /// is granted is in `items`.
    pub(crate) requirements: Requirements,
    pub(crate) granted_at: u64,
    /// How: `"deploy"` (acknowledged), or `"migrated"` (from a file before grants, whose
    /// capabilities were acknowledged at an earlier deploy).
    pub(crate) by: String,
    /// Items the host took back since: offered back, and an outbound call to a revoked host
    /// fails as `revoked`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) revoked: BTreeSet<String>,
    /// Limits the host lowered since, by name: each holds runs below what was asked or the
    /// default, whichever applied.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) lowered: BTreeMap<String, u64>,
    /// What a grant that no longer covers the manifest does: pause the deployment until it does
    /// again (`false`), or keep it running, the calls it lacks failing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) keep_running: bool,
    /// Whether the deployment is paused because of this grant (so covering it again resumes it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) paused: bool,
    /// Whether the host paused it because a disk was full (`[storage] when_full = "pause"`), so
    /// room made resumes it (storage.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) paused_full: bool,
    /// Every change the host made since the deploy, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) changes: Vec<GrantChange>,
}

/// One change the host made to a grant.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct GrantChange {
    pub(crate) at: u64,
    pub(crate) change: String,
}

/// A change to a grant, as the host asks for it (`POST /deployments/<slug>/grant`). Applied whole
/// or not at all.
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeRequest {
    /// Granted items to take back.
    #[serde(default)]
    pub(crate) revoke: Vec<String>,
    /// Items the manifest asks for, to grant (back).
    #[serde(default)]
    pub(crate) grant: Vec<String>,
    /// Limits to lower, by name. Raising one takes a deploy, which asks for approval.
    #[serde(default)]
    pub(crate) lower: BTreeMap<String, u64>,
    #[serde(default)]
    pub(crate) keep_running: Option<bool>,
}

impl Grant {
    pub(crate) fn for_manifest(manifest: &Manifest, now: u64, by: &str) -> Grant {
        Grant {
            manifest: to_hex(&manifest.hash()),
            items: manifest.items(),
            requirements: manifest.requirements.clone(),
            granted_at: now,
            by: by.into(),
            revoked: BTreeSet::new(),
            lowered: BTreeMap::new(),
            keep_running: false,
            paused: false,
            paused_full: false,
            changes: Vec::new(),
        }
    }

    /// The manifest this grant was made for, given what the unit's graph derives.
    pub(crate) fn manifest_of(&self, caps: impl Iterator<Item = Capability>) -> Manifest {
        Manifest::new(caps, self.requirements.clone())
    }

    /// This grant with the host's change applied, or why it can't be (nothing changes then).
    pub(crate) fn change(&self, manifest: &Manifest, policy: &Policy, req: &ChangeRequest, now: u64) -> Result<Grant, String> {
        let mut g = self.clone();
        let mut changes = Vec::new();
        for item in &req.revoke {
            if !g.items.remove(item) {
                return Err(format!("{item} isn't granted to this deployment"));
            }
            g.revoked.insert(item.clone());
            changes.push(format!("revoked {item}"));
        }
        let asked = manifest.items();
        for item in &req.grant {
            if !asked.contains(item) {
                return Err(format!("{item} isn't something this deployment asks for"));
            }
            if let Some(why) = policy.refuses_item(item) {
                return Err(format!("this host can't grant {item}: {why}"));
            }
            if let Some((name, _)) = parse_limit(item) {
                g.lowered.remove(&name);
            }
            g.items.insert(item.clone());
            g.revoked.remove(item);
            changes.push(format!("granted {item}"));
        }
        for (name, &n) in &req.lower {
            let Some(current) = g.limit(name, policy) else {
                return Err(format!("unknown limit {name:?} (known: {})", LIMIT_NAMES.join(", ")));
            };
            if n > current {
                return Err(format!(
                    "{} is {} for this deployment; raising it is a change of its settings (holon settings), which a person approves",
                    holon_author::deployment::label(name),
                    holon_author::describe::limit_shown(name, current)
                ));
            }
            // Lowering never pauses (docs/L4s/one-deploy-plan.md §3.2): what it asked for stays
            // granted, a granted limit covering any lower value of it; runs are held to the lower
            // one. It used to take that item back, pausing a deployment a person had only made
            // safer.
            g.lowered.insert(name.clone(), n);
            changes.push(format!("lowered {} to {}", holon_author::deployment::label(name), holon_author::describe::limit_shown(name, n)));
        }
        if let Some(keep) = req.keep_running
            && keep != g.keep_running
        {
            g.keep_running = keep;
            changes.push(if keep { "keeps running when not covered" } else { "pauses when not covered" }.into());
        }
        if changes.is_empty() {
            return Err("nothing to change".into());
        }
        g.changes.extend(changes.into_iter().map(|change| GrantChange { at: now, change }));
        Ok(g)
    }

    /// Limit `name` as this grant holds runs to it, before the policy's ceilings: what it asked
    /// for if that is granted, else the host default, then no more than the host lowered it to.
    fn limit(&self, name: &str, policy: &Policy) -> Option<u64> {
        let default = *policy.defaults().get(name)?;
        let base = self.granted_limits().get(name).copied().unwrap_or(default);
        Some(self.lowered.get(name).map_or(base, |l| base.min(*l)))
    }

    /// Limit `name` as runs under this grant get it: [`Grant::limit`], then no more than the
    /// host's ceiling, as [`Permit::new`] holds them.
    pub(crate) fn held(&self, name: &str, policy: &Policy) -> Option<u64> {
        self.limit(name, policy).map(|n| policy.ceilings.get(name).map_or(n, |c| n.min(*c)))
    }

    /// The limits it asked for that are granted.
    fn granted_limits(&self) -> BTreeMap<String, u64> {
        self.requirements
            .limits
            .iter()
            .filter(|(name, n)| self.items.contains(&format!("Limit({name}={n})")))
            .map(|(name, n)| (name.clone(), *n))
            .collect()
    }

    /// Why the deployment can't run under this grant and the policy in force, if it can't: it
    /// needs required items it isn't granted (unless it keeps running without them), or the host
    /// no longer grants what it asks for. Optional items it lacks never stop it. Its trigger
    /// always does: the host supplies what starts a run (a request's body, the time), never asking
    /// the permit, so a deployment running without it would go on being started.
    pub(crate) fn attention(&self, manifest: &Manifest, policy: &Policy) -> Option<String> {
        let missing: Vec<String> = self.missing(manifest).into_iter().filter(|i| !manifest.is_optional(i)).collect();
        if let Some(trigger) = manifest.trigger().filter(|t| missing.iter().any(|i| i == t)) {
            return Some(format!("{trigger} starts its runs and isn't granted; grant it back, or deploy it again to approve"));
        }
        if !missing.is_empty() && !self.keep_running {
            return Some(format!(
                "it needs {} it isn't granted; grant it back, or deploy it again to approve",
                missing.join(", ")
            ));
        }
        policy.refuses(manifest).map(|why| format!("this host no longer grants it: {why}"))
    }

    /// What `manifest` needs that this grant doesn't give.
    pub(crate) fn missing(&self, manifest: &Manifest) -> Vec<String> {
        manifest.items().into_iter().filter(|i| !self.items.contains(i)).collect()
    }

    /// The grant's content hash, recorded in every flow-log entry it governed. Covers what it
    /// grants (lowered limits only once there are any, so older hashes still match).
    pub(crate) fn hash(&self) -> Hash {
        let items = Value::List(self.items.iter().cloned().map(Value::Text).collect());
        let mut record = BTreeMap::from([
            ("manifest".to_string(), Value::Text(self.manifest.clone())),
            ("items".to_string(), items),
        ]);
        if !self.lowered.is_empty() {
            let lowered = self.lowered.iter().map(|(k, n)| (k.clone(), Value::Number(*n as f64))).collect();
            record.insert("lowered".to_string(), Value::Record(lowered));
        }
        hash_value(&Value::Record(record)).expect("a grant is small text")
    }
}

/// A grant applied to the policy in force: what every run of the deployment is held to.
#[derive(Debug)]
pub(crate) struct Permit {
    /// The deployment's unit hash: a run id names it.
    pub(crate) deployment: Hash,
    pub(crate) items: BTreeSet<String>,
    pub(crate) request_limits: Limits,
    pub(crate) clock_limits: Limits,
    /// How long a waiting point may wait, and how many runs may wait at once.
    pub(crate) durable: DurableLimits,
    /// How much of its files a run may read and write.
    pub(crate) files: FileLimits,
    /// How much of its databases a run may read, and how many statements it sends.
    pub(crate) databases: DbLimits,
    /// What its runs may send on its channels, and how many may subscribe.
    pub(crate) channels: ChannelLimits,
    /// How many WebSocket connections it holds, and what each may send.
    pub(crate) sockets: SocketLimits,
    /// How long its log keeps its runs.
    pub(crate) log: LogLimits,
    pub(crate) outbound: Outbound,
    /// The grant's hash (hex), for the flow log.
    pub(crate) grant: String,
    /// The handlers whose runs it keeps out of the log, by label: declared `unrecorded`, granted,
    /// and allowed by the policy.
    pub(crate) unrecorded: BTreeSet<String>,
    /// The names inside its items, by kind (`CollectionRead("notes")` → `notes` under
    /// `CollectionRead`), worked out once: every run asks (docs/L4s/request-path-plan.md, 12.4).
    names: BTreeMap<String, BTreeSet<String>>,
    /// The keys its flow never keeps (`holon_core::Server::never_keep`, `never_keep.rs`): a write
    /// or a send that holds one under its key is refused. Not the grant's: its server's, set by
    /// whoever makes the permit of a deployment ([`Permit::never_keeping`]).
    pub(crate) never_keep: Vec<String>,
    /// The keys its flow taints (`holon_core::Server::taint`), set with `never_keep`: what a run's
    /// id hashes as its record marks it (`data::start_marks`).
    pub(crate) taint: Vec<String>,
}

impl Permit {
    pub(crate) fn new(deployment: Hash, grant: &Grant, policy: &Policy) -> Permit {
        // The limits it was granted, lowered where the host lowered them; then a ceiling lowered
        // since the grant wins: the operator's word is the last one.
        let mut numbers = grant.granted_limits();
        for name in grant.lowered.keys() {
            if let Some(n) = grant.limit(name, policy) {
                numbers.insert(name.clone(), n);
            }
        }
        let clamped: BTreeMap<String, u64> = numbers
            .iter()
            .map(|(name, n)| (name.clone(), policy.ceilings.get(name).map_or(*n, |c| (*n).min(*c))))
            .collect();
        let request_limits = numbers_to_limits(&policy.request, &clamped, false);
        let clock_base = Limits { run_budget: policy.clock_run_budget, ..policy.request.clone() };
        let clock_limits = numbers_to_limits(&clock_base, &clamped, true);
        let durable = numbers_to_durable(&policy.durable, &clamped);
        let files = numbers_to_files(&policy.files, &clamped);
        let databases = numbers_to_databases(&policy.databases, &clamped);
        let channels = numbers_to_channels(&policy.channels, &clamped);
        let sockets = numbers_to_sockets(&policy.sockets, &clamped);
        let log = numbers_to_log(&policy.log, &clamped);
        let hosts = |items: &BTreeSet<String>| -> BTreeSet<String> {
            items
                .iter()
                .filter_map(|i| i.strip_prefix("HttpRequest(\"")?.strip_suffix("\")").map(str::to_string))
                .collect()
        };
        // An exception holds while it is granted and policy still allows it.
        let plain_http = grant
            .requirements
            .plain_http
            .iter()
            .filter(|h| policy.allow_plain_http && grant.items.contains(&format!("PlainHttp({h:?})")))
            .cloned()
            .collect();
        let outbound = Outbound {
            allowed: hosts(&grant.items),
            revoked: hosts(&grant.revoked),
            plain_http,
            allow_private: grant.requirements.private_addresses
                && grant.items.contains("PrivateAddresses")
                && policy.allow_private_addresses,
        };
        let unrecorded = grant
            .requirements
            .unrecorded
            .iter()
            .filter(|l| policy.allow_unrecorded && grant.items.contains(&format!("Unrecorded({l:?})")))
            .cloned()
            .collect();
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for item in &grant.items {
            if let Some((kind, rest)) = item.split_once("(\"")
                && let Some(name) = rest.strip_suffix("\")")
            {
                names.entry(kind.to_string()).or_default().insert(name.to_string());
            }
        }
        Permit { deployment, items: grant.items.clone(), request_limits, clock_limits, durable, files, databases, channels, sockets, log, outbound, grant: to_hex(&grant.hash()), unrecorded, names, never_keep: Vec::new(), taint: Vec::new() }
    }

    /// This permit, for a deployment whose flow never keeps `server`'s keys and taints its tainted
    /// ones (none: no server).
    pub(crate) fn never_keeping(mut self, server: Option<&holon_core::Server>) -> Permit {
        self.never_keep = server.map(|s| s.never_keep.clone()).unwrap_or_default();
        self.taint = server.map(|s| s.taint.clone()).unwrap_or_default();
        self
    }

    /// How a run of the handler labelled `label`, declared `declared`, is recorded: as declared,
    /// except that `unrecorded` holds only where it is granted (and the policy allows it), and is
    /// strict otherwise.
    pub(crate) fn log_level(&self, label: Option<&str>, declared: holon_core::LogLevel) -> holon_core::LogLevel {
        match declared {
            // A request that ran nothing is only ever counted (`firing::RAN_NOTHING`).
            holon_core::LogLevel::Unrecorded if !label.is_some_and(|l| self.unrecorded.contains(l) || l == crate::firing::RAN_NOTHING) => holon_core::LogLevel::Strict,
            level => level,
        }
    }

    /// Whether the grant covers this capability.
    pub(crate) fn allows(&self, cap: &Capability) -> bool {
        self.items.contains(&format!("{cap:?}"))
    }

    /// The names inside the granted items of one kind (`CollectionRead("notes")` → `notes`).
    fn named(&self, kind: &str) -> BTreeSet<String> {
        self.names.get(kind).cloned().unwrap_or_default()
    }

    /// The collections it may read, by name.
    pub(crate) fn collections_read(&self) -> BTreeSet<String> {
        self.named("CollectionRead")
    }

    /// The collections it may write, by name: the ones whose keys a run claims before calling out.
    pub(crate) fn collections_written(&self) -> BTreeSet<String> {
        self.named("CollectionWrite")
    }

    /// The channels it may send on, by name: the ones a piped call may send its answer to.
    pub(crate) fn channels_sent(&self) -> BTreeSet<String> {
        self.named("ChannelSend")
    }

    /// The recipients it may mail, by mail: `ops/approvals@acme.com`, or `ops/*` for any its
    /// binding allows.
    pub(crate) fn mails_sent(&self) -> BTreeSet<String> {
        self.named("MailSend")
    }

    /// The queues it may send to, by name.
    pub(crate) fn queues_sent(&self) -> BTreeSet<String> {
        self.named("QueueSend")
    }

    /// The folders it may read, by name.
    pub(crate) fn folders_read(&self) -> BTreeSet<String> {
        self.named("FileRead")
    }

    /// The folders it may write, by name.
    pub(crate) fn folders_written(&self) -> BTreeSet<String> {
        self.named("FileWrite")
    }

    /// The tables it may read, as `shop/orders`.
    pub(crate) fn tables_read(&self) -> BTreeSet<String> {
        self.named("DbRead")
    }

    /// The tables it may write, as `shop/orders`.
    pub(crate) fn tables_written(&self) -> BTreeSet<String> {
        self.named("DbWrite")
    }

    /// The databases it may read or write, by name.
    pub(crate) fn databases_named(&self) -> BTreeSet<String> {
        let tables = self.named("DbRead").into_iter().chain(self.named("DbWrite"));
        tables.map(|t| t.split('/').next().unwrap_or(&t).to_string()).collect()
    }

    /// The folders whose files it may pass on by handle (copy, or send as a body): the ones it
    /// reads, and the ones whose new files start its runs (that file is handed to the run).
    pub(crate) fn folders_handed(&self) -> BTreeSet<String> {
        let mut folders = self.folders_read();
        folders.extend(self.named("FileArrival"));
        folders
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(caps: &[Capability], requirements: Requirements) -> Manifest {
        Manifest::new(caps.iter().cloned(), requirements)
    }

    #[test]
    fn a_policy_file_sets_defaults_ceilings_and_auto_grants_and_refuses_nonsense() {
        let p = Policy::parse(
            r#"
            [limits]
            request_timeout_ms = 20000
            [ceilings]
            max_requests = 200
            [grants]
            auto = ["StateRead(*)", "HttpRequest(\"hooks.slack.com\")"]
            allow_plain_http = true
            "#,
        )
        .unwrap();
        assert_eq!(p.request.request_timeout, Duration::from_millis(20000));
        assert_eq!(p.ceilings["max_requests"], 200);
        assert_eq!(p.request.max_requests, 50, "untouched defaults stay");
        assert!(p.allow_plain_http && !p.allow_private_addresses);
        assert_eq!(Policy::parse("").unwrap(), Policy::default());
        assert!(Policy::parse("[limits]\nmax_request = 3").unwrap_err().contains("unknown limit"));
        assert!(Policy::parse("[limits]\nmax_requests = 5000").unwrap_err().contains("above its ceiling"));
        assert!(Policy::parse("[grant]\nauto = []").is_err(), "a misspelt section is an error, not ignored");

        // How often the server sweeps: ten minutes unless said, off, or as often as once a minute.
        assert_eq!(Policy::default().storage.sweep_every, Some(Duration::from_secs(600)));
        assert_eq!(Policy::parse("[storage]\nsweep_every = \"2h\"").unwrap().storage.sweep_every, Some(Duration::from_secs(7200)));
        assert_eq!(Policy::parse("[storage]\nsweep_every = \"off\"").unwrap().storage.sweep_every, None);
        assert!(Policy::parse("[storage]\nsweep_every = \"5s\"").unwrap_err().contains("too often"));
        assert!(Policy::parse("[storage]\nsweep_every = \"often\"").unwrap_err().contains("isn't a duration"));
        assert!(Policy::parse("[storage]\nsweep = \"1h\"").is_err(), "a misspelt key is an error");
        for text in ["90s", "10m", "2h", "1d", "off"] {
            assert_eq!(every_text(parse_every(text).unwrap()), text, "written back as given");
        }

        // When to warn: 85% full unless said, a percentage or space left.
        assert_eq!(Policy::default().storage.warn_at, Threshold::Full(85));
        assert_eq!(Policy::parse("[storage]\nwarn_at = \"5G\"").unwrap().storage.warn_at, Threshold::Free(5 << 30));
        for text in ["90%", "5G", "500M", "1.5T", "1%"] {
            assert_eq!(threshold_text(parse_threshold(text).unwrap()), text, "written back as given");
        }
        for wrong in ["0%", "100%", "lots", "5", "-1G", "0G"] {
            assert!(parse_threshold(wrong).is_err(), "{wrong}");
        }
        assert!(Threshold::Full(85).past(100, 10) && !Threshold::Full(85).past(100, 20), "90% full, then 80%");
        // When full: 95% unless said, warn only unless said; past where it warns.
        assert_eq!((Policy::default().storage.full_at, Policy::default().storage.when_full), (Threshold::Full(95), WhenFull::Warn));
        let p = Policy::parse("[storage]\nwarn_at = \"20G\"\nfull_at = \"5G\"\nwhen_full = \"pause\"").unwrap();
        assert_eq!((p.storage.full_at, p.storage.when_full), (Threshold::Free(5 << 30), WhenFull::Pause));
        assert!(Policy::parse("[storage]\nfull_at = \"80%\"").unwrap_err().contains("past storage.warn_at"));
        assert!(Policy::parse("[storage]\nwarn_at = \"5G\"\nfull_at = \"10G\"").unwrap_err().contains("past storage.warn_at"));
        assert!(Policy::parse("[storage]\nwhen_full = \"panic\"").unwrap_err().contains("warn, pause or roll"));
        // Backups: a folder, by its whole path; object storage and Holon Cloud not yet.
        assert_eq!(Policy::default().storage.backup, Backup::NotChosen);
        assert_eq!(Policy::parse("[storage]\nwarn_at = \"90%\"").unwrap().storage.backup, Backup::NotChosen, "no line: not chosen");
        let example = crate::paths::EXAMPLE;
        assert_eq!(Policy::parse(&format!("[storage]\nbackup = {example:?}")).unwrap().storage.backup, Backup::Folder(crate::paths::HostPath::whole(example).unwrap()));
        assert_eq!(Policy::parse("[storage]\nbackup = \"none\"").unwrap().storage.backup, Backup::Nowhere);
        assert!(Policy::parse("[storage]\nbackup = \"\"").unwrap_err().contains("\"none\" to delete them"), "an empty line is no choice");
        assert!(Policy::parse("[storage]\nbackup = \"archive\"").unwrap_err().contains("whole path"));
        assert!(Policy::parse("[storage]\nbackup = \"s3://bucket/runs\"").unwrap_err().contains("object storage is to come"));
        assert!(Policy::parse("[storage]\nbackup = \"holon-cloud\"").unwrap_err().contains("Holon Cloud is coming"));
        assert!(Threshold::Free(5 << 30).past(100 << 30, 4 << 30) && !Threshold::Free(5 << 30).past(100 << 30, 6 << 30));

        // The durable-run limits are limits like the others.
        let p = Policy::parse("[limits]\nmax_waiting_runs = 500\n[ceilings]\nmax_waiting_runs = 1000").unwrap();
        assert_eq!((p.durable.max_waiting_runs, p.ceilings["max_waiting_runs"]), (500, 1000));
        assert_eq!(Policy::default().durable.max_await_seconds, 30 * 24 * 3600);
        assert!(Policy::parse("[ceilings]\nmax_await_seconds = 86400").unwrap_err().contains("above its ceiling"), "the default month");

        // So are the file limits.
        let p = Policy::parse("[limits]\nmax_files_per_run = 50\n[ceilings]\ninline_file_bytes = 4194304").unwrap();
        assert_eq!((p.files.max_files_per_run, p.ceilings["inline_file_bytes"]), (50, 4 << 20));
        assert_eq!(Policy::default().files, FileLimits::defaults());
        assert!(Policy::parse("[limits]\nmax_file_read_bytes = 2147483648").unwrap_err().contains("above its ceiling"), "past a gigabyte");

        // Steps per round: the host sets the default and may lower the ceiling, never raise it
        // past what verify runs a run again with.
        let p = Policy::parse("[limits]\nmax_steps = 1000\n[ceilings]\nmax_steps = 2000").unwrap();
        assert_eq!((p.request.max_steps, p.ceilings["max_steps"]), (1000, 2000));
        assert_eq!(Policy::default().ceilings["max_steps"], holon_core::MAX_STEPS_CEILING);
        assert!(Policy::parse(&format!("[ceilings]\nmax_steps = {}", holon_core::MAX_STEPS_CEILING + 1)).unwrap_err().contains("holon verify"));
        // And fuel per round, likewise.
        let p = Policy::parse("[limits]\nmax_fuel = 1000\n[ceilings]\nmax_fuel = 2000").unwrap();
        assert_eq!((p.request.max_fuel, p.ceilings["max_fuel"]), (1000, 2000));
        assert_eq!((Policy::default().request.max_fuel, Policy::default().ceilings["max_fuel"]), (holon_core::DEFAULT_MAX_FUEL, holon_core::MAX_FUEL_CEILING));
        // And memory per round, likewise.
        let p = Policy::parse("[limits]\nmax_memory = 1000\n[ceilings]\nmax_memory = 2000").unwrap();
        assert_eq!((p.request.max_memory, p.ceilings["max_memory"]), (1000, 2000));
        assert_eq!((Policy::default().request.max_memory, Policy::default().ceilings["max_memory"]), (holon_core::DEFAULT_MAX_MEMORY, holon_core::MAX_MEMORY_CEILING));
    }

    /// A flow that places a module asks for its budgets as limits, whether or not its author
    /// wrote them; the policy has ceilings for those and no defaults.
    #[test]
    fn a_module_s_budgets_are_limits_with_ceilings_and_no_defaults() {
        use holon_core::{Edge, MapResolver, Port, Type, UnitBody, BOUNDARY, FUEL_LIMIT, MEMORY_LIMIT};
        let module = holon_core::Unit {
            body: UnitBody::Module { bytes: b"\0asm\x01\0\0\0".to_vec() }, // never run here: only its params are read
            params: vec![holon_core::Param::frozen("fuel", "50000000"), holon_core::Param::frozen("memory", "1048576")],
            inputs: vec![Port { name: "a".into(), ty: Type::Any }],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        };
        let mut store = MapResolver::new();
        let h = store.insert(module).unwrap();
        let root = holon_core::Unit {
            body: UnitBody::Composite {
                children: vec![h],
                edges: vec![Edge { from_child: BOUNDARY, from_port: 0, to_child: 0, to_port: 0 }, Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }],
            },
            params: vec![],
            inputs: vec![Port { name: "a".into(), ty: Type::Any }],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        };
        let mut declared = Requirements::default();
        declared.limits.insert(MEMORY_LIMIT.into(), 4 << 20); // the author asked for more memory than the module declares
        let req = declared.with_module_limits(&root, &store);
        assert_eq!(req.limits[FUEL_LIMIT], 50_000_000);
        assert_eq!(req.limits[MEMORY_LIMIT], 4 << 20, "the larger of the two");
        let manifest = Manifest::new(std::iter::empty(), req);
        assert!(manifest.items().contains("Limit(module_fuel=50000000)"), "{:?}", manifest.items());
        assert_eq!(Policy::default().refuses(&manifest), None);

        // Past the ceiling, refused like any limit; the ceiling is the operator's to raise.
        let mut greedy = Requirements::default();
        greedy.limits.insert(FUEL_LIMIT.into(), MODULE_FUEL_CEILING + 1);
        assert!(Policy::default().refuses(&Manifest::new(std::iter::empty(), greedy.clone())).unwrap().contains("above this host's ceiling"));
        let raised = Policy::parse(&format!("[ceilings]\n{FUEL_LIMIT} = {}", MODULE_FUEL_CEILING * 2)).unwrap();
        assert_eq!(raised.refuses(&Manifest::new(std::iter::empty(), greedy)), None);
        // A default for a module budget makes no sense: a module's budget is its own.
        assert!(Policy::parse(&format!("[limits]\n{FUEL_LIMIT} = 5")).unwrap_err().contains("module's own budget"));
    }

    /// Guards: no round a host grants is more than `holon verify` runs it again with. For each
    /// budget a round is held to (`max_steps`, `max_fuel`, `max_memory`), a policy may raise its ceiling to
    /// verify's and no further, and a flow granted that much gets a round of no more than
    /// verify's.
    /// Why: verify runs a run again under its own limits. A round the server ran to its end on
    /// more than those fails run again, and verify would call a true record forged.
    /// If it fails: the ceiling's check in `Policy::parse` is gone or above verify's, or
    /// `verify::rerun_limits` gives a round less than the most a host may.
    #[test]
    fn no_round_a_host_grants_is_more_than_verify_runs_it_again_with() {
        let again = crate::verify::rerun_limits();
        type Budget = (&'static str, fn(&Limits) -> u64, u64);
        let budgets: [Budget; 3] = [
            ("max_steps", |l| l.max_steps, again.max_steps),
            ("max_fuel", |l| l.max_fuel, again.max_fuel),
            ("max_memory", |l| l.max_memory, again.max_memory),
        ];
        for (name, of, most) in budgets {
            let at = Policy::parse(&format!("[ceilings]\n{name} = {most}")).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(Policy::parse(&format!("[ceilings]\n{name} = {}", most + 1)).is_err(), "{name}: a host may give a round more than verify does");
            let mut asked = Requirements::default();
            asked.limits.insert(name.into(), most);
            let manifest = Manifest::new(std::iter::empty(), asked);
            assert_eq!(at.refuses(&manifest), None, "{name}");
            let permit = Permit::new([0; 32], &Grant::for_manifest(&manifest, 0, "test"), &at);
            assert_eq!((of(&permit.request_limits), of(&permit.clock_limits)), (most, most), "{name}");
        }
    }

    #[test]
    fn deploy_asks_only_for_what_policy_and_the_previous_grant_dont_cover() {
        let policy = Policy::parse("[grants]\nauto = [\"StateRead(*)\"]").unwrap();
        let caps = [
            Capability::NetworkIngress,
            Capability::StateRead("todos".into()),
            Capability::HttpRequest("api.example.com".into()),
        ];
        let raised = Requirements { limits: BTreeMap::from([("request_timeout_ms".into(), 60_000)]), ..Default::default() };
        let m = manifest(&caps, raised);
        let ask: Vec<String> = policy.needs_approval(&m, None).into_iter().collect();
        assert_eq!(ask, vec!["HttpRequest(\"api.example.com\")", "Limit(request_timeout_ms=60000)", "NetworkIngress"]);

        // A redeploy that adds one host asks for that host alone.
        let granted = Grant::for_manifest(&m, 0, "deploy");
        let more = manifest(&[caps.as_slice(), &[Capability::HttpRequest("b.example.com".into())]].concat(), m.requirements.clone());
        assert_eq!(policy.needs_approval(&more, Some(&granted)).into_iter().collect::<Vec<_>>(), vec!["HttpRequest(\"b.example.com\")"]);
        assert_eq!(granted.missing(&more), vec!["HttpRequest(\"b.example.com\")"]);

        // Lowering a limit needs nobody; above the ceiling, or an exception policy forbids, is refused.
        let lower = Requirements { limits: BTreeMap::from([("max_requests".into(), 5)]), ..Default::default() };
        assert!(policy.needs_approval(&manifest(&[], lower), None).is_empty());
        let huge = Requirements { limits: BTreeMap::from([("max_requests".into(), 5000)]), ..Default::default() };
        assert!(policy.refuses(&manifest(&[], huge)).unwrap().contains("ceiling of 1000"));
        let private = Requirements { private_addresses: true, ..Default::default() };
        assert!(policy.refuses(&manifest(&[], private)).unwrap().contains("private addresses"));
    }

    /// A tag is a person's to approve: the policy grants none, by pattern or by name; a version
    /// that keeps one asks nothing again, and one that adds another asks for it alone.
    #[test]
    fn a_tag_is_approved_by_a_person_once() {
        let policy = Policy::parse("[grants]\nauto = [\"Tag(*)\", \"Tag(\\\"payments\\\")\", \"NetworkIngress\"]").unwrap();
        let tagged = |tags: &[&str]| manifest(&[Capability::NetworkIngress], Requirements { tags: tags.iter().map(|t| t.to_string()).collect(), ..Default::default() });
        let m = tagged(&["payments"]);
        assert_eq!(policy.needs_approval(&m, None).into_iter().collect::<Vec<_>>(), ["Tag(\"payments\")"]);
        let granted = Grant::for_manifest(&m, 0, "deploy");
        assert!(policy.needs_approval(&m, Some(&granted)).is_empty());
        assert_eq!(policy.needs_approval(&tagged(&["ops", "payments"]), Some(&granted)).into_iter().collect::<Vec<_>>(), ["Tag(\"ops\")"]);
        assert!(policy.needs_approval(&tagged(&[]), Some(&granted)).is_empty(), "dropping a tag asks nothing");
    }

    #[test]
    fn a_permit_applies_the_grant_within_the_policy_in_force() {
        let caps = [Capability::HttpRequest("api.example.com".into()), Capability::StateWrite("k".into())];
        let req = Requirements {
            limits: BTreeMap::from([("request_timeout_ms".into(), 90_000), ("clock_run_budget_ms".into(), 120_000)]),
            plain_http: ["api.example.com".to_string()].into(),
            private_addresses: true,
            ..Requirements::default()
        };
        let grant = Grant::for_manifest(&manifest(&caps, req), 0, "deploy");
        let open = Policy { allow_plain_http: true, allow_private_addresses: true, ..Policy::default() };
        let p = Permit::new([1; 32], &grant, &open);
        assert_eq!(p.request_limits.request_timeout, Duration::from_secs(90));
        assert_eq!(p.request_limits.run_budget, Duration::from_secs(25), "the request run keeps its own budget");
        assert_eq!(p.clock_limits.run_budget, Duration::from_secs(120));
        assert_eq!(p.outbound.allowed, ["api.example.com".to_string()].into());
        assert!(p.outbound.allow_private && p.outbound.plain_http.contains("api.example.com"));
        assert!(p.allows(&Capability::StateWrite("k".into())) && !p.allows(&Capability::StateWrite("other".into())));

        // The operator closed the exceptions and lowered a ceiling since: the permit follows.
        let mut strict = Policy::default();
        strict.ceilings.insert("request_timeout_ms".into(), 45_000);
        let p = Permit::new([1; 32], &grant, &strict);
        assert_eq!(p.request_limits.request_timeout, Duration::from_secs(45));
        assert!(!p.outbound.allow_private && p.outbound.plain_http.is_empty());
    }

    #[test]
    fn an_optional_item_missing_keeps_it_running_and_a_required_one_pauses_it() {
        let policy = Policy::default();
        let caps = [Capability::NetworkIngress, Capability::SecretRead("receipt".into()), Capability::SecretRead("token".into())];
        let optional = |items: &[&str]| Requirements { optional: items.iter().map(|i| i.to_string()).collect(), ..Requirements::default() };
        let m = manifest(&caps, optional(&["SecretRead(\"receipt\")"]));
        assert_eq!(policy.refuses(&m), None);
        let mut grant = Grant::for_manifest(&m, 0, "deploy");
        grant.items.remove("SecretRead(\"receipt\")");
        assert_eq!(grant.attention(&m, &policy), None, "optional: it keeps running, those reads refused");
        grant.items.remove("SecretRead(\"token\")");
        assert!(grant.attention(&m, &policy).unwrap().contains("SecretRead(\"token\")"), "required: it pauses");
        assert!(!grant.attention(&m, &policy).unwrap().contains("receipt"), "the optional one isn't named");
        grant.keep_running = true;
        assert_eq!(grant.attention(&m, &policy), None, "kept running, its reads refused");
        // Its trigger the host supplies without asking the permit: without it, it always pauses.
        grant.items.remove("NetworkIngress");
        assert!(grant.attention(&m, &policy).unwrap().contains("NetworkIngress starts its runs"), "kept running or not");

        // Its trigger can't be optional, nor can something it doesn't use.
        assert!(policy.refuses(&manifest(&caps, optional(&["NetworkIngress"]))).unwrap().contains("starts its runs"));
        assert!(policy.refuses(&manifest(&caps, optional(&["Clock"]))).unwrap().contains("doesn't use it"));
        let clock_flow = manifest(&[Capability::Clock, Capability::StateWrite("beats".into())], optional(&["Clock"]));
        assert!(policy.refuses(&clock_flow).unwrap().contains("starts its runs"));

        // Which items are optional is part of the manifest; without any, hashes are as before.
        assert_ne!(m.hash(), manifest(&caps, Requirements::default()).hash());
        let items = Value::List(manifest(&caps, Requirements::default()).items().into_iter().map(Value::Text).collect());
        assert_eq!(manifest(&caps, Requirements::default()).hash(), hash_value(&items).unwrap());
    }

    #[test]
    fn a_manifests_hash_follows_what_it_needs() {
        let a = manifest(&[Capability::NetworkIngress], Requirements::default());
        let b = manifest(&[Capability::NetworkIngress], Requirements::default());
        assert_eq!(a.hash(), b.hash());
        let c = manifest(&[Capability::NetworkIngress], Requirements { private_addresses: true, ..Default::default() });
        assert_ne!(a.hash(), c.hash());
    }
}
