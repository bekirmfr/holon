//! # Kind — the four-bucket classification of what a unit *is* (P2.1.1)
//!
//! `Kind` answers "does this touch the world, and how?" with the coarsest useful
//! partition: [`Pure`](Kind::Pure), [`Driver`](Kind::Driver),
//! [`State`](Kind::State), [`Sink`](Kind::Sink). It is the entry point of the
//! effect layer (P2) and the seam where the pure core (P1) starts to acknowledge
//! that a *runtime* will eventually run.
//!
//! ## Kind is informative, not identity
//!
//! Kind is a **computed view**, never a stored or hashed field. A primitive's kind
//! follows authoritatively from its name (already in the hash); a composite's kind
//! is *derived* from its children (P2.2.1). There is no `kind` field to set, so
//! laundering an effect into a "pure" label is not *prevented* — it is
//! *inexpressible* (invariant `I8`).
//!
//! ## This table is the trust basis — and it is closed
//!
//! [`kind_of`] is core-resident for **every** leaf, effectful ones included: core
//! *declares* `egress` a [`Sink`](Kind::Sink) without being able to *run* it —
//! execution lives in `holon-host`. That split is sound because the leaf set is
//! **closed and trusted**: the permissionless marketplace ships only *composites*
//! (whose kind derives, no declaration), while new *leaves* (new effects) arrive
//! only as trusted host releases ("syscalls"). So there is no untrusted-author
//! declares-a-leaf's-kind surface to defend.
//!
//! Two boundary invariants keep the core/host split honest. Neither can be
//! exercised until host execution exists (P2.4.1 / P2.6.1), so they are recorded
//! here and tested then:
//!
//! 1. **Disjointness** — a leaf is pure-computable-in-core *xor*
//!    effect-executable-in-host, never both. The names [`crate::primitives`]
//!    computes all classify [`Pure`](Kind::Pure); the names the host executes all
//!    classify non-`Pure`; the two sets do not intersect.
//! 2. **No effect without classification** — every name the host can fire as an
//!    effect classifies non-`Pure` here. An effect the host runs that this table
//!    calls `Pure` *is* the laundering hole; this containment forbids it.

/// What a primitive or composite *is*, with respect to effects.
///
use crate::{Hash, Param, Resolver, Unit, UnitBody};
use std::collections::BTreeSet;

/// The non-`Pure` variants are the three ways purity ends, in increasing
/// commitment: a [`Driver`](Kind::Driver) *reads* the world, a
/// [`State`](Kind::State) cell *remembers* across firings, a [`Sink`](Kind::Sink)
/// *changes* the world irreversibly.
///
/// `PartialOrd`/`Ord` are derived only so [`Kind`] can sit in a `BTreeSet`
/// ([`Effects`]) with deterministic iteration — a content-addressed system must
/// not have order wobble. The resulting order (`Pure < Driver < State < Sink`) is
/// **storage order, not a danger priority**: we deliberately do *not* rank the
/// effect axes against each other.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    /// No effect: the output is a pure function of the inputs. The
    /// empty-capability case — touches nothing outside what it is given.
    Pure,
    /// Sources stimulus from outside the graph (a clock tick, an inbound
    /// request). Reads the world; does not change it.
    Driver,
    /// Retains a value across firings — the one fenced place purity ends. The
    /// donor primitive from which durable effect contracts are composed (P2.6).
    State,
    /// Performs an irreversible consequence on the world (send a mail, write a
    /// file). The committing edge of the system.
    Sink,
}

impl Kind {
    /// `true` for anything other than [`Pure`](Kind::Pure) — i.e. it touches the
    /// world in some way. This is the coarse gate; the capability surface (P2.3)
    /// refines *what* it touches.
    pub fn is_effectful(self) -> bool {
        self != Kind::Pure
    }
}

// ── Capabilities: the fine-grained manifest (the *primary* classification) ────
//
// Capabilities are primary; [`Kind`] is their coarse four-bucket *projection*
// (P2.3.1). Capability is finer than kind on purpose: `Clock` and `SecretAccess`
// both project to `Driver`, but a consent surface must tell "reads the clock" from
// "reads your secrets" — the distinction kind discards and capabilities keep. By
// *derivable ⟹ derived*, kind is computed from capabilities, never asserted beside
// them, so the two cannot drift.

/// A category of effect — what a leaf touches outside its inputs. Grouped by the
/// [`Kind`] each projects to. A variant carries the name of what it touches where a grant
/// is given per thing: a state key or collection (`StateRead`, `StateWrite`,
/// `CollectionRead`, `CollectionWrite`), a folder (`FileRead`, `FileWrite`,
/// `FileArrival`, `FileServe`), a secret (`SecretRead`, `SecretAnswer`), a host (`HttpRequest`), a
/// channel (`ChannelSend`, `ChannelRead`), a database (`DbRead`, `DbWrite`), an action
/// (`Action`, `RunsAction`), a websocket's path (`WebSocket`) or a wait (`Await`, `Approval`). The rest stay atomic (`Clock`, `Random`,
/// `NetworkIngress`, `NetworkEgress`, `SecretAccess`, `Spawn`). State keys came first (the
/// keyed-state-capability L4); the others followed as each capability did.
///
/// `PartialOrd`/`Ord` exist for deterministic [`BTreeSet`] storage only — storage
/// order, not a danger ranking (same disclaimer as [`Kind`]). **No longer `Copy`**
/// (a `String` payload can't be): every call site that used to rely on a bare copy
/// now clones instead — real, but mechanical (see `kind`/`is_sourced` below, both
/// widened to take `&self` rather than `self` so the ripple stays contained there).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Capability {
    /// Reads wall-clock / timers.
    Clock,
    /// Receives inbound data / requests.
    NetworkIngress,
    /// Reads files of the named folder: `file_read`, `file_list`, `file_handle`, `file_lines`,
    /// `file_slice`. Answered by the host from the
    /// folder an admin bound to that name (`docs/L4s/named-folders-L4.md`).
    FileRead(String),
    /// Starts a run for each new file in the named folder: `file_arrival`, whose value is the
    /// file's handle. The host watches the folder an admin bound to that name.
    FileArrival(String),
    /// Starts a run for each message that comes to the mailbox of the named mail resource:
    /// `mail_arrival`, whose value is the message, read. The host reads the mailbox an admin bound
    /// to that name, and moves each message once its run is over (host-capabilities L4 §5.2.4).
    MailArrival(String),
    /// Starts a run for each event the named feed sends: `feed_event`, whose value is the event.
    /// The host keeps a connection to the feed an admin bound to that name (host-capabilities L4
    /// §5.9.2).
    FeedEvent(String),
    /// Starts a run for each message that comes to the named queue: `queue_message`, whose value
    /// is the message. The host receives from the queue an admin bound to that name, and deletes
    /// each message once its run is over (host-capabilities L4 §5.9.9).
    QueueMessage(String),
    /// Runs the named action, by hand: a person (or, as its grant says, an agent) sends it
    /// something through Holon, never the network. A server's `declare=action` child gives it.
    Action(String),
    /// Reads a secret / credential (a security-sensitive read).
    SecretAccess,
    /// Reads the named secret from the deployment's secret store: `secret`. Per name, so
    /// consent names which secret a flow may read.
    SecretRead(String),
    /// Waits for an event at the named waiting point, a run continuing when it arrives (`await`,
    /// and `resume_token`, which hands out the token that delivers it). A durable run.
    Await(String),
    /// Waits at the named point for people to decide, as `name/steps` (`payout/person*2`): who
    /// decides it, and in what order, is part of the grant, so a version that asks less asks
    /// anew. Delivered by the host, never by a token (`approval`). A durable run.
    Approval(String),
    /// Sources entropy / nondeterminism.
    Random,
    /// Reads a value retained across firings, at the named key.
    StateRead(String),
    /// Writes a value retained across firings, at the named key.
    StateWrite(String),
    /// Reads items of the named collection: `collection_get`, `collection_list`. Answered by the
    /// host from the collection as the run found it.
    CollectionRead(String),
    /// Puts or deletes items of the named collection: `collection_put`, `collection_delete`,
    /// committed when the run finishes.
    CollectionWrite(String),
    /// Sends outbound (mail, HTTP write).
    NetworkEgress,
    /// Makes an HTTP request to the named host (`host` or `host:port`) and gets its answer:
    /// `http_request`. Per host, so consent names where a flow may call, not just "the network".
    HttpRequest(String),
    /// Writes, copies into and deletes files of the named folder: `file_write`, `file_copy`,
    /// `file_delete`, `file_create`, `file_create_copy`, committed when
    /// the run finishes.
    FileWrite(String),
    /// Sends packs on the named channel: `channel_send`, sent to its subscribers once the run is
    /// over and its writes have landed (`docs/L4s/channels-L4.md`).
    ChannelSend(String),
    /// Writes a line to the deployment's log, apart from its runs: `log`, kept by the host once
    /// the run is over (`docs/L4s/logs-L4.md`). The level rides in the name.
    Log(String),
    /// Lets callers subscribe to the named channel: `channel_subscribe`, a route answering with
    /// the stream of its packs.
    ChannelRead(String),
    /// Sends mail through the mail resource an admin binds, to a recipient: `"ops/approvals@acme.com"`,
    /// or `"ops/*"` for the ones a flow computes (`mail_send`), sent once the run is over and its
    /// writes have landed. The effect a run performs names the mail alone, `"ops"`, its recipients
    /// in its payload, held to these by the host (mail.rs, host-capabilities L4 §5.2.2).
    MailSend(String),
    /// Sends messages to the queue an admin binds to the name: `queue_send`, sent once the run is
    /// over and its writes have landed (host-capabilities L4 §5.9.9).
    QueueSend(String),
    /// Runs the action of another deployed flow and gets its answer: `flow_call`, or starts it,
    /// another's or its own, without waiting for its end: `flow_start`. Named by the
    /// flow and the action, `"billing/charge"`, so consent names which action a flow may run, not
    /// just "other flows" (`docs/L4s/triggers-L4.md` §9, slice 6).
    RunsAction(String),
    /// Starts a process / job.
    Spawn,
    /// Reads rows of a table of a database the host binds: `"shop/orders"`, the database's name
    /// for the flow, then the table, found in the statement a `db_query`, `db_one` or `db_exec`
    /// sends (sql.rs). Answered as the run found it, and checked again when it commits
    /// (`docs/L4s/databases-L4.md`).
    DbRead(String),
    /// Inserts, updates or deletes rows of a table of a database the host binds (`db_exec`),
    /// in one transaction with the run's other writes there, when it finishes.
    DbWrite(String),
    /// Answers a route's callers with the named secret, or with what is computed from it: no leaf
    /// asks for it, the graph does (`taint::answered_secrets`, a route whose response the secret
    /// reaches), so a person approves where a secret goes as well as that it is read.
    SecretAnswer(String),
    /// Answers a route's callers with files of the named folder: `file_serve`, the host sending
    /// the bytes of the file a handle names, if they are still the handle's (host-capabilities
    /// L4 §5.11.4).
    FileServe(String),
    /// Holds WebSocket connections on the named path of the flow's port, and runs on each one's
    /// opening, messages and end: a server's `declare=websocket` children give it
    /// (host-capabilities L4 §5.12.14).
    WebSocket(String),
}

