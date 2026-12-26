//! Rounds: a run that makes outbound requests (§4.1 of docs/PLATFORM_LAYOUT.md).
//!
//! Evaluation stays pure and total. A run is a sequence of evaluations of the same flow: in each,
//! an `http_request` whose request is ready asks for its answer (core's `Observer::answer`); the
//! ones with no answer yet are collected, and between rounds the host performs them, through a
//! [`Performer`], and evaluates again with their answers. A round that asks for nothing new is
//! the last: its outputs are the run's, and only its effects are performed. Earlier rounds'
//! outputs and effects were computed with answers missing and are discarded.
//!
//! The run is bounded by its [`Limits`]: an outbound-request budget (which also bounds the
//! rounds, since every round after the first needs a request), a wall-clock budget, checked
//! between rounds, and a budget of steps each round may take (`max_steps`: every node evaluated,
//! every item a function is applied to, `Observer::step`), which bounds what a round computes
//! whatever its graph, a budget of fuel its js and module calls burn in all (`max_fuel`,
//! `Observer::take_fuel`), and a budget of the memory it comes to hold (`max_memory`: the bytes
//! its thread made since the round began and keeps, `holon_core::memory`, looked at every step).
//! Past any, the run fails and nothing is performed. A single request that breaks a limit does
//! not fail the run: its node gets an error response and the flow decides.
//!
//! Every exchange (the node, its request, its response, and when) is recorded per round, so a run
//! can be replayed offline by answering from the record instead of the network.
//!
//! **Durable runs** (§4.3): an `await` node is a waiting point, answered from the events the run
//! has been delivered ([`Waits`]). One still unanswered when the run settles means the run is
//! waiting: it performs no effects, and the host parks it ([`RunOutcome::waiting`]). Resuming
//! it is running it again from the start with the same inputs, its earlier requests answered from
//! its record (`prior`), and the new event delivered.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use holon_core::{
    eval_observed, hash_value, memory, node_path, Answer, Budgeted as Budget, Capability, Hash, Observer, Resolver, Slot, Unit, Value, DEFAULT_MAX_FUEL, DEFAULT_MAX_MEMORY, DEFAULT_MAX_STEPS,
    MAX_FUEL_CEILING, MAX_MEMORY_CEILING, MAX_STEPS_CEILING,
};

use crate::{perform_effects, Host, SourcedResolver};

/// The numbers a run is held to (§4.2; the host grants them, §4.2.1). Defaults follow what the
/// systems a flow talks to already expect.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    /// The whole run, every round and request included: read as a round steps, so a round that
    /// only computes stops at it as one that sends requests does.
    pub run_budget: Duration,
    /// Outbound requests per run, over all rounds.
    pub max_requests: usize,
    /// Requests in flight at once to one host, within a round.
    pub per_host_concurrency: usize,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_header_bytes: usize,
    pub max_redirects: u32,
    /// How long a run may wait, in all, for keys other runs hold (claims, `Waits::claim`).
    pub claim_wait: Duration,
    /// How long a run's commit may wait for the commit locks on the shared resources it read or
    /// writes, which other runs' commits hold for milliseconds.
    pub commit_wait: Duration,
    /// Steps each round may take (`Observer::step`): each node, each item a function is applied
    /// to, and a step for each 32 items or 128 bytes a leaf reads or makes. Counted, so the same
    /// round takes the same number wherever it runs, and a round past it fails the run however
    /// fast the machine.
    pub max_steps: u64,
    /// Fuel (instructions) each round's js and module calls may burn in all
    /// (`Observer::take_fuel`): each call runs on its own budget or what is left of this, the
    /// less, so the same round burns the same wherever it runs, and a round that wants more fails
    /// the run.
    pub max_fuel: u64,
    /// Bytes each round may come to hold (`holon_core::memory::held`, checked at every step):
    /// what it made and kept, its values and what is recorded of them. Not counted the same on
    /// every build, so a round past it fails the run where it is, and a check that runs it again
    /// can't tell how it would have ended.
    pub max_memory: u64,
}

impl Limits {
    /// For a run someone is waiting on (a request on a server's port): it must answer before
    /// its caller gives up.
    pub fn request_run() -> Limits {
        Limits { run_budget: Duration::from_secs(25), ..Limits::clock_run() }
    }

    /// For a run nobody is waiting on (a clock tick, a trigger).
    pub fn clock_run() -> Limits {
        Limits {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            run_budget: Duration::from_secs(60),
            max_requests: 50,
            per_host_concurrency: 6,
            max_request_bytes: 10 * 1024 * 1024,
            max_response_bytes: 10 * 1024 * 1024,
            max_header_bytes: 64 * 1024,
            max_redirects: 10,
            claim_wait: Duration::from_secs(10),
            commit_wait: Duration::from_secs(2),
            max_steps: DEFAULT_MAX_STEPS,
            max_fuel: DEFAULT_MAX_FUEL,
            max_memory: DEFAULT_MAX_MEMORY,
        }
    }

    /// What no grant can exceed.
    pub fn ceilings() -> Limits {
        Limits {
            connect_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(300),
            run_budget: Duration::from_secs(900),
            max_requests: 1000,
            per_host_concurrency: 32,
            max_request_bytes: 100 * 1024 * 1024,
            max_response_bytes: 100 * 1024 * 1024,
            max_header_bytes: 256 * 1024,
            max_redirects: 20,
            claim_wait: Duration::from_secs(60),
            commit_wait: Duration::from_secs(30),
            max_steps: MAX_STEPS_CEILING,
            max_fuel: MAX_FUEL_CEILING,
            max_memory: MAX_MEMORY_CEILING,
        }
    }
}

/// Performs one outbound request. `request` is the record core built (`{method, url, headers,
/// body}`); the result is the node's response: `{status, headers, body}`, or, when the request
/// broke a rule or a limit or failed, `{status: 0, error: "..."}`. Never panics on a bad request:
/// every outcome is a response. `&self` and `Sync`, so a round's requests can go out at once.
pub trait Performer: Sync {
    fn perform(&self, request: &Value, limits: &Limits) -> Value;

    /// The same, told the path of the node that asks (in the run's root unit), for a performer
    /// that answers by what the node was fed. It answers as `perform` does unless it says otherwise.
    fn perform_at(&self, _path: &[u32], request: &Value, limits: &Limits) -> Value {
        self.perform(request, limits)
    }
}

/// One request a run made, and what came back.
#[derive(Clone, Debug, PartialEq)]
pub struct Exchange {
    /// The `http_request` node's path in the run's root unit.
    pub path: Vec<u32>,
    pub request: Value,
    pub response: Value,
    /// When it was sent and answered, in microseconds since the run began.
    pub start_us: f64,
    pub end_us: f64,
    /// What the request was told apart by as it was sent ([`Keys`]), with the values that try was
    /// given: kept with the exchange, so a later try or part asks by it whatever became of those
    /// values since (a secret set again, a reference read again, a version let go of). None for
    /// one kept without it: its key is then taken from its request as it stands.
    pub key: Option<Hash>,
}

/// What tells a run's requests apart, so a later round, try or part of the run is answered from
/// the record for a request it already sent, and not sent again (R113). The whole request, as
/// [`Whole`] has it, but for values a run is given that may change between its tries or parts
/// without making it another request: a secret's, written as its name ([`Keys::key`]). Two
/// requests that differ only in such a value have one key, and nothing else of the value is in it.
pub trait Keys: Sync {
    fn key(&self, request: &Value) -> Hash;
}

/// Requests told apart whole: what a run given no secret asks by.
pub struct Whole;

impl Keys for Whole {
    fn key(&self, request: &Value) -> Hash {
        request_key(request)
    }
}

/// The requests performed after one round, to answer the next.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Round {
    pub exchanges: Vec<Exchange>,
}

/// Why a run failed before it could settle.
#[derive(Clone, Debug, PartialEq)]
pub enum RunError {
    /// It needed more outbound requests than its limit.
    RequestBudget { max: usize },
    /// It ran past its wall-clock budget.
    TimeBudget { budget: Duration },
    /// What it read changed before it could claim it: the host runs it again from the new state,
    /// nothing having been sent (`Waits::claim`).
    Overtaken,
    /// A key it read is held by another run for longer than it may wait.
    Busy { key: String },
    /// A round took more steps than its limit (`max_steps`).
    StepBudget { max: u64 },
    /// A round's js and module calls wanted more fuel than its limit (`max_fuel`).
    FuelBudget { max: u64 },
    /// A round came to hold more memory than its limit (`max_memory`).
    MemoryBudget { max: u64 },
    /// The server came to hold more than it may in all (`--max-memory`,
    /// [`memory::set_process_cap`](holon_core::memory::set_process_cap)) as a round ran: every
    /// run's together, so the run fails, as for its own budget, and the server goes on.
    ServerMemory { cap: u64 },
    /// A try after the first would send a call its record doesn't answer, from a node an earlier
    /// try, or an earlier part of the run (before a wait), called out from (its path, item
    /// numbers out: [`node_path`]): held back, not sent a second time with other contents, and
    /// the run fails, keeping nothing (R115).
    HeldBack { node: Vec<u32> },
}

impl RunError {
    /// Whether it stopped the run at one of its limits: its requests, its time, a round's steps,
    /// fuel or memory, or the server's memory. What it says names the limit and the number the
    /// deployment (or the server) set, never a value the run computed, and a caller is answered
    /// with it (stage 3 step 7a).
    pub fn is_limit(&self) -> bool {
        self.limit().is_some()
    }

    /// The limit it stopped the run at, and the number it was set to, in the unit the limit's
    /// name says ([`Stop::max`]): none for a failure that isn't one of its limits.
    pub fn limit(&self) -> Option<(Limit, u64)> {
        match self {
            RunError::StepBudget { max } => Some((Limit::Steps, *max)),
            RunError::FuelBudget { max } => Some((Limit::Fuel, *max)),
            RunError::MemoryBudget { max } => Some((Limit::Memory, *max)),
            RunError::ServerMemory { cap } => Some((Limit::ServerMemory, *cap)),
            RunError::TimeBudget { budget } => Some((Limit::Time, u64::try_from(budget.as_millis()).unwrap_or(u64::MAX))),
            RunError::RequestBudget { max } => Some((Limit::Requests, *max as u64)),
            RunError::Overtaken | RunError::Busy { .. } | RunError::HeldBack { .. } => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            RunError::RequestBudget { max } => format!("the run needed more than {max} outbound requests"),
            RunError::TimeBudget { budget } => format!("the run took longer than {budget:?}"),
            RunError::Overtaken => "what the run read changed before it could call out; it ran again".to_string(),
            RunError::Busy { key } => format!("busy: {key} is held by another run"),
            RunError::StepBudget { max } => format!("{STEP_BUDGET}{max} steps in one round (max_steps)"),
            RunError::FuelBudget { max } => format!("{STEP_BUDGET}{max} instructions of js and module code in one round (max_fuel)"),
            RunError::MemoryBudget { max } => format!("{STEP_BUDGET}{max} bytes of memory in one round (max_memory)"),
            RunError::ServerMemory { cap } => {
                format!("{STEP_BUDGET}its share of the server's memory: the server held more than the {cap} bytes it may (--max-memory)")
            }
            RunError::HeldBack { node } => format!(
                "{HELD_BACK}: the run ran again because something it read changed while it ran, and this try would call out from step {node:?} with a request no earlier try sent, where an earlier try, or the run before a wait, had already called out; a call isn't sent twice with other contents, so the run fails and keeps nothing. A step that calls out for each item of a list is one step: a list that changed between the tries, even by growing at its end, fails the run too"
            ),
        }
    }
}

/// What the error of a run whose round took more steps, more of its modules' fuel or more memory
/// than its limit starts with, or that ran as the server held more memory than it may.
pub const STEP_BUDGET: &str = "the run took more than ";

/// What the error of a run that held back a call in a try after its first starts with
/// ([`RunError::HeldBack`]).
pub const HELD_BACK: &str = "a call held back";

/// One of the limits that stop a run ([`RunError::is_limit`]), by the name a grant gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// The steps a round may take (`max_steps`).
    Steps,
    /// The fuel a round's js and module calls may burn in all (`max_fuel`).
    Fuel,
    /// The memory a round may come to hold (`max_memory`).
    Memory,
    /// What the server may hold in all, every run's together (its `--max-memory`).
    ServerMemory,
    /// The run's time (`run_budget_ms`).
    Time,
    /// The run's outbound requests (`max_requests`).
    Requests,
}

impl Limit {
    const ALL: [Limit; 6] = [Limit::Steps, Limit::Fuel, Limit::Memory, Limit::ServerMemory, Limit::Time, Limit::Requests];

    /// Its name, as a grant names it (the server's own, `server_max_memory`, as its option does).
    pub fn name(self) -> &'static str {
        match self {
            Limit::Steps => "max_steps",
            Limit::Fuel => "max_fuel",
            Limit::Memory => "max_memory",
            Limit::ServerMemory => "server_max_memory",
            Limit::Time => "run_budget_ms",
            Limit::Requests => "max_requests",
        }
    }

    /// The limit named `name` ([`Limit::name`]).
    pub fn named(name: &str) -> Option<Limit> {
        Limit::ALL.into_iter().find(|l| l.name() == name)
    }

    /// Whether a round it ran out in takes no step more: each but fuel, past which the round goes
    /// on, its calls given none.
    fn ends_the_steps(self) -> bool {
        !matches!(self, Limit::Fuel | Limit::Requests)
    }
}

/// Where in its round a limit stopped a run: a place the run comes to wherever it runs, whatever
/// the steps, fuel, bytes or time it takes there, so a check that runs it again makes it stop
/// there and counts none of them again (`holon verify`, [`run_rounds_stopping`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopAt {
    /// As the round computed. `after`: the path of the step last entered ([`Observer::enter`]), or
    /// left (`left`), before the limit ran out; none before its round's first. Each step of a
    /// round has its own path (each child, and each application of a function, its own number),
    /// so it is entered once. A function applied to each item tells of no step inside it, so
    /// where in the leaf that applies it the limit ran out is said two more ways, for every
    /// limit: `js_calls`, how many js and module calls the round had asked fuel for before it ran
    /// out (fuel: before the call it ran out on; the round goes on past that, its calls given
    /// none), and the reads the round had made: for a limit past which it takes no step more, all
    /// those its run made (`Waits::all_made`). Two limits that run out inside one leaf, fuel at
    /// one call and steps at a later item, are told apart by their calls.
    Step { after: Option<Vec<u32>>, left: bool, js_calls: u64 },
    /// Once the round had computed, before its calls went out.
    BeforeCalls,
    /// Once its calls were answered, before the next round.
    AfterCalls,
}

/// A limit that ran out as a run went, and where (its record keeps these: `holon verify` makes
/// the run stop at each, `run_rounds_stopping`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub limit: Limit,
    /// The round it ran out in.
    pub round: u32,
    pub at: StopAt,
    /// The number the limit was set to, in the unit its name says (steps, instructions, bytes,
    /// requests, milliseconds), on the stop the run's error names, whose words say it: none on
    /// another (fuel that ran out before the round's steps did).
    pub max: Option<u64>,
}

impl Stop {
    /// The error a run stopped here fails with, on the stop its error names ([`Stop::max`]).
    pub fn error(&self) -> Option<RunError> {
        let max = self.max?;
        Some(match self.limit {
            Limit::Steps => RunError::StepBudget { max },
            Limit::Fuel => RunError::FuelBudget { max },
            Limit::Memory => RunError::MemoryBudget { max },
            Limit::ServerMemory => RunError::ServerMemory { cap: max },
            Limit::Time => RunError::TimeBudget { budget: Duration::from_millis(max) },
            Limit::Requests => RunError::RequestBudget { max: usize::try_from(max).ok()? },
        })
    }
}

/// What a run produced: its outputs (all absent if it failed), the requests each round made,
/// why it failed, if it did, and the waiting points it is waiting at, if any. Effects were
/// performed only if it neither failed nor waits.
#[derive(Debug)]
pub struct RunOutcome {
    pub outputs: Vec<Option<Value>>,
    pub rounds: Vec<Round>,
    pub error: Option<RunError>,
    pub waiting: Vec<Waiting>,
    /// Where each of its limits ran out, in the order they did, for a run one of them stopped
    /// (its `error`'s carries its number): none for any other.
    pub stops: Vec<Stop>,
}

/// A waiting point a run is waiting at: an `await` with no event yet, or an `approval` with no
/// decision.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub name: String,
    /// How long it waits, in seconds.
    pub expires: u64,
    /// An approval's steps, the canonical text (`person*2`, `holon_core::approval::Steps`): who
    /// decides it. None for an event, which a token delivers.
    pub approval: Option<String>,
    /// What an approval shows those who decide it, when its `shows` is wired: as the run computed
    /// it, for the host to keep out what a secret made.
    pub shows: Option<Value>,
    /// The node that waits there, for what fed its `shows` (`holon_core::taint`).
    pub path: Vec<u32>,
}

/// A host's answer when a run is about to send its first outbound requests (`Waits::claim`,
/// `docs/L4s/key-claims-L4.md`): the keys it read that it may write are now held for it until it
/// commits, or what it read changed under it and it must run again (nothing having been sent), or
/// a key is held by another run for longer than it may wait.
#[derive(Clone, Debug, PartialEq)]
pub enum Claim {
    Held,
    Overtaken,
    Busy { key: String },
}

/// What a durable run has been delivered, and its tokens.
pub trait Waits {
    /// The event delivered to waiting point `name`, if one has been.
    fn event(&self, name: &str) -> Option<Value>;
    /// The event delivered to the waiting point `at` as the run reaches it: by default, the one
    /// delivered to its name (`event`). A host that holds what was delivered to what waits there
    /// (`holon verify`: an approval's decisions to the steps it asks for) sees the point whole.
    fn event_at(&mut self, at: &Waiting) -> Option<Value> {
        self.event(&at.name)
    }
    /// The token that resumes waiting point `name`: the same every time this run asks.
    fn token(&mut self, name: &str) -> String;
    /// The answer to a collection read (`{collection, get}` or `{collection, list}`), from the
    /// collection as the run found it, or a folder read (`{folder, read}` or `{folder, list}`),
    /// from the folder as the run found it, or a database query (`{database, query, params, one}`);
    /// absent for a missing item or file, or with none of these
    /// (the default). A host keeps what it answered, to check the run against at commit and replay.
    /// `Err`: it could not do the read, and the kind of what kept it from it, one of core's
    /// `READ_KINDS`: the read fails (S2 step 4).
    fn read(&mut self, _path: &[u32], _request: &Value) -> Result<Option<Value>, String> {
        Ok(None)
    }
    /// Called before a round's requests are sent: the host claims, for this run, every key it has
    /// read that it may write, re-checking those reads against the live state first. The default
    /// holds nothing and checks nothing (a run with no state, or a host without claims).
    fn claim(&mut self) -> Claim {
        Claim::Held
    }
    /// For a check that runs a recorded run again and makes it stop where its record says
    /// ([`run_rounds_stopping`]): whether it has made every read its record holds, and come to
    /// every waiting point it was delivered an event at, so far. A limit other than fuel stops it
    /// at its next step once it has, past the step its record says it ran out after: inside a
    /// function applied to each item, the reads are what tell where it was. Yes (the default) for
    /// a host that runs a run as it comes.
    fn all_made(&self) -> bool {
        true
    }
}

/// No events and no tokens (an empty token): a run that can't be resumed.
pub struct NoWaits;
impl Waits for NoWaits {
    fn event(&self, _: &str) -> Option<Value> {
        None
    }
    fn token(&mut self, _: &str) -> String {
        String::new()
    }
}

/// Run `root` on `inputs`, in rounds, sourcing `sourced` (clock, state, …) as `fire_sourced`
/// does, each value lent from wherever the caller holds it (a run's state) and handed to a read
/// as it is: data (`is_storable`), as a state's cells and the drivers the host makes are, and as
/// the caller checks one it reads back from storage. Outbound requests are performed with
/// `performer` within `limits`, and the final round's effects with `host`, unless the run waits. `observer` sees every round's steps (after a
/// `round(n)` call) as in a single evaluation. `waits` answers waiting points and tokens;
/// `prior` holds the rounds of an earlier part of the same run (a resumed one), and of its earlier
/// tries, whose requests are answered from it, not sent again: each asked by its node and the
/// request as it was sent, or else its [`Keys`] key, the one it was sent with where it kept one.
/// `tried` are the rounds among `prior` whose calls hold back (none for a first try; for a retry,
/// its earlier tries' and, the server passes, its earlier parts'): a call the record doesn't
/// answer, asked from a node one of them sent a call from (its path, item numbers out,
/// [`node_path`]), is held back, and the run fails, nothing more sent ([`RunError::HeldBack`]). A
/// node they never called out from sends as any does.
/// The outcome's rounds are the new ones, each exchange with the key it was sent with, and its
/// stops where each limit ran out, for a run one stopped.
#[allow(clippy::too_many_arguments)]
pub fn run_rounds(
    root: &Unit,
    inputs: &[Option<Value>],
    sourced: &[(Capability, &Value)],
    real: &impl Resolver,
    host: &mut impl Host,
    performer: &impl Performer,
    limits: &Limits,
    observer: &mut impl Observer,
    waits: &mut impl Waits,
    prior: &[Round],
    tried: &[Round],
    keys: &dyn Keys,
) -> RunOutcome {
    run_rounds_stopping(root, inputs, sourced, real, host, performer, limits, observer, waits, prior, tried, keys, &[])
}

/// [`run_rounds`], each limit `stops` names running out where it says (a run's record's, as
/// `holon verify` runs it again): whatever the steps, fuel, bytes or time the run takes there,
/// the limit runs out at that place ([`StopAt`]), and nowhere else, and the run fails with the
/// error the stop its error named says, its number as recorded. None counted again: `limits`
/// stay what holds the run short of them. Before the place of a limit that ends a round's
/// steps, the round is given its steps one at a time, so none is held where a function is
/// applied to each item (core's batches) past the place. Each stop's own `stops` are where the
/// run, run so, ran out, made the same way the server makes them: a check holds the record's to
/// them.
#[allow(clippy::too_many_arguments)]
pub fn run_rounds_stopping(
    root: &Unit,
    inputs: &[Option<Value>],
    sourced: &[(Capability, &Value)],
    real: &impl Resolver,
    host: &mut impl Host,
    performer: &impl Performer,
    limits: &Limits,
    observer: &mut impl Observer,
    waits: &mut impl Waits,
    prior: &[Round],
    tried: &[Round],
    keys: &dyn Keys,
    stops: &[Stop],
) -> RunOutcome {
    let started = Instant::now();
    // The run's time runs out at its budget's end, inside a round as between them: a round that
    // computes and sends nothing reads the clock as it steps ([`Asking::late`]).
    let deadline = started.checked_add(limits.run_budget);
    let resolver = SourcedResolver::lent(sourced.iter().map(|(cap, value)| (cap, *value)), real);
    // Each exchange answers its request as it was sent, byte for byte, and by its key: the same
    // request but for its secrets' values. A text that was a secret's value when it was sent and
    // is an older one now makes another key, but not another request (R113). Two maps: a
    // request's own hash is never asked among keys, nor a key among requests.
    let mut answers: BTreeMap<(Vec<u32>, Hash), Value> = BTreeMap::new();
    let mut as_sent: BTreeMap<(Vec<u32>, Hash), Value> = BTreeMap::new();
    for x in prior.iter().flat_map(|r| &r.exchanges) {
        answers.insert((x.path.clone(), x.key.unwrap_or_else(|| keys.key(&x.request))), x.response.clone());
        as_sent.insert((x.path.clone(), request_key(&x.request)), x.response.clone());
    }
    // The nodes an earlier try of this part called out from: one asked again with a request
    // the record doesn't answer would be a second call, with other contents (R115).
    let called: std::collections::BTreeSet<Vec<u32>> = tried.iter().flat_map(|r| &r.exchanges).map(|x| node_path(root, real, &x.path)).collect();
    let mut rounds: Vec<Round> = Vec::new();
    let mut sent = 0usize;
    // A run a limit stopped says where each ran out in the round it stopped in (`ran_out`), its
    // error's with its number.
    let fail = |rounds: Vec<Round>, error: RunError, ran_out: Vec<(Limit, StopAt)>| {
        let round = rounds.len() as u32;
        let named = error.limit();
        let stops = ran_out.into_iter().map(|(limit, at)| Stop { limit, round, at, max: named.filter(|(l, _)| *l == limit).map(|(_, max)| max) }).collect();
        RunOutcome { outputs: vec![None; root.outputs.len()], rounds, error: Some(error), waiting: Vec::new(), stops }
    };
    // A stop of a check's (`stops`) between a round's computing and its calls, or after them.
    let between = |round: usize, at: &StopAt| stops.iter().find(|s| s.round as usize == round && s.at == *at).and_then(|s| Some((s.limit, s.error()?)));
    loop {
        observer.round(rounds.len());
        let making: Vec<Making> = stops
            .iter()
            .filter(|s| s.round as usize == rounds.len())
            .filter_map(|s| match &s.at {
                StopAt::Step { after, left, js_calls } => {
                    Some(Making { limit: s.limit, after: after.clone(), left: *left, js_calls: *js_calls, reached: after.is_none(), made: false })
                }
                StopAt::BeforeCalls | StopAt::AfterCalls => None,
            })
            .collect();
        let mut asking = Asking {
            inner: &mut *observer,
            answers: &answers,
            as_sent: &as_sent,
            keys,
            pending: Vec::new(),
            waits: &mut *waits,
            waiting: Vec::new(),
            budget: Budget::new(limits.max_steps).with_fuel(limits.max_fuel).with_memory(limits.max_memory),
            deadline,
            late: false,
            clock_in: CLOCK_EVERY,
            last: Vec::new(),
            last_left: false,
            stepped: false,
            js_calls: 0,
            ran_out: Vec::new(),
            one_at_a_time: making.iter().any(|m| m.limit.ends_the_steps()),
            making,
        };
        // The round's thread is held to its budget, and the process to its cap, by a leaf that
        // makes many values in a step as by the steps ([`memory::room`]).
        let hold = memory::Hold::new(asking.budget.at_most);
        // A stop of a check's before the round's first step.
        asking.make_stops();
        let outputs = eval_observed(root, inputs, &resolver, &mut asking).into_vec();
        // A leaf stopped for memory as the round's last step: no step came after it to say so.
        asking.memory_stopped();
        let stopped = memory::stopped();
        drop(hold);
        // The limit a check made run out, by the number its record says (the stop its error
        // names): `limits` are the check's own.
        let round = rounds.len();
        let max = |limit: Limit, own: u64| stops.iter().find(|s| s.round as usize == round && s.limit == limit).and_then(|s| s.max).unwrap_or(own);
        let ran_out = std::mem::take(&mut asking.ran_out);
        if asking.late {
            let budget = stops.iter().find(|s| s.round as usize == round && s.limit == Limit::Time).and_then(|s| s.max).map_or(limits.run_budget, Duration::from_millis);
            return fail(rounds, RunError::TimeBudget { budget }, ran_out);
        }
        if asking.budget.exhausted {
            return fail(rounds, RunError::StepBudget { max: max(Limit::Steps, limits.max_steps) }, ran_out);
        }
        if asking.budget.out_of_fuel {
            return fail(rounds, RunError::FuelBudget { max: max(Limit::Fuel, limits.max_fuel) }, ran_out);
        }
        if stopped == Some(memory::Over::Process) {
            return fail(rounds, RunError::ServerMemory { cap: max(Limit::ServerMemory, memory::process_cap()) }, ran_out);
        }
        if asking.budget.out_of_memory || stopped == Some(memory::Over::Round) {
            return fail(rounds, RunError::MemoryBudget { max: max(Limit::Memory, limits.max_memory) }, ran_out);
        }
        let (pending, waiting) = (asking.pending, asking.waiting);
        if pending.is_empty() {
            // A run still waiting performs nothing yet: what it does is decided when it finishes.
            if waiting.is_empty() {
                for output in outputs.iter().flatten() {
                    perform_effects(output, host);
                }
            }
            return RunOutcome { outputs, rounds, error: None, waiting, stops: Vec::new() };
        }
        if !called.is_empty()
            && let Some(node) = pending.iter().map(|(path, _)| node_path(root, real, path)).find(|node| called.contains(node))
        {
            return fail(rounds, RunError::HeldBack { node }, Vec::new());
        }
        if let Some((limit, error)) = between(rounds.len(), &StopAt::BeforeCalls) {
            return fail(rounds, error, vec![(limit, StopAt::BeforeCalls)]);
        }
        sent += pending.len();
        if sent > limits.max_requests {
            return fail(rounds, RunError::RequestBudget { max: limits.max_requests }, vec![(Limit::Requests, StopAt::BeforeCalls)]);
        }
        let Some(left) = limits.run_budget.checked_sub(started.elapsed()).filter(|d| !d.is_zero()) else {
            return fail(rounds, RunError::TimeBudget { budget: limits.run_budget }, vec![(Limit::Time, StopAt::BeforeCalls)]);
        };
        // Before anything is sent, the keys this run read and may write are its until it
        // commits; a read that changed meanwhile ends the attempt with nothing sent.
        match waits.claim() {
            Claim::Held => {}
            Claim::Overtaken => return fail(rounds, RunError::Overtaken, Vec::new()),
            Claim::Busy { key } => return fail(rounds, RunError::Busy { key }, Vec::new()),
        }
        // No request may outlast the run.
        let this_round = Limits { request_timeout: limits.request_timeout.min(left), ..limits.clone() };
        let mut exchanges = perform_all(pending, performer, &this_round, started);
        // Each keyed as it was asked, with the values this try was given, and kept so.
        for ex in &mut exchanges {
            let key = keys.key(&ex.request);
            ex.key = Some(key);
            answers.insert((ex.path.clone(), key), ex.response.clone());
            as_sent.insert((ex.path.clone(), request_key(&ex.request)), ex.response.clone());
        }
        rounds.push(Round { exchanges });
        // Said as of the round whose calls these were.
        let answered = rounds.len() - 1;
        let after_calls = |rounds: Vec<Round>, error: RunError, limit: Limit| {
            let mut out = fail(rounds, error, Vec::new());
            let max = out.error.as_ref().and_then(RunError::limit).map(|(_, max)| max);
            out.stops = vec![Stop { limit, round: answered as u32, at: StopAt::AfterCalls, max }];
            out
        };
        if let Some((limit, error)) = between(answered, &StopAt::AfterCalls) {
            return after_calls(rounds, error, limit);
        }
        if started.elapsed() > limits.run_budget {
            return after_calls(rounds, RunError::TimeBudget { budget: limits.run_budget }, Limit::Time);
        }
    }
}