/// The sentinel key `saturate_caps` uses for the fail-closed "this closure touches
/// state at some key I can't identify" case — an unresolvable reference or unknown
/// leaf can't name a real key (key-space is unbounded strings, nothing to
/// enumerate), so this stands in for "unspecified, be suspicious." **Never a value
/// `store_read`/`store_write` legitimately construct** — `state_key` (below) never
/// produces it from a real, resolved param. One honest, un-closed gap: nothing
/// currently stops a real unit from choosing this exact string as its own key,
/// which would be indistinguishable from the saturation marker. Low practical risk,
/// cheap to close later (reject this string at deploy time) if it ever matters —
/// not solved now.
const SATURATED_STATE_KEY: &str = "<unknown>";

impl Capability {
    /// The coarse [`Kind`] bucket this capability projects to — *read the world* ⇒
    /// `Driver`, *retain* ⇒ `State`, *commit irreversibly* ⇒ `Sink`. Never
    /// [`Kind::Pure`]: purity is the **empty** capability set, not a projection
    /// target. Takes `&self` (not `self`) — `Capability` is no longer `Copy`, and a
    /// method that doesn't need to consume its receiver shouldn't force one.
    pub fn kind(&self) -> Kind {
        use Capability::*;
        match self {
            Clock | NetworkIngress | FileRead(_) | FileArrival(_) | MailArrival(_) | FeedEvent(_) | QueueMessage(_) | Action(_) | WebSocket(_) | SecretAccess | SecretRead(_) | Await(_) | Approval(_) | Random => Kind::Driver,
            StateRead(_) | StateWrite(_) | CollectionRead(_) | CollectionWrite(_) | DbRead(_) | DbWrite(_) => Kind::State,
            NetworkEgress | HttpRequest(_) | RunsAction(_) | FileWrite(_) | ChannelSend(_) | Log(_) | ChannelRead(_) | MailSend(_) | QueueSend(_) | SecretAnswer(_) | FileServe(_) | Spawn => Kind::Sink,
        }
    }

    /// **Sourced** (input-side) ⇔ the host *supplies* this value to the graph (a clock
    /// tick, an inbound request, a file/secret/random read, **a state read**). The
    /// complement is **performed** (output-side): the host *executes* it (egress, file
    /// write, spawn, **state write**). Design mode mocks the sourced side; deploy
    /// performs the rest. The `State` kind splits here — `StateRead` enters at the top,
    /// `StateWrite` exits at the bottom — which is what "time in, consequences out"
    /// always meant. Takes `&self`, same reason as [`kind`](Capability::kind).
    pub fn is_sourced(&self) -> bool {
        use Capability::*;
        matches!(
            self,
            Clock | NetworkIngress | FileRead(_) | FileArrival(_) | MailArrival(_) | FeedEvent(_) | QueueMessage(_) | Action(_) | WebSocket(_) | SecretAccess | SecretRead(_) | Await(_) | Approval(_) | Random | StateRead(_) | CollectionRead(_) | DbRead(_)
        )
    }
}

/// The capability manifest of a unit — the set it **may** touch. Same shape as
/// [`Effects`]: **∅ ⇒ pure** (a positive "touches nothing outside its inputs"), a
/// may-touch upper bound. The union over a closure (P2.3.2) is the same fold as
/// [`effects_of`], with `Capability` in place of [`Kind`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Capabilities(BTreeSet<Capability>);

impl Capabilities {
    /// No capabilities ⇒ pure.
    pub fn is_pure(&self) -> bool {
        self.0.is_empty()
    }
    /// Alias of [`is_pure`](Capabilities::is_pure) (the empty manifest is pure).
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Does the manifest include this capability?
    pub fn contains(&self, cap: Capability) -> bool {
        self.0.contains(&cap)
    }
    /// Number of distinct capabilities (`0` ⇒ pure).
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Iterate the capabilities in deterministic order. `cloned()`, not `copied()` —
    /// `Capability` is no longer `Copy` (the `StateRead`/`StateWrite` keys carry a
    /// `String`).
    pub fn iter(&self) -> impl Iterator<Item = Capability> + '_ {
        self.0.iter().cloned()
    }
    pub(crate) fn insert(&mut self, cap: Capability) {
        self.0.insert(cap);
    }
    /// Replayable / cacheable ⇔ **no `State` capability anywhere in the closure** — the
    /// one place the design forfeits caching and replay (`§7`). This is *orthogonal* to
    /// effect-bearing: a sink-bearing but state-free manifest is effect-bearing **and**
    /// replayable — the combination the memo market (P3.3) keys on. Drivers are inputs,
    /// sinks purely construct requests (Fork B); only retained state breaks determinism
    /// across firings. (The positive form of P2.6.3's "cell-bearing ⇒ non-replayable".)
    pub fn is_replayable(&self) -> bool {
        !self.iter().any(|c| c.kind() == Kind::State)
    }
}