/// Answers a run's requests from a record of its rounds instead of the network: how a logged run
/// is replayed. A request the record doesn't have is absent: nothing more will come.
pub struct Recorded {
    answers: BTreeMap<(Vec<u32>, Hash), Value>,
}

impl Recorded {
    pub fn new(rounds: &[Round]) -> Recorded {
        let answers = rounds
            .iter()
            .flat_map(|r| &r.exchanges)
            .map(|ex| ((ex.path.clone(), request_key(&ex.request)), ex.response.clone()))
            .collect();
        Recorded { answers }
    }
}

impl Observer for Recorded {
    fn answer(&mut self, path: &[u32], request: &Value) -> Answer {
        self.answers.get(&(path.to_vec(), request_key(request))).cloned().into()
    }
}

/// A request's identity within a run: its content hash. A request too large to encode can't be
/// answered from a record, so it gets a key no record has.
fn request_key(request: &Value) -> Hash {
    hash_value(request).unwrap_or([0xff; 32])
}

/// The observer a round runs under: answers from earlier rounds, collects what's still
/// unanswered, answers waiting points and tokens from `waits`, and passes timing through to the
/// caller's observer.
struct Asking<'a, O: Observer, W: Waits> {
    inner: &'a mut O,
    answers: &'a BTreeMap<(Vec<u32>, Hash), Value>,
    /// The same answers, each by its request as it was sent.
    as_sent: &'a BTreeMap<(Vec<u32>, Hash), Value>,
    /// What a request is asked by among `answers`.
    keys: &'a dyn Keys,
    pending: Vec<(Vec<u32>, Value)>,
    waits: &'a mut W,
    waiting: Vec<Waiting>,
    /// The round's steps, its modules' fuel and the memory it holds, counted afresh each round.
    budget: Budget,
    /// When the run's time is up ([`Limits::run_budget`] from its start): none when it never is.
    deadline: Option<Instant>,
    /// Whether a step found the run's time up: that step, and every one after it, was refused,
    /// and the run fails for its time.
    late: bool,
    /// Steps until the clock is read again ([`CLOCK_EVERY`]).
    clock_in: u32,
    /// The path of the step last entered or left in the round ([`Observer::enter`], `leave`), and
    /// whether it was left; `stepped`: whether one was. Where a limit runs out
    /// ([`StopAt::Step`]): copied into place at each, nothing made.
    last: Vec<u32>,
    last_left: bool,
    stepped: bool,
    /// The js and module calls the round has asked fuel for ([`Observer::take_fuel`]).
    js_calls: u64,
    /// Where each of its limits ran out in the round, in the order they did.
    ran_out: Vec<(Limit, StopAt)>,
    /// The stops a check makes the round come to ([`run_rounds_stopping`]).
    making: Vec<Making>,
    /// Whether the round's steps are given one at a time ([`run_rounds_stopping`]).
    one_at_a_time: bool,
}

/// A stop a check makes a round come to, where its record says: the place, whether the round has
/// come to it, and whether its limit has run out there.
struct Making {
    limit: Limit,
    after: Option<Vec<u32>>,
    left: bool,
    js_calls: u64,
    reached: bool,
    made: bool,
}

impl<O: Observer, W: Waits> Asking<'_, O, W> {
    /// Where the round is: past the step last entered or left, and past the calls it has asked
    /// fuel for, but for fuel the one it asks for now, which is the one fuel runs out on.
    fn here(&self, limit: Limit) -> StopAt {
        StopAt::Step {
            after: self.stepped.then(|| self.last.clone()),
            left: self.stepped && self.last_left,
            js_calls: match limit {
                Limit::Fuel => self.js_calls.saturating_sub(1),
                _ => self.js_calls,
            },
        }
    }

    /// `limit` ran out here: noted once, where it first did.
    fn ran_out_here(&mut self, limit: Limit) {
        if !self.ran_out.iter().any(|(l, _)| *l == limit) {
            let at = self.here(limit);
            self.ran_out.push((limit, at));
        }
    }

    /// A step refused: which limit ran out, as the round's error will say it.
    fn refused(&mut self) {
        let limit = if self.late {
            Limit::Time
        } else if memory::stopped() == Some(memory::Over::Process) {
            Limit::ServerMemory
        } else if self.budget.out_of_memory || memory::stopped().is_some() {
            Limit::Memory
        } else if self.budget.exhausted {
            Limit::Steps
        } else {
            return;
        };
        self.ran_out_here(limit);
    }

    /// Whether a leaf stopped for memory as it made (a parser asks `memory::room`, telling no
    /// step): noted where the round was, before the step that tells of it next.
    fn memory_stopped(&mut self) {
        match memory::stopped() {
            Some(memory::Over::Process) => self.ran_out_here(Limit::ServerMemory),
            Some(memory::Over::Round) => self.ran_out_here(Limit::Memory),
            None => {}
        }
    }

    /// The stops a check makes the round come to: each whose place the round has come to, past as
    /// many calls as its record says (`js_calls`: fuel at the call about to ask for it), runs its
    /// limit out now; a limit but fuel once the round has also made every read its record holds
    /// ([`Waits::all_made`]). One rule for every limit, so two that ran out inside one leaf come
    /// in their order. Run out as the round's own budget runs out: what refuses the next step is
    /// the budget's, as on the server.
    fn make_stops(&mut self) {
        if self.making.iter().all(|m| m.made || !m.reached) {
            return;
        }
        let made = self.waits.all_made();
        let calls = self.js_calls;
        for i in 0..self.making.len() {
            let m = &self.making[i];
            let ready = m.js_calls == calls && (m.limit == Limit::Fuel || made);
            if m.made || !m.reached || !ready {
                continue;
            }
            self.making[i].made = true;
            match self.making[i].limit {
                Limit::Steps => self.budget.left = 0,
                Limit::Fuel => self.budget.fuel = 0,
                Limit::Memory => {
                    self.budget.out_of_memory = true;
                    memory::stop(memory::Over::Round);
                }
                Limit::ServerMemory => {
                    self.budget.out_of_memory = true;
                    memory::stop(memory::Over::Process);
                }
                Limit::Time => self.late = true,
                Limit::Requests => {}
            }
        }
    }

    /// The round past a step entered (`left` false) or left: where its limits run out from here.
    fn passed(&mut self, path: &[u32], left: bool) {
        // A leaf that stopped for memory since the last step ran out there.
        if memory::stopped().is_some() {
            self.memory_stopped();
        }
        self.last.clear();
        self.last.extend_from_slice(path);
        self.last_left = left;
        self.stepped = true;
        if !self.making.is_empty() {
            for m in &mut self.making {
                if !m.reached && m.left == left && m.after.as_deref() == Some(path) {
                    m.reached = true;
                }
            }
            self.make_stops();
        }
    }
}

/// The steps a round takes one at a time between readings of the clock. Each is a node of the
/// round (a leaf's work is steps of its own, taken a batch at a time, and the clock is read at
/// each batch, [`Asking::take_steps`]), so the time past a run's budget is a few of these at
/// most: a hundred microseconds or so, against a reading of the clock costing some tens of
/// nanoseconds.
const CLOCK_EVERY: u32 = 1024;

impl<O: Observer, W: Waits> Asking<'_, O, W> {
    /// Whether the run's time is up: read from the clock, and once it is, for good. A round
    /// that only computes reads it as it steps, so `run_budget` bounds it as it bounds a round
    /// that sends requests, whatever its steps ([`Limits::max_steps`] is a count, the same
    /// wherever the round runs; this is the time it takes here).
    fn late(&mut self) -> bool {
        if !self.late && self.deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            self.late = true;
        }
        self.late
    }
}

/// A text field of a request record.
fn text_field<'v>(request: &'v Value, key: &str) -> Option<&'v str> {
    match request {
        Value::Record(r) => match r.get(key) {
            Some(Value::Text(t)) => Some(t),
            _ => None,
        },
        _ => None,
    }
}

impl<O: Observer, W: Waits> Asking<'_, O, W> {
    fn given_step(&mut self) -> bool {
        self.clock_in = match self.clock_in.checked_sub(1) {
            Some(left) if !self.late => left,
            _ if self.late() => return false,
            _ => {
                // With the clock, the process's memory: past its cap, the budget refuses this
                // step and every one after it (`Budgeted` reads `memory::stopped`).
                memory::room();
                CLOCK_EVERY
            }
        };
        self.budget.step()
    }

    fn given_steps(&mut self, want: u32) -> u32 {
        if want > 0 && self.late() {
            return 0;
        }
        memory::room();
        self.budget.take_steps(want)
    }
}

impl<O: Observer, W: Waits> Observer for Asking<'_, O, W> {
    fn step(&mut self) -> bool {
        if !self.making.is_empty() {
            self.make_stops();
        }
        let given = self.given_step();
        if !given {
            self.refused();
        }
        given
    }
    fn take_steps(&mut self, want: u32) -> u32 {
        let want = match self.making.is_empty() {
            true => want,
            false => {
                self.make_stops();
                if self.one_at_a_time { want.min(1) } else { want }
            }
        };
        let taken = self.given_steps(want);
        if taken == 0 && want > 0 {
            self.refused();
        }
        taken
    }
    fn give_back(&mut self, steps: u32) {
        self.budget.give_back(steps);
    }
    fn take_fuel(&mut self, want: u64) -> u64 {
        if !self.making.is_empty() {
            self.make_stops();
        }
        self.js_calls += 1;
        let taken = self.budget.take_fuel(want);
        if taken == 0 && want > 0 {
            self.ran_out_here(Limit::Fuel);
        }
        taken
    }
    fn give_back_fuel(&mut self, unburned: u64, short: bool) {
        self.budget.give_back_fuel(unburned, short);
        if short {
            self.ran_out_here(Limit::Fuel);
        }
    }
    fn held_at_most(&self) -> i64 {
        self.budget.held_at_most()
    }
    fn enter(&mut self, path: &[u32]) {
        self.passed(path, false);
        self.inner.enter(path);
    }
    fn leave(&mut self, path: &[u32]) {
        self.passed(path, true);
        self.inner.leave(path);
    }
    fn produced(&mut self, path: &[u32], outputs: &[Slot]) {
        self.inner.produced(path, outputs);
    }
    fn failed(&mut self, path: &[u32], reason: &str) {
        self.inner.failed(path, reason);
    }
    fn began_absent(&mut self) {
        self.inner.began_absent();
    }
    fn asserted(&mut self, path: &[u32], unit: &Unit, inputs: &[Option<&Value>]) -> Option<Vec<Option<Value>>> {
        self.inner.asserted(path, unit, inputs)
    }
    fn answer(&mut self, path: &[u32], request: &Value) -> Answer {
        if let Some(name) = text_field(request, "await") {
            let number = |key: &str| match request {
                Value::Record(r) => match r.get(key) {
                    Some(Value::Number(n)) => Some(*n as u64),
                    _ => None,
                },
                _ => None,
            };
            let expires = number("expires").unwrap_or(holon_core::MAX_AWAIT_SECONDS);
            let shows = match request {
                Value::Record(r) => r.get("shows").cloned(),
                _ => None,
            };
            let at = Waiting { name: name.to_string(), expires, approval: text_field(request, "steps").map(str::to_string), shows, path: path.to_vec() };
            let event = self.waits.event_at(&at);
            if event.is_none() && !self.waiting.iter().any(|w| w.name == name) {
                self.waiting.push(at);
            }
            // An event not yet delivered is not yet: what waits on it waits too.
            return event.map_or(Answer::NotYet, Answer::Value);
        }
        if let Some(name) = text_field(request, "resume_token") {
            return Answer::Value(Value::Text(self.waits.token(name)));
        }
        // A collection, folder or database read: answered at once, from what the run found.
        if ["collection", "folder", "database"].iter().any(|k| text_field(request, k).is_some()) {
            return match self.waits.read(path, request) {
                Ok(answer) => answer.into(),
                Err(kind) => Answer::Failed(kind),
            };
        }
        // The request it sent, byte for byte; else the same but for its secrets' values.
        let answer = self.as_sent.get(&(path.to_vec(), request_key(request))).or_else(|| self.answers.get(&(path.to_vec(), self.keys.key(request))));
        if let Some(answer) = answer {
            return Answer::Value(answer.clone());
        }
        if !self.pending.iter().any(|(p, r)| p == path && r == request) {
            self.pending.push((path.to_vec(), request.clone()));
        }
        // Performed before the next round, and answered in it.
        Answer::NotYet
    }
}

/// Perform a round's requests: hosts in parallel, at most `per_host_concurrency` at once to each.
/// A call to another flow's action (`{flow, action, input}`) is grouped by the flow, and made one
/// at a time, in the order of the nodes that ask: it changes things there, so two calls to one
/// flow don't race.
fn perform_all(
    pending: Vec<(Vec<u32>, Value)>,
    performer: &impl Performer,
    limits: &Limits,
    started: Instant,
) -> Vec<Exchange> {
    let mut by_host: BTreeMap<String, Vec<(Vec<u32>, Value)>> = BTreeMap::new();
    for (path, request) in pending {
        by_host.entry(host_of(&request)).or_default().push((path, request));
    }
    let us = |t: Instant| t.duration_since(started).as_secs_f64() * 1e6;
    let mut exchanges: Vec<Exchange> = std::thread::scope(|scope| {
        let per_host: Vec<_> = by_host
            .into_iter()
            .map(|(host, mut requests)| {
                let one_at_a_time = host.starts_with(FLOW_GROUP);
                if one_at_a_time {
                    requests.sort_by(|a, b| a.0.cmp(&b.0));
                }
                scope.spawn(move || {
                    let mut done = Vec::new();
                    let width = if one_at_a_time { 1 } else { limits.per_host_concurrency.max(1) };
                    for batch in requests.chunks(width) {
                        std::thread::scope(|inner| {
                            let handles: Vec<_> = batch
                                .iter()
                                .map(|(path, request)| {
                                    inner.spawn(move || {
                                        let t0 = Instant::now();
                                        let response = performer.perform_at(path, request, limits);
                                        Exchange {
                                            path: path.clone(),
                                            request: request.clone(),
                                            response,
                                            start_us: us(t0),
                                            end_us: us(Instant::now()),
                                            key: None,
                                        }
                                    })
                                })
                                .collect();
                            done.extend(handles.into_iter().map(|h| h.join().expect("a performer panicked")));
                        });
                    }
                    done
                })
            })
            .collect();
        per_host.into_iter().flat_map(|h| h.join().expect("a performer panicked")).collect()
    });
    // A stable order for the record, whatever order the threads finished in.
    exchanges.sort_by(|a, b| a.path.cmp(&b.path));
    exchanges
}

/// What a group of calls to one flow's actions is called, beside the hosts the others are grouped by.
const FLOW_GROUP: &str = "flow:";