/// Classify a **primitive leaf**'s capability manifest by name (and, for the two
/// state-cell leaves, its own `params`) — the *primary* leaf classification
/// (P2.3.1), from which [`kind_of`] and [`effects_of`] are projected.
///
/// - pure leaf ⇒ `Some(∅)` — the positive "touches nothing outside its inputs";
/// - effectful exemplar ⇒ `Some({…})`;
/// - unknown leaf, **or `store_read`/`store_write` with no resolvable `"key"`
///   param**, ⇒ `None` — **fail closed**: a caller treats it at least as
///   conservatively as the full capability set, never as ∅. A state-cell leaf with
///   no key is not a leaf this engine vouches for, the identical standard an
///   unrecognized name already gets held to.
///
/// Closed core table: the marketplace ships only composites (which *derive*); new
/// effect leaves are trusted host releases that add a row here. Core *declares* the
/// manifest; `holon-host` *honours* it at execution.
pub fn capabilities_of(name: &str, params: &[Param]) -> Option<Capabilities> {
    use Capability::*;
    let caps: Vec<Capability> = match name {
        // Pure leaves: the first-order vocabulary `compute` implements, plus the
        // higher-order ones (effect-free themselves). A positive empty manifest.
        "const"
        | "add" | "multiply" | "subtract" | "divide"
        | "compare" | "and" | "or" | "not" | "select"
        | "math" | "max" | "min" | "aggregate" | "atan2" | "power" | "remainder" | "negate" | "bitwise" | "number_test" | "to_number" | "number_format"
        | "concat" | "uppercase" | "lowercase" | "text_length" | "slice" | "index_of" | "split"
        | "text_at" | "code_at" | "from_codes" | "text_contains" | "trim" | "pad" | "repeat" | "replace" | "normalize"
        | "uri_encode" | "uri_decode" | "is_well_formed"
        | "list" | "get" | "append" | "extend" | "length" | "sum" | "join" | "range"
        | "at" | "indices" | "entries" | "includes" | "last_index_of" | "reverse" | "to_spliced" | "with_item" | "fill" | "copy_within" | "sort" | "flat" | "is_list" | "unique"
        | "any" | "all" | "filter" | "find" | "find_index" | "find_last" | "find_last_index" | "sort_by"
        | "cons" | "head" | "tail" | "is_empty"
        | "pair"
        | "some" | "none"
        | "record" | "field" | "with_field" | "without_field" | "keys"
        | "lookup" | "insert" | "remove"
        | "values" | "from_entries" | "merge" | "has" | "group_by" | "same_value" | "type_of"
        | "date_part" | "date_utc" | "date_set" | "date_text" | "date_parse"
        | "date_add" | "business_day_add" | "business_days_between" | "is_business_day"
        | "json_parse" | "json_stringify"
        | "sha256" | "hmac_sha256" | "hex" | "base64" | "secure_equals"
        | "text_to_bytes" | "bytes_to_text" | "bytes_length" | "bytes_concat" | "bytes_to_list" | "list_to_bytes"
        | "decimal_add" | "decimal_sub" | "decimal_mul" | "decimal_div" | "decimal_round" | "decimal_sum" | "decimal_compare"
        | "csv_parse" | "csv_format"
        | "xml_parse" | "xml_format" | "xml_find" | "xml_text" | "xml_attribute"
        | "gzip" | "gunzip" | "zip" | "unzip"
        | "jwt_verify" | "jwt_decode"
        | "pgp_encrypt" | "pgp_verify" | "pgp_key"
        | "to_text" | "as_text" | "is_truthy" | "guard" | "default" | "has_value" | "drop_null" | "called_on" | "coalesce" | "equals" | "strict_equals" | "fail"
        | "fold" | "map" => vec![],

        // Effectful exemplars (classification only; execution is host-side). A state
        // cell is two leaves: `store_read` sources its slot (input-side), `store_write`
        // commits to it (output-side) — see the P2.6.1 L4. Both are now **keyed** — see
        // the keyed-state-capability L4 — so each needs its own `"key"` param to
        // classify at all.
        "store_read" => vec![StateRead(state_key(params)?)],
        "store_write" => vec![StateWrite(state_key(params)?)],
        // A collection: keyed items, read by key or in order (answered by the host from the
        // collection as the run found it), put and deleted when the run finishes. The collection
        // is a frozen param, so the capability names it exactly.
        "collection_get" | "collection_list" => vec![CollectionRead(ident(params, "collection")?)],
        "collection_put" | "collection_delete" => vec![CollectionWrite(ident(params, "collection")?)],
        // A named folder: files read as the run found them, written and deleted when it finishes.
        // The folder is a frozen param, so the capability names it exactly; the host binds the
        // name to a real folder.
        "file_read" | "file_read_bytes" | "file_list" | "file_handle" | "file_lines" | "file_slice" => vec![FileRead(ident(params, "folder")?)],
        "file_write" | "file_copy" | "file_delete" | "file_create" | "file_create_copy" => vec![FileWrite(ident(params, "folder")?)],
        // A new file in a named folder starts a run: the host watches the folder, and the file's
        // handle is the leaf's value. The folder is a frozen param, so the trigger names it.
        "file_arrival" => vec![FileArrival(ident(params, "folder")?)],
        // A message that comes to a mail resource's mailbox starts a run: the host reads the
        // mailbox, and the message is the leaf's value. The mail is a frozen param, so the trigger
        // names it.
        "mail_arrival" => vec![MailArrival(ident(params, "mail")?)],
        // An event a feed sends starts a run: the host keeps the connection, and the event is the
        // leaf's value. The feed is a frozen param, so the trigger names it.
        "feed_event" => vec![FeedEvent(ident(params, "feed")?)],
        // A message that comes to a queue starts a run: the host receives it, and the message is
        // the leaf's value. The queue is a frozen param, so the trigger names it.
        "queue_message" => vec![QueueMessage(ident(params, "queue")?)],
        // A database's tables, from the statement the leaf sends: its SQL is a frozen param, so
        // what it reads and writes is known before it runs (sql.rs). A statement that can't be
        // followed classifies as nothing, and fails closed; [`why_unclassified`] says why.
        "db_query" | "db_one" => db_tables(params, false).ok()?,
        "db_exec" => db_tables(params, true).ok()?,
        // A document database's collection, a frozen param as a statement's tables are: a find
        // reads it; an insert writes it; an update and a delete read what their filter selects and
        // write it. Each template is checked for what its part may say (documents.rs), and one that
        // can't be fails closed.
        "db_find" | "db_find_one" | "db_insert" | "db_update" | "db_delete" => db_collection(name, params).ok()?,
        // A named channel: packs sent when the run is over, and a route's answer that subscribes
        // to them. The channel is a frozen param, so the capability names it exactly.
        "channel_send" => vec![ChannelSend(ident(params, "channel")?)],
        "log" => vec![Log(ident(params, "level")?)],
        "channel_subscribe" => vec![ChannelRead(ident(params, "channel")?)],
        // A folder's file as a route's answer: the folder is a frozen param, so the capability
        // names it exactly. The handle it serves is its own leaf's read.
        "file_serve" => vec![FileServe(ident(params, "folder")?)],
        // A mail resource's message: the mail and each recipient the text names are frozen params,
        // so the capabilities name them exactly (mail.rs).
        "mail_send" => crate::mail::capabilities(params)?,
        // A queue's message, sent once the run is over: the queue is a frozen param.
        "queue_send" => vec![QueueSend(ident(params, "queue")?)],
        "clock" => vec![Clock],
        // A secret is sourced like a state read: the host supplies the named secret's value. The
        // name is a frozen param, so the capability names it exactly.
        "secret" => vec![SecretRead(secret_name(params)?)],
        // A durable run's waiting point, and the token that resumes it: answered by the host when
        // an event arrives (or the wait expires), never computed.
        "await" => vec![Await(ident(params, "name")?)],
        "resume_token" => vec![Await(ident(params, "await")?)],
        // A waiting point people decide, and by what steps: both frozen params, so the grant names
        // them.
        "approval" => vec![Approval(approval_grant(params)?)],
        "random" => vec![Random],
        "random_bytes" => vec![Random],
        "egress" => vec![NetworkEgress],
        // An outbound HTTP request: performed by the host between rounds, its response sourced
        // back into the next one (the run observer's `answer`). The host is a frozen param, so
        // the capability names it exactly.
        "http_request" => vec![HttpRequest(http_host(params).filter(|_| http_plain(params).is_some())?)],
        // The same request with a file's bytes as its body, streamed by the host from the folder
        // the handle names (one the deployment reads, checked when it is sent).
        "http_upload" => vec![HttpRequest(http_host(params).filter(|_| http_plain(params).is_some())?)],
        // A request's scheme anything but HTTPS or plain HTTP ⇒ fail closed, as a bad host does.
        "http_stream" if http_plain(params).is_none() => return None,
        // A call to another flow's action: performed by the host between rounds, in-process, its
        // answer sourced back as an http response is. Both names are frozen params, so the
        // capability names the action exactly.
        "flow_call" | "flow_start" => vec![RunsAction(format!("{}/{}", ident(params, "flow")?, ident(params, "action")?))],
        // A request whose answer the host forwards as it reads it: to the route's caller, or,
        // piped, to a channel's subscribers, which is sending on that channel too.
        "http_stream" => match params.iter().find(|p| p.name() == "pipe").and_then(|p| p.value()).filter(|v| !v.is_empty()) {
            None => vec![HttpRequest(http_host(params)?)],
            Some(_) => vec![HttpRequest(http_host(params)?), ChannelSend(ident(params, "pipe")?)],
        },
        // Unknown leaf ⇒ fail closed. The engine does not vouch for it.
        _ => return None,
    };
    Some(Capabilities(caps.into_iter().collect()))
}

/// Why the primitive leaf `name` with `params` can't say what it touches, when it can't
/// ([`capabilities_of`] is `None`): for a database leaf, the real reason (the statement Holon can't
/// follow and why, a table Holon keeps for itself, a statement that touches no table, an `expect`
/// that isn't a whole number, …), for any other a general one. `None` when it classifies.
///
/// One rule for whoever reads a flow's permission (docs/engineering/capabilities/databases.md):
/// what makes a leaf's permission unknowable is said, with this reason, where the flow is checked
/// (`holon check`, the editor) and where it is deployed, never shown as a permission on something
/// unnamed (the `<unknown>` a closure's manifest fails closed to).
pub fn why_unclassified(name: &str, params: &[Param]) -> Option<String> {
    if capabilities_of(name, params).is_some() {
        return None;
    }
    let database = params.iter().find(|p| p.name() == "database").and_then(|p| p.value()).unwrap_or("");
    let why = match name {
        "db_query" | "db_one" => db_tables(params, false).err(),
        "db_exec" => db_tables(params, true).err(),
        "db_find" | "db_find_one" | "db_insert" | "db_update" | "db_delete" => db_collection(name, params).err(),
        _ => None,
    };
    Some(match why {
        Some(why) => format!("what the step {name} asks of the database {database:?} can't be granted: {why}"),
        None => format!("the step {name} doesn't say what it touches (a parameter it names that by is missing, or isn't a name), so it can't be granted"),
    })
}

/// The first primitive leaf of `unit`'s closure whose permission can't be told, and why
/// ([`why_unclassified`]): what `holon check` and a deploy refuse a flow for, saying so.
pub fn unclassified(unit: &Unit, resolver: &impl Resolver) -> Option<String> {
    std::iter::once(unit).chain(crate::dependencies(unit, resolver).values().copied()).find_map(|u| match &u.body {
        UnitBody::Primitive { name } => why_unclassified(name, &u.params),
        _ => None,
    })
}

/// The database a database leaf names (its frozen `database` param), or why it doesn't name one.
fn database_of(params: &[Param]) -> Result<String, String> {
    ident(params, "database").ok_or_else(|| "its database isn't a name: letters, digits, - and _, up to 64".to_string())
}

/// The tables a database leaf's statement reads and writes, as capabilities naming the database
/// (its frozen `database` param) and the table: `DbRead("shop/orders")`. `Err`: why it can't be
/// granted, as `holon check` and a deploy say it.
fn db_tables(params: &[Param], write: bool) -> Result<Vec<Capability>, String> {
    let database = database_of(params)?;
    let sql = params.iter().find(|p| p.name() == "sql").and_then(|p| p.value()).ok_or("it sends no SQL")?;
    // Holon's own tables (`holon_commits`) are refused there too: never a flow's (sql.rs).
    let tables = crate::sql::tables(sql, write).map_err(|why| format!("this SQL can't be sent: {why}"))?;
    if write && expect_of(params).is_none() {
        return Err("expect: is how many rows it must change, a whole number written in digits".into());
    }
    // A statement that touches no table asks the database nothing a flow can't compute itself,
    // and would need no permission: refused.
    if tables.reads.is_empty() && tables.writes.is_empty() {
        return Err("this SQL reads no table: what it selects, the flow can compute itself".into());
    }
    let reads = tables.reads.iter().map(|t| Capability::DbRead(format!("{database}/{t}")));
    let writes = tables.writes.iter().map(|t| Capability::DbWrite(format!("{database}/{t}")));
    Ok(reads.chain(writes).collect())
}

/// The collection a document database leaf reads and writes, as capabilities naming the database
/// and the collection (`DbRead("notes/notes")`), once each of its templates says only what its
/// part may (documents.rs). `Err`: why it can't be granted.
fn db_collection(name: &str, params: &[Param]) -> Result<Vec<Capability>, String> {
    use crate::documents::{check, is_collection_name, Part};
    let database = database_of(params)?;
    let collection = params.iter().find(|p| p.name() == "collection").and_then(|p| p.value()).ok_or("it names no collection")?;
    if !is_collection_name(collection) {
        return Err(format!("{collection:?} can't be a collection: a collection is letters, digits, _, - and ., and never system.… (the server's) or holon_… (the host's)"));
    }
    let mut holes = std::collections::BTreeSet::new();
    let mut template = |param: &str, part: Part| -> Result<(), String> {
        let text = params.iter().find(|p| p.name() == param).and_then(|p| p.value()).ok_or_else(|| format!("it has no {param}"))?;
        holes.extend(check(part, text).map_err(|why| format!("its {param} can't be sent: {why}"))?.1);
        Ok(())
    };
    let optional = |param: &str| params.iter().find(|p| p.name() == param).map_or(Some(""), |p| p.value());
    let at = format!("{database}/{collection}");
    let caps = match name {
        "db_find" | "db_find_one" => {
            template("filter", Part::Filter)?;
            match optional("sort").ok_or("its sort isn't written in the flow")? {
                "" => {}
                text => check(Part::Sort, text).map(|_| ()).map_err(|why| format!("its sort can't be sent: {why}"))?,
            }
            if name == "db_find" && limit_of(params).is_none() {
                return Err("limit: is how many documents at most, a whole number from 1 to 100000 written in digits".into());
            }
            vec![Capability::DbRead(at)]
        }
        "db_insert" => {
            template("document", Part::Document)?;
            vec![Capability::DbWrite(at)]
        }
        _ => {
            template("filter", Part::Filter)?;
            if name == "db_update" {
                template("update", Part::Update)?;
            }
            if expect_of(params).is_none() {
                return Err("expect: is how many documents it must change, a whole number written in digits".into());
            }
            vec![Capability::DbRead(at.clone()), Capability::DbWrite(at)]
        }
    };
    crate::documents::holes_in_order(&holes)?;
    Ok(caps)
}

/// How many documents a `db_find` answers at most: `Some(None)` for all (`limit` absent or ""),
/// `Some(Some(n))` for `n` from 1 to 100000; `None` (fail closed) for anything else.
pub(crate) fn limit_of(params: &[Param]) -> Option<Option<u64>> {
    match params.iter().find(|p| p.name() == "limit").map(|p| p.value()) {
        None | Some(Some("")) => Some(None),
        Some(Some(n)) if n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok().filter(|n| (1..=100_000).contains(n)).map(Some),
        Some(_) => None,
    }
}

/// The rows a `db_exec` must change: `Some(None)` for any number (`expect` absent or ""),
/// `Some(Some(n))` for exactly `n`; `None` (fail closed) for anything but a whole number.
pub(crate) fn expect_of(params: &[Param]) -> Option<Option<u64>> {
    match params.iter().find(|p| p.name() == "expect").map(|p| p.value()) {
        None | Some(Some("")) => Some(None),
        Some(Some(n)) if !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok().map(Some),
        Some(_) => None,
    }
}

/// Read the required `"key"` frozen param for `store_read`/`store_write` — the state
/// key that capability now names. `None` (routing the caller to `capabilities_of`'s
/// own fail-closed `None` path) if the param is missing, still an unfilled `Open`
/// hole, or frozen to an empty string — a state-cell leaf with no concrete key
/// identifies nothing to key by.
fn state_key(params: &[Param]) -> Option<String> {
    let key = params.iter().find(|p| p.name() == "key")?.value()?;
    // A key starting with `#` is the host's (a collection's root lives at `#collection:<name>`).
    if key.is_empty() || key.starts_with('#') {
        None
    } else {
        Some(key.to_string())
    }
}

/// The required `"host"` frozen param of `http_request`: a hostname, optionally with `:port`.
/// `None` (fail closed) when missing, open, empty, or anything but a plain host: no scheme, path,
/// credentials or spaces, so the capability can only ever name a host.
pub(crate) fn http_host(params: &[Param]) -> Option<String> {
    let host = params.iter().find(|p| p.name() == "host")?.value()?;
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let name_ok = !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0));
    (name_ok && port_ok).then(|| host.to_ascii_lowercase())
}

/// Whether a request goes over plain HTTP: its `"scheme"` frozen param, empty (or missing, a unit
/// made before it) for HTTPS, `http` for plain. `None` (fail closed) for anything else.
pub(crate) fn http_plain(params: &[Param]) -> Option<bool> {
    match params.iter().find(|p| p.name() == "scheme") {
        None => Some(false),
        Some(p) => match p.value()? {
            "" => Some(false),
            "http" => Some(true),
            _ => None,
        },
    }
}

/// Each host `root`'s closure calls (`http_request`, `http_stream`, `http_upload`), as its
/// capability names it (`api.example.com`, `192.168.1.20:8080`), and whether any call to it goes
/// over plain HTTP: what a flow needs that its code says, `PlainHttp` and, for a host written as
/// a private address, `PrivateAddresses` (docs/L4s/one-deploy-plan.md §3.1).
pub fn hosts_of(root: &Unit, resolver: &impl crate::Resolver) -> std::collections::BTreeMap<String, bool> {
    let mut out = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    while let Some(unit) = stack.pop() {
        if let crate::UnitBody::Primitive { name } = &unit.body
            && matches!(name.as_str(), "http_request" | "http_stream" | "http_upload")
            && let (Some(host), Some(plain)) = (http_host(&unit.params), http_plain(&unit.params))
        {
            *out.entry(host).or_insert(false) |= plain;
        }
        for h in crate::inspect::child_refs(unit) {
            if seen.insert(h)
                && let Some(u) = resolver.resolve(&h)
            {
                stack.push(u);
            }
        }
    }
    out
}

/// The required `"name"` frozen param of `secret`: letters, digits, `-` and `_`, 1 to 64 of
/// them. `None` (fail closed) otherwise.
pub(crate) fn secret_name(params: &[Param]) -> Option<String> {
    ident(params, "name")
}

/// An approval's grant, `name/steps`: `None` for a bad name, or steps that aren't canonical
/// ([`Steps::parse`](crate::approval::Steps::parse)), so a hand-edited param fails closed.
fn approval_grant(params: &[Param]) -> Option<String> {
    let name = ident(params, "name")?;
    let steps = crate::approval::Steps::parse(params.iter().find(|p| p.name() == "steps")?.value()?)?;
    Some(format!("{name}/{}", steps.text()))
}

/// The frozen param `key` when it is a name: letters, digits, `-` and `_`, 1 to 64.
pub(crate) fn ident(params: &[Param], key: &str) -> Option<String> {
    let name = params.iter().find(|p| p.name() == key)?.value()?;
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| name.to_string())
}

/// The coarse [`Kind`] of a **primitive leaf**, *projected* from its capability
/// manifest ([`capabilities_of`]) — the single source of leaf classification:
///
/// - unknown leaf, or a state-cell leaf with no resolvable key ⇒ `None` (fail-closed);
/// - pure leaf (∅ manifest) ⇒ `Some(Pure)`;
/// - effectful leaf ⇒ the [`Kind`] its capabilities project to.
///
/// A single-bucket **convenience**, exact for the current ≤1-axis vocabulary. The
/// general truth — a leaf may touch several axes — is the *set* [`effects_of`]
/// returns; when a multi-axis leaf first exists, this convenience yields to it.
pub fn kind_of(name: &str, params: &[Param]) -> Option<Kind> {
    let caps = capabilities_of(name, params)?;
    let first = caps.iter().next();
    Some(match first {
        None => Kind::Pure,
        Some(cap) => cap.kind(),
    })
}

/// The set of effect axes a unit **may** touch — its kind lifted from a single
/// bucket to the honest *set*, because a composite can drive, hold state, *and*
/// sink at once; collapsing that to one "worst" bucket would conceal real axes (a
/// soft cousin of laundering).
///
/// **Purity is the empty set.** [`Kind::Pure`] is never a member — it is the
/// *absence* of effect — so [`is_pure`](Effects::is_pure) is exactly "no axes".
/// This mirrors the capability model (a pure unit declares ∅), and is the shape
/// capability-union (P2.3.2) will reuse.
///
/// The set is a **may-touch upper bound** — a permission/assumption surface, not a
/// record of what ran — so an unclassified or unresolvable reference *saturates*
/// to all three axes. Over-approximating danger is the sound direction;
/// under-approximating to `Pure` would be the laundering hole.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Effects(BTreeSet<Kind>);

impl Effects {
    /// No effect axes ⇒ pure. The empty set *is* purity.
    pub fn is_pure(&self) -> bool {
        self.0.is_empty()
    }
    /// Alias of [`is_pure`](Effects::is_pure) (the empty set is pure).
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Does the may-touch set include this axis?
    pub fn contains(&self, kind: Kind) -> bool {
        self.0.contains(&kind)
    }
    /// Number of distinct effect axes (`0` ⇒ pure).
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Iterate the axes in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = Kind> + '_ {
        self.0.iter().copied()
    }
}