/// The `host[:port]` of a request's URL, for grouping; `flow:<name>` for a call to a flow.
fn host_of(request: &Value) -> String {
    if let Value::Record(r) = request
        && let (Some(Value::Text(flow)), Some(Value::Text(_))) = (r.get("flow"), r.get("action"))
    {
        return format!("{FLOW_GROUP}{flow}");
    }
    let url = match request {
        Value::Record(r) => match r.get("url") {
            Some(Value::Text(u)) => u.as_str(),
            _ => "",
        },
        _ => "",
    };
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use holon_core::{Edge, MapResolver, Param, Port, Type, UnitBody, BOUNDARY};
    use std::sync::Mutex;

    fn txt(s: &str) -> Value {
        Value::Text(s.into())
    }
    fn record(pairs: &[(&str, Value)]) -> Value {
        Value::Record(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
    }
    fn leaf(name: &str, params: Vec<Param>, n_in: usize, out: Type) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.into() },
            params,
            inputs: (0..n_in).map(|i| Port { name: format!("i{i}"), ty: Type::Any }).collect(),
            outputs: vec![Port { name: "out".into(), ty: out }],
        }
    }
    fn e(fc: u32, fp: u32, tc: u32, tp: u32) -> Edge {
        Edge { from_child: fc, from_port: fp, to_child: tc, to_port: tp }
    }

    /// Answers every request with `{status: 200, body: <the path it was sent to>}`, and
    /// remembers what it was asked.
    #[derive(Default)]
    struct Echo(Mutex<Vec<String>>);
    impl Performer for Echo {
        fn perform(&self, request: &Value, _: &Limits) -> Value {
            let Value::Record(r) = request else { panic!() };
            let Value::Text(url) = &r["url"] else { panic!() };
            self.0.lock().unwrap().push(url.clone());
            let path = url.trim_start_matches("https://api.example.com");
            record(&[("status", Value::Number(200.0)), ("body", txt(path))])
        }
    }

    #[derive(Default)]
    struct Performed(Vec<(Capability, Value)>);
    impl Host for Performed {
        fn perform(&mut self, capability: Capability, payload: &Value) {
            self.0.push((capability, payload.clone()));
        }
    }

    /// `/first` is requested; its answer's body (`/first`) plus `/next` is the path of a second
    /// request, which depends on the first; the second's body goes to `egress`.
    fn chained(r: &mut MapResolver) -> Unit {
        let request = || {
            leaf("http_request", vec![Param::frozen("method", "GET"), Param::frozen("host", "api.example.com")], 3, Type::Record)
        };
        let constant = |v: &str| leaf("const", vec![Param::frozen("value", v), Param::frozen("type", "Text")], 0, Type::Text);
        let body = leaf("field", vec![Param::frozen("name", "body"), Param::frozen("missing", "fail")], 1, Type::Any);
        let children = vec![
            r.insert(constant("/first")).unwrap(), // 0
            r.insert(request()).unwrap(),          // 1
            r.insert(body.clone()).unwrap(),       // 2
            r.insert(constant("/next")).unwrap(),  // 3
            r.insert(leaf("concat", vec![], 2, Type::Text)).unwrap(), // 4
            r.insert(request()).unwrap(),          // 5
            r.insert(body).unwrap(),               // 6
            r.insert(leaf("egress", vec![], 1, Type::Effect)).unwrap(), // 7
        ];
        Unit {
            body: UnitBody::Composite {
                children,
                edges: vec![
                    e(0, 0, 1, 0),
                    e(1, 0, 2, 0),
                    e(2, 0, 4, 0),
                    e(3, 0, 4, 1),
                    e(4, 0, 5, 0),
                    e(5, 0, 6, 0),
                    e(6, 0, 7, 0),
                    e(7, 0, BOUNDARY, 0),
                ],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        }
    }

    #[test]
    fn dependent_requests_take_a_round_each_and_only_the_last_round_performs() {
        let mut r = MapResolver::new();
        let flow = chained(&mut r);
        let (echo, mut host) = (Echo::default(), Performed::default());
        let out = run_rounds(&flow, &[], &[], &r, &mut host, &echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        assert_eq!(out.error, None);
        assert_eq!(*echo.0.lock().unwrap(), vec!["https://api.example.com/first", "https://api.example.com/first/next"]);
        assert_eq!(out.rounds.len(), 2, "one request per round: the second needed the first's answer");
        assert_eq!(host.0, vec![(Capability::NetworkEgress, txt("/first/next"))], "performed once, from the last round");
        assert!(matches!(&out.outputs[0], Some(Value::Effect { .. })));

        // Replaying from the record answers the same, offline.
        let mut recorded = Recorded::new(&out.rounds);
        let replayed = eval_observed(&flow, &[], &r, &mut recorded).into_vec();
        assert_eq!(replayed, out.outputs);
    }

    /// `resume_token → egress` and `await → egress`: the first run hands out a token, waits, and
    /// performs nothing; resuming it with the event (and the first part's record) finishes it,
    /// and the token is the same both times.
    #[test]
    fn a_run_waits_performing_nothing_and_finishes_when_its_event_arrives() {
        #[derive(Default)]
        struct Delivered {
            events: BTreeMap<String, Value>,
            minted: usize,
        }
        impl Waits for Delivered {
            fn event(&self, name: &str) -> Option<Value> {
                self.events.get(name).cloned()
            }
            fn token(&mut self, name: &str) -> String {
                self.minted += 1;
                format!("tok-{name}")
            }
        }
        let mut r = MapResolver::new();
        let wait = leaf("await", vec![Param::frozen("name", "paid"), Param::frozen("expires", "60")], 0, Type::Any);
        let token = leaf("resume_token", vec![Param::frozen("await", "paid")], 0, Type::Text);
        let egress = leaf("egress", vec![], 1, Type::Effect);
        let flow = Unit {
            body: UnitBody::Composite {
                children: vec![r.insert(token).unwrap(), r.insert(egress.clone()).unwrap(), r.insert(wait).unwrap(), r.insert(egress).unwrap()],
                edges: vec![e(0, 0, 1, 0), e(2, 0, 3, 0), e(1, 0, BOUNDARY, 0), e(3, 0, BOUNDARY, 1)],
            },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "link".into(), ty: Type::Effect }, Port { name: "done".into(), ty: Type::Effect }],
        };
        let (echo, mut host) = (Echo::default(), Performed::default());
        let mut waits = Delivered::default();
        let first = run_rounds(&flow, &[], &[], &r, &mut host, &echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut waits, &[], &[], &Whole);
        assert_eq!(first.waiting.iter().map(|w| (w.name.as_str(), w.expires, w.approval.as_deref(), w.shows.as_ref())).collect::<Vec<_>>(), vec![("paid", 60, None, None)]);
        assert!(host.0.is_empty(), "a waiting run performs nothing");
        assert!(matches!(&first.outputs[0], Some(Value::Effect { payload, .. }) if **payload == txt("tok-paid")), "its interim output is there");

        waits.events.insert("paid".into(), txt("ok"));
        let resumed = run_rounds(&flow, &[], &[], &r, &mut host, &echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut waits, &first.rounds, &[], &Whole);
        assert!(resumed.waiting.is_empty());
        assert_eq!(host.0, vec![(Capability::NetworkEgress, txt("tok-paid")), (Capability::NetworkEgress, txt("ok"))]);
    }

    /// Guards: a request a run sent before it waited, asked again as the run goes on after the
    /// secret the request carries was set to another value, is answered from the run's record and
    /// not sent a second time (R113); the same holds for a run tried again, whose earlier tries'
    /// rounds are its `prior` too. Two requests that differ only in the secret's value have one
    /// key; any other difference makes another. One asked again the same byte for byte is
    /// answered too, whatever its key now says.
    /// Why: a resumed run is evaluated again from its start, and its earlier requests answered
    /// from its record by their key. Keyed by the whole request, the one built with the new value
    /// matched nothing, and the authorization it stood for went out twice. Keyed only by name, a
    /// text that was the secret's value and is an older one now made the same request another.
    /// If it fails: `run_rounds` asks `prior` by the whole request and not by the key each
    /// exchange was sent with (`Exchange::key`), or `Asking::answer` doesn't ask by `keys`; or,
    /// at the same bytes sent again, it asks only by the key, not by the request as it was sent.
    #[test]
    fn a_request_asked_again_with_another_value_of_its_secret_is_answered_from_the_record() {
        /// Keys that write the one secret's value, as this try was given it, as its name.
        struct ByName(&'static str, &'static str);
        fn named(v: &Value, value: &str, name: &str) -> Value {
            match v {
                Value::Text(t) => Value::Text(t.replace(value, &format!("\u{e000}{name}"))),
                Value::Record(r) => Value::Record(r.iter().map(|(k, v)| (k.clone(), named(v, value, name))).collect()),
                Value::List(l) => Value::List(l.iter().map(|v| named(v, value, name)).collect()),
                other => other.clone(),
            }
        }
        impl Keys for ByName {
            fn key(&self, request: &Value) -> Hash {
                request_key(&named(request, self.1, self.0))
            }
        }
        #[derive(Default)]
        struct Delivered(BTreeMap<String, Value>);
        impl Waits for Delivered {
            fn event(&self, name: &str) -> Option<Value> {
                self.0.get(name).cloned()
            }
            fn token(&mut self, name: &str) -> String {
                format!("tok-{name}")
            }
        }
        let (first_value, second_value) = ("sk_test_first_value", "sk_test_second_val");
        let mut r = MapResolver::new();
        let constant = leaf("const", vec![Param::frozen("value", "/pay/"), Param::frozen("type", "Text")], 0, Type::Text);
        let secret = leaf("secret", vec![Param::frozen("name", "k")], 0, Type::Text);
        let request = leaf("http_request", vec![Param::frozen("method", "POST"), Param::frozen("host", "api.example.com")], 3, Type::Record);
        let body = leaf("field", vec![Param::frozen("name", "body"), Param::frozen("missing", "fail")], 1, Type::Any);
        let wait = leaf("await", vec![Param::frozen("name", "paid"), Param::frozen("expires", "60")], 0, Type::Any);
        let egress = leaf("egress", vec![], 1, Type::Effect);
        let children = vec![
            r.insert(constant).unwrap(),                                 // 0
            r.insert(secret).unwrap(),                                   // 1
            r.insert(leaf("concat", vec![], 2, Type::Text)).unwrap(),    // 2
            r.insert(request).unwrap(),                                  // 3
            r.insert(body).unwrap(),                                     // 4
            r.insert(egress.clone()).unwrap(),                           // 5
            r.insert(wait).unwrap(),                                     // 6
            r.insert(egress).unwrap(),                                   // 7
        ];
        let edges = vec![e(0, 0, 2, 0), e(1, 0, 2, 1), e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 0, 5, 0), e(5, 0, BOUNDARY, 0), e(6, 0, 7, 0), e(7, 0, BOUNDARY, 1)];
        let flow = Unit {
            body: UnitBody::Composite { children, edges },
            params: vec![],
            inputs: vec![],
            outputs: vec![Port { name: "paid".into(), ty: Type::Effect }, Port { name: "done".into(), ty: Type::Effect }],
        };
        let given = |value: &'static str| (Capability::SecretRead("k".into()), txt(value));
        let limits = Limits::request_run();

        // Sent once, with the first value, and kept with the key it was sent by.
        let (echo, mut host, mut waits) = (Echo::default(), Performed::default(), Delivered::default());
        let first_given = given(first_value);
        let sourced = [(first_given.0.clone(), &first_given.1)];
        let first = run_rounds(&flow, &[], &sourced, &r, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut waits, &[], &[], &ByName("k", first_value));
        assert_eq!(first.waiting.len(), 1, "it waits");
        assert_eq!(*echo.0.lock().unwrap(), vec![format!("https://api.example.com/pay/{first_value}")]);
        assert!(first.rounds.iter().flat_map(|r| &r.exchanges).all(|x| x.key.is_some()), "each exchange keeps the key it was sent by");

        // Gone on with the secret set to another value: answered from the record, not sent again.
        waits.0.insert("paid".into(), txt("ok"));
        let second_given = given(second_value);
        let sourced = [(second_given.0.clone(), &second_given.1)];
        let resumed = run_rounds(&flow, &[], &sourced, &r, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut waits, &first.rounds, &[], &ByName("k", second_value));
        assert!(resumed.waiting.is_empty() && resumed.error.is_none(), "{:?}", resumed.error);
        assert_eq!(echo.0.lock().unwrap().len(), 1, "the request isn't sent a second time: {:?}", echo.0.lock().unwrap());
        assert!(resumed.rounds.is_empty(), "nothing new was sent");
        assert_eq!(host.0, vec![(Capability::NetworkEgress, txt(&format!("/pay/{first_value}"))), (Capability::NetworkEgress, txt("ok"))], "it goes on with what the request was answered");

        // Asked again the same byte for byte, though its key now says another request (the
        // value it holds is no longer the secret's, set anew meanwhile): answered from the record
        // all the same, by the request as it was sent.
        let same = Echo::default();
        let first_sourced = [(first_given.0.clone(), &first_given.1)];
        let again_same = run_rounds(&flow, &[], &first_sourced, &r, &mut Performed::default(), &same, &limits, &mut holon_core::NoObserver, &mut waits, &first.rounds, &[], &ByName("k", second_value));
        assert!(same.0.lock().unwrap().is_empty() && again_same.rounds.is_empty(), "the same bytes aren't sent again: {:?}", same.0.lock().unwrap());

        // Asked by the whole request instead, it is sent again: what this test is about.
        let again = Echo::default();
        run_rounds(&flow, &[], &sourced, &r, &mut Performed::default(), &again, &limits, &mut holon_core::NoObserver, &mut waits, &first.rounds, &[], &Whole);
        assert_eq!(*again.0.lock().unwrap(), vec![format!("https://api.example.com/pay/{second_value}")]);

        // One key for two requests that differ only in the secret's value; another for any other change.
        let asked = |path: String| record(&[("method", txt("POST")), ("url", txt(&format!("https://api.example.com{path}")))]);
        let key = |value: &'static str, path: String| ByName("k", value).key(&asked(path));
        assert_eq!(key(first_value, format!("/pay/{first_value}")), key(second_value, format!("/pay/{second_value}")));
        assert_ne!(key(first_value, format!("/pay/{first_value}")), key(second_value, format!("/refund/{second_value}")));
    }

    /// Guards: every node a round evaluates is a step, counted afresh each round: the least
    /// `max_steps` the two-round flow finishes with is its last round's 8 nodes, not the two
    /// rounds' sum; one fewer fails it with `StepBudget`, performing nothing.
    /// Why: a node outside any function is a step too. Composites can share a child, so a unit
    /// of few nodes can evaluate a great many; and a round only grows, so counting per round is
    /// what `holon verify`, evaluating once with every answer, counts again.
    /// If it fails: `Asking::step` (or `take_steps`) isn't the round's budget, the budget isn't
    /// made afresh each round, or `run_rounds` doesn't read `exhausted` after the round.
    #[test]
    fn every_node_a_round_evaluates_is_a_step_counted_per_round() {
        let mut r = MapResolver::new();
        let flow = chained(&mut r);
        let run = |max_steps: u64| {
            let (echo, mut host) = (Echo::default(), Performed::default());
            let limits = Limits { max_steps, ..Limits::request_run() };
            let out = run_rounds(&flow, &[], &[], &r, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
            (out, host.0)
        };
        let least = (1..100).find(|&m| run(m).0.error.is_none()).expect("it finishes");
        assert_eq!(least, 8, "the last round's nodes, each a step");
        let (out, performed) = run(least - 1);
        assert_eq!(out.error, Some(RunError::StepBudget { max: least - 1 }));
        assert_eq!(out.outputs, vec![None]);
        assert!(performed.is_empty(), "nothing performed");
        assert!(out.error.unwrap().message().starts_with(STEP_BUDGET));
    }

    /// `chained`, its first answer's body passed through a module on the way to the second
    /// request: the module runs in the second round and again in the third.
    fn chained_through_a_module(r: &mut MapResolver) -> Unit {
        let mut flow = chained(r);
        let module = Unit {
            body: UnitBody::Module { bytes: b"passes its input on".to_vec() },
            params: vec![Param::frozen("fuel", "100")],
            inputs: vec![Port { name: "in".into(), ty: Type::Any }],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        };
        let UnitBody::Composite { children, edges } = &mut flow.body else { unreachable!() };
        children.push(r.insert(module).unwrap()); // 8
        let i = edges.iter().position(|x| *x == e(2, 0, 4, 0)).unwrap();
        edges.splice(i..=i, [e(2, 0, 8, 0), e(8, 0, 4, 0)]);
        flow
    }

    /// Runs modules by passing their input on, burning `cost` a call (all it is given if that's
    /// less, out of fuel), and counts its calls.
    struct Burning<'a>(&'a MapResolver, u64, std::cell::Cell<usize>);
    impl Resolver for Burning<'_> {
        fn resolve(&self, hash: &Hash) -> Option<&Unit> {
            self.0.resolve(hash)
        }
        fn run_module(&self, _bytes: &[u8], limits: &holon_core::ModuleLimits, inputs: &[Option<Value>]) -> holon_core::ModuleRun {
            self.2.set(self.2.get() + 1);
            match limits.fuel < self.1 {
                true => holon_core::ModuleRun { outputs: Err(holon_core::ModuleFailed::new("fuel", "out of fuel")), burned: limits.fuel, out_of_fuel: true },
                false => holon_core::ModuleRun { outputs: Ok(vec![inputs[0].clone()]), burned: self.1, out_of_fuel: false },
            }
        }
    }

    /// Runs modules by passing their input on, and keeps a mebibyte of its own at each call: what
    /// a round that calls one holds.
    struct Keeping<'a>(&'a MapResolver, std::cell::RefCell<Vec<Vec<u8>>>);
    const KEEPS: usize = 1 << 20;
    impl Resolver for Keeping<'_> {
        fn resolve(&self, hash: &Hash) -> Option<&Unit> {
            self.0.resolve(hash)
        }
        fn run_module(&self, _bytes: &[u8], _limits: &holon_core::ModuleLimits, inputs: &[Option<Value>]) -> holon_core::ModuleRun {
            self.1.borrow_mut().push(vec![1; KEEPS]);
            holon_core::ModuleRun { outputs: Ok(vec![inputs[0].clone()]), burned: 0, out_of_fuel: false }
        }
    }

    /// Guards: what a round holds is held to the limits' `max_memory`, counted afresh each
    /// round: the flow whose module keeps a mebibyte in each of two rounds finishes within one
    /// and a half a round, though it holds two by its end; within half of one it fails with
    /// `MemoryBudget`, performing nothing. Within a `map`, the round stops at the item past it,
    /// not at the map's end: the module mapped over 32 items is called twice.
    /// Why: a round past its memory must fail the run, not answer from what it computed before
    /// it was stopped; and each round starts from what the rounds before it left, so counting
    /// from the run's start would fail a run whose rounds are each within it. A map takes its
    /// steps a batch at a time: looked at only between batches, a round's memory could go past
    /// its grant 256 items' worth.
    /// If it fails: `Asking`'s budget isn't held to `max_memory` (`with_memory`), isn't made
    /// afresh each round, or `run_rounds` doesn't read `out_of_memory` after the round; on the
    /// map, `Asking` doesn't say what its budget may hold (`Observer::held_at_most`), so `Asks`
    /// doesn't look at each item.
    #[test]
    fn what_a_round_holds_is_held_to_max_memory_afresh_each_round() {
        let mut r = MapResolver::new();
        let flow = chained_through_a_module(&mut r);
        // The same module, mapped over a list.
        let module = Unit { body: UnitBody::Module { bytes: b"passes its input on".to_vec() }, params: vec![Param::frozen("fuel", "100")], ..leaf("module", vec![], 1, Type::Any) };
        let module = r.insert(module).unwrap();
        let map = r.insert(Unit { params: vec![Param::frozen("fn", module.iter().map(|b| format!("{b:02x}")).collect::<String>())], ..leaf("map", vec![], 1, Type::list_any()) }).unwrap();
        let mapped = Unit {
            body: UnitBody::Composite { children: vec![map], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "xs".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let engine = Keeping(&r, std::cell::RefCell::new(Vec::new()));
        let run_on = |flow: &Unit, inputs: &[Option<Value>], max_memory: u64| {
            engine.1.borrow_mut().clear();
            let (echo, mut host) = (Echo::default(), Performed::default());
            let limits = Limits { max_memory, ..Limits::request_run() };
            let out = run_rounds(flow, inputs, &[], &engine, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
            (out, host.0)
        };
        let run = |max_memory: u64| run_on(&flow, &[], max_memory);
        let (out, performed) = run(KEEPS as u64 * 3 / 2);
        assert_eq!(out.error, None, "a round's memory is enough");
        assert_eq!(engine.1.borrow().len(), 2, "the module kept a mebibyte in each of two rounds");
        assert_eq!(performed, vec![(Capability::NetworkEgress, txt("/first/next"))]);
        let (out, performed) = run(KEEPS as u64 / 2);
        assert_eq!(out.error, Some(RunError::MemoryBudget { max: KEEPS as u64 / 2 }));
        assert_eq!(out.outputs, vec![None]);
        assert!(performed.is_empty(), "nothing performed");
        let message = out.error.unwrap().message();
        assert!(message.starts_with(STEP_BUDGET) && message.contains("max_memory"), "{message}");

        let items = Some(Value::List(vec![txt("x"); 32]));
        let (out, _) = run_on(&mapped, std::slice::from_ref(&items), KEEPS as u64 * 3 / 2);
        assert_eq!(out.error, Some(RunError::MemoryBudget { max: KEEPS as u64 * 3 / 2 }));
        assert_eq!(engine.1.borrow().len(), 2, "the map stopped at the item past the round's memory");
        let (out, _) = run_on(&mapped, &[items], KEEPS as u64 * 64);
        assert_eq!((out.error, engine.1.borrow().len()), (None, 32), "within it, every item");
    }

    /// Guards: a round's module calls draw on fuel of its own, the limits' `max_fuel`, afresh
    /// each round: the flow whose module runs once in each of two rounds finishes on one call's
    /// fuel, not two; an instruction less fails it with `FuelBudget`, performing nothing.
    /// Why: per round is what `holon verify`, evaluating once with every answer, burns again; and
    /// a round past its fuel must fail the run, not leave a node absent and answer as if it
    /// had computed.
    /// If it fails: `Asking::take_fuel` (or `give_back_fuel`) isn't the round's budget, the budget
    /// isn't made afresh with `max_fuel`, or `run_rounds` doesn't read `out_of_fuel`.
    #[test]
    fn every_module_call_a_round_makes_burns_that_rounds_fuel() {
        const COST: u64 = 40;
        let mut r = MapResolver::new();
        let flow = chained_through_a_module(&mut r);
        let engine = Burning(&r, COST, std::cell::Cell::new(0));
        let run = |max_fuel: u64| {
            let (echo, mut host) = (Echo::default(), Performed::default());
            let limits = Limits { max_fuel, ..Limits::request_run() };
            let out = run_rounds(&flow, &[], &[], &engine, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
            (out, host.0)
        };
        let (out, performed) = run(COST);
        assert_eq!(out.error, None, "one call's fuel a round is enough");
        assert_eq!(engine.2.replace(0), 2, "the module ran in two rounds");
        assert_eq!(performed, vec![(Capability::NetworkEgress, txt("/first/next"))]);
        let (out, performed) = run(COST - 1);
        assert_eq!(out.error, Some(RunError::FuelBudget { max: COST - 1 }));
        assert_eq!(out.outputs, vec![None]);
        assert!(performed.is_empty(), "nothing performed");
        let message = out.error.unwrap().message();
        assert!(message.starts_with(STEP_BUDGET) && message.contains("max_fuel"), "{message}");
    }

    /// Every step a round took, entered, given and left, in order, its round said: what a run
    /// made to stop again where its stops say is held to.
    #[derive(Default)]
    struct Told(Vec<String>);
    impl Observer for Told {
        fn round(&mut self, n: usize) {
            self.0.push(format!("round {n}"));
        }
        fn enter(&mut self, path: &[u32]) {
            self.0.push(format!("enter {path:?}"));
        }
        fn produced(&mut self, path: &[u32], outputs: &[Slot]) {
            self.0.push(format!("gave {path:?} {:?}", outputs.iter().map(|o| o.value().cloned()).collect::<Vec<_>>()));
        }
        fn failed(&mut self, path: &[u32], reason: &str) {
            self.0.push(format!("failed {path:?} {reason}"));
        }
        fn leave(&mut self, path: &[u32]) {
            self.0.push(format!("leave {path:?}"));
        }
    }

    /// **Guards:** a run a limit stopped, run again with a check's limits (the ceilings, no time
    /// or count of requests) and made to stop where its stops say (`run_rounds_stopping`), takes
    /// the same steps, each giving the same, makes the same calls, fails with the same error and
    /// says the same stops: its steps run out at each place they can (every `max_steps` short of
    /// what it takes, inside a map's items too), its fuel at each call (`max_fuel` short of each,
    /// and none left for the next), its memory at each item of a map, its requests before a
    /// round's calls, and its time made to run out where its steps did, before a round's calls
    /// and after them.
    ///
    /// **Why:** a run's record says where it stopped, and `holon verify` makes it stop there
    /// again, counting none of its steps, fuel, bytes or time, so a record checks the same
    /// whichever Holon reads it (owner 2026-12-26: "reading runs should not actually depend on a
    /// holon version", "Yes, in stage 3"). Before, a check ran a stopped run on with its own
    /// limits, further than it went, and could hold its record only to saying less.
    ///
    /// **If it fails:** the place a limit ran out at isn't the last step before it did
    /// (`Asking::here`, `passed`; the calls before it, `js_calls`), the stop isn't made there
    /// (`Asking::make_stops`), a batch of steps taken where a function is applied to each item
    /// carries the run past it (`one_at_a_time`), or a stop between rounds (`StopAt::BeforeCalls`,
    /// `AfterCalls`) isn't made where the server's is.
    #[test]
    fn a_run_made_to_stop_where_its_stops_say_does_what_it_did() {
        // What a check holds a run to: as `holon verify`'s limits (`verify::rerun_limits`).
        let check = Limits { run_budget: Duration::from_secs(3600), max_requests: usize::MAX, ..Limits::ceilings() };
        type Ran = (RunOutcome, Vec<String>);
        let calls = |o: &RunOutcome| o.rounds.iter().map(|r| r.exchanges.iter().map(|x| (x.path.clone(), x.request.clone(), x.response.clone())).collect::<Vec<_>>()).collect::<Vec<_>>();
        let same = |what: &str, stopped: &Ran, again: &Ran| {
            assert!(stopped.0.error.as_ref().is_some_and(RunError::is_limit), "{what}: stopped by a limit: {:?}", stopped.0.error);
            assert!(!stopped.0.stops.is_empty() && stopped.0.stops.iter().filter(|s| s.max.is_some()).count() == 1, "{what}: its stops, one its error's: {:?}", stopped.0.stops);
            assert_eq!(again.0.error, stopped.0.error, "{what}: its error");
            assert_eq!(again.0.stops, stopped.0.stops, "{what}: where it stopped");
            assert_eq!(again.0.outputs, stopped.0.outputs, "{what}: its outputs");
            assert_eq!(calls(&again.0), calls(&stopped.0), "{what}: its calls");
            assert_eq!(again.1, stopped.1, "{what}: its steps");
        };
        let mut r = MapResolver::new();
        let requests = chained(&mut r);
        let through = chained_through_a_module(&mut r);
        // A module mapped over a list: a function applied to each item tells of no step inside it.
        let module = Unit { body: UnitBody::Module { bytes: b"passes its input on".to_vec() }, params: vec![Param::frozen("fuel", "100")], ..leaf("module", vec![], 1, Type::Any) };
        let module = r.insert(module).unwrap();
        let map = r.insert(Unit { params: vec![Param::frozen("fn", module.iter().map(|b| format!("{b:02x}")).collect::<String>())], ..leaf("map", vec![], 1, Type::list_any()) }).unwrap();
        let mapped = Unit {
            body: UnitBody::Composite { children: vec![map], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "xs".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let items = [Some(Value::List((0..32).map(|i| Value::Number(i as f64)).collect()))];

        // Its steps, wherever they run out: the requests' flow at each of its places, a round's
        // first included, and the map at each of its items.
        let on = |flow: &Unit, inputs: &[Option<Value>], resolver: &MapResolver, limits: &Limits, stops: &[Stop]| -> Ran {
            let (echo, mut host, mut told) = (Echo::default(), Performed::default(), Told::default());
            let out = run_rounds_stopping(flow, inputs, &[], resolver, &mut host, &echo, limits, &mut told, &mut NoWaits, &[], &[], &Whole, stops);
            assert!(out.error.is_some() || host.0.is_empty() || stops.is_empty(), "a run made to stop performed");
            (out, told.0)
        };
        let mut stopped_at = std::collections::BTreeMap::new();
        for (name, flow, inputs) in [("the requests' flow", &requests, &[][..]), ("the map", &mapped, &items[..])] {
            let mut places = 0;
            for max_steps in 0.. {
                let stopped = on(flow, inputs, &r, &Limits { max_steps, ..Limits::request_run() }, &[]);
                if stopped.0.error.is_none() {
                    break;
                }
                let again = on(flow, inputs, &r, &check, &stopped.0.stops);
                same(&format!("{name}, its steps at {max_steps}"), &stopped, &again);
                places += 1;
                stopped_at.entry(name).or_insert_with(Vec::new).push(stopped.0.stops.clone());
                // Its time, made to run out where its steps did.
                let timed: Vec<Stop> = stopped.0.stops.iter().map(|s| Stop { limit: Limit::Time, max: s.max.map(|_| 25_000), ..s.clone() }).collect();
                let again = on(flow, inputs, &r, &check, &timed);
                assert_eq!(again.0.error, Some(RunError::TimeBudget { budget: Duration::from_secs(25) }), "{name}: its time at {max_steps}'s place");
                assert_eq!((&again.0.stops, &again.1), (&timed, &stopped.1), "{name}: its time at {max_steps}'s place");
            }
            assert!(places > 5, "{name}: stopped at {places} places");
        }
        // Inside the map, its steps ran out with no step told after the map's own: at each item
        // all the same (the map gave nothing, and no step told inside it), not at its first.
        assert!(stopped_at["the map"].iter().filter(|s| matches!(&s[0].at, StopAt::Step { after: Some(p), left: false, .. } if p == &vec![0])).count() > 2, "{:?}", stopped_at["the map"]);

        // Its steps, inside a map whose function reads a collection at each item: made to run out
        // again only once it has read all its record says it read, and read nothing past that.
        #[derive(Default)]
        struct Reads {
            kept: Vec<(Vec<u32>, Value, Option<Value>)>,
            asked: Vec<bool>,
            again: bool,
            past: usize,
        }
        impl Waits for Reads {
            fn event(&self, _: &str) -> Option<Value> {
                None
            }
            fn token(&mut self, name: &str) -> String {
                name.to_string()
            }
            fn read(&mut self, path: &[u32], request: &Value) -> Result<Option<Value>, String> {
                if !self.again {
                    let answer = Some(Value::Number(self.kept.len() as f64));
                    self.kept.push((path.to_vec(), request.clone(), answer.clone()));
                    return Ok(answer);
                }
                match self.kept.iter().position(|(p, r, _)| p == path && r == request) {
                    Some(at) => {
                        self.asked[at] = true;
                        Ok(self.kept[at].2.clone())
                    }
                    None => {
                        self.past += 1;
                        Ok(None)
                    }
                }
            }
            fn all_made(&self) -> bool {
                !self.again || !self.asked.contains(&false)
            }
        }
        let get = r.insert(leaf("collection_get", vec![Param::frozen("collection", "prices")], 1, Type::Any)).unwrap();
        let price = r
            .insert(Unit {
                body: UnitBody::Composite { children: vec![get], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
                params: vec![],
                inputs: vec![Port { name: "key".into(), ty: Type::Any }],
                outputs: vec![Port { name: "price".into(), ty: Type::Any }],
            })
            .unwrap();
        let map = r.insert(Unit { params: vec![Param::frozen("fn", price.iter().map(|b| format!("{b:02x}")).collect::<String>())], ..leaf("map", vec![], 1, Type::list_any()) }).unwrap();
        let priced = Unit {
            body: UnitBody::Composite { children: vec![map], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "keys".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let keys = [Some(Value::List((0..32).map(|i| txt(&format!("k{i}"))).collect()))];
        let read_on = |limits: &Limits, stops: &[Stop], reads: &mut Reads| -> Ran {
            let (echo, mut host, mut told) = (Echo::default(), Performed::default(), Told::default());
            let out = run_rounds_stopping(&priced, &keys, &[], &r, &mut host, &echo, limits, &mut told, reads, &[], &[], &Whole, stops);
            (out, told.0)
        };
        let mut every = Reads::default();
        let all = read_on(&Limits::request_run(), &[], &mut every);
        assert!(all.0.error.is_none(), "{:?}", all.0.error);
        assert_eq!(every.kept.len(), 32, "{:?} {:?}", all.0.outputs, all.1);
        let mut counts = std::collections::BTreeSet::new();
        for max_steps in 0.. {
            let mut reads = Reads::default();
            let stopped = read_on(&Limits { max_steps, ..Limits::request_run() }, &[], &mut reads);
            if stopped.0.error.is_none() {
                break;
            }
            let read = reads.kept.len();
            reads.asked = vec![false; read];
            reads.again = true;
            let again = read_on(&check, &stopped.0.stops, &mut reads);
            same(&format!("the map's reads, its steps at {max_steps}"), &stopped, &again);
            assert_eq!((reads.asked.contains(&false), reads.past), (false, 0), "the map's reads, its steps at {max_steps}: read {read}, again all of them and none past");
            counts.insert(read);
        }
        assert!(counts.len() > 8, "the map's reads stopped after {counts:?} reads");

        // Its fuel at each call, and with none left for the next.
        for (name, flow, inputs, calls_made, places) in [("the module between requests", &through, &[][..], 2u64, 1), ("the mapped module", &mapped, &items[..], 32, 8)] {
            const COST: u64 = 40;
            let engine = Burning(&r, COST, std::cell::Cell::new(0));
            let on = |limits: &Limits, stops: &[Stop]| -> Ran {
                let (echo, mut host, mut told) = (Echo::default(), Performed::default(), Told::default());
                let out = run_rounds_stopping(flow, inputs, &[], &engine, &mut host, &echo, limits, &mut told, &mut NoWaits, &[], &[], &Whole, stops);
                (out, told.0)
            };
            let mut calls_stopped = std::collections::BTreeSet::new();
            for max_fuel in (0..COST * calls_made + COST).step_by(7).chain((1..=calls_made).map(|k| k * COST)) {
                let stopped = on(&Limits { max_fuel, ..Limits::request_run() }, &[]);
                if stopped.0.error.is_none() {
                    continue;
                }
                let again = on(&check, &stopped.0.stops);
                same(&format!("{name}, its fuel at {max_fuel}"), &stopped, &again);
                if let Some(StopAt::Step { js_calls: n, .. }) = stopped.0.stops.first().map(|s| &s.at) {
                    calls_stopped.insert(*n);
                }
            }
            // A round's fuel is its own: the module between requests, one call a round, runs out
            // only at its round's first; the mapped one at many of its 32.
            assert!(calls_stopped.len() >= places && (places > 1 || calls_stopped == [0].into()), "{name}: ran out at calls {calls_stopped:?}");
        }

        // Two limits inside one leaf: fuel at a call of the mapped module, then its steps, or its
        // memory, at a later item. The module tells of no step, so both ran out past the map's
        // entering: told apart by their calls. And its time, made to run out where the steps did,
        // after the fuel.
        const COST: u64 = 40;
        struct Both<'a>(&'a MapResolver, std::cell::RefCell<Vec<Vec<u8>>>);
        impl Resolver for Both<'_> {
            fn resolve(&self, hash: &Hash) -> Option<&Unit> {
                self.0.resolve(hash)
            }
            // Keeps a mebibyte at each call it is given fuel for, and burns `COST`, all it is
            // given if that's less.
            fn run_module(&self, _bytes: &[u8], limits: &holon_core::ModuleLimits, inputs: &[Option<Value>]) -> holon_core::ModuleRun {
                self.1.borrow_mut().push(vec![1; KEEPS]);
                match limits.fuel < COST {
                    true => holon_core::ModuleRun { outputs: Err(holon_core::ModuleFailed::new("fuel", "out of fuel")), burned: limits.fuel, out_of_fuel: true },
                    false => holon_core::ModuleRun { outputs: Ok(vec![inputs[0].clone()]), burned: COST, out_of_fuel: false },
                }
            }
        }
        let engine = Both(&r, std::cell::RefCell::new(Vec::new()));
        let both = |limits: &Limits, stops: &[Stop]| -> Ran {
            engine.1.borrow_mut().clear();
            let (echo, mut host, mut told) = (Echo::default(), Performed::default(), Told::default());
            let out = run_rounds_stopping(&mapped, &items, &[], &engine, &mut host, &echo, limits, &mut told, &mut NoWaits, &[], &[], &Whole, stops);
            (out, told.0)
        };
        let (mut later, mut kinds) = (0, std::collections::BTreeSet::new());
        for short_at in 1..=8u64 {
            let max_fuel = COST * (short_at - 1) + COST / 2;
            let mut grids: Vec<Limits> = (0..120).map(|max_steps| Limits { max_fuel, max_steps, ..Limits::request_run() }).collect();
            grids.extend((0..40).map(|halves| Limits { max_fuel, max_memory: halves * KEEPS as u64 / 2, ..Limits::request_run() }));
            for limits in grids {
                let stopped = both(&limits, &[]);
                let [fuel, then] = stopped.0.stops.as_slice() else { continue };
                if fuel.limit != Limit::Fuel {
                    continue;
                }
                let (StopAt::Step { after: a, js_calls: f, .. }, StopAt::Step { after: b, js_calls: t, .. }) = (&fuel.at, &then.at) else { panic!("{:?}", stopped.0.stops) };
                assert_eq!(a, b, "both past the map's entering");
                let again = both(&check, &stopped.0.stops);
                same(&format!("fuel at call {short_at}, then its {}", then.limit.name()), &stopped, &again);
                kinds.insert(then.limit.name());
                if *t > f + 1 {
                    later += 1;
                    if then.limit == Limit::Steps {
                        let timed = vec![fuel.clone(), Stop { limit: Limit::Time, max: then.max.map(|_| 25_000), ..then.clone() }];
                        let again = both(&check, &timed);
                        assert_eq!((&again.0.stops, &again.1), (&timed, &stopped.1), "fuel at call {short_at}, then its time where its steps ran out");
                    }
                }
            }
        }
        assert!(later > 20 && kinds == ["max_memory", "max_steps"].into(), "fuel, then another limit at a later item: {later}, {kinds:?}");

        // Its memory at each item of the map: each call keeps a mebibyte.
        let engine = Keeping(&r, std::cell::RefCell::new(Vec::new()));
        let kept = |limits: &Limits, stops: &[Stop]| -> Ran {
            engine.1.borrow_mut().clear();
            let (echo, mut host, mut told) = (Echo::default(), Performed::default(), Told::default());
            let out = run_rounds_stopping(&mapped, &items, &[], &engine, &mut host, &echo, limits, &mut told, &mut NoWaits, &[], &[], &Whole, stops);
            (out, told.0)
        };
        let mut memory_stopped = 0;
        for halves in 0..70 {
            let stopped = kept(&Limits { max_memory: halves * KEEPS as u64 / 2, ..Limits::request_run() }, &[]);
            if !matches!(stopped.0.error, Some(RunError::MemoryBudget { .. })) {
                continue;
            }
            let again = kept(&check, &stopped.0.stops);
            same(&format!("the map, its memory at {halves} halves of a mebibyte"), &stopped, &again);
            memory_stopped += 1;
        }
        assert!(memory_stopped > 10, "the map stopped for its memory {memory_stopped} times");

        // Its requests, before a round's calls went out; and its time there.
        let stopped = on(&requests, &[], &r, &Limits { max_requests: 1, ..Limits::request_run() }, &[]);
        assert!(matches!(stopped.0.stops.as_slice(), [Stop { limit: Limit::Requests, at: StopAt::BeforeCalls, max: Some(1), .. }]), "{:?}", stopped.0.stops);
        let again = on(&requests, &[], &r, &check, &stopped.0.stops);
        same("its requests", &stopped, &again);
        let timed = vec![Stop { limit: Limit::Time, max: Some(25_000), ..stopped.0.stops[0].clone() }];
        let again = on(&requests, &[], &r, &check, &timed);
        assert_eq!((again.0.error, &again.0.stops, &again.1), (Some(RunError::TimeBudget { budget: Duration::from_secs(25) }), &timed, &stopped.1), "its time before a round's calls");

        // Its time, after a round's calls were answered: the server's, and made so again.
        struct Slow;
        impl Performer for Slow {
            fn perform(&self, _: &Value, limits: &Limits) -> Value {
                std::thread::sleep(Duration::from_millis(30).min(limits.request_timeout));
                record(&[("status", Value::Number(200.0)), ("body", txt("/x"))])
            }
        }
        let slow = |limits: &Limits, stops: &[Stop]| -> Ran {
            let (mut host, mut told) = (Performed::default(), Told::default());
            let out = run_rounds_stopping(&requests, &[], &[], &r, &mut host, &Slow, limits, &mut told, &mut NoWaits, &[], &[], &Whole, stops);
            (out, told.0)
        };
        let stopped = slow(&Limits { run_budget: Duration::from_millis(20), ..Limits::request_run() }, &[]);
        assert!(matches!(stopped.0.stops.as_slice(), [Stop { limit: Limit::Time, round: 0, at: StopAt::AfterCalls, max: Some(20) }]), "{:?}", stopped.0.stops);
        same("its time after a round's calls", &stopped, &slow(&check, &stopped.0.stops));
    }

    #[test]
    fn the_request_budget_fails_the_run_and_performs_nothing() {
        let mut r = MapResolver::new();
        let flow = chained(&mut r);
        let (echo, mut host) = (Echo::default(), Performed::default());
        let limits = Limits { max_requests: 1, ..Limits::request_run() };
        let out = run_rounds(&flow, &[], &[], &r, &mut host, &echo, &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        assert_eq!(out.error, Some(RunError::RequestBudget { max: 1 }));
        assert_eq!(out.outputs, vec![None]);
        assert!(host.0.is_empty(), "nothing performed");
        assert_eq!(echo.0.lock().unwrap().len(), 1, "the first request went out; the second never did");
    }

    #[test]
    fn the_time_budget_fails_the_run() {
        struct Slow;
        impl Performer for Slow {
            fn perform(&self, _: &Value, limits: &Limits) -> Value {
                std::thread::sleep(Duration::from_millis(30).min(limits.request_timeout));
                record(&[("status", Value::Number(200.0)), ("body", txt("/x"))])
            }
        }
        let mut r = MapResolver::new();
        let flow = chained(&mut r);
        let mut host = Performed::default();
        let limits = Limits { run_budget: Duration::from_millis(20), ..Limits::request_run() };
        let out = run_rounds(&flow, &[], &[], &r, &mut host, &Slow, &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        assert_eq!(out.error, Some(RunError::TimeBudget { budget: Duration::from_millis(20) }));
        assert!(host.0.is_empty());
    }

    /// **Guards:** a try after the first sends no call from a node an earlier try called out
    /// from, unless the record answers it (R115): the run fails, held back, nothing sent. By
    /// node, item numbers out: a list that grew at its end or its front between the tries is held
    /// back too. A node no earlier try called from sends; so does an earlier part's (`prior`
    /// without `tried`: a resumed run, not a retry).
    ///
    /// **Why:** a run tried again because what it read changed sent its call again with the new
    /// contents (a price read as 5, then as 7): the far side was asked twice, each time to act.
    ///
    /// **If it fails:** the row names the case; `run_rounds` doesn't hold back by
    /// `holon_core::node_path`, or holds back where nothing was sent before.
    #[test]
    fn a_try_after_the_first_sends_no_second_call_from_a_node() {
        let mut r = MapResolver::new();
        let port = |name: &str| Port { name: name.into(), ty: Type::Any };
        let request = r.insert(leaf("http_request", vec![Param::frozen("method", "GET"), Param::frozen("host", "api.example.com")], 3, Type::Record)).unwrap();
        let body = r.insert(leaf("field", vec![Param::frozen("name", "body"), Param::frozen("missing", "fail")], 1, Type::Any)).unwrap();
        // fetch(path) = request(path).body; the flow maps it over a list at [0] and calls once at [1].
        let fetch = Unit { body: UnitBody::Composite { children: vec![request, body], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, 1, 0), e(1, 0, BOUNDARY, 0)] }, params: vec![], inputs: vec![port("path")], outputs: vec![port("out")] };
        let fetch = r.insert(fetch).unwrap();
        let each = r.insert(Unit { body: UnitBody::Primitive { name: "map".into() }, params: vec![Param::frozen("fn", holon_core::hex(fetch))], inputs: vec![Port { name: "list".into(), ty: Type::list_any() }], outputs: vec![port("out")] }).unwrap();
        let flow = Unit {
            body: UnitBody::Composite { children: vec![each, request, body], edges: vec![e(BOUNDARY, 0, 0, 0), e(BOUNDARY, 1, 1, 0), e(1, 0, 2, 0), e(0, 0, BOUNDARY, 0), e(2, 0, BOUNDARY, 1)] },
            params: vec![],
            inputs: vec![port("paths"), port("path")],
            outputs: vec![port("all"), port("one")],
        };
        let inputs = |paths: &[&str], one: &str| vec![Some(Value::List(paths.iter().map(|p| txt(p)).collect())), Some(txt(one))];
        let run = |inputs: &[Option<Value>], prior: &[Round], tried: &[Round]| {
            let echo = Echo::default();
            let out = run_rounds(&flow, inputs, &[], &r, &mut Performed::default(), &echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, prior, tried, &Whole);
            let asked = echo.0.into_inner().unwrap().iter().map(|u| u.trim_start_matches("https://api.example.com").to_string()).collect::<Vec<_>>();
            (out, asked)
        };
        let (first, asked) = run(&inputs(&["/a", "/b"], "/x"), &[], &[]);
        assert_eq!((first.error.as_ref(), asked.len()), (None, 3), "the first try sends each");
        let tried = first.rounds.as_slice();
        let held = |node: Vec<u32>| Some(RunError::HeldBack { node });
        // (what changed, the inputs, whether the rounds are this part's earlier tries, the error, what is sent)
        type Row<'a> = (&'a str, Vec<Option<Value>>, bool, Option<RunError>, Vec<&'a str>);
        let rows: [Row; 6] = [
            ("nothing: each call answered from the record", inputs(&["/a", "/b"], "/x"), true, None, vec![]),
            ("the one call's request, at [1]", inputs(&["/a", "/b"], "/y"), true, held(vec![1]), vec![]),
            ("the list grew at its end: a call at [0, 0] no try sent", inputs(&["/a", "/b", "/c"], "/x"), true, held(vec![0, 0]), vec![]),
            ("the list grew at its front: each item's call moved", inputs(&["/z", "/a", "/b"], "/x"), true, held(vec![0, 0]), vec![]),
            ("an earlier part's call, not an earlier try's", inputs(&["/a", "/b"], "/y"), false, None, vec!["/y"]),
            ("the list shrank: what is left answered from the record", vec![Some(Value::List(vec![txt("/a")])), Some(txt("/x"))], true, None, vec![]),
        ];
        for (why, inputs, retry, error, sends) in rows {
            let (out, asked) = run(&inputs, tried, if retry { tried } else { &[] });
            assert_eq!((out.error, asked), (error, sends.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{why}");
        }
        // A node the first try never called out from: its list empty then.
        let (empty, _) = run(&inputs(&[], "/x"), &[], &[]);
        let (out, asked) = run(&inputs(&["/a"], "/x"), &empty.rounds, &empty.rounds);
        assert_eq!((out.error, asked), (None, vec!["/a".to_string()]), "a node no earlier try called from sends");
        assert!(RunError::HeldBack { node: vec![0, 0] }.message().starts_with(HELD_BACK));
    }

    /// **Guards:** a round that sends nothing and computes past the run's time stops at it, with
    /// the time budget's error and nothing performed, though it is within its steps.
    ///
    /// **Why:** the clock was read only after a round that sent requests, so a round that only
    /// computes ran to its steps however long they took: a request computing the square of a
    /// list held a server's thread past its caller's patience and the run's budget alike, and
    /// `holon verify` ran it again for as long.
    ///
    /// **If it fails:** `Asking` doesn't read the clock as the round steps (`late`), or
    /// `run_rounds` doesn't look at it after the round before its steps.
    #[test]
    fn a_round_that_only_computes_stops_at_the_runs_time() {
        let mut r = MapResolver::new();
        // For each item of a list, whether it is in the list: a scan of the list each, n² in all.
        let includes = r.insert(leaf("includes", vec![], 2, Type::Boolean)).unwrap();
        let port = |name: &str| Port { name: name.into(), ty: Type::Any };
        let is_in = Unit {
            body: UnitBody::Composite { children: vec![includes], edges: vec![e(BOUNDARY, 1, 0, 0), e(BOUNDARY, 0, 0, 1), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![port("x"), port("xs")],
            outputs: vec![port("in")],
        };
        let is_in = r.insert(is_in).unwrap();
        let each = Unit {
            body: UnitBody::Primitive { name: "map".into() },
            params: vec![Param::frozen("fn", holon_core::hex(is_in))],
            inputs: vec![Port { name: "list".into(), ty: Type::list_any() }, port("extra0")],
            outputs: vec![port("out")],
        };
        let xs = Value::List((0..20_000).map(|i| Value::Number(f64::from(i))).collect());
        let budget = Duration::from_millis(50);
        let limits = Limits { run_budget: budget, max_steps: holon_core::MAX_STEPS_CEILING, ..Limits::request_run() };
        let mut host = Performed::default();
        let started = Instant::now();
        let out = run_rounds(&each, &[Some(xs.clone()), Some(xs)], &[], &r, &mut host, &Echo::default(), &limits, &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        let took = started.elapsed();
        // The error is a step's own word that it found the time up: a round that only computes
        // and runs its work out ends with none, the clock being read only as it steps. How soon
        // after the budget it stopped isn't held: on a loaded machine anything takes longer.
        assert_eq!(out.error, Some(RunError::TimeBudget { budget }), "stopped for its time, within its steps");
        assert_eq!(out.outputs, vec![None]);
        assert!(out.rounds.is_empty() && host.0.is_empty(), "nothing sent or performed");
        assert!(took >= budget, "stopped at its budget, not before it: {took:?}");
    }

    /// A request inside a mapped function is sent for each item, in one round, each at its own
    /// path (the map's, then the item's index); the next round answers each its own, and a
    /// replay from the record gives the same.
    #[test]
    fn a_request_inside_map_is_sent_and_answered_per_item() {
        let mut r = MapResolver::new();
        let request = r.insert(leaf("http_request", vec![Param::frozen("method", "GET"), Param::frozen("host", "api.example.com")], 3, Type::Record)).unwrap();
        let body = r.insert(leaf("field", vec![Param::frozen("name", "body"), Param::frozen("missing", "fail")], 1, Type::Any)).unwrap();
        // fetch(path) = http_request(path).body
        let fetch = Unit {
            body: UnitBody::Composite { children: vec![request, body], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, 1, 0), e(1, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "path".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        };
        let hfetch = r.insert(fetch).unwrap();
        let map = Unit { params: vec![Param::frozen("fn", hfetch.iter().map(|b| format!("{b:02x}")).collect::<String>())], ..leaf("map", vec![], 1, Type::list_any()) };
        let hmap = r.insert(map).unwrap();
        let flow = Unit {
            body: UnitBody::Composite { children: vec![hmap], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "paths".into(), ty: Type::list_any() }],
            outputs: vec![Port { name: "out".into(), ty: Type::list_any() }],
        };
        let paths = Value::List(vec![txt("/a"), txt("/b")]);
        let echo = Echo::default();
        let out = run_rounds(&flow, &[Some(paths.clone())], &[], &r, &mut Performed::default(), &echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        assert_eq!(out.outputs, vec![Some(Value::List(vec![txt("/a"), txt("/b")]))]);
        assert_eq!(out.rounds.len(), 1, "both items' requests go out in one round");
        assert_eq!(out.rounds[0].exchanges.iter().map(|x| x.path.clone()).collect::<Vec<_>>(), vec![vec![0, 0, 0], vec![0, 1, 0]]);
        // Performed side by side, so in either order.
        let mut sent = echo.0.lock().unwrap().clone();
        sent.sort();
        assert_eq!(sent, ["https://api.example.com/a", "https://api.example.com/b"]);
        let replayed = holon_core::eval_observed(&flow, &[Some(paths)], &r, &mut Recorded::new(&out.rounds)).into_vec();
        assert_eq!(replayed, out.outputs, "a replay answers each item from the record");
    }

    /// `respond if go then http.get(â€¦) else "skipped"`, as `if` lowers:
    /// `coalesce(guard(go, http_request("/json")), "skipped")`, with `node` in the request's place.
    fn branch(r: &mut MapResolver, node: Unit) -> Unit {
        let constant = |v: &str| leaf("const", vec![Param::frozen("value", v), Param::frozen("type", "Text")], 0, Type::Text);
        // The path goes to the node if it takes one (an `await` doesn't).
        let mut edges = if node.inputs.is_empty() { vec![] } else { vec![e(0, 0, 1, 0)] };
        let children = vec![
            r.insert(constant("/json")).unwrap(),                      // 0
            r.insert(node).unwrap(),                                   // 1
            r.insert(leaf("guard", vec![], 2, Type::Any)).unwrap(),    // 2
            r.insert(constant("skipped")).unwrap(),                    // 3
            r.insert(leaf("coalesce", vec![], 2, Type::Any)).unwrap(), // 4
        ];
        edges.extend([e(BOUNDARY, 0, 2, 0), e(1, 0, 2, 1), e(2, 0, 4, 0), e(3, 0, 4, 1), e(4, 0, BOUNDARY, 0)]);
        Unit {
            body: UnitBody::Composite { children, edges },
            params: vec![],
            inputs: vec![Port { name: "go".into(), ty: Type::Boolean }],
            outputs: vec![Port { name: "out".into(), ty: Type::Any }],
        }
    }

    /// The leak lazy choices fix: a request in a branch not taken was sent anyway, and its answer
    /// thrown away. Now it is sent only when its branch is taken.
    #[test]
    fn a_request_in_a_branch_not_taken_is_not_sent() {
        let mut r = MapResolver::new();
        let flow = branch(&mut r, leaf("http_request", vec![Param::frozen("method", "GET"), Param::frozen("host", "api.example.com")], 3, Type::Record));
        let run = |go: bool, echo: &Echo| run_rounds(&flow, &[Some(Value::Boolean(go))], &[], &r, &mut Performed::default(), echo, &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);

        let echo = Echo::default();
        let out = run(false, &echo);
        assert_eq!(out.outputs, vec![Some(txt("skipped"))]);
        assert!(echo.0.lock().unwrap().is_empty(), "nothing sent");
        assert!(out.rounds.is_empty());

        let echo = Echo::default();
        let out = run(true, &echo);
        assert_eq!(out.outputs, vec![Some(record(&[("status", Value::Number(200.0)), ("body", txt("/json"))]))]);
        assert_eq!(*echo.0.lock().unwrap(), vec!["https://api.example.com/json"], "sent once");
    }

    /// An `await` in a branch not taken doesn't park the run: nothing waits on it.
    #[test]
    fn an_await_in_a_branch_not_taken_does_not_park_the_run() {
        let mut r = MapResolver::new();
        let flow = branch(&mut r, leaf("await", vec![Param::frozen("name", "paid"), Param::frozen("expires", "60")], 0, Type::Any));
        let run = |go: bool| run_rounds(&flow, &[Some(Value::Boolean(go))], &[], &r, &mut Performed::default(), &Echo::default(), &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        let out = run(false);
        assert!(out.waiting.is_empty());
        assert_eq!(out.outputs, vec![Some(txt("skipped"))]);
        let out = run(true);
        assert_eq!(out.waiting.iter().map(|w| (w.name.as_str(), w.expires, w.approval.as_deref(), w.shows.as_ref())).collect::<Vec<_>>(), vec![("paid", 60, None, None)]);
        assert_eq!(out.outputs, vec![None], "waiting, not fallen through to the else");
    }

    /// A collection read in a branch not taken isn't made, so it isn't recorded against the run.
    #[test]
    fn a_read_in_a_branch_not_taken_is_not_made() {
        #[derive(Default)]
        struct Reads(Vec<Vec<u32>>);
        impl Waits for Reads {
            fn event(&self, _: &str) -> Option<Value> {
                None
            }
            fn token(&mut self, _: &str) -> String {
                String::new()
            }
            fn read(&mut self, path: &[u32], _: &Value) -> Result<Option<Value>, String> {
                self.0.push(path.to_vec());
                Ok(Some(txt("stored")))
            }
        }
        let mut r = MapResolver::new();
        let flow = branch(&mut r, leaf("collection_get", vec![Param::frozen("collection", "prices")], 1, Type::Any));
        let run = |go: bool, reads: &mut Reads| run_rounds(&flow, &[Some(Value::Boolean(go))], &[], &r, &mut Performed::default(), &Echo::default(), &Limits::request_run(), &mut holon_core::NoObserver, reads, &[], &[], &Whole);
        let mut reads = Reads::default();
        assert_eq!(run(false, &mut reads).outputs, vec![Some(txt("skipped"))]);
        assert!(reads.0.is_empty());
        let mut reads = Reads::default();
        assert_eq!(run(true, &mut reads).outputs, vec![Some(txt("stored"))]);
        assert_eq!(reads.0, vec![vec![1]]);
    }

    #[test]
    fn a_flow_without_requests_is_one_round_like_fire() {
        let mut r = MapResolver::new();
        let egress = r.insert(leaf("egress", vec![], 1, Type::Effect)).unwrap();
        let flow = Unit {
            body: UnitBody::Composite { children: vec![egress], edges: vec![e(BOUNDARY, 0, 0, 0), e(0, 0, BOUNDARY, 0)] },
            params: vec![],
            inputs: vec![Port { name: "in".into(), ty: Type::Text }],
            outputs: vec![Port { name: "out".into(), ty: Type::Effect }],
        };
        let mut host = Performed::default();
        let out = run_rounds(&flow, &[Some(txt("hi"))], &[], &r, &mut host, &Echo::default(), &Limits::request_run(), &mut holon_core::NoObserver, &mut NoWaits, &[], &[], &Whole);
        assert!(out.rounds.is_empty() && out.error.is_none() && out.waiting.is_empty());
        assert_eq!(host.0, vec![(Capability::NetworkEgress, txt("hi"))]);
    }

    #[test]
    fn a_rounds_requests_to_one_host_respect_its_concurrency_limit() {
        struct Counting {
            now: Mutex<usize>,
            peak: Mutex<usize>,
        }
        impl Performer for Counting {
            fn perform(&self, _: &Value, _: &Limits) -> Value {
                {
                    let mut n = self.now.lock().unwrap();
                    *n += 1;
                    let mut p = self.peak.lock().unwrap();
                    *p = (*p).max(*n);
                }
                std::thread::sleep(Duration::from_millis(15));
                *self.now.lock().unwrap() -= 1;
                record(&[("status", Value::Number(200.0))])
            }
        }
        let request = |path: &str| {
            record(&[
                ("method", txt("GET")),
                ("url", txt(&format!("https://api.example.com{path}"))),
                ("headers", record(&[])),
                ("body", txt("")),
            ])
        };
        let pending: Vec<(Vec<u32>, Value)> = (0..7).map(|i| (vec![i], request(&format!("/{i}")))).collect();
        let counting = Counting { now: Mutex::new(0), peak: Mutex::new(0) };
        let limits = Limits { per_host_concurrency: 3, ..Limits::request_run() };
        let exchanges = perform_all(pending, &counting, &limits, Instant::now());
        assert_eq!(exchanges.len(), 7);
        assert!(*counting.peak.lock().unwrap() <= 3, "peak {}", counting.peak.lock().unwrap());
        assert_eq!(exchanges.iter().map(|x| x.path[0]).collect::<Vec<_>>(), (0..7).collect::<Vec<_>>());
    }

    /// Calls to one flow's actions change things there: they go one at a time, in the order of the
    /// nodes that ask, however many the host's concurrency allows (docs/L4s/triggers-L4.md §9).
    #[test]
    fn calls_to_one_flow_go_one_at_a_time_in_order() {
        struct Ordered {
            now: Mutex<usize>,
            peak: Mutex<usize>,
            seen: Mutex<Vec<String>>,
        }
        impl Performer for Ordered {
            fn perform(&self, request: &Value, _: &Limits) -> Value {
                let Value::Record(r) = request else { panic!() };
                {
                    let mut n = self.now.lock().unwrap();
                    *n += 1;
                    let mut p = self.peak.lock().unwrap();
                    *p = (*p).max(*n);
                }
                std::thread::sleep(Duration::from_millis(5));
                *self.now.lock().unwrap() -= 1;
                let Some(Value::Text(action)) = r.get("action") else { panic!() };
                self.seen.lock().unwrap().push(action.clone());
                record(&[("answer", Value::Number(1.0))])
            }
        }
        let call = |flow: &str, action: &str| record(&[("flow", txt(flow)), ("action", txt(action)), ("input", record(&[]))]);
        // Asked out of order: the nodes' paths say the order.
        let pending = vec![
            (vec![2], call("billing", "c")),
            (vec![0], call("billing", "a")),
            (vec![1], call("billing", "b")),
        ];
        let performer = Ordered { now: Mutex::new(0), peak: Mutex::new(0), seen: Mutex::new(vec![]) };
        let exchanges = perform_all(pending, &performer, &Limits::request_run(), Instant::now());
        assert_eq!(exchanges.len(), 3);
        assert_eq!(*performer.peak.lock().unwrap(), 1, "one at a time");
        assert_eq!(*performer.seen.lock().unwrap(), ["a", "b", "c"], "in the order of the nodes");
        assert_eq!(host_of(&call("billing", "a")), "flow:billing");
        assert_eq!(host_of(&call("ledger", "a")), "flow:ledger", "a group for each flow");
    }
}