/// Derive the **capability manifest** of a unit by folding [`capabilities_of`]
/// over its closure (P2.3.2) — the fine-grained, security-relevant union of
/// everything the unit *may* touch, **computed not stored**, surfaced *before* a
/// unit is run or imported (I9). This is the single closure walk; [`effects_of`] is
/// its projection.
///
/// A primitive contributes its own manifest; a composite the union over its
/// children; **and any hash-valued param is followed as a reference**, so a `map`
/// over an effectful `fn` cannot hide its capabilities.
///
/// Fail-closed throughout — an unknown leaf, an unresolvable child, or a
/// hash-shaped param that does not resolve each *saturate* to the full set. The
/// analysis never assumes innocence it cannot verify, and does not depend on
/// validation having run first. Termination is free: content-addressing forbids a
/// cycle (a hash cannot contain itself), so the closure is a finite DAG.
pub fn capabilities(unit: &Unit, resolver: &impl Resolver) -> Capabilities {
    let mut acc = BTreeSet::new();
    collect_caps(unit, resolver, &mut acc);
    Capabilities(acc)
}

/// Derive the kind-set of a unit — the coarse **projection** of its
/// [`capabilities`]. There is one source of truth and one closure walk (the
/// capability union); kind is each capability's [`Kind`](Capability::kind) lifted
/// to the set. (Saturated capabilities project to the saturated kind-set
/// `{Driver, State, Sink}`, so fail-closed behaviour is preserved.)
pub fn effects_of(unit: &Unit, resolver: &impl Resolver) -> Effects {
    let mut acc = BTreeSet::new();
    for cap in capabilities(unit, resolver).iter() {
        acc.insert(cap.kind());
    }
    Effects(acc)
}

/// Insert every capability — the saturated, maximally-suspicious manifest. The two
/// state capabilities use [`SATURATED_STATE_KEY`] — "touches state at some
/// unspecified key" — since an unresolvable reference can't name a real one.
fn saturate_caps(acc: &mut BTreeSet<Capability>) {
    use Capability::*;
    for c in [
        Clock,
        NetworkIngress,
        FileRead(SATURATED_STATE_KEY.to_string()),
        SecretAccess,
        SecretRead(SATURATED_STATE_KEY.to_string()),
        Await(SATURATED_STATE_KEY.to_string()),
        Approval(SATURATED_STATE_KEY.to_string()),
        Random,
        StateRead(SATURATED_STATE_KEY.to_string()),
        StateWrite(SATURATED_STATE_KEY.to_string()),
        CollectionRead(SATURATED_STATE_KEY.to_string()),
        CollectionWrite(SATURATED_STATE_KEY.to_string()),
        NetworkEgress,
        HttpRequest(SATURATED_STATE_KEY.to_string()),
        RunsAction(SATURATED_STATE_KEY.to_string()),
        FileWrite(SATURATED_STATE_KEY.to_string()),
        ChannelSend(SATURATED_STATE_KEY.to_string()),
        ChannelRead(SATURATED_STATE_KEY.to_string()),
        Spawn,
        DbRead(SATURATED_STATE_KEY.to_string()),
        DbWrite(SATURATED_STATE_KEY.to_string()),
        SecretAnswer(SATURATED_STATE_KEY.to_string()),
        FileServe(SATURATED_STATE_KEY.to_string()),
        WebSocket(SATURATED_STATE_KEY.to_string()),
    ] {
        acc.insert(c);
    }
}

/// Every unit of the closure contributes once, however many references reach it, walked with a
/// stack rather than recursion: a closure is anyone's who can stage it, and neither a chain nested
/// deep nor a diamond of shared children may cost more than the units it holds.
fn collect_caps(root: &Unit, resolver: &impl Resolver, acc: &mut BTreeSet<Capability>) {
    let mut seen: BTreeSet<Hash> = BTreeSet::new();
    let mut stack: Vec<&Unit> = vec![root];
    while let Some(unit) = stack.pop() {
        unit_caps(unit, acc);
        // (2) Every reference — a composite's children and the `fn` param — via the shared
        //     `child_refs` (the one definition of what a unit references). A capability routed
        //     through a reference cannot hide; an unresolvable reference fails closed rather than
        //     being read as inert data.
        let server = crate::declaration_of(unit) == Some("server");
        for h in crate::inspect::child_refs(unit) {
            if server && resolver.resolve(&h).is_some_and(|c| crate::declaration_of(c) == Some("endpoint")) {
                acc.insert(Capability::NetworkIngress);
            }
            // An action is run by name, what was sent its input.
            if server && let Some(name) = resolver.resolve(&h).and_then(crate::read_action) {
                acc.insert(Capability::Action(name));
            }
            // A websocket's path holds connections, each message a run.
            if server && let Some((path, _)) = resolver.resolve(&h).and_then(crate::read_websocket) {
                acc.insert(Capability::WebSocket(path));
            }
            if !seen.insert(h) {
                continue;
            }
            match resolver.resolve(&h) {
                Some(u) => stack.push(u),
                None => saturate_caps(acc),
            }
        }
    }
}

/// What `unit` itself contributes to its closure's capabilities, its references aside.
fn unit_caps(unit: &Unit, acc: &mut BTreeSet<Capability>) {
    // (1) This unit's own leaf contribution, if it is a primitive: its capability
    //     manifest, read from its name **and its own params** (the state-cell leaves'
    //     key lives there). A pure leaf's ∅ contributes nothing; an unknown leaf, or a
    //     state-cell leaf with no resolvable key, fails closed.
    if let UnitBody::Primitive { name } = &unit.body {
        match capabilities_of(name, &unit.params) {
            Some(caps) => {
                for c in caps.iter() {
                    acc.insert(c);
                }
            }
            None => saturate_caps(acc), // unknown leaf ⇒ fail closed
        }
    }

    // (1b) A server declaration with a route listens for requests: the inbound side of its
    //      manifest (`collect_caps`, which sees its children; a server of clocks alone listens for
    //      none). Its handlers contribute the rest through (2).
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::to_hex;
    use crate::{Hash, MapResolver, Param, Unit, UnitBody};

    fn prim(name: &str) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.to_string() },
            params: vec![],
            inputs: vec![],
            outputs: vec![],
        }
    }

    /// A `store_read`/`store_write` primitive with a real `"key"` param — both now
    /// require one to classify at all (`capabilities_of` fails closed without it).
    fn keyed_state_prim(name: &str, key: &str) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: name.to_string() },
            params: vec![Param::frozen("key", key)],
            inputs: vec![],
            outputs: vec![],
        }
    }

    /// A composite over the given children. Edges are irrelevant to effect
    /// derivation (it walks children + params, never wiring), so they stay empty.
    fn composite(children: Vec<Hash>) -> Unit {
        Unit {
            body: UnitBody::Composite { children, edges: vec![] },
            params: vec![],
            inputs: vec![],
            outputs: vec![],
        }
    }

    /// A `map` primitive whose `fn` param references `target`.
    fn map_over(target: &Hash) -> Unit {
        Unit {
            body: UnitBody::Primitive { name: "map".to_string() },
            params: vec![Param::frozen("fn", to_hex(target))],
            inputs: vec![],
            outputs: vec![],
        }
    }

    /// Every leaf `compute` implements, plus `map`, classifies `Pure`. (Listed
    /// explicitly so a drift between this list and the table is a test failure.)
    #[test]
    fn collections_are_read_and_written_by_name() {
        let named = |n: &str| [Param::frozen("collection", n)];
        for (leaf, cap) in [
            ("collection_get", Capability::CollectionRead("notes".into())),
            ("collection_list", Capability::CollectionRead("notes".into())),
            ("collection_put", Capability::CollectionWrite("notes".into())),
            ("collection_delete", Capability::CollectionWrite("notes".into())),
        ] {
            assert_eq!(capabilities_of(leaf, &named("notes")).unwrap().iter().collect::<Vec<_>>(), vec![cap.clone()], "{leaf}");
            assert_eq!(cap.kind(), Kind::State);
            assert!(capabilities_of(leaf, &named("not a name")).is_none(), "{leaf} fails closed");
        }
        assert!(Capability::CollectionRead("x".into()).is_sourced() && !Capability::CollectionWrite("x".into()).is_sourced());
        // A collection's root lives in a host-reserved state cell no flow can name.
        for leaf in ["store_read", "store_write"] {
            assert!(capabilities_of(leaf, &[Param::frozen("key", "#collection:notes")]).is_none(), "{leaf}");
        }
    }

    #[test]
    fn folders_are_read_and_written_by_name() {
        let named = |n: &str| [Param::frozen("folder", n)];
        for (leaf, cap, kind) in [
            ("file_read", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_read_bytes", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_list", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_handle", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_lines", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_slice", Capability::FileRead("inbox".into()), Kind::Driver),
            ("file_copy", Capability::FileWrite("inbox".into()), Kind::Sink),
            ("file_write", Capability::FileWrite("inbox".into()), Kind::Sink),
            ("file_delete", Capability::FileWrite("inbox".into()), Kind::Sink),
            ("file_create", Capability::FileWrite("inbox".into()), Kind::Sink),
            ("file_create_copy", Capability::FileWrite("inbox".into()), Kind::Sink),
        ] {
            assert_eq!(capabilities_of(leaf, &named("inbox")).unwrap().iter().collect::<Vec<_>>(), vec![cap.clone()], "{leaf}");
            assert_eq!(cap.kind(), kind);
            assert!(capabilities_of(leaf, &named(r"C:\drop")).is_none(), "{leaf}: a folder is a name, never a path");
        }
        assert!(Capability::FileRead("x".into()).is_sourced() && !Capability::FileWrite("x".into()).is_sourced());
    }

    #[test]
    fn database_leaves_name_the_tables_their_statement_touches() {
        let leaf = |sql: &str, expect: &str| [Param::frozen("database", "shop"), Param::frozen("sql", sql), Param::frozen("expect", expect)];
        let caps = |name: &str, sql: &str, expect: &str| capabilities_of(name, &leaf(sql, expect)).map(|c| c.iter().collect::<Vec<_>>());
        use Capability::{DbRead, DbWrite};
        assert_eq!(caps("db_query", "select o.id from orders o join lines l on l.order_id = o.id", ""), Some(vec![DbRead("shop/lines".into()), DbRead("shop/orders".into())]));
        assert_eq!(caps("db_one", "select total from orders where id = $1", ""), Some(vec![DbRead("shop/orders".into())]));
        assert_eq!(caps("db_exec", "insert into refunds (id) values ($1)", ""), Some(vec![DbWrite("shop/refunds".into())]));
        assert_eq!(caps("db_exec", "update stock set n = n - $1 where sku = $2", "1"), Some(vec![DbRead("shop/stock".into()), DbWrite("shop/stock".into())]));
        assert_eq!(caps("db_exec", "update stock set n = 0", "one"), None, "expect is a whole number");
        assert_eq!(caps("db_query", "delete from stock", ""), None, "a query reads");
        assert_eq!(caps("db_exec", "drop table stock", ""), None, "no DDL");
        assert_eq!(caps("db_query", "select 1", ""), None, "a query reads a table");
        assert!(capabilities_of("db_query", &[Param::frozen("database", "a/b"), Param::frozen("sql", "select 1")]).is_none(), "a database is a name");
        assert_eq!(DbRead("x".into()).kind(), Kind::State);
        assert!(DbRead("x".into()).is_sourced() && !DbWrite("x".into()).is_sourced());
    }

    #[test]
    fn document_leaves_name_their_collection_once_their_templates_check() {
        use Capability::{DbRead, DbWrite};
        let caps = |name: &str, params: &[(&str, &str)]| {
            let mut all = vec![Param::frozen("database", "notes"), Param::frozen("collection", "notes")];
            for (k, v) in params {
                all.retain(|p| p.name() != *k);
                all.push(Param::frozen(*k, *v));
            }
            capabilities_of(name, &all).map(|c| c.iter().collect::<Vec<_>>())
        };
        let read = Some(vec![DbRead("notes/notes".into())]);
        assert_eq!(caps("db_find", &[("filter", r#"{"owner":$1}"#), ("sort", r#"{"at":-1}"#), ("limit", "20")]), read);
        assert_eq!(caps("db_find_one", &[("filter", r#"{"_id":$1}"#)]), read);
        assert_eq!(caps("db_insert", &[("document", r#"{"owner":$1,"text":$2}"#)]), Some(vec![DbWrite("notes/notes".into())]));
        assert_eq!(caps("db_update", &[("filter", r#"{"_id":$1}"#), ("update", r#"{"$set":{"text":$2}}"#), ("expect", "1")]), Some(vec![DbRead("notes/notes".into()), DbWrite("notes/notes".into())]));
        assert_eq!(caps("db_delete", &[("filter", r#"{"owner":$1}"#)]), Some(vec![DbRead("notes/notes".into()), DbWrite("notes/notes".into())]));
        assert_eq!(caps("db_find", &[("filter", r#"{"$where":"true"}"#)]), None, "no code on the server");
        assert_eq!(caps("db_find", &[("filter", "{}"), ("limit", "0")]), None, "a limit is a whole number above 0");
        assert_eq!(caps("db_find", &[("filter", "{}"), ("sort", r#"{"at":$1}"#)]), None, "a sort is the flow's");
        assert_eq!(caps("db_update", &[("filter", "{}"), ("update", r#"{"text":$1}"#)]), None, "an update is operators");
        assert_eq!(caps("db_insert", &[("document", r#"{"$set":{}}"#)]), None, "a document is data");
        assert_eq!(caps("db_delete", &[("filter", "{}"), ("expect", "many")]), None, "expect is a whole number");
        assert_eq!(caps("db_update", &[("filter", r#"{"_id":$1}"#), ("update", r#"{"$set":{"text":$3}}"#)]), None, "holes skip none");
        assert_eq!(caps("db_find", &[("collection", "holon_claims"), ("filter", "{}")]), None, "the host's collections");
        assert_eq!(caps("db_find", &[("collection", "system.users"), ("filter", "{}")]), None, "the server's");
    }

    /// **Guards:** every database step whose permission can't be told says why, in words that
    /// name the cause, and one that can be told says nothing: what `holon check`, the editor and a
    /// deploy refuse it with.
    ///
    /// **Why:** such a step fails closed, its flow's manifest asking for everything on something
    /// unnamed; a deploy of it was refused as "the database \"<unknown>\" isn't bound", though it
    /// was, for a statement that names Holon's own table.
    ///
    /// **If it fails:** an author is told the wrong thing (or nothing) about a statement Holon
    /// won't send, and goes looking for a binding that is there.
    #[test]
    fn a_database_step_that_cant_be_granted_says_why() {
        let sql = |sql: &str, expect: &str| vec![Param::frozen("database", "shop"), Param::frozen("sql", sql), Param::frozen("expect", expect)];
        let doc = |pairs: &[(&str, &str)]| {
            let mut all = vec![Param::frozen("database", "notes"), Param::frozen("collection", "notes"), Param::frozen("filter", "{}")];
            for (k, v) in pairs {
                all.retain(|p| p.name() != *k);
                all.push(Param::frozen(*k, *v));
            }
            all
        };
        let cases: &[(&str, Vec<Param>, &str)] = &[
            ("db_query", sql("select * from holon_commits", ""), "a table Holon keeps for itself"),
            ("db_exec", sql("delete from holon_claims where k = $1", ""), "a table Holon keeps for itself"),
            ("db_query", sql("select 1", ""), "reads no table"),
            ("db_query", sql("delete from stock", ""), "a read is a select"),
            ("db_query", sql("select datetime('now') from stock", ""), "pass the time in as a parameter (now)"),
            ("db_exec", sql("update stock set n = 0", "1e3"), "expect: is how many rows"),
            ("db_query", vec![Param::frozen("database", "a/b"), Param::frozen("sql", "select * from t")], "isn't a name"),
            ("db_query", vec![Param::frozen("database", "shop")], "no SQL"),
            ("db_find", doc(&[("collection", "holon_claims")]), "can't be a collection"),
            ("db_find", doc(&[("filter", r#"{"$where":"true"}"#)]), "its filter can't be sent"),
            ("db_find", doc(&[("limit", "1e2")]), "limit: is how many documents"),
            ("db_delete", doc(&[("expect", "many")]), "expect: is how many documents"),
            ("db_update", doc(&[("update", r#"{"text":$1}"#)]), "its update can't be sent"),
        ];
        for (name, params, says) in cases {
            assert_eq!(capabilities_of(name, params), None, "{name} {params:?} classifies");
            let why = why_unclassified(name, params).unwrap_or_default();
            assert!(why.contains(says) && why.contains("can't be granted"), "{name} {params:?}: {why:?}, not {says:?}");
        }
        assert_eq!(why_unclassified("db_query", &sql("select * from stock", "")), None);
        assert_eq!(why_unclassified("db_find", &doc(&[])), None);
        assert!(why_unclassified("store_read", &[]).is_some_and(|w| w.contains("doesn't say what it touches")), "any other leaf, said generally");
    }

    #[test]
    fn pure_leaves_are_pure() {
        const PURE: &[&str] = &[
            "const", "add", "multiply",
            "subtract", "divide", "compare", "and", "or", "not", "select",
            "math", "max", "min", "aggregate", "atan2", "power", "remainder", "negate", "bitwise", "number_test", "to_number", "number_format",
            "concat", "uppercase", "lowercase", "text_length", "slice", "index_of", "split",
            "text_at", "code_at", "from_codes", "text_contains", "trim", "pad", "repeat", "replace", "normalize", "uri_encode", "uri_decode", "is_well_formed",
            "list", "get", "append", "length", "sum",
            "at", "indices", "entries", "includes", "last_index_of", "reverse", "to_spliced", "with_item", "fill", "copy_within", "sort", "flat", "is_list", "unique",
            "any", "all", "filter", "find", "find_index", "find_last", "find_last_index", "sort_by",
            "values", "from_entries", "merge", "has", "group_by", "same_value", "type_of",
            "date_part", "date_utc", "date_set", "date_text", "date_parse",
            "date_add", "business_day_add", "business_days_between", "is_business_day",
            "decimal_add", "decimal_sub", "decimal_mul", "decimal_div", "decimal_round", "decimal_sum", "decimal_compare",
            "csv_parse", "csv_format",
            "xml_parse", "xml_format", "xml_find", "xml_text", "xml_attribute",
            "gzip", "gunzip", "zip", "unzip",
            "jwt_verify", "jwt_decode",
            "pgp_encrypt", "pgp_verify", "pgp_key",
            "join", "cons", "head", "tail", "is_empty", "pair", "some", "none", "to_text", "as_text", "is_truthy", "guard", "default", "has_value", "drop_null", "called_on", "coalesce", "equals", "strict_equals", "fail", "fold", "map",
        ];
        for name in PURE {
            assert_eq!(kind_of(name, &[]), Some(Kind::Pure), "{name} should be Pure");
        }
    }

    /// The security-relevant direction: every effectful leaf classifies non-`Pure`
    /// (and `pure_is_the_only_non_effectful_kind` holds that every other kind is effectful).
    /// (The cross-crate half — that the host never executes a `Pure`-classified
    /// name — lands with host execution, P2.4.1 / P2.6.1.)
    #[test]
    fn effectful_exemplars_classify() {
        let key = [Param::frozen("key", "var1")];
        assert_eq!(kind_of("store_read", &key), Some(Kind::State));
        assert_eq!(kind_of("store_write", &key), Some(Kind::State));
        assert_eq!(kind_of("clock", &[]), Some(Kind::Driver));
        assert_eq!(kind_of("random", &[]), Some(Kind::Driver));
        assert_eq!(kind_of("egress", &[]), Some(Kind::Sink));
    }

    /// An unknown leaf fails closed: `None`, never `Some(Pure)`.
    #[test]
    fn unknown_is_none() {
        assert_eq!(kind_of("xyzzy", &[]), None);
        assert_eq!(kind_of("", &[]), None);
        assert_ne!(kind_of("definitely_not_a_primitive", &[]), Some(Kind::Pure));
        // The manifest it is projected from: none, not an empty one.
        assert_eq!(capabilities_of("xyzzy", &[]), None);
        assert_eq!(capabilities_of("", &[]), None);
    }

    #[test]
    fn pure_is_the_only_non_effectful_kind() {
        assert!(!Kind::Pure.is_effectful());
        assert!(Kind::Driver.is_effectful());
        assert!(Kind::State.is_effectful());
        assert!(Kind::Sink.is_effectful());
    }

    // ── effects_of: the derived (composite) kind ────────────────────────────

    #[test]
    fn a_closure_costs_its_units_however_it_shares_or_nests_them() {
        // Each level reaches the one below twice (as a child, and as a `map`'s `fn`): 2^300
        // paths over 901 units. A walk that followed every path wouldn't finish.
        let mut store = MapResolver::new();
        let mut below = store.insert(prim("clock")).unwrap();
        for _ in 0..300 {
            let child = store.insert(composite(vec![below])).unwrap();
            let mapped = store.insert(map_over(&below)).unwrap();
            below = store.insert(composite(vec![child, mapped])).unwrap();
        }
        let top = composite(vec![below]);
        let caps = capabilities(&top, &store);
        assert!(caps.contains(Capability::Clock));
        assert_eq!(caps.len(), 1);
        // A deep chain of single references, walked on a small stack.
        let mut store = MapResolver::new();
        let mut below = store.insert(prim("clock")).unwrap();
        for _ in 0..20_000 {
            below = store.insert(composite(vec![below])).unwrap();
        }
        let top = composite(vec![below]);
        let caps = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || capabilities(&top, &store)).unwrap().join().unwrap();
        assert!(caps.contains(Capability::Clock));
    }

    #[test]
    fn mixed_axes_are_preserved_not_collapsed() {
        // clock (Driver) + egress (Sink) ⇒ {Driver, Sink}, not one "worst" bucket.
        let mut store = MapResolver::new();
        let clock = store.insert(prim("clock")).unwrap();
        let egress = store.insert(prim("egress")).unwrap();
        let comp = composite(vec![clock, egress]);
        let fx = effects_of(&comp, &store);
        assert!(fx.contains(Kind::Driver));
        assert!(fx.contains(Kind::Sink));
        assert!(!fx.contains(Kind::State));
        assert_eq!(fx.len(), 2);
    }

    #[test]
    fn map_over_pure_fn_is_pure() {
        let mut store = MapResolver::new();
        let dbl = store.insert(prim("multiply")).unwrap();
        let map = map_over(&dbl);
        assert!(effects_of(&map, &store).is_pure());
    }

    #[test]
    fn unknown_leaf_saturates() {
        let mut store = MapResolver::new();
        let unknown = store.insert(prim("frobnicate")).unwrap();
        let comp = composite(vec![unknown]);
        let fx = effects_of(&comp, &store);
        assert!(fx.contains(Kind::Driver));
        assert!(fx.contains(Kind::State));
        assert!(fx.contains(Kind::Sink));
        assert_eq!(fx.len(), 3);
    }

    #[test]
    fn unresolvable_child_saturates() {
        // A child hash absent from the resolver fails closed, never silently pure.
        let store = MapResolver::new();
        let missing: Hash = [0u8; 32];
        let comp = composite(vec![missing]);
        let fx = effects_of(&comp, &store);
        assert_eq!(fx.len(), 3);
        assert!(!fx.is_pure());
    }

    #[test]
    fn pure_is_never_a_set_member() {
        // The empty-set invariant: purity is ∅, and `Pure` is never inserted.
        let store = MapResolver::new();
        let fx = effects_of(&prim("add"), &store);
        assert!(fx.is_pure());
        assert!(!fx.contains(Kind::Pure));
        assert_eq!(fx.iter().count(), 0);
    }

    // ── P2.3.1: the capability manifest (primary classification) ────────────

    #[test]
    fn effectful_leaves_declare_their_caps() {
        let egress = capabilities_of("egress", &[]).unwrap();
        assert!(egress.contains(Capability::NetworkEgress));
        assert_eq!(egress.len(), 1);

        let store_read = capabilities_of("store_read", &[Param::frozen("key", "var1")]).unwrap();
        assert!(store_read.contains(Capability::StateRead("var1".to_string())));
        assert_eq!(store_read.len(), 1);

        let store_write = capabilities_of("store_write", &[Param::frozen("key", "var1")]).unwrap();
        assert!(store_write.contains(Capability::StateWrite("var1".to_string())));
        assert_eq!(store_write.len(), 1);

        let clock = capabilities_of("clock", &[]).unwrap();
        assert!(clock.contains(Capability::Clock));
        assert_eq!(clock.len(), 1);
    }

    #[test]
    fn is_sourced_splits_input_from_output() {
        use Capability::*;
        // sourced (input-side): drivers and the state *read*
        for c in [Clock, NetworkIngress, FileRead("inbox".to_string()), FileArrival("inbox".to_string()), SecretAccess, Random, StateRead("var1".to_string())] {
            assert!(c.is_sourced(), "{c:?} should be sourced");
        }
        // performed (output-side): sinks and the state *write*
        for c in [NetworkEgress, FileWrite("reports".to_string()), Spawn, StateWrite("var1".to_string())] {
            assert!(!c.is_sourced(), "{c:?} should be performed");
        }
    }

    #[test]
    fn fine_distinguishes_what_coarse_loses() {
        // The motivating case: Clock and SecretAccess both project to Driver, yet
        // are distinct capabilities — kind is lossy where capabilities are not.
        assert_eq!(Capability::Clock.kind(), Kind::Driver);
        assert_eq!(Capability::SecretAccess.kind(), Kind::Driver);
        assert_ne!(Capability::Clock, Capability::SecretAccess);
        assert_eq!(Capability::NetworkEgress.kind(), Kind::Sink);
        assert_eq!(Capability::StateRead("var1".to_string()).kind(), Kind::State);
        assert_eq!(Capability::StateWrite("var1".to_string()).kind(), Kind::State);
    }

    #[test]
    fn capability_kind_is_never_pure() {
        use Capability::*;
        for cap in [
            Clock, NetworkIngress, FileRead("inbox".to_string()), SecretAccess, Random, StateRead("var1".to_string()),
            StateWrite("var1".to_string()), NetworkEgress, HttpRequest("api.example.com".to_string()),
            FileWrite("reports".to_string()), Spawn,
        ] {
            assert_ne!(cap.kind(), Kind::Pure, "{cap:?} must project to an effect");
        }
    }

    #[test]
    fn state_cell_leaf_without_a_key_is_unrecognized() {
        // A real, deliberate decision, not an incidental side effect of adding the
        // param: `store_read`/`store_write` with no resolvable key fail closed the
        // *same way* an unknown name does — not "some anonymous state," not ∅.
        assert_eq!(capabilities_of("store_read", &[]), None); // no key param at all
        assert_eq!(capabilities_of("store_write", &[]), None);
        assert_eq!(
            capabilities_of("store_read", &[Param::frozen("key", "")]),
            None // frozen to an empty string — no real key
        );
        assert_eq!(
            capabilities_of("store_read", &[Param::open("key", "some_binding")]),
            None // an unfilled hole — not yet a concrete key
        );
        // A key param present under the wrong name doesn't accidentally satisfy it.
        assert_eq!(capabilities_of("store_read", &[Param::frozen("wrong_name", "var1")]), None);
    }

    // ── P2.3.2: capability union, surfaced before import ────────────────────

    #[test]
    fn buried_egress_surfaces_before_import() {
        // The governing I9 test: a `NetworkEgress` buried three levels down
        // surfaces at the top — nothing exfiltrates silently.
        let mut store = MapResolver::new();
        let egress = store.insert(prim("egress")).unwrap();
        let inner = store.insert(composite(vec![egress])).unwrap();
        let mid = store.insert(composite(vec![inner])).unwrap();
        let pure = store.insert(prim("const")).unwrap();
        let top = composite(vec![mid, pure]);
        let caps = capabilities(&top, &store);
        assert!(caps.contains(Capability::NetworkEgress));
        assert_eq!(caps.len(), 1);
        // Projected to kinds, the same: one Sink, the pure sibling adding nothing.
        let fx = effects_of(&top, &store);
        assert!(fx.contains(Kind::Sink) && fx.len() == 1);
    }

    #[test]
    fn pure_closure_has_empty_manifest() {
        let mut store = MapResolver::new();
        let n = store.insert(prim("const")).unwrap();
        let m = store.insert(prim("multiply")).unwrap();
        let caps = capabilities(&composite(vec![n, m]), &store);
        assert!(caps.is_pure());
        let fx = effects_of(&composite(vec![n, m]), &store);
        assert!(fx.is_pure());
        assert_eq!(fx.len(), 0);
    }

    #[test]
    fn mixed_caps_union_over_closure() {
        let mut store = MapResolver::new();
        let clock = store.insert(prim("clock")).unwrap();
        let egress = store.insert(prim("egress")).unwrap();
        let store_read = store.insert(keyed_state_prim("store_read", "var1")).unwrap();
        let store_write = store.insert(keyed_state_prim("store_write", "var1")).unwrap();
        let comp = composite(vec![clock, egress, store_read, store_write]);
        let caps = capabilities(&comp, &store);
        assert!(caps.contains(Capability::Clock));
        assert!(caps.contains(Capability::NetworkEgress));
        assert!(caps.contains(Capability::StateRead("var1".to_string())));
        assert!(caps.contains(Capability::StateWrite("var1".to_string())));
        assert_eq!(caps.len(), 4);
    }

    #[test]
    fn distinct_state_keys_surface_as_distinct_capabilities() {
        // The actual point of keying: two store_read leaves at DIFFERENT keys don't
        // collapse into one manifest entry the way two bare StateReads used to.
        let mut store = MapResolver::new();
        let var1 = store.insert(keyed_state_prim("store_read", "var1")).unwrap();
        let var2 = store.insert(keyed_state_prim("store_read", "var2")).unwrap();
        let caps = capabilities(&composite(vec![var1, var2]), &store);
        assert!(caps.contains(Capability::StateRead("var1".to_string())));
        assert!(caps.contains(Capability::StateRead("var2".to_string())));
        assert_eq!(caps.len(), 2); // two distinct entries, not deduped to one

        // The same key, referenced twice, IS one entry — a BTreeSet, not a multiset.
        let var1_again = store.insert(keyed_state_prim("store_read", "var1")).unwrap();
        let repeated_caps = capabilities(&composite(vec![var1, var1_again]), &store);
        assert_eq!(repeated_caps.len(), 1);
    }

    #[test]
    fn map_fn_capabilities_surface() {
        // A capability routed through a `map` fn-param cannot hide. The laundering test:
        // `map` is itself Pure, but its `fn` references an egress-bearing unit —
        // following the hash-valued param is what keeps the whole thing from reading as
        // pure, as capabilities and as kinds.
        let mut store = MapResolver::new();
        let egress = store.insert(prim("egress")).unwrap();
        let caps = capabilities(&map_over(&egress), &store);
        assert!(caps.contains(Capability::NetworkEgress));
        let fx = effects_of(&map_over(&egress), &store);
        assert!(!fx.is_pure() && fx.contains(Kind::Sink));
    }

    #[test]
    fn unknown_in_closure_saturates_caps() {
        let mut store = MapResolver::new();
        let unknown = store.insert(prim("frobnicate")).unwrap();
        let caps = capabilities(&composite(vec![unknown]), &store);
        assert_eq!(caps.len(), 24); // every capability — fail closed
        assert!(caps.contains(Capability::SecretAnswer("<unknown>".to_string())), "answering with any secret");
        assert!(caps.contains(Capability::HttpRequest("<unknown>".to_string())), "any host");
        assert!(caps.contains(Capability::CollectionWrite("<unknown>".to_string())), "any collection");
        assert!(caps.contains(Capability::FileWrite("<unknown>".to_string())), "any folder");
        assert!(caps.contains(Capability::ChannelSend("<unknown>".to_string())), "any channel");
        assert!(caps.contains(Capability::DbWrite("<unknown>".to_string())), "any database");
        assert!(caps.contains(Capability::RunsAction("<unknown>".to_string())), "any action");
        assert!(caps.contains(Capability::FileServe("<unknown>".to_string())), "answering with any folder's files");
    }

    #[test]
    fn a_served_file_names_its_folder() {
        let site = [Param::frozen("folder", "site")];
        assert_eq!(capabilities_of("file_serve", &site).unwrap().iter().collect::<Vec<_>>(), [Capability::FileServe("site".into())]);
        assert_eq!(Capability::FileServe("site".into()).kind(), Kind::Sink);
        assert!(!Capability::FileServe("site".into()).is_sourced(), "the host sends it, it is not an input");
        assert!(capabilities_of("file_serve", &[]).is_none(), "a folder names itself");
    }

    #[test]
    fn a_channel_names_itself_in_both_capabilities() {
        let on = |leaf: &str| capabilities_of(leaf, &[Param::frozen("channel", "updates"), Param::frozen("from", "new")]).unwrap();
        assert!(on("channel_send").contains(Capability::ChannelSend("updates".into())));
        assert!(on("channel_subscribe").contains(Capability::ChannelRead("updates".into())));
        assert_eq!(Capability::ChannelSend("x".into()).kind(), Kind::Sink);
        assert!(!Capability::ChannelRead("x".into()).is_sourced(), "a subscription is the host's to hold, not an input");
        assert!(capabilities_of("channel_send", &[]).is_none(), "a channel names itself");
    }

    #[test]
    fn a_waiting_point_and_its_token_name_the_same_capability() {
        let wait = Unit { params: vec![Param::frozen("name", "paid"), Param::frozen("expires", "3600")], ..prim("await") };
        let token = Unit { params: vec![Param::frozen("await", "paid")], ..prim("resume_token") };
        let want = vec![Capability::Await("paid".into())];
        assert_eq!(capabilities_of("await", &wait.params).unwrap().iter().collect::<Vec<_>>(), want);
        assert_eq!(capabilities_of("resume_token", &token.params).unwrap().iter().collect::<Vec<_>>(), want);
        assert!(Capability::Await("paid".into()).is_sourced());
        assert!(capabilities_of("await", &[Param::frozen("name", "a b")]).is_none());
    }

    #[test]
    fn an_approval_names_its_point_and_its_steps() {
        let approval = |name: &str, steps: &str| vec![Param::frozen("name", name), Param::frozen("expires", "3600"), Param::frozen("steps", steps)];
        let caps = capabilities_of("approval", &approval("payout", "person*2")).unwrap();
        assert_eq!(caps.iter().collect::<Vec<_>>(), [Capability::Approval("payout/person*2".into())]);
        let caps = capabilities_of("approval", &approval("payout", "agent:classifier>person:approver")).unwrap();
        assert_eq!(caps.iter().collect::<Vec<_>>(), [Capability::Approval("payout/agent:classifier>person:approver".into())]);
        assert!(Capability::Approval("payout/person*2".into()).is_sourced());
        assert_eq!(Capability::Approval("payout/person*2".into()).kind(), Kind::Driver);
        for (name, steps) in [("payout", "person*0"), ("payout", "person*6"), ("payout", "2"), ("payout", "person*1"), ("payout", "agent"), ("payout", ""), ("a b", "person")] {
            assert!(capabilities_of("approval", &approval(name, steps)).is_none(), "{name} {steps}");
        }
        assert!(capabilities_of("approval", &[Param::frozen("name", "payout"), Param::frozen("expires", "3600")]).is_none(), "no steps");
        // Every two different steps are different items: a version that changes its steps asks
        // for them anew.
        let universe = crate::approval::universe();
        let items: std::collections::BTreeSet<Capability> = universe.iter().flat_map(|s| capabilities_of("approval", &approval("payout", &s.text())).unwrap().iter().collect::<Vec<_>>()).collect();
        assert_eq!(items.len(), universe.iter().collect::<std::collections::BTreeSet<_>>().len());
    }

    #[test]
    fn a_secret_names_itself_and_is_sourced() {
        let named = |n: &str| Unit { params: vec![Param::frozen("name", n)], ..prim("secret") };
        let caps = capabilities_of("secret", &named("stripe_key").params).unwrap();
        assert_eq!(caps.iter().collect::<Vec<_>>(), vec![Capability::SecretRead("stripe_key".into())]);
        assert!(Capability::SecretRead("x".into()).is_sourced());
        assert_eq!(kind_of("secret", &named("k").params), Some(Kind::Driver));
        for bad in ["", "a b", "a/b", &"x".repeat(65)] {
            assert!(capabilities_of("secret", &named(bad).params).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn flow_call_names_the_flow_and_the_action() {
        let call = |flow: &str, action: &str| Unit { params: vec![Param::frozen("flow", flow), Param::frozen("action", action)], ..prim("flow_call") };
        let caps = capabilities_of("flow_call", &call("billing", "charge").params).unwrap();
        assert_eq!(caps.iter().collect::<Vec<_>>(), vec![Capability::RunsAction("billing/charge".into())]);
        assert_eq!(kind_of("flow_call", &call("billing-v2", "charge_2").params), Some(Kind::Sink));
        assert!(!Capability::RunsAction("a/b".into()).is_sourced(), "performed, not supplied");
        for bad in [("", "x"), ("a", ""), ("a/b", "x"), ("a", "x y"), ("a", &"x".repeat(65))] {
            assert!(capabilities_of("flow_call", &call(bad.0, bad.1).params).is_none(), "{bad:?}");
        }
        assert!(capabilities_of("flow_call", &[]).is_none(), "no names, no capability");
    }

    #[test]
    fn http_request_names_its_host_and_nothing_else() {
        let req = |host: &str| Unit { params: vec![Param::frozen("method", "GET"), Param::frozen("host", host)], ..prim("http_request") };
        let caps = capabilities_of("http_request", &req("Hooks.Slack.com").params).unwrap();
        assert_eq!(caps.iter().collect::<Vec<_>>(), vec![Capability::HttpRequest("hooks.slack.com".into())]);
        assert_eq!(kind_of("http_request", &req("a.com").params), Some(Kind::Sink));
        assert!(capabilities_of("http_request", &req("localhost:8080").params).is_some());
        for bad in ["", "https://a.com", "a.com/x", "user@a.com", "a .com", "-a.com", "a..com", "a.com:", "a.com:99999"] {
            assert!(capabilities_of("http_request", &req(bad).params).is_none(), "{bad:?}");
        }
        assert!(capabilities_of("http_request", &[]).is_none(), "no host, no capability");
    }

    #[test]
    fn effects_is_the_projection_of_capabilities() {
        // The structural invariant: effects_of is exactly capabilities projected
        // through Capability::kind — one source of truth, one walk.
        let mut store = MapResolver::new();
        let clock = store.insert(prim("clock")).unwrap();
        let egress = store.insert(prim("egress")).unwrap();
        let comp = composite(vec![clock, egress]);
        let projected: std::collections::BTreeSet<Kind> =
            capabilities(&comp, &store).iter().map(|c| c.kind()).collect();
        let fx = effects_of(&comp, &store);
        assert!(fx.contains(Kind::Driver) && fx.contains(Kind::Sink));
        assert_eq!(fx.iter().collect::<std::collections::BTreeSet<_>>(), projected);
    }
}