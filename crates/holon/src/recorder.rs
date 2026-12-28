//! A deployment's flow log: one entry per run (a request on its port, a `/trigger`, a clock tick)
//! holding everything that run depended on and everything it produced.
//!
//! Evaluation is pure and deterministic, so an entry is enough to run it again exactly: the
//! request record, the state the run read (`state_before`), and the sourced values (clock,
//! random, ingress) are its whole input. The editor's view mode replays entries node by node
//! from just this, to show what every node computed and to step through a past run.
//!
//! The newest entries per deployment are kept in memory, and in a file of the deployment's own
//! beside the deployments file (`<deployments>.logs/<slug>.jsonl`, a JSON line per entry,
//! owner-only), so a restart reads them back and replay still has them. How many, and for how
//! long, is the deployment's retention (its `keep_runs` and `keep_run_days` limits,
//! permissions.rs; the host's `--keep-runs`, [`DEFAULT_KEEP`] without it, at any age). An entry is
//! written as the control plane serves it: secrets and tokens already redacted. The file is cut
//! back to the newest it keeps once it holds twice that, or once its oldest line is a day past the
//! age it keeps; it always keeps its newest line, which carries the numbering and the chain on. A
//! line half-written by a crash is skipped.
//!
//! The file is a hash chain: each entry's `prev` is the BLAKE3 hash of the line before it, exactly
//! as written. Cutting the file back keeps the newest lines byte for byte, so the chain still
//! checks from the oldest line kept (whose `prev` names one no longer there). Opening the file
//! checks it: an entry whose `prev` isn't the line before it (one changed, removed or inserted
//! outside holon) is a break, reported by its seq. Entries from before the chain (no `prev`)
//! check only once one with a `prev` has been seen.
//!
//! A line that couldn't be written (a full disk) leaves the chain where it was: the next line
//! written follows the last one that was, and says from which run on the lines before it were lost
//! (`lost_since`), so a run it lost reads as lost, not removed, and the witness is sent no head
//! that no line has. Lines lost just before a restart are said by no line, as a crash's are; a
//! crash that cut a run off after its commit, before its line, leaving the state ahead of the log,
//! is said by an event as the server starts again (`persist::note_cut_off_runs`).
//!
//! Each line names the shape it is written in ([`RECORD_FORMAT`]) and the Holon that wrote it
//! (`format`, `holon`): `holon verify` runs again only a line in the shape this Holon writes, and
//! says of any other which Holon checks it (verify.rs, [`Format`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::sync::Mutex;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use holon_core::Value;

use crate::at_rest::{role, Framed, LineSeal};
use crate::failing::Failed;
use crate::paths::Place;
use std::borrow::Cow;
use crate::{PerformedEntry, SValue};

/// How many entries a deployment keeps when the host doesn't say; older ones drop off the front.
pub const DEFAULT_KEEP: usize = 500;

/// The shape of the line this Holon writes for a run: what each field says, and how a run's steps
/// are made again from it. `holon verify` runs again only a line in this shape (verify.rs); of a
/// line in another, it says which Holon wrote it and that that one checks it. Raised whenever a
/// line this Holon wrote would no longer check as it did: `tests::kept_records` keeps a record of
/// each shape and fails, saying so, when the one of this shape stops checking.
pub(crate) const RECORD_FORMAT: u32 = 1;

/// The shape a run's line is written in ([`RECORD_FORMAT`]): this Holon's for an entry it makes, 0
/// for a line read back from before lines named it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(transparent)]
pub struct Format(pub u32);

impl Default for Format {
    fn default() -> Format {
        Format(RECORD_FORMAT)
    }
}

impl Format {
    /// A line from before lines named their shape.
    pub fn none() -> Format {
        Format(0)
    }

    fn is_none(&self) -> bool {
        self.0 == 0
    }

    /// Whether it is the shape this Holon writes and checks.
    pub fn is_this_holons(&self) -> bool {
        self.0 == RECORD_FORMAT
    }
}

/// The version of the Holon that wrote a run's line: this one's for an entry it makes, empty for a
/// line read back from before lines named it. Said, not checked: no run again makes it, as none
/// makes when a run ran.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(transparent)]
pub struct Writer(pub Cow<'static, str>);

impl Default for Writer {
    fn default() -> Writer {
        Writer(Cow::Borrowed(env!("CARGO_PKG_VERSION")))
    }
}

impl Writer {
    /// A line from before lines named their writer.
    pub fn none() -> Writer {
        Writer(Cow::Borrowed(""))
    }

    fn is_none(&self) -> bool {
        self.0.is_empty()
    }
}

static KEEP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(DEFAULT_KEEP);

/// How many entries each deployment's log keeps from now on (the server sets it once, at start;
/// at least 1).
pub fn set_keep(n: usize) {
    KEEP.store(n.max(1), std::sync::atomic::Ordering::Relaxed);
}

/// How many entries each deployment's log keeps.
pub fn keep() -> usize {
    KEEP.load(std::sync::atomic::Ordering::Relaxed)
}

/// A line's hash in the chain, hex.
pub fn line_hash(line: &str) -> String {
    blake3::hash(line.as_bytes()).to_hex().to_string()
}

/// The hash of the line numbered `seq` after the line hashed `prev` with `body` ([`Made`]), and
/// its length, as [`line_hash`] of the line made whole would say, without making it: under the
/// log's lock, nothing is copied that needn't be (docs/engineering/themes/performance.md).
pub(crate) fn chain_hash(seq: u64, prev: &str, body: &str) -> (String, usize) {
    let mut digits = [0u8; 20];
    let seq = crate::at_rest::decimal(seq, &mut digits);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"{\"seq\":").update(seq);
    let mut len = 7 + seq.len();
    if !prev.is_empty() {
        hasher.update(b",\"prev\":\"").update(prev.as_bytes()).update(b"\"");
        len += 10 + prev.len();
    }
    hasher.update(body.as_bytes());
    (hasher.finalize().to_hex().to_string(), len + body.len())
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
// A field left out when empty reads back empty.
#[serde(default)]
pub struct LogEntry {
    /// Increases by one per entry, across sessions; `GET …/log?after=` reads past it.
    pub seq: u64,
    /// The hash of the line before it in the log file (hex; see the module docs). Empty for the
    /// first entry, and for entries written before the chain.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prev: String,
    /// When the lines of the runs before it couldn't be written to the file (a full disk, say):
    /// the seq of the first of them, each up to it lost. Its `prev` is the line before them, the
    /// last one written, so the chain goes on whole and a run it lost reads as lost, not removed.
    /// Absent when none was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost_since: Option<u64>,
    /// The shape its line is written in, and the Holon that wrote it (module docs): absent from a
    /// line written before lines named them, which reads back as none.
    #[serde(default = "Format::none", skip_serializing_if = "Format::is_none")]
    pub format: Format,
    #[serde(default = "Writer::none", skip_serializing_if = "Writer::is_none")]
    pub holon: Writer,
    /// The run session it happened in.
    pub session: u32,
    /// When it started, milliseconds since the epoch.
    pub at_ms: u64,
    pub duration_ms: f64,
    /// `"request"` (on the deployment's port), `"trigger"` (`POST /trigger`) or `"tick"`.
    pub kind: String,
    /// The matched route, e.g. `"GET /todos/:id"`; `None` for ticks, triggers, unrouted requests.
    pub route: Option<String>,
    /// The request's method and URL, for a request.
    pub method: Option<String>,
    pub url: Option<String>,
    /// The HTTP status answered, for a request.
    pub status: Option<u16>,
    /// The request record the endpoint received.
    pub request: Option<SValue>,
    /// Its body, when it was longer than [`BODY_INLINE`]: kept by hash in the blob store (blobs.rs),
    /// as a file text is, and not in the entry. Its places here (`request`'s `body`, the sourced
    /// `NetworkIngress`) then hold an empty text, and what runs it again puts it back
    /// ([`LogEntry::put_body`]). A caller decides how big a body is, and the log's lines, the
    /// entries a log keeps in memory and what reads them hold none of it (release audit D1).
    /// Its `blob` is absent when it couldn't be kept: the run stays provable by its hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<LoggedFile>,
    /// The sourced values the run saw, by capability (`"Clock"`, `"Random"`, `"NetworkIngress"`).
    pub sourced: Vec<(String, SValue)>,
    /// The deployment's state when the run began: what every `store_read` saw.
    pub state_before: BTreeMap<String, SValue>,
    /// The state it left, once it committed: the hash of a snapshot in the content store
    /// (`restore::save_snapshot`), what `holon restore --to-run` puts back. Absent for a
    /// deployment without state, a run that didn't commit, and one that changed none whose
    /// snapshot couldn't be kept (`firing::keep_state`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_after: Option<String>,
    /// Where it stands among the commits to the deployment's state, which its seq may not say:
    /// absent for a deployment without state, and for a run that panicked or was turned away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Commit>,
    /// The unit's settled outputs (an endpoint's: response first, then effects).
    pub outputs: Vec<Option<SValue>>,
    /// The effects the host performed.
    pub performed: Vec<PerformedEntry>,
    /// The effects its handler held and didn't make, each with why (skipped.rs): a value absent,
    /// at every level but the flow's own condition, which the views work out again; or the host
    /// refused it. Absent when none was, and for a run that failed or waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// The response body sent, for a request (as text, cut at 64 KiB).
    pub response_body: Option<String>,
    /// Why the run failed before it could settle, if it did.
    pub error: Option<String>,
    /// Why its handler failed where a line of it failed outside a `try` (S2, 2f): the failure no
    /// `try` caught, `Name: message`, for a handler that answers no request (a clock, a file, a
    /// mail, a feed, a queue, a websocket's block, an action; a route's says so by its 500). What
    /// it did before that line stands, as an uncaught exception leaves it in JavaScript.
    /// `‹withheld›` in every run of a handler where whether it failed is a secret's to say, failed
    /// or not. Absent where it didn't fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncaught: Option<String>,
    /// When each step ran, relative to the run's start (see [`Timer`]).
    #[serde(default)]
    pub timeline: Vec<NodeTiming>,
    /// The outbound requests the run made, round by round (`http_request`, §4.1): replay answers
    /// from these instead of the network. Absent when it made none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<LoggedRound>,
    /// Where each of its limits ran out, for a run one stopped (its `error` says which, in its
    /// words): the server's account of where, which `holon verify` makes the run stop at again,
    /// counting none of its steps, fuel, bytes or time, and holds everything before it to
    /// (owner 2026-12-26, "Yes, in stage 3"). Absent for any other run, and in entries logged
    /// before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<LoggedStop>,
    /// Where the server dropped what it did, past a limit it holds a run's writes and sends to once
    /// the run is over (`firing::past_its_limits`; its `error` says which, in its words), or the
    /// packs a part that settled waiting settled (with no error: it goes on waiting): which limit,
    /// and the number it was set to. `holon verify` runs it to its end and drops it again by the
    /// same check, at the server's own number, or at this one where its deployment or its queue
    /// sets it (owner 2026-12-27, "Yes, in stage 3"). Absent for any other run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<LoggedDrop>,
    /// The run's id (hex; §4.4), recomputable from this entry with `nonce`. Empty for a request
    /// that matched no route (no run).
    pub run_id: String,
    /// The deployment version it ran on (the deployment's unit then, hex; for a resumed part, the
    /// version its run started on). View mode shows that version's canvas
    /// (`GET …/text?unit=`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    pub nonce: String,
    /// The grant (hash, hex) the run was held to.
    pub grant: String,
    /// The waiting points it settled waiting at (a parked run's part), if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parked: Vec<String>,
    /// For a part that settled waiting: the packs it had settled, the sends that didn't wait,
    /// which go out as it parks (channels.rs). A later part sends only the ones these didn't.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub progress: Vec<PerformedEntry>,
    /// For a resumed part: the events delivered to its waiting points so far.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, SValue>,
    /// The collection reads it made, by node path, and what each answered: replay answers them
    /// from here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<LoggedRead>,
    /// How many times it ran again because what it read changed before it could commit.
    #[serde(skip_serializing_if = "is_zero")]
    pub retries: u32,
    /// The keys it claimed before calling out (`docs/L4s/key-claims-L4.md`): how long each waited
    /// for another run, and whether holding it showed what it read had changed (then it ran again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<LoggedClaim>,
    /// How long each part of saving what it changed took (firing.rs's `commit` and `keep_state`),
    /// so a slow save is read from the run itself. Absent for a run that saved nothing: a
    /// deployment without state, a run that failed, waits or was turned away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saving: Option<LoggedSaving>,
    /// Who sent the request over the control plane (`holon mcp`'s `call`, as its agent `claude`;
    /// the editor's request tester, as `ada`), when it came that way: a request on the
    /// deployment's own port names nobody.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The secrets the run was given, by name: the version and fingerprint its marks name
    /// (`v3 #a1b2c3d4`, `‹secret:name v3 #a1b2c3d4›`), so which value it had shows even where it
    /// logged none, and `holon verify` stands in the same marks. Absent in entries logged before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, String>,
    /// What each secret it was given is held to, by name ([`Committed`]): where its value is
    /// kept, and a commitment to the value. Beside `secrets`, which stays what a mark reads as.
    /// Absent in entries logged before, and for a secret whose salt the store couldn't open.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub committed: BTreeMap<String, Committed>,
    /// Whether text the run had looked like a mark the log writes in place of a value it never
    /// holds (`‹secret:name›`, `‹token:name›`), and was escaped: each `‹` of its own before one
    /// written twice, so that a mark is only ever one the log wrote (`secrets::write_marked`).
    /// Absent when nothing was, and in entries logged before look-alikes were escaped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub escaped: bool,
    /// Each value the run computed from a secret that its marks stand for (`‹derived #7c1e9a02›`),
    /// by its whole hash, in hex, in order: `secrets::derived_hash` of the value, keyed by the
    /// salts of the secrets the run was given and bound to the run's id. A mark is the first
    /// eight digits of one of these. Whoever later holds the secrets and their salts computes
    /// the value again and compares; without them it says nothing of the value. Absent when the
    /// run computed none, and in entries logged before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived: Vec<String>,
    /// Whether its record withholds what the run may have computed from a secret: not every such
    /// value could be marked ([`Born::whole`]: one no mark stands for, a step giving a secret's
    /// value or one computed from it too large to keep, or computed where the log follows no
    /// steps), so each step that may compute from one is kept without its outputs
    /// and a request fed one says `‹withheld›` (`firing::without_secret_derived`). Absent when
    /// the run computed nothing from a secret, or marked every value it did: then its record
    /// keeps each such step's outputs, those values as their marks. `holon verify` holds the line
    /// to what it says, either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
    /// The credentials its calls answered, until the entry is logged (`log_run`): not part of it.
    #[serde(skip)]
    pub answered: AnswerTokens,
    /// The values it computed from a secret, until the entry is logged: not part of it.
    #[serde(skip)]
    pub born: Born,
    /// The mails it sent, through which and each message whole, until the entry is logged and
    /// they are spooled (mails.rs): the log keeps them in `performed`, their attachments by hash.
    #[serde(skip)]
    pub mails: Vec<(String, holon_core::Value)>,
    /// The messages it sent to queues, to which and each message whole, until the entry is logged
    /// and they are spooled (queues.rs): the log keeps them in `performed`.
    #[serde(skip)]
    pub queued: Vec<(String, holon_core::Value)>,
    /// The lines it wrote to its log (`console.log` and the rest), each its level and its value,
    /// until the entry is logged and they are written beside it (logs.rs): no part of it.
    #[serde(skip)]
    pub lines: Vec<(String, holon_core::Value)>,
}

/// An effect a run's handler held and didn't make (skipped.rs): which, why, and where that
/// began. It holds no value of the run's: paths of steps, a leaf's name, fixed words, and what
/// the deployed unit names (a state key, a host, an action), so it says nothing a guarded value
/// (a secret, a tainted or a never-kept one) would.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Skipped {
    /// The effect, as `performed` names one: `StateWrite("last")`, `RunsAction("shop/pay")`.
    pub effect: String,
    /// Why: `read` (a read found nothing), `missing` (a value lacked a field or an item),
    /// `failed` (a `throw`, a module), `withheld` (where it began may be computed from a secret),
    /// `refused` (made, and the host refused it). `condition` (the flow's own test came out false)
    /// is never kept: the views work it out again.
    pub level: String,
    /// The step that would have made it, by its path in the run's steps; none for a refused one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<u32>,
    /// The step where its absence began, and its leaf; neither for a withheld or a refused one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<u32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub leaf: String,
    /// Where that step is a read, its place in the entry's `reads`: what it asked, as the record
    /// keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<usize>,
    /// The record doesn't see past `from` (a function applied by `map` or `fold`, a step deeper
    /// than it keeps): as far as it sees.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unseen: bool,
    /// For a refused one, which rule refused it, in fixed words.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rule: String,
}

/// A run as the list of runs says it (`GET …/log/heads`, run.view's; the audit register's R55):
/// when it ran, what started it, its status, how long, who by, where it waits, whether it left a
/// state to restore to. Never its values: its URL (its query is the request's), its request and
/// answer, its steps, what it read, sent or failed with are run.steps', in the whole entry. Made
/// field by field, so a field added to [`LogEntry`] stays out of the list until it is named here
/// (`the_list_of_runs_says_what_it_names`).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RunHead {
    pub seq: u64,
    pub session: u32,
    pub at_ms: u64,
    pub duration_ms: f64,
    pub kind: String,
    /// The matched route's pattern, `"GET /todos/:id"`, not the URL.
    pub route: Option<String>,
    pub method: Option<String>,
    pub status: Option<u16>,
    /// Whether it failed ([`ran_failed`]): before it could settle, a 5xx it answered (one its
    /// handler answers on purpose too, as the editor counts it), or (S2, 2f) a line of its handler
    /// failed outside a `try`, where its record says so. A 5xx of a run that waits isn't. Not
    /// why, which may say a value.
    pub failed: bool,
    /// Whether it left a state a restore can put back (its `state_after`): not the state, nor its
    /// hash, which would let a guess at the state be checked (state.view's, R56).
    pub left_state: bool,
    pub by: Option<String>,
    pub run_id: String,
    pub unit: String,
    /// The waiting points it settled waiting at, by name.
    pub parked: Vec<String>,
    pub retries: u32,
    pub lost_since: Option<u64>,
}

impl From<&LogEntry> for RunHead {
    fn from(e: &LogEntry) -> RunHead {
        RunHead {
            seq: e.seq,
            session: e.session,
            at_ms: e.at_ms,
            duration_ms: e.duration_ms,
            kind: e.kind.clone(),
            route: e.route.clone(),
            method: e.method.clone(),
            status: e.status,
            failed: ran_failed(e),
            left_state: e.state_after.is_some(),
            by: e.by.clone(),
            run_id: e.run_id.clone(),
            unit: e.unit.clone(),
            parked: e.parked.clone(),
            retries: e.retries,
            lost_since: e.lost_since,
        }
    }
}

/// How much of a value a brief keeps (`GET …/log?brief=1`, [`brief`]): a text's first characters,
/// a list's first items, a record's first fields, and so deep.
pub const BRIEF_TEXT: usize = 160;
pub const BRIEF_ITEMS: usize = 8;
pub const BRIEF_DEPTH: usize = 6;

/// A run's whole entry made brief, for a page listing many (the web console's runs): every value
/// in it cut to its first part (one rule: [`BRIEF_TEXT`] characters of a text or bytes, the first
/// [`BRIEF_ITEMS`] items of a list or fields of a record, [`BRIEF_DEPTH`] levels deep), its
/// answer's body, error and URL cut the same, and its timeline (each step's values) left out. The
/// rest is as whole: what it read, sent and did, by count and kind. `brief: true` says so, and a
/// page shows a run's values from the whole entry, asked for by its seq (`?after=&through=`).
/// Run.steps', as the whole entry is: a preview of a value is still the value's.
/// Why: a run of a flow that builds a page holds each step's value, 170 KB a run in the owner's
/// hq flow (2026-11-20); the console read 200 of them whole, 33 MB, on each page and tab, and
/// froze the browser. The cut keeps what a list shows (a label, an outcome, what went out, the
/// files written) and drops what only one run's page shows.
pub fn brief(entry: &LogEntry) -> serde_json::Value {
    let mut v = serde_json::to_value(entry).unwrap_or_default();
    if let serde_json::Value::Object(fields) = &mut v {
        fields.remove("timeline");
        for key in ["response_body", "error", "uncaught", "url"] {
            if let Some(serde_json::Value::String(s)) = fields.get_mut(key) {
                cut_text(s);
            }
        }
        for (_, field) in fields.iter_mut() {
            cut_values(field);
        }
        fields.insert("brief".into(), serde_json::Value::Bool(true));
    }
    v
}

/// The types an [`SValue`](holon_core::SValue) says it is, as its JSON names them.
const VALUE_TYPES: &[&str] = &["Number", "Boolean", "Text", "List", "Effect", "Sum", "Record", "Bytes"];

fn is_value(v: &serde_json::Value) -> bool {
    v.as_object().is_some_and(|o| o.len() == 2 && o.contains_key("value") && o.get("type").and_then(|t| t.as_str()).is_some_and(|t| VALUE_TYPES.contains(&t)))
}

/// Every value in `v`, wherever it sits in an entry, cut by [`brief`]'s rule.
fn cut_values(v: &mut serde_json::Value) {
    if is_value(v) {
        cut_value(v, 0);
        return;
    }
    match v {
        serde_json::Value::Array(items) => items.iter_mut().for_each(cut_values),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(cut_values),
        _ => {}
    }
}

fn cut_value(v: &mut serde_json::Value, depth: usize) {
    if depth >= BRIEF_DEPTH {
        *v = serde_json::json!({ "type": "Text", "value": "…" });
        return;
    }
    let ty = v["type"].as_str().unwrap_or_default().to_string();
    let inner = &mut v["value"];
    match (ty.as_str(), inner) {
        ("Text", serde_json::Value::String(s)) => cut_text(s),
        // Base64, cut at a whole group (BRIEF_TEXT is a multiple of 4), so it still reads as bytes:
        // the first of them.
        ("Bytes", serde_json::Value::String(s)) => s.truncate(BRIEF_TEXT.min(s.len())),
        ("List", serde_json::Value::Array(items)) => {
            items.truncate(BRIEF_ITEMS);
            items.iter_mut().for_each(|i| cut_value(i, depth + 1));
        }
        // A record's fields, as `[key, value]` pairs.
        ("Record", serde_json::Value::Array(fields)) => {
            fields.truncate(BRIEF_ITEMS);
            for f in fields.iter_mut() {
                if let Some(value) = f.get_mut(1) {
                    cut_value(value, depth + 1);
                }
            }
        }
        ("Effect" | "Sum", serde_json::Value::Object(o)) => {
            if let Some(payload) = o.get_mut("payload") {
                cut_value(payload, depth + 1);
            }
        }
        _ => {}
    }
}

fn cut_text(s: &mut String) {
    if let Some((at, _)) = s.char_indices().nth(BRIEF_TEXT) {
        s.truncate(at);
        s.push('…');
    }
}

/// Where a run stands among the commits to its deployment's state (firing.rs). Each run of a
/// stateful deployment commits under the state's lock, a run that only read too, and each commit
/// is counted there; its line is numbered after, outside that lock, so two runs committing close
/// together may be numbered the other way round. `holon verify` takes the run a run began after
/// from here, not from the line before it (verify.rs, `check_states`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Commit {
    /// The state its commits are counted in: a random id the server gives it each time it loads
    /// the state, or a deploy first makes it (`claims::StateCell`).
    pub cell: String,
    /// The commit it began after: the state it began from is the one that commit left (0: the
    /// state as the server loaded it). None for a resumed part, which began from its run's first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// Its own, once it committed; a restore or a stop's run again counts one too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u64>,
}

/// The longest request body a log entry holds itself, as its line writes it (`json_len`): a longer
/// one is kept by hash ([`LogEntry::body`]).
pub(crate) const BODY_INLINE: usize = 64 * 1024;

/// How many bytes `s` takes in a JSON string, its quotes left out: a quote, a backslash and the
/// control characters with a short escape two, the other control characters six. Counted, not
/// written; past `BODY_INLINE` it stops counting.
pub(crate) fn json_len(s: &str) -> usize {
    let mut n = 0;
    for b in s.bytes() {
        n += match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0..0x20 => 6,
            _ => 1,
        };
        if n > BODY_INLINE {
            break;
        }
    }
    n
}

impl LogEntry {
    /// Whether its record says a line of its handler failed outside a `try` ([`LogEntry::uncaught`]):
    /// not where that is withheld, as a secret's to say in every run.
    pub fn says_uncaught(&self) -> bool {
        self.uncaught.as_deref().is_some_and(|u| u != crate::taint::WITHHELD)
    }

    /// The places its request's body is in: `request`'s `body` and the sourced `NetworkIngress`,
    /// each a text.
    fn body_places(&mut self) -> Vec<&mut String> {
        let mut places = Vec::new();
        if let Some(SValue::Record(fields)) = &mut self.request
            && let Some((_, SValue::Text(body))) = fields.iter_mut().find(|(k, _)| k == "body")
        {
            places.push(body);
        }
        for (name, value) in &mut self.sourced {
            if name == "NetworkIngress"
                && let SValue::Text(body) = value
            {
                places.push(body);
            }
        }
        places
    }

    /// Its request's body taken out, when it is longer than [`BODY_INLINE`] as the log writes it
    /// (`json_len`: a control character is six bytes there) and every place holds it: each place
    /// left an empty text. None: it stays where it is.
    pub(crate) fn take_body(&mut self) -> Option<String> {
        let mut places = self.body_places();
        let first = places.first()?;
        if json_len(first) <= BODY_INLINE || places.iter().any(|p| **p != **first) {
            return None;
        }
        let body = std::mem::take(*places.first_mut()?);
        places.iter_mut().skip(1).for_each(|p| p.clear());
        Some(body)
    }

    /// `body` put back in each of its places ([`LogEntry::take_body`]).
    pub(crate) fn put_body(&mut self, body: &str) {
        for place in self.body_places() {
            *place = body.to_string();
        }
    }

    /// Each value the entry holds of what its run had, whatever started it: its request (a
    /// message, an input), what it read and was given, each node's outputs, what it performed and
    /// sent, each call it made and its answer. What a redactor goes over (`Redactor::entry`), and
    /// where a tainted key's value is looked for (`data::tainted`): one list, so the two can't
    /// part. Its texts apart ([`LogEntry::texts_mut`]).
    pub(crate) fn values_mut(&mut self, f: &mut impl FnMut(&mut SValue)) {
        self.request.iter_mut().for_each(&mut *f);
        self.sourced.iter_mut().for_each(|(_, v)| f(v));
        self.state_before.values_mut().for_each(&mut *f);
        self.outputs.iter_mut().flatten().for_each(&mut *f);
        self.performed.iter_mut().for_each(|p| f(&mut p.payload));
        self.progress.iter_mut().for_each(|p| f(&mut p.payload));
        self.events.values_mut().for_each(&mut *f);
        for read in &mut self.reads {
            f(&mut read.request);
            read.answer.iter_mut().for_each(&mut *f);
        }
        for t in &mut self.timeline {
            t.outputs.iter_mut().flatten().flatten().for_each(&mut *f);
        }
        for round in &mut self.rounds {
            for x in &mut round.exchanges {
                f(&mut x.request);
                f(&mut x.response);
            }
        }
    }

    /// Its texts of what its run had: its answer's body, its error, its method and URL, why a node
    /// gave nothing (a thrown message, a module's error), and the keys it claimed (an item's, a
    /// row's, a file's name). With [`LogEntry::values_mut`], every text of the entry a run could
    /// have put a secret into: the rest hold none (`secrets.rs`,
    /// `every_text_a_log_entry_holds_is_redacted_or_named_as_no_run_data`).
    pub(crate) fn texts_mut(&mut self) -> impl Iterator<Item = &mut String> {
        [&mut self.response_body, &mut self.error, &mut self.uncaught, &mut self.method, &mut self.url]
            .into_iter()
            .flatten()
            .chain(self.timeline.iter_mut().filter_map(|t| t.reason.as_mut()))
            .chain(self.claims.iter_mut().map(|c| &mut c.key))
    }

    /// Whether a Bytes value among those a redactor goes over ([`LogEntry::values_mut`], the same
    /// walk) holds a `‹` in its UTF-8. A redactor walks bytes as their valid UTF-8 runs
    /// (`secrets::bytes_texts_mut`), and `‹` is always the three bytes `E2 80 B9`, which always
    /// decode as it (`E2` is never a continuation byte): with nothing to mark, bytes without them
    /// come out of redaction as they went in.
    pub(crate) fn bytes_hold_a_mark(&mut self) -> bool {
        fn holds(v: &SValue) -> bool {
            match v {
                SValue::Bytes(b) => b.windows(MARK_UTF8.len()).any(|w| w == MARK_UTF8),
                SValue::List(xs) => xs.iter().any(holds),
                SValue::Record(fields) => fields.iter().any(|(_, x)| holds(x)),
                SValue::Effect { payload, .. } | SValue::Sum { payload, .. } => holds(payload),
                SValue::Text(_) | SValue::Number(_) | SValue::Boolean(_) => false,
            }
        }
        let mut held = false;
        self.values_mut(&mut |v| held = held || holds(v));
        held
    }
}

/// `‹` in UTF-8, the first character of every mark the log writes.
const MARK_UTF8: [u8; 3] = [0xE2, 0x80, 0xB9];

/// The credentials a run's calls answered, name and value, on their way to the redactor that
/// keeps them out of the log (`secrets::answered_tokens`): never serialized, never printed.
#[derive(Clone, Default)]
pub struct AnswerTokens(pub Vec<(String, String)>);

impl std::fmt::Debug for AnswerTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AnswerTokens({} kept out of sight)", self.0.len())
    }
}

/// The values a run computed from its secrets (`secrets::born`), each with its hash, on their way
/// to the redactor that writes a mark for each wherever the run's record holds it: never
/// serialized, never printed.
#[derive(Clone, Default)]
pub struct Born {
    /// (the value's hash in hex, the value), in the hashes' order.
    pub values: Vec<(String, String)>,
    /// Whether these are every value the run computed from a secret: then its record shows what
    /// is computed from one with each such value as its mark. Otherwise it withholds whole what
    /// may be computed from one, as a mark can't stand for all of it.
    pub whole: bool,
}

impl std::fmt::Debug for Born {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Born({} kept out of sight, whole: {})", self.values.len(), self.whole)
    }
}

/// What a run's entry says of one secret it was given, beyond the version and fingerprint
/// its marks name: enough for whoever is later handed the value and its salt to know it is the
/// one the run had, and nothing a value can be guessed from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    /// Where the value is kept: `local` (sealed in the store, one value for a version) or
    /// `reference` (kept elsewhere, where it can change under one version).
    pub kind: String,
    /// `secrets::commitment` of the value: SHA-256 over the secret's owner, name and version,
    /// the value's salt and the value, in hex. The salt is 32 random bytes sealed in the store,
    /// so the value can't be guessed from it.
    pub commitment: String,
    /// Whether it is the server's own secret, read by a deployment with none of that name: its
    /// owner in the commitment is then the server (`secrets::SERVER`), not the deployment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub server: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One key a run claimed before calling out.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedClaim {
    /// `charges[k2]`, or `charges[*]` for a listing.
    pub key: String,
    pub waited_ms: f64,
    pub overtaken: bool,
    /// How long it was held, from taken to let go; none for a key the run never held (busy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_ms: Option<f64>,
}

/// How long each part of a run's save took, in milliseconds (`LogEntry::saving`). Its record's own
/// line is written after it is made, so its writing isn't among them.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LoggedSaving {
    /// Its state and collection writes worked out in memory, the collections' nodes read from the
    /// store as they were needed (collections.rs's `Writes`).
    pub writes_ms: f64,
    /// Its values put in the store: the collections' changed nodes and the items they hold, then
    /// the state's own values and its snapshot.
    pub values_ms: f64,
    /// The store's journal synced, which puts those values on disk (a strict run's; a lazy run's
    /// is left to the server's next sync, and is 0).
    pub sync_ms: f64,
    /// Its state head written (a strict run's), held (a lazy run's), or a lazy run's held head
    /// written by a strict run that changed nothing.
    pub head_ms: f64,
}

/// One collection read in a run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedRead {
    pub path: Vec<u32>,
    pub request: SValue,
    /// What it answered; for a file read kept by hash (`file`), none: its text is elsewhere.
    pub answer: Option<SValue>,
    /// For a file read (folders.rs): the file's hash and size, and its text's place in the content
    /// store when it isn't in `answer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<LoggedFile>,
    /// What it asked by (a key, a file's name, a range, a query's parameters) may be computed from
    /// a secret, and the run's record doesn't mark every value it computed from one: its request
    /// shows what it read with that withheld (`taint::withhold_read`), and it keeps no answer or
    /// file, but a database's rows (those are the database's). Nothing can answer it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
    /// Where the host couldn't do the read: the kind (core's `READ_KINDS`), which its failure
    /// says in fixed words, and why in the host's own (a file's name, a table, the engine's
    /// words), withheld as its request is where a secret reached what it asked by (S2 step 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<LoggedReadFailed>,
}

/// Why a read failed, as its log entry keeps it ([`LoggedRead::failed`]).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedReadFailed {
    pub kind: String,
    pub why: String,
}

/// A file a run read, as its log entry keeps it: what `holon verify` checks a supplied file by.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedFile {
    /// BLAKE3 of its bytes (hex).
    pub hash: String,
    pub size: u64,
    /// What names its text in the blob store (blobs.rs: the BLAKE3 of the text, hex; in a log from
    /// before it, the text's value hash in the content store), when the folder keeps bytes and the
    /// text isn't in the entry: the whole file's, or the range's. A sweep may remove the text once
    /// no kept run refers to it within the folder's window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    /// For part of a file (`lines`, `slice`): where it is and what proves it part of the file. The
    /// read's answer is then not in the entry: it is the range's text, or its lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LoggedRange>,
}

/// Part of a file a run read (ranges.rs): bytes `start..end` of the file whose hash is
/// [`LoggedFile::hash`]. When its folder keeps bytes, the bytes around it to whole BLAKE3 chunks
/// (hex) and the chaining values of every other subtree of the file (hex) tie it to that hash, so
/// `holon verify` checks it without the file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedRange {
    pub start: u64,
    pub end: u64,
    /// Its text, when the entry holds it (else by [`LoggedFile::blob`], or not at all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub before: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub after: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proof: Vec<String>,
}

/// The requests performed after one round, to answer the next.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedRound {
    pub exchanges: Vec<LoggedExchange>,
}

/// One outbound request: the node that made it (its path in the run's root unit), the request,
/// the response, and when, in microseconds since the run began.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LoggedExchange {
    pub path: Vec<u32>,
    pub request: SValue,
    pub response: SValue,
    pub start_us: f64,
    pub end_us: f64,
}

/// Where one of a run's limits ran out ([`holon_host::Stop`]), as its line writes it:
/// `{"limit": "max_steps", "max": 5000, "round": 0, "after_leaving": [0, 3]}`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LoggedStop {
    /// The limit, as a grant names it: `max_steps`, `max_fuel`, `max_memory`, `run_budget_ms`,
    /// `max_requests`, or the server's `server_max_memory`.
    pub limit: String,
    /// The number it was set to, in the unit its name says, on the stop the run's error names
    /// (whose words say it); absent on another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    /// The round it ran out in.
    pub round: u32,
    /// The path of the step last entered, or left, before it ran out, as the round computed:
    /// one of the two, or neither before the round's first step, or for a stop between rounds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_entering: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_leaving: Option<Vec<u32>>,
    /// For a stop at a step: how many js and module calls the round had asked fuel for before it
    /// ran out (for fuel, before the call it ran out on), 0 among them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js_calls: Option<u64>,
    /// For a stop between rounds: `"before"` the round's calls went out, or `"after"` they were
    /// answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<String>,
}

/// What a run's record keeps of where the server dropped what it did ([`LogEntry::dropped`],
/// `firing::Past`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggedDrop {
    /// The limit, as a grant or the server names it (`firing::Past::limit`).
    pub limit: String,
    /// The number it was set to, in the unit its name says, where it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    /// The queue, for one of its messages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
}

impl LoggedStop {
    pub fn from_host(stop: &holon_host::Stop) -> LoggedStop {
        let mut logged = LoggedStop { limit: stop.limit.name().to_string(), max: stop.max, round: stop.round, ..LoggedStop::default() };
        match &stop.at {
            holon_host::StopAt::Step { after, left, js_calls } => {
                match left {
                    false => logged.after_entering = after.clone(),
                    true => logged.after_leaving = after.clone(),
                }
                logged.js_calls = Some(*js_calls);
            }
            holon_host::StopAt::BeforeCalls => logged.calls = Some("before".into()),
            holon_host::StopAt::AfterCalls => logged.calls = Some("after".into()),
        }
        logged
    }

    /// The stop it says, or why it says none: a limit by no name a grant gives, a place said two
    /// ways, or a stop at a step that doesn't count its calls.
    pub fn to_host(&self) -> Result<holon_host::Stop, String> {
        let limit = holon_host::Limit::named(&self.limit).ok_or_else(|| format!("no limit is called {:?}", self.limit))?;
        let at = match (&self.after_entering, &self.after_leaving, self.calls.as_deref()) {
            (_, _, Some(_)) if self.after_entering.is_some() || self.after_leaving.is_some() || self.js_calls.is_some() => return Err("it says the run stopped both around its calls and at a step".into()),
            (_, _, Some("before")) => holon_host::StopAt::BeforeCalls,
            (_, _, Some("after")) => holon_host::StopAt::AfterCalls,
            (_, _, Some(calls)) => return Err(format!("it says the run stopped {calls:?} its calls, where it can only be before or after them")),
            (Some(_), Some(_), None) => return Err("it says the run stopped both after entering a step and after leaving one".into()),
            (_, _, None) if self.js_calls.is_none() => return Err("it says the run stopped at a step, but not after how many JavaScript and module calls".into()),
            (after, None, None) => holon_host::StopAt::Step { after: after.clone(), left: false, js_calls: self.js_calls.unwrap_or_default() },
            (None, after, None) => holon_host::StopAt::Step { after: after.clone(), left: true, js_calls: self.js_calls.unwrap_or_default() },
        };
        Ok(holon_host::Stop { limit, round: self.round, at, max: self.max })
    }
}

impl LoggedRound {
    pub fn from_host(round: &holon_host::Round) -> LoggedRound {
        LoggedRound {
            exchanges: round
                .exchanges
                .iter()
                .map(|x| LoggedExchange {
                    path: x.path.clone(),
                    request: SValue::from_core(&x.request),
                    response: SValue::from_core(&x.response),
                    start_us: x.start_us,
                    end_us: x.end_us,
                })
                .collect(),
        }
    }
}

/// One composite child's evaluation: its path of child indices from the run's root unit, when it
/// started and finished (microseconds since the run began), and what it produced.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NodeTiming {
    pub path: Vec<u32>,
    pub start_us: f64,
    pub end_us: f64,
    /// Which round of the run (0 for a run without outbound requests).
    pub round: u32,
    /// Its outputs, as the run produced them: what a replay shows for a node it can't recompute
    /// (one fed a secret, which is never logged). Redacted like the rest of the entry; left out
    /// when their JSON is larger than [`Timer::MAX_RECORDED_BYTES`]: for a step that may hold a
    /// secret's value, or a text computed from one, as the record writes it ([`Measure`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Vec<Option<SValue>>>,
    /// Why a module at this node gave nothing (the engine's words: out of fuel, a trap, a js
    /// body's exception), or what a `throw` here said, when it did: what `explain` says beside the
    /// statement. Redacted like the rest of the entry, and withheld at a node that may compute
    /// with a secret (`firing::without_secret_derived`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Times each composite child of a run as core evaluates it (core's `Observer`), down to
/// [`Timer::DEPTH`] levels: for a request, the endpoint's handler, the handler's nodes (the canvas
/// nodes), and one level inside each: a holon's own nodes (a placed composite), shown in view
/// mode's component tab, and a template's. Deeper levels are left out to keep entries small.
pub struct Timer {
    start: std::time::Instant,
    open: Vec<f64>,
    round: u32,
    /// The outputs of the node about to be left (core reports them just before `leave`).
    produced: Option<Vec<Option<SValue>>>,
    pub timeline: Vec<NodeTiming>,
    /// Why the node being left gave nothing, when a module said so.
    reason: Option<String>,
    /// Whether it keeps anything: off for a run that won't be logged (an unrecorded handler's,
    /// docs/L4s/request-path-L4.md §4.5 a), which then times and copies nothing.
    on: bool,
    /// What measures a step whose record writes it another way than the run had it
    /// (`secrets::Measured`): none for a run given no secret, each step counted as it is.
    measure: Option<Box<dyn Measure>>,
    /// For a run that keeps nothing (`off`) but was granted a secret: each step, as deep as a
    /// timeline goes, and whether it gave something a part of a secret could sit in
    /// (`secrets::may_hold_a_part`), noted without copying anything. What such a run reads out
    /// of a reply that sent its secret back is then followed as far as a kept run's is (R70):
    /// a balance read out of it is a balance, logged or not. None: not noted.
    pub(crate) kinds: Option<Vec<(Vec<u32>, bool)>>,
    /// Whether an absence began at a node of the run (core's `Observer::began_absent`): only then
    /// is an effect it didn't make asked why (`skipped.rs`). Heard on or off.
    pub began_absent: bool,
}

/// Whether a step's outputs fit as its run's record writes them, for a step it writes another
/// way than the run had it: one that may hold a secret's value, or a text computed from one,
/// each written as its mark (`secrets::Measured`). Whether such a step is kept, and so whether
/// its record withholds (`secrets::born`), then reads the same whatever the secret: a mark is
/// as long for a long value as for a short one (R63).
pub(crate) trait Measure {
    /// Whether `outputs`, which the node at `path` gave, fit as the record writes them; none for
    /// a step it writes as the run had it, counted as it is.
    fn fits(&mut self, path: &[u32], outputs: &[Option<SValue>]) -> Option<bool>;
}

impl Timer {
    pub const DEPTH: usize = 3;
    /// The largest output kept per node, as JSON: enough for records, messages and signatures;
    /// a large body is in the request or response already.
    pub const MAX_RECORDED_BYTES: usize = 16 * 1024;

    pub fn new() -> Timer {
        Timer { start: std::time::Instant::now(), open: Vec::new(), round: 0, produced: None, timeline: Vec::new(), reason: None, on: true, measure: None, kinds: None, began_absent: false }
    }

    /// One that keeps nothing: its timeline stays empty.
    pub fn off() -> Timer {
        Timer { on: false, ..Timer::new() }
    }

    /// This one, keeping each step `measure` measures when it says the step fits (R63).
    pub(crate) fn measured(self, measure: Box<dyn Measure>) -> Timer {
        Timer { measure: Some(measure), ..self }
    }

    /// This one, which keeps nothing, noting each step's kind ([`Timer::kinds`]).
    pub(crate) fn noting_kinds(self) -> Timer {
        Timer { kinds: Some(Vec::new()), ..self }
    }

    fn now_us(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1e6
    }
}

/// At least as many bytes as `outputs`' JSON (`Vec<Option<SValue>>`) takes, or none past
/// [`Timer::MAX_RECORDED_BYTES`] or with a number that isn't finite (written as `null`): then only
/// counting the JSON says.
fn outputs_bound(outputs: &[holon_core::Slot]) -> Option<usize> {
    let mut n = 2;
    for o in outputs {
        n += 1 + match o.value() {
            Some(v) => value_bound(v, Timer::MAX_RECORDED_BYTES.checked_sub(n)?)?,
            None => 4,
        };
    }
    (n <= Timer::MAX_RECORDED_BYTES).then_some(n)
}

/// At least as many bytes as `v`'s JSON as an `SValue` takes, or none past `most`. Each value's
/// frame (`{"type":"Record","value":…}`, a `Sum`'s arm and payload) is under 64 bytes (a `Sum`'s,
/// with its arm's 20 digits, is given 84), a finite number writes at most 24, and an escaped
/// byte at most 6 (`\u00XX`); a record's field (`["k",v]` and a comma) is under 16 beside its key.
fn value_bound(v: &Value, most: usize) -> Option<usize> {
    let n = match v {
        Value::Number(x) if x.is_finite() => 64,
        Value::Number(_) => return None,
        Value::Boolean(_) => 64,
        Value::Text(t) => 64 + 6 * t.len(),
        // Base64: four bytes for each three.
        Value::Bytes(b) => 64 + 4 * b.len().div_ceil(3),
        Value::List(xs) => {
            let mut n = 64;
            for x in xs {
                n += 1 + value_bound(x, most.checked_sub(n)?)?;
            }
            n
        }
        Value::Record(fields) => {
            let mut n = 64;
            for (k, x) in fields {
                n += 16 + 6 * k.len();
                n += value_bound(x, most.checked_sub(n)?)?;
            }
            n
        }
        Value::Effect { sink, payload } => 64 + 6 * sink.len() + value_bound(payload, most)?,
        Value::Sum { payload, .. } => 84 + value_bound(payload, most)?,
    };
    (n <= most).then_some(n)
}

/// Counts what is written to it, and refuses past `most` bytes.
struct Counted {
    n: usize,
    most: usize,
}

impl std::io::Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.n += bytes.len();
        if self.n > self.most {
            return Err(std::io::Error::other("past the limit"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether `outputs`' JSON is at most [`Timer::MAX_RECORDED_BYTES`]: counted as it is written,
/// nowhere.
pub(crate) fn fits(outputs: &[Option<SValue>]) -> bool {
    serde_json::to_writer(Counted { n: 0, most: Timer::MAX_RECORDED_BYTES }, outputs).is_ok()
}

impl holon_core::Observer for Timer {
    fn enter(&mut self, path: &[u32]) {
        if self.on && path.len() <= Self::DEPTH {
            let t = self.now_us();
            self.open.push(t);
        }
    }
    fn produced(&mut self, path: &[u32], outputs: &[holon_core::Slot]) {
        if !self.on
            && path.len() <= Self::DEPTH
            && let Some(kinds) = self.kinds.as_mut()
        {
            kinds.push((path.to_vec(), outputs.iter().any(|o| o.value().is_some_and(crate::secrets::may_hold_a_part_of))));
        }
        if self.on && path.len() <= Self::DEPTH {
            // A pending output (a round still waiting on an answer) is logged as nothing yet.
            // Kept when their JSON fits, as the line will write it: an upper bound settles almost
            // every node without writing anything, and only one past it is counted exactly, as
            // JSON written nowhere (interpreter-path-L4.md, step 2).
            let surely = outputs_bound(outputs).is_some_and(|n| n <= Self::MAX_RECORDED_BYTES);
            let outputs: Vec<Option<SValue>> = outputs.iter().map(|o| o.value().map(SValue::from_core)).collect();
            // One that may hold a secret's value, or a text computed from one, as the record
            // writes it: by its marks, not by how long the secret is (R63).
            let kept = match self.measure.as_mut().and_then(|m| m.fits(path, &outputs)) {
                Some(kept) => kept,
                None => surely || fits(&outputs),
            };
            self.produced = kept.then_some(outputs);
        }
    }
    fn leave(&mut self, path: &[u32]) {
        if self.on && path.len() <= Self::DEPTH {
            let start_us = self.open.pop().unwrap_or(0.0);
            let end_us = self.now_us();
            let outputs = self.produced.take();
            let reason = self.reason.take();
            self.timeline.push(NodeTiming { path: path.to_vec(), start_us, end_us, round: self.round, outputs, reason });
        }
    }
    fn round(&mut self, n: usize) {
        self.round = n as u32;
    }
    fn failed(&mut self, path: &[u32], reason: &str) {
        if self.on && path.len() <= Self::DEPTH {
            self.reason = Some(reason.to_string());
        }
    }
    fn began_absent(&mut self) {
        self.began_absent = true;
    }
}

#[derive(Debug)]
pub struct Log {
    next_seq: u64,
    entries: VecDeque<LogEntry>,
    /// Every run it keeps, oldest first, by its seq, when it ran and how long it took: in memory
    /// are only the newest `IN_MEMORY` of them (`entries`) when it has a file; the rest are read
    /// from it when asked. A run kept again from its index (`retain`, keeping more) took NaN, not
    /// known until it opens again.
    kept: VecDeque<(u64, u64, f64)>,
    /// The seqs of the runs it keeps that failed (`ran_failed`), noted as each is written or read
    /// as it opens: what a summary counts failures by without reading a line (summary.rs). Runs
    /// kept again from its index (`retain`, keeping more) aren't in it until it opens again.
    failed: BTreeSet<u64>,
    /// The length of the line each entry in memory was written as, in step with `entries`: what
    /// the host's view counts a log's memory by (storage.rs; an entry takes 1.1 to 3.6 times its
    /// line in memory, measured by `measure_log_memory`).
    entry_lines: VecDeque<usize>,
    /// Their sum.
    entry_bytes: u64,
    /// How many entries it keeps.
    keep: usize,
    /// How old an entry it keeps, in milliseconds (none: any age).
    max_age_ms: Option<u64>,
    /// When the file's oldest line ran (0: no file, or nothing in it).
    file_oldest_ms: u64,
    /// Where it is kept beside memory (none: memory only, a `:memory:` deployments file).
    file: Option<PathBuf>,
    /// How its file's lines are sealed (at_rest.rs, §5.1): each under its deployment's keys. None
    /// for a log kept in memory only.
    line_seal: Option<LineSeal>,
    /// How many lines the file holds.
    written: usize,
    /// Whether the file ends in a line a crash cut short, which the next line mustn't join.
    cut: bool,
    /// The hash of the newest line written: the next entry's `prev`.
    head: String,
    /// The seq of the first entry whose line couldn't be written since the newest that was: the
    /// next line written says so (`LogEntry::lost_since`).
    lost_since: Option<u64>,
    /// The seqs of the entries that don't follow the line before them (see the module docs).
    breaks: Vec<u64>,
    /// The deployment it is the log of, whose heads go to the witness, if one is set (heads.rs).
    slug: Option<String>,
    /// The file, open for appending once a line is written, so a line is one write; closed before
    /// a cut-back replaces the file, and before the file is deleted.
    handle: Option<std::fs::File>,
    /// Where each line of the file that parsed is, and what a cut-back needs of it, so a cut-back
    /// copies the lines it keeps instead of parsing them all again (docs/L4s/request-path-L4.md,
    /// C2 c). Oldest first.
    lines: VecDeque<LineAt>,
    /// How long the file is, as this log wrote it: a file of another length was changed outside
    /// holon, and a cut-back reads it afresh.
    file_len: u64,
    /// Whether lines were written since the file was last synced to disk (`sync_logs`).
    dirty: bool,
    /// The seqs of the recent entries whose line couldn't be written to the file, so a strict run
    /// isn't told its record is on disk (`LogCell::sync_through`). The newest few.
    unkept: VecDeque<u64>,
    /// Its deployment is being removed (deploy.rs): no line is written from then on, so the
    /// records kept of it hold every line its file will (release audit R41). A run still in flight
    /// is told its record couldn't be written, as on a full disk: a strict one isn't answered as
    /// done.
    closed: bool,
    /// A test's: the next lines' writes fail, as a full disk fails them.
    #[cfg(test)]
    pub(crate) fail_writes: bool,
    /// A test's: the next lines' writes fail halfway, half of each line in the file.
    #[cfg(test)]
    fail_partway: bool,
    /// A test's: the next syncs of its file fail, as a disk that can't flush fails them.
    #[cfg(test)]
    pub(crate) fail_syncs: bool,
    /// Cut-backs begun holding the lock (`cut_back`), counted for a test.
    #[cfg(test)]
    cuts_holding_lock: usize,
    /// A test's: the next cut-back made holding the lock fails to write its file.
    #[cfg(test)]
    fail_cut_write: bool,
    /// What opening it held back until the start can't be refused any more ([`Log::settle`]):
    /// none but for a log a start opened ([`Log::for_deployment_held`]).
    held: Option<HeldWrites>,
    /// The trims the witness was told of (`seq`), for a test.
    #[cfg(test)]
    trims: Vec<u64>,
    /// Entries let go of from memory, to be freed once the log's lock is released
    /// (`LogCell::with`): freeing one, its timeline and all, took a quarter of the time a run held
    /// the lock.
    gone: Vec<LogEntry>,
    /// Whether a cut-back is done outside the log's lock (`LogCell`, docs/L4s/resilience-audit-L4.md
    /// R4): a run that finds the file past what it keeps appends its line and leaves the cut to
    /// be made with the lock released. Off for a log used on its own.
    defer_cuts: bool,
    /// A run found the file past what it keeps: a cut-back is to be made (`LogCell::cut_if_planned`).
    cut_wanted: bool,
    /// A cut-back is being made outside the lock: no other is begun meanwhile.
    cutting: bool,
    /// Counts the times the file was rewritten here (cut back holding the lock): a cut planned
    /// before one is stale.
    generation: u64,
    /// Where the runs a cut-back lets go of are written first (`[storage] backup`, storage.rs),
    /// and whether a cut may go on without (a full disk rolling: the admin chose room over
    /// history). None: they are let go of.
    backup: Option<(PathBuf, bool)>,
    /// Why the last cut-back couldn't write them there (and so didn't cut), if it couldn't.
    backup_error: Option<String>,
    /// Cut-backs made with the lock released that failed in a row (the backup unwritable, the
    /// disk full): the next waits twice as long as the last, up to [`CUT_PAUSE_MAX_MS`].
    cut_failures: u32,
    /// No cut-back is begun before this (ms since the epoch): the pause after one failed.
    cut_paused_until: u64,
    /// Its sealed segments, oldest first: the runs it keeps older than the newest `hot`.
    sealed: Vec<Sealed>,
    /// How many of its newest runs it keeps in its file as written (`HOT`).
    hot: usize,
    /// Why its file isn't read or written: a line or segment whose key `keys.json` doesn't have,
    /// or a file that couldn't be read ([`Log::refused`]).
    refused: Option<String>,
    /// Whether that is for a line or segment whose key the keys don't have: the kind, for who
    /// decides what to do by it (persist.rs), never read back out of the words.
    refused_for_a_key: bool,
    /// What it holds that couldn't be read as it opened: its sealed segments' folder that
    /// couldn't be listed, a segment that didn't open. Their runs are missing from what it keeps,
    /// so what reads every line it holds (`Lines::each`, the sweeps' names) fails while this is
    /// set, rather than take what they name as gone (release audit R92).
    unread: Option<String>,
    /// The sealed segments in `unread`, each by the runs its name says it holds
    /// (`<first>-<last>.jsonl.gz`), and where it is: what an admin may give up, removing the
    /// deployment ([`LogCell::to_remove`], release audit R110).
    unread_segments: Vec<(u64, u64, PathBuf)>,
    /// Whether `unread` holds what isn't one of them: its segments' folder not listed, or a
    /// segment whose name says no runs. What is missing isn't known by run then, and nothing of it
    /// can be given up.
    unread_unknown: bool,
    /// Where what its reads fail on is noted for the admin's warnings (failing::note_file): the
    /// deployments file of the server whose deployment it is the log of ([`Log::for_deployment`]).
    notes: Option<Place>,
}

/// What a log a start opened holds back until the start can't be refused ([`Log::settle`]).
#[derive(Debug, Default)]
struct HeldWrites {
    /// Its file to be written again without runs sealed twice.
    rewrite: bool,
    /// What a cut that crashed left aside, to be taken away.
    aside: Vec<PathBuf>,
    /// A cut back for its age asked for (by opening it or its retention): made if still due.
    cut: bool,
}

/// A cut-back to be made with the log's lock released: the file as it was when it was planned
/// (its length, and where each line is), and what the log keeps.
#[derive(Debug)]
struct CutPlan {
    path: PathBuf,
    line_seal: Option<LineSeal>,
    backup: Option<(PathBuf, bool)>,
    sealed: Vec<Sealed>,
    hot: usize,
    generation: u64,
    file_len: u64,
    lines: VecDeque<LineAt>,
    keep: usize,
    cutoff: Option<u64>,
}

/// A cut-back made but not yet swapped in: the lines kept, written and synced to `tmp`, with their
/// index, as of the file's first `file_len` bytes.
struct CutMade {
    path: PathBuf,
    generation: u64,
    tmp: PathBuf,
    /// The file's length when the cut was planned: its lines from here on follow the kept ones.
    file_len: u64,
    /// How much of the file is in `tmp` already: the kept lines, and what was caught up since.
    copied: u64,
    len: u64,
    index: VecDeque<LineAt>,
    /// The oldest line kept, when lines before it were let go (the witness hears of it).
    trimmed: Option<(u64, String)>,
    oldest_ms: u64,
    /// The runs it seals: a segment written aside, to be renamed in before the file is replaced.
    seal: Option<(PathBuf, PathBuf, Sealed)>,
    /// The segments none of whose runs it keeps, to go once the file is replaced.
    drop: Vec<PathBuf>,
}

impl CutMade {
    /// Copy the file's bytes from what is in `tmp` already up to `upto` (lines the log wrote since,
    /// which nothing changes once written) after the kept ones, and sync them: with the lock
    /// released, so what is left for the swap is small.
    fn catch_up(&mut self, upto: u64) -> std::io::Result<()> {
        use std::io::{Read, Seek, Write};
        if upto <= self.copied {
            return Ok(());
        }
        let mut file = crate::at_rest::disk::open(&self.path)?;
        file.seek(std::io::SeekFrom::Start(self.copied))?;
        let mut tail = Vec::with_capacity((upto - self.copied) as usize);
        file.take(upto - self.copied).read_to_end(&mut tail)?;
        if tail.len() as u64 != upto - self.copied {
            return Err(std::io::Error::other("the file is shorter than its log wrote it"));
        }
        let mut tmp = std::fs::OpenOptions::new().append(true).open(&self.tmp)?;
        tmp.write_all(&tail)?;
        tmp.sync_data()?;
        self.copied = upto;
        Ok(())
    }
}

impl CutPlan {
    /// The kept lines written beside the file and synced, the lock released: what `cut_back`
    /// keeps (the newest `keep`, none older than the cutoff, always the newest line), byte for
    /// byte. None when there is nothing to cut; an error when the file isn't as planned or can't
    /// be written.
    fn make(self) -> std::io::Result<Option<CutMade>> {
        use std::io::Read;
        let mut bytes = Vec::with_capacity(self.file_len as usize);
        crate::at_rest::disk::open(&self.path)?.take(self.file_len).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != self.file_len {
            return Err(std::io::Error::other(FileMoved));
        }
        let in_file = |at: &LineAt| bytes.get(at.offset as usize..at.offset as usize + at.len);
        let lines: Vec<(&[u8], &LineAt)> = self.lines.iter().filter_map(|at| in_file(at).map(|b| (b, at))).collect();
        let hot_keep = self.keep.min(self.hot);
        let split = split(&self.sealed, &lines, self.keep, hot_keep, self.cutoff);
        if split.seal.is_empty() && split.gone.is_empty() && split.drop.is_empty() {
            return Ok(None);
        }
        // What it lets go of, written to the backup first: if it can't be, the cut fails, and the
        // cut made holding the lock instead finds the same and doesn't cut (`cut_back`).
        // Opened only for a backup to keep: with none, a line leaving is let go of as it is (a
        // decrypt a run, for nothing: docs/engineering/themes/performance.md, encryption at rest).
        let gone = if self.backup.is_some() { opened(self.line_seal.as_ref(), split.gone.iter().map(|i| &lines[*i])) } else { Vec::new() };
        keep_aside(self.backup.as_ref(), &self.path, &gone)?;
        let dropped: Vec<&Sealed> = split.drop.iter().map(|j| &self.sealed[*j]).collect();
        keep_segments_aside(self.backup.as_ref(), &self.path, &dropped)?;
        // What it keeps older than the newest `hot`, sealed beside the file.
        let to_seal = opened(self.line_seal.as_ref(), split.seal.iter().map(|i| &lines[*i]));
        let seal = if to_seal.is_empty() { None } else { Some(write_segment(&self.path, &to_seal)?) };
        let kept: Vec<&(&[u8], &LineAt)> = split.stay.iter().map(|i| &lines[*i]).collect();
        let mut all = Vec::with_capacity(kept.iter().map(|(b, _)| b.len() + 1).sum());
        let mut index = VecDeque::with_capacity(kept.len());
        for (b, at) in &kept {
            index.push_back(LineAt { offset: all.len() as u64, ..(*at).clone() });
            all.extend_from_slice(b);
            all.push(b'\n');
        }
        let (trimmed, oldest_ms) = oldest_kept(&self.sealed, &split, seal.as_ref().map(|s| &s.2), &kept, !split.gone.is_empty() || !split.drop.is_empty());
        let tmp = crate::sealing::write_aside(&self.path, &all)?;
        let drop = dropped.iter().map(|s| s.path.clone()).collect();
        Ok(Some(CutMade { path: self.path, generation: self.generation, tmp, file_len: self.file_len, copied: self.file_len, len: all.len() as u64, index, trimmed, oldest_ms, seal, drop }))
    }
}

/// Write the lines a cut-back lets go of (`gone`, the file at `path`'s, opened) to `backup`, when
/// there is one: `<backup>/<slug>/holon-archive-<first seq>-<last seq>-<head>.jsonl`, the lines
/// sealed together as one file under the deployment's keys (at_rest.rs §5.5), written whole then
/// renamed in, so the same cut made again writes the same runs; the housekeeping turns it into an
/// export `holon verify` checks, gzipped and sealed (storage.rs). `<head>` is of the last line's
/// hash: a slug deployed again numbers its runs from 0 again, and its batches never take the
/// place of the removed deployment's (release audit R41). An error if it can't be written, unless
/// the cut may go on without (`backup`'s flag).
fn keep_aside(backup: Option<&(PathBuf, bool)>, path: &Path, gone: &[(Vec<u8>, &LineAt)]) -> std::io::Result<()> {
    let (Some((dir, may_drop)), Some((_, first)), Some((last_line, last))) = (backup, gone.first(), gone.last()) else { return Ok(()) };
    let written = (|| {
        let slug = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| std::io::Error::other("a log file without a name"))?;
        let dir = dir.join(slug);
        std::fs::create_dir_all(&dir)?;
        let mut bytes = Vec::with_capacity(gone.iter().map(|(b, _)| b.len() + 1).sum());
        for (b, _) in gone {
            bytes.extend_from_slice(b);
            bytes.push(b'\n');
        }
        let head = line_hash(&String::from_utf8_lossy(last_line));
        crate::at_rest::write_sealed(&dir.join(crate::storage::batch_name(first.seq, last.seq, &head)), &crate::at_rest::deployment(slug), &crate::at_rest::role::batch(slug), &bytes)
    })();
    match written {
        Err(e) if !*may_drop => Err(std::io::Error::other(BackupUnwritten(format!("the runs it lets go of couldn't be written to the backup {}: {e}", dir.display())))),
        _ => Ok(()),
    }
}

/// A cut-back made with the lock released found the file shorter than when it was planned
/// (changed outside holon): it is made holding the lock instead, from the file read afresh.
#[derive(Debug)]
struct FileMoved;

impl std::fmt::Display for FileMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the file is shorter than when its cut was planned")
    }
}

impl std::error::Error for FileMoved {}

/// A cut-back's error that is the backup's: what it lets go of couldn't be written there. The log
/// keeps it as its `backup_error`, which the host warns of (storage.rs).
#[derive(Debug)]
struct BackupUnwritten(String);

impl std::fmt::Display for BackupUnwritten {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BackupUnwritten {}

/// The pause after a cut-back made with the lock released fails, doubled with each failure in a
/// row, up to [`CUT_PAUSE_MAX_MS`] (release audit R46): with the backup unwritable or the disk
/// full, a cut tried each second read the whole file each second, holding the log's lock, and
/// said so each second.
pub const CUT_PAUSE_MS: u64 = 1_000;

/// The longest pause between cut-backs that fail: how long the file may go on growing past what
/// it keeps once what failed is put right (a backup set again starts afresh, `set_backup`).
pub const CUT_PAUSE_MAX_MS: u64 = 5 * 60 * 1_000;

/// After a cut that `split` made (of `sealed` then the file's lines, `seal` the segment it seals,
/// `stay` the lines left in the file): the oldest run it keeps, when runs before it went (`went`)
/// and it names one before it (the witness hears of it, as a `trim`), and when it ran.
fn oldest_kept(sealed: &[Sealed], split: &Split, seal: Option<&Sealed>, stay: &[&(&[u8], &LineAt)], went: bool) -> (Option<(u64, String)>, u64) {
    let first = sealed
        .iter()
        .enumerate()
        .find(|(j, _)| !split.drop.contains(j))
        .map(|(_, s)| (s.first(), s.first_prev.clone(), s.runs.first().map_or(0, |r| r.1)))
        .or_else(|| seal.map(|s| (s.first(), s.first_prev.clone(), s.runs.first().map_or(0, |r| r.1))))
        .or_else(|| stay.first().map(|(_, at)| (at.seq, at.prev.clone(), at.at_ms)));
    match first {
        Some((seq, prev, at_ms)) => ((went && !prev.is_empty()).then_some((seq, prev)), at_ms),
        None => (None, 0),
    }
}

/// `keep_aside` for whole segments: their lines, read back, written to the backup first.
fn keep_segments_aside(backup: Option<&(PathBuf, bool)>, path: &Path, segments: &[&Sealed]) -> std::io::Result<()> {
    if backup.is_none() {
        return Ok(());
    }
    for s in segments {
        let text = match read_segment(&s.path) {
            Ok(t) => t,
            Err(e) if holon_host::no_file_at(&s.path, &e) => continue,
            Err(e) => return Err(e),
        };
        let ats: Vec<LineAt> = s.runs.iter().map(|(seq, at_ms)| LineAt { offset: 0, len: 0, at_ms: *at_ms, seq: *seq, prev: String::new() }).collect();
        let lines: Vec<(Vec<u8>, &LineAt)> = text.lines().map(|l| l.as_bytes().to_vec()).zip(&ats).collect();
        keep_aside(backup, path, &lines)?;
    }
    Ok(())
}

/// How often the logs' files are synced to disk (`sync_logs`): what a power loss can lose of them,
/// at most (docs/L4s/request-path-L4.md, C2 d).
pub const SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// What a strict run's caller is told when its record's sync fails (`Log::sync_through`).
pub(crate) const UNSYNCED: &str = "its record couldn't be synced to disk";

/// Sync the directory holding `path`, so a file just renamed into it stays renamed after a crash
/// (where the system has directories to sync; a failure is only said: the file itself is synced).
fn sync_dir_of(path: &Path) {
    if let Err(e) = holon_host::sync_dir_of(path) {
        eprintln!("holon: could not sync the folder of {}: {e}", path.display());
    }
}

/// Write `bytes` to `file` as `write_all` does, and how many went in, a failed write's too.
pub(crate) fn write_counted(file: &mut std::fs::File, bytes: &[u8]) -> (usize, std::io::Result<()>) {
    use std::io::Write;
    let mut put = 0;
    while put < bytes.len() {
        match file.write(&bytes[put..]) {
            Ok(0) => return (put, Err(std::io::ErrorKind::WriteZero.into())),
            Ok(n) => put += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return (put, Err(e)),
        }
    }
    (put, Ok(()))
}

/// Sync `path`'s written data to disk. A file that isn't there any more (its deployment was
/// deleted) has nothing to sync.
pub fn sync_file(path: &Path) -> std::io::Result<()> {
    match std::fs::OpenOptions::new().write(true).open(path) {
        // Any descriptor of a file flushes the file's data; opened for writing, as Windows asks.
        Ok(file) => file.sync_data(),
        Err(e) if holon_host::no_file_at(path, &e) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Sync every run log and event log of `deployments` written since it was last synced (C2 d):
/// every `SYNC_EVERY`, and before a witness is sent a head (heads.rs's `before_send`). A head is
/// queued while its line is written, under its log's lock (or the table's, for an event), so once
/// this has taken each lock, the line of every head queued before it is written, and the sync
/// after covers it. No lock is held while a file syncs. A failure puts that log's flag back.
/// The packs of the runs a sync covered go out (channels.rs): a lazy run's wait for this.
///
/// Before a deployment's log is synced, the state head a lazy run of it left held is written,
/// its values synced before it (claims.rs's `Head`): so a lazy run's state is on disk before its
/// line is synced, and before anything it sends goes out (its line may reach the disk before
/// its state all the same, written to the file and not yet synced: a crash then loses the state
/// and keeps the line, which a start says as it does a run cut off, persist.rs's
/// `note_cut_off_runs`). One that can't be written leaves its log unsynced this time, its sends
/// held.
#[allow(clippy::type_complexity)]
pub(crate) fn sync_logs(deployments: &crate::sync::Mutex<BTreeMap<String, crate::Deployment>>) -> Result<(), String> {
    let (logs, events): (Vec<(std::sync::Arc<LogCell>, std::sync::Arc<crate::channels::Channels>, std::sync::Arc<crate::Permit>, std::sync::Arc<crate::folders::Scoped>, Option<std::sync::Arc<crate::claims::StateCell>>)>, Vec<(String, PathBuf)>) = {
        let mut table = deployments.lock().unwrap();
        let logs = table.values().map(|d| (std::sync::Arc::clone(&d.log), std::sync::Arc::clone(&d.channels), std::sync::Arc::clone(&d.permit), std::sync::Arc::clone(&d.folders), d.state.clone())).collect();
        let events = table.iter_mut().filter_map(|(slug, d)| d.events.take_dirty().map(|p| (slug.clone(), p))).collect();
        (logs, events)
    };
    let mut failed: Option<String> = None;
    // The values the heads held name, synced once for them all: each head's own sync after finds
    // its journal synced (holon-host's `Journal::commit` returns at once with nothing to sync),
    // unless a run put more meanwhile.
    for state in logs.iter().filter_map(|l| l.4.as_ref()) {
        state.sync_values();
    }
    for (log, channels, permit, folders, state) in logs {
        // A run's head is held before its line is pushed: the head written now is that of every
        // line before `before`, and only their sends go out. A line pushed after it is synced
        // too, its sends held for the next sync.
        let before = log.with(|l| l.next_seq);
        // One whose state can't be kept, with no head held, tries again (claims.rs's `try_again`).
        if let Some(s) = &state {
            s.try_again();
        }
        if let Some(Err(e)) = state.map(|s| s.flush_head()) {
            // The owner's words, settled 2026-12-11.
            failed.get_or_insert(format!("what a lazy run saved couldn't be kept, so its run record isn't safely on disk yet: {e}"));
            continue;
        }
        // Through the cell, so a strict run waiting on its sync knows when it is done.
        match log.sync() {
            Ok(()) => {
                let upto = log.synced().min(before);
                channels.release(upto, &permit.channels);
                folders.all.mails.release(&folders.deployment, upto);
                folders.all.feeds.release(&folders.deployment, upto);
                folders.all.queues.release(&folders.deployment, upto);
            }
            Err(e) => drop(failed.get_or_insert(e)),
        }
        // And its file cut back, if a run found it past what it keeps.
        log.cut_if_planned();
    }
    for (slug, path) in events {
        if let Err(e) = sync_file(&path) {
            if let Some(d) = deployments.lock().unwrap().get_mut(&slug) {
                d.events.still_dirty();
            }
            failed.get_or_insert(format!("could not sync the events {}: {e}", path.display()));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// An entry's line made before its log's lock is taken (docs/L4s/request-path-plan.md, after 12.4):
/// all of it but the two fields only the lock knows, its seq and the hash of the line before
/// (`prev`). The entry's JSON with seq 0 and no prev starts `{"seq":0,`, `seq` being its first
/// field and `prev` (left out when empty) its second; so the line is `{"seq":N`, `,"prev":"H"`
/// when there is one, and the rest as made: exactly what serializing the numbered entry writes,
/// so the chain hashes the same bytes. Whatever doesn't start so is made again under the lock.
pub struct Made(Option<String>, Option<crate::at_rest::Framed>);

impl Made {
    const START: &'static str = "{\"seq\":0,";

    /// `entry`'s line, but for its seq and prev: for an entry not yet numbered or chained.
    pub fn of(entry: &LogEntry) -> Made {
        if entry.seq != 0 || !entry.prev.is_empty() || entry.lost_since.is_some() {
            return Made(None, None);
        }
        // Written into room for this thread's last line (and some), instead of a buffer doubled
        // from nothing: the same bytes (docs/L4s/interpreter-path-L4.md, the per-request
        // bookkeeping).
        thread_local! {
            static LAST: std::cell::Cell<usize> = const { std::cell::Cell::new(4096) };
        }
        let mut buf = Vec::with_capacity(LAST.get().min(1 << 20) + 512);
        if serde_json::to_writer(&mut buf, entry).is_err() {
            return Made(None, None);
        }
        LAST.set(buf.len());
        Made(String::from_utf8(buf).ok().filter(|t| t.starts_with(Made::START)), None)
    }

    /// Whether `entry`, of which this is the line, may hold a `‹` that redaction would escape
    /// where it reads as a mark: in one of its texts, which the line shows as it is; or in a Bytes
    /// value's UTF-8, which the line shows only in base64, so the entry's bytes are asked
    /// ([`LogEntry::bytes_hold_a_mark`]) when the line holds any. True for a line that couldn't be
    /// made. Every run's entry holds bytes (its random source), so asking the bytes, not refusing
    /// any line that holds them, is what lets a run with nothing to mark make its line once.
    pub fn may_hold_a_mark(&self, entry: &mut LogEntry) -> bool {
        match self.0.as_deref() {
            None => true,
            Some(line) => line.contains('‹') || (line.contains("{\"type\":\"Bytes\"") && entry.bytes_hold_a_mark()),
        }
    }

    /// The line numbered `seq`, after the line hashed `prev` (hex, or empty for none).
    pub(crate) fn line(&self, seq: u64, prev: &str) -> Option<String> {
        Some(crate::at_rest::rejoin(seq, prev, self.body()?))
    }

    /// What follows its seq and prev: from the `,` on.
    fn body(&self) -> Option<&str> {
        self.0.as_deref().map(|made| &made[Made::START.len() - 1..])
    }

    /// Its body sealed for the file (`seal`), before the log's lock is taken: under it, the line
    /// on disk is that and its seq and prev ([`LineSeal::number`]). Left as it is if it can't be:
    /// then the whole line is sealed under the lock, as one not made ahead is.
    pub(crate) fn sealed(self, seal: Option<&LineSeal>) -> Made {
        match (seal, self.body()) {
            (Some(seal), Some(body)) => match seal.seal_body(body) {
                Ok(sealed) => Made(self.0, Some(sealed)),
                Err(_) => self,
            },
            _ => self,
        }
    }
}

/// A line of the log's file: its bytes (without the line end), and the parts of its entry a
/// cut-back decides by.
#[derive(Debug, Clone)]
struct LineAt {
    offset: u64,
    len: usize,
    at_ms: u64,
    seq: u64,
    prev: String,
}

/// How a run ended, as far as whether it failed. [`Ending::failed`] is the one rule, for every kind
/// of run (a route's, an action's, a websocket message's, a clock's tick, a file's, a queue's
/// message, a mail, a feed's event): its record is read by it ([`ran_failed`]: the runs list, the
/// changes list, the summary, the tallies, the editor's `runOutcome` in runs.ts) and its counts
/// are kept by it (`Deployment::count_run`). What differs between kinds is what they hand it: a
/// status only for a kind that answers, a wait only for one that can park.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ending {
    /// It never started: its code couldn't be loaded from the store. Counted failed, and never
    /// logged, as there is no run to record.
    pub not_started: bool,
    /// It ended with an error: the run's own (a write that didn't land, a run turned away, a
    /// panic), its parking's, or its answer's file's.
    pub error: bool,
    /// What it answered, for a kind that answers (a route, an action, a websocket's block).
    pub status: Option<u16>,
    /// It waits at a waiting point: a 5xx it answers meanwhile is no failure.
    pub waits: bool,
    /// A line of its handler failed outside a `try` (2f). A failure the handler catches is none,
    /// as in JavaScript.
    pub uncaught: bool,
}

impl Ending {
    /// Whether it failed: it never started, it ended with an error, it answered 5xx unless it
    /// waits, or a line failed outside a `try`.
    pub fn failed(&self) -> bool {
        self.not_started || self.error || (self.status.is_some_and(|s| s >= 500) && !self.waits) || self.uncaught
    }

    /// A run that never started.
    pub fn not_started() -> Ending {
        Ending { not_started: true, ..Ending::default() }
    }

    /// As its record says it ended. A failure outside a `try` whose record withholds it (whether
    /// it failed was a secret's to say, `FiredRun::uncaught_tied`) isn't said here, so the runs
    /// list doesn't show it; its count does (`FiredRun::counted`): the one difference, the
    /// secrets design's.
    pub fn of(entry: &LogEntry) -> Ending {
        Ending { not_started: false, error: entry.error.is_some(), status: entry.status, waits: !entry.parked.is_empty(), uncaught: entry.says_uncaught() }
    }
}

/// Whether a run failed, as its record says ([`Ending::failed`] of [`Ending::of`]).
pub fn ran_failed(entry: &LogEntry) -> bool {
    Ending::of(entry).failed()
}

/// A line of a log file as [`lines_of`] reads it: its length, it opened with its entry, where it
/// is, and why it doesn't open when its key is missing.
type LineOf<'a> = (usize, Option<(Cow<'a, str>, LogEntry)>, u64, Option<String>);

/// The lines of a log file's `text`, as `open_retaining` reads them: each line's length on disk
/// (as `str::lines` splits them), the line opened with its entry when it opens and parses, and
/// where it is, and why it doesn't open when its key is missing ([`Unreadable::key_missing`]): a
/// line whole on disk that nothing may skip, number over or cut. Opened under `seal`, or taken as
/// it is for none (a segment's, opened whole).
///
/// [`Unreadable::key_missing`]: crate::at_rest::Unreadable::key_missing
fn lines_of<'a>(text: &'a str, seal: Option<&'a LineSeal>) -> impl Iterator<Item = LineOf<'a>> + 'a {
    let mut offset = 0u64;
    // One line parsed at a time: a log opened holds one entry more than it keeps, not its file's.
    text.split_inclusive('\n').map(move |raw| {
        let at = offset;
        offset += raw.len() as u64;
        let line = raw.strip_suffix('\n').map_or(raw, |l| l.strip_suffix('\r').unwrap_or(l));
        let (plain, missing) = match seal.map(|s| s.read(line)) {
            Some(Ok(p)) => (Some(Cow::Owned(p)), None),
            Some(Err(e)) if e.key_missing() => (None, Some(e.to_string())),
            Some(Err(_)) => (None, None),
            None => (Some(Cow::Borrowed(line)), None),
        };
        let read = plain.and_then(|p| crate::wire::read_json::<LogEntry>(p.as_bytes()).ok().map(|e| (p, e)));
        (line.len(), read, at, missing)
    })
}

/// The deployment a log's file is of: its name up to the first dot (`<slug>.jsonl`; a slug has
/// none). A segment's (`<slug>.sealed/<first>-<last>.jsonl.gz`) is its folder's.
fn slug_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().split('.').next().unwrap_or_default().to_string()).unwrap_or_default()
}

/// `lines` as they are in the file, opened (`seal`): what a segment and the backup hold. A line
/// that doesn't open is left out; each opened when it was read or written, so none should.
fn opened<'a, 'b>(seal: Option<&LineSeal>, lines: impl Iterator<Item = &'b (&'b [u8], &'a LineAt)>) -> Vec<(Vec<u8>, &'a LineAt)>
where
    'a: 'b,
{
    lines
        .filter_map(|(b, at)| match seal {
            None => Some((b.to_vec(), *at)),
            Some(seal) => seal.open(std::str::from_utf8(b).ok()?).map(|p| (p.into_bytes(), *at)),
        })
        .collect()
}

/// How many of its newest runs a log keeps in its file as they were written; the older ones it
/// keeps are sealed, gzipped, in segments beside it (`<slug>.sealed/<first>-<last>.jsonl.gz`),
/// each cut-back sealing what has left the newest (docs/L4s/storage-L4.md, step 9). A log keeping
/// no more than this seals nothing.
pub(crate) const HOT: usize = 128;

/// One sealed segment of a log: the runs in it, in order (seq, when it ran), the hash its first
/// line names as the one before it (what a witness hears when the runs before it go), its size.
#[derive(Debug, Clone)]
struct Sealed {
    path: PathBuf,
    runs: Vec<(u64, u64)>,
    first_prev: String,
    size: u64,
}

impl Sealed {
    fn first(&self) -> u64 {
        self.runs.first().map_or(0, |r| r.0)
    }
    fn last(&self) -> u64 {
        self.runs.last().map_or(0, |r| r.0)
    }
}

/// Where a log's sealed segments are: beside its file, `<slug>.sealed/`.
fn sealed_dir(file: &Path) -> PathBuf {
    file.with_extension("sealed")
}

/// A sealed segment's lines, as written: opened (sealed whole under its deployment's keys, as
/// `segment: <slug>`), then gunzipped.
/// A segment's file name, without its folder: what an error that may reach a request's answer
/// says of it (where the data folder is, is the admin's; stderr says it).
fn segment_name(p: &Path) -> std::borrow::Cow<'_, str> {
    p.file_name().map_or("a segment".into(), |n| n.to_string_lossy())
}

/// The runs a sealed segment's name says it holds, its first and its last
/// (`<first>-<last>.jsonl.gz`, as `write_segment` names it), read without opening it.
fn segment_runs(p: &Path) -> Option<(u64, u64)> {
    let name = p.file_name()?.to_str()?.strip_suffix(".jsonl.gz")?;
    let (first, last) = name.split_once('-')?;
    let number = |n: &str| (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse::<u64>().ok()).flatten();
    let (first, last) = (number(first)?, number(last)?);
    (first <= last).then_some((first, last))
}

/// Runs, as first-to-last spans, oldest first, those that overlap or follow one another joined:
/// two segments `137-147` and `148-285` are runs 137 to 285. How runs given up are compared and
/// said (deploy.rs, verify.rs).
pub(crate) fn joined(spans: impl IntoIterator<Item = (u64, u64)>) -> Vec<(u64, u64)> {
    let mut spans: Vec<(u64, u64)> = spans.into_iter().map(|(a, b)| (a.min(b), a.max(b))).collect();
    spans.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (first, last) in spans {
        match out.last_mut() {
            Some(prev) if first <= prev.1.saturating_add(1) => prev.1 = prev.1.max(last),
            _ => out.push((first, last)),
        }
    }
    out
}

/// Each of `lines` to `f`, oldest first, ending at `head`: through the last line that hashes to
/// it, as read; all of them when none does (the file changed outside holon, for the check to say
/// so). The head is the newest line or one of the few written since it was taken, so what is held
/// is a line, and those read after the head until it is met again or the lines end (none, but a
/// line that is there twice).
fn each_to_head(lines: Lines, head: &str, mut f: impl FnMut(&str)) -> std::io::Result<()> {
    let (mut met, mut after): (bool, Vec<String>) = (false, Vec::new());
    lines.each(|line| {
        let is_head = line_hash(line) == head;
        if !met {
            f(line);
            met = is_head;
        } else if is_head {
            after.drain(..).for_each(|l| f(&l));
            f(line);
        } else {
            after.push(line.to_string());
        }
    })
}

/// What a removal read of a log ([`LogCell::lines_to_head_giving_up`]), whole: for the tests.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct GivenUpRead {
    pub(crate) lines: Vec<String>,
    pub(crate) head: String,
    pub(crate) given_up: Vec<(u64, u64)>,
    pub(crate) segments: Vec<PathBuf>,
}

/// What a deployment's removal reads of its log ([`LogCell::to_remove`]): its lines to its head,
/// as `lines_to_head` reads them but for the runs given up, read a line at a time
/// ([`each_to_head`](Removal::each_to_head)); those runs, and the sealed segments that held them,
/// to keep beside the records (deploy.rs).
pub(crate) struct Removal {
    lines: Lines,
    pub(crate) head: String,
    pub(crate) given_up: Vec<(u64, u64)>,
    pub(crate) segments: Vec<PathBuf>,
}

impl Removal {
    /// Each line to the head, oldest first, to `f` as it is read: no line held but the one
    /// given ([`each_to_head`]). An error, the lines before it given, when what the log holds
    /// is there and can't all be read (`Lines::each`).
    pub(crate) fn each_to_head(self, f: impl FnMut(&str)) -> std::io::Result<()> {
        each_to_head(self.lines, &self.head, f)
    }
}

/// Why a removal's read of a log didn't go.
#[derive(Debug)]
pub(crate) enum NotGivenUp {
    /// Runs it can't read now, which aren't the runs named to give up (`joined`): nothing named,
    /// or other runs.
    Named(Vec<(u64, u64)>),
    /// What couldn't be read as it opened isn't known by run (`Log::unread_unknown`).
    Unknown,
    /// A read of the rest failed, as `lines_to_head`'s does.
    Read(std::io::Error),
}

fn read_segment(path: &Path) -> std::io::Result<String> {
    let gz = segment_gz(path)?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&gz[..]), &mut text)?;
    Ok(text)
}

/// The segment at `path` read and opened: its lines gzipped, as [`write_segment`] made them.
fn segment_gz(path: &Path) -> std::io::Result<zeroize::Zeroizing<Vec<u8>>> {
    let slug = path.parent().map(slug_of).unwrap_or_default();
    let bytes = crate::at_rest::disk::read(path)?;
    LineSeal::of(&slug, role::LOG).open_file(&role::segment(&slug), &bytes)
}

/// The lines of the segment at `path` that `picks` names (each its place in it, oldest first, and
/// its run's seq), opened, to `f` with that seq: read a line at a time, as it is inflated, never
/// the segment whole (a hundred runs of megabytes each, to read one of them).
fn each_segment_line(path: &Path, picks: &[(usize, u64)], mut f: impl FnMut(u64, &str)) -> std::io::Result<()> {
    let Some(&(last, _)) = picks.last() else { return Ok(()) };
    let mut wanted = picks.iter().peekable();
    segment_lines(path, |i, text| {
        while let Some(&&(at, seq)) = wanted.peek() {
            if at > i {
                break;
            }
            wanted.next();
            if at == i {
                f(seq, text);
            }
        }
        i < last
    })
}

/// Each line of the segment at `path`, opened, to `f` with its place in it (from 0), oldest
/// first, until `f` answers false: read a line at a time as it is inflated, the segment never
/// whole (only its gzipped bytes, as it is sealed whole). An error once one is met, the lines
/// before it given.
fn segment_lines(path: &Path, mut f: impl FnMut(usize, &str) -> bool) -> std::io::Result<()> {
    use std::io::BufRead;
    let gz = segment_gz(path)?;
    let mut reader = std::io::BufReader::new(flate2::read::GzDecoder::new(&gz[..]));
    let mut line = String::new();
    for i in 0.. {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let text = line.strip_suffix('\n').unwrap_or(&line);
        if !f(i, text.strip_suffix('\r').unwrap_or(text)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// A test's: the most bytes this thread held (`holon_core::memory::held`) at any of the
    /// places a removal's records pass through as they are read and written ([`note_held`]):
    /// each line of a log read, each write to a sealed file.
    pub(crate) static HELD_PEAK: std::cell::Cell<i64> = const { std::cell::Cell::new(i64::MIN) };
}

/// Notes what this thread holds now, for a test ([`HELD_PEAK`]).
#[inline]
pub(crate) fn note_held() {
    #[cfg(test)]
    HELD_PEAK.with(|p| p.set(p.get().max(holon_core::memory::held())));
}

#[cfg(test)]
thread_local! {
    /// A test's: the bytes of runs' lines a read of a log's runs parsed or copied, on this thread
    /// (`GET …/log`'s page, [`PAGE_BYTES`]).
    pub(crate) static BUILT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts `n` bytes of a run's line read whole, for a test ([`BUILT`]).
fn count_built(_n: usize) {
    #[cfg(test)]
    BUILT.with(|b| b.set(b.get() + _n as u64));
}

/// `lines` gzipped into a segment beside the file at `file`, written aside and synced (renamed in
/// by whoever made it, `seal_in`): where it is to go, where it is now, and what it holds.
fn write_segment(file: &Path, lines: &[(Vec<u8>, &LineAt)]) -> std::io::Result<(PathBuf, PathBuf, Sealed)> {
    let (Some((_, first)), Some((_, last))) = (lines.first(), lines.last()) else { return Err(std::io::Error::other("an empty segment")) };
    let dir = sealed_dir(file);
    std::fs::create_dir_all(&dir)?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    for (b, _) in lines {
        std::io::Write::write_all(&mut gz, b)?;
        std::io::Write::write_all(&mut gz, b"\n")?;
    }
    // Gzipped, then sealed: sealed lines wouldn't compress.
    let slug = slug_of(file);
    let bytes = LineSeal::of(&slug, role::LOG).seal_file(&role::segment(&slug), &gz.finish()?)?;
    let path = dir.join(format!("{:020}-{:020}.jsonl.gz", first.seq, last.seq));
    let aside = crate::sealing::write_aside(&path, &bytes)?;
    let sealed = Sealed { path: path.clone(), runs: lines.iter().map(|(_, at)| (at.seq, at.at_ms)).collect(), first_prev: first.prev.clone(), size: bytes.len() as u64 };
    Ok((path, aside, sealed))
}

/// How a cut-back splits a log, its sealed segments (`sealed`) then its file's lines (`hot`), by
/// what it keeps (the newest `keep`, none older than `cutoff`, always the newest line): the file's
/// lines that stay in it (its newest `hot_keep` it keeps), those to seal (the rest it keeps), those
/// that go; and the segments that go (none of whose runs it keeps). Indexes into each.
#[derive(Debug, Default, PartialEq)]
struct Split {
    stay: Vec<usize>,
    seal: Vec<usize>,
    gone: Vec<usize>,
    drop: Vec<usize>,
}

fn split(sealed: &[Sealed], hot: &[(&[u8], &LineAt)], keep: usize, hot_keep: usize, cutoff: Option<u64>) -> Split {
    let in_sealed: usize = sealed.iter().map(|s| s.runs.len()).sum();
    let total = in_sealed + hot.len();
    let (start, newest) = (total.saturating_sub(keep), total.saturating_sub(1));
    let kept = |i: usize, at_ms: u64| i == newest || (i >= start && cutoff.is_none_or(|c| at_ms >= c));
    let mut out = Split::default();
    let mut base = 0;
    for (j, s) in sealed.iter().enumerate() {
        if !s.runs.iter().enumerate().any(|(k, (_, at))| kept(base + k, *at)) {
            out.drop.push(j);
        }
        base += s.runs.len();
    }
    let kept_hot: Vec<usize> = (0..hot.len()).filter(|i| kept(in_sealed + i, hot[*i].1.at_ms)).collect();
    out.gone = (0..hot.len()).filter(|i| !kept_hot.contains(i)).collect();
    let stays_from = kept_hot.len().saturating_sub(hot_keep);
    out.seal = kept_hot[..stays_from].to_vec();
    out.stay = kept_hot[stays_from..].to_vec();
    out
}

/// How many of its newest runs a log on file keeps in memory, whole: what a runs list shows first
/// and a view polling for new runs asks for. The others it keeps are read from its file when asked
/// (docs/L4s/resilience-audit-L4.md, R8: kept whole, a log's runs took 1.1 to 3.6 times their
/// lines in memory, bounded by no cache's size).
pub(crate) const IN_MEMORY: usize = 32;

/// The runs a log keeps, by id, each with whether it finished (no error, not waiting); and,
/// when they couldn't all be read, why: then a run not among them may be one it couldn't read.
#[derive(Debug, Default)]
pub struct KeptRuns {
    pub runs: BTreeMap<String, bool>,
    pub unread: Option<String>,
    /// The lines its deployment's events name lost (persist.rs's `lost_lines`), by their commit
    /// (`Commit`'s `cell` and `n`): their state isn't on disk, so what they spooled is removed
    /// unsent (`spools::unmarked`), whatever their run's other lines say.
    pub lost: std::collections::BTreeSet<(String, u64)>,
}

/// What the admin's warnings say of a deployment's run log a read of which failed (its file's path
/// the place, why beside it): what read it answered an error, never fewer runs. Kept until a read
/// of all it keeps goes through ([`noted`]), or the deployment is removed (release audit R92).
pub(crate) const RUNS_UNREAD: &str = "a deployment's run log can't all be read";

/// What the admin's warnings say of a deployment's run log part of which couldn't be read as it
/// opened (`Log::unread`): nothing reads it again before the server starts again, so every read of
/// all it keeps fails until then, and the warning stays (release audit R92).
pub(crate) const RUNS_UNREAD_AT_START: &str = "part of a deployment's run log couldn't be read as the server started";

/// What whoever read `slug`'s runs is told when its log can't all be read: fixed words, never
/// fewer runs (release audit R92). Where and why are the admin's, in the server's warnings,
/// noted as the read failed ([`noted`]); none of the server's disk is in it (R71).
pub(crate) fn runs_unread(slug: &str) -> String {
    format!("{slug:?}'s run log can't all be read now: the server's warnings say why")
}

/// What a read meets when its log couldn't all be read as it opened (`Log::unread`): told as the
/// warning noted then ([`RUNS_UNREAD_AT_START`]), why kept for the admin.
fn latched(why: &str) -> std::io::Error {
    std::io::Error::other(Failed::new(RUNS_UNREAD_AT_START, why))
}

/// `e`, met reading `what` of a log, told after it, its kind kept: why, for the admin (where, and
/// the system's error, when it is a file of the data folder's: at_rest::disk), kept as it was.
fn reading(what: String, e: std::io::Error) -> std::io::Error {
    let kind = e.kind();
    match Failed::in_io(&e) {
        Some(f) => std::io::Error::new(kind, f.clone().retold(|told| format!("{what}: {told}"))),
        None => std::io::Error::new(kind, format!("{what}: {e}")),
    }
}

/// `read`, a read of a log whose failures are noted as `notes` says, noted in the admin's
/// warnings (failing::note_file): an error kept with why, so whoever was answered it finds why
/// there at once; a read of all the log keeps (`whole`) that goes through takes it away, and a
/// read of part of it says nothing of the rest. An error met as the log opened is noted then
/// already, as such (`for_deployment`), and isn't noted again.
fn noted<T>(notes: Option<(Place, String)>, read: std::io::Result<T>, whole: bool) -> std::io::Result<T> {
    let Some((at, place)) = notes else { return read };
    match &read {
        Ok(_) if whole => crate::failing::note_file(&at, RUNS_UNREAD, &place, Ok(())),
        Ok(_) => {}
        Err(e) => {
            let failed = Failed::in_io(e);
            if failed.is_none_or(|f| f.to_string() != RUNS_UNREAD_AT_START) {
                let why = failed.map_or_else(|| e.to_string(), |f| f.for_the_admin().to_string());
                crate::failing::note_file(&at, RUNS_UNREAD, &place, Err(&Failed::new(RUNS_UNREAD, why)));
            }
        }
    }
    read
}

/// What reading a log's lines a line at a time needs, taken under its lock (`Log::its_lines`) and
/// read with it released: its file opened, its sealed segments named, how its lines are sealed,
/// and the first run it keeps. A log kept in memory only, its lines.
pub struct Lines {
    /// Its file, where it is and as it opened.
    file: Option<(PathBuf, std::io::Result<std::fs::File>)>,
    segments: Vec<PathBuf>,
    seal: Option<LineSeal>,
    memory: Vec<String>,
    first_kept: Option<u64>,
    /// What of the log couldn't be read as it opened (`Log::unread`).
    unread: Option<String>,
    /// Where what a read of them fails on is noted ([`noted`]).
    notes: Option<(Place, String)>,
}

impl Lines {
    /// Each line, oldest first, opened, to `f`: a segment's, then the file's, a line at a time; one
    /// that doesn't open (being written, cut short, changed outside holon) isn't whole, and is
    /// left out, as the log leaves it out as it opens.
    ///
    /// Every line it can read is given to `f`; then an error if what the log holds is there and
    /// couldn't all be read: a segment or its file that doesn't open or read, a line whose key is
    /// missing, what couldn't be read as it opened (`Log::unread`). What reads every line to tell
    /// what the log names (the sweeps) fails on it, rather than take the rest as naming nothing
    /// (release audit R92). A segment let go of since it was named, and a file not written yet,
    /// hold no run it keeps, and are none.
    fn each(mut self, f: impl FnMut(&str)) -> std::io::Result<()> {
        let notes = self.notes.take();
        noted(notes, self.each_unnoted(f), true)
    }

    /// [`each`](Lines::each), its outcome noted by it.
    fn each_unnoted(self, mut f: impl FnMut(&str)) -> std::io::Result<()> {
        use std::io::{BufRead, Error};
        let mut failed = self.unread.as_deref().map(latched);
        let Some((path, file)) = self.file else {
            self.memory.iter().for_each(|l| f(l));
            return Ok(());
        };
        // A segment a line at a time, as it is inflated: a hundred runs of megabytes each are
        // never held at once (a removal's records read each line of every one).
        for p in self.segments {
            let read = segment_lines(&p, |_, line| {
                note_held();
                f(line);
                true
            });
            match read {
                Ok(()) => {}
                Err(e) if holon_host::no_file_at(&p, &e) => {}
                Err(e) => drop(failed.get_or_insert(reading(format!("its sealed segment {} can't be read", segment_name(&p)), e))),
            }
        }
        let file = match file {
            Ok(file) => Some(file),
            Err(e) if holon_host::no_file_at(&path, &e) => None,
            Err(e) => {
                failed.get_or_insert(reading("its file can't be opened".into(), e));
                None
            }
        };
        if let Some(file) = file {
            let mut reader = std::io::BufReader::with_capacity(64 << 10, file);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) => {
                        failed.get_or_insert(reading("its file can't be read".into(), e));
                        break;
                    }
                }
                let bytes = line.strip_suffix(b"\n").unwrap_or(&line);
                let Ok(text) = std::str::from_utf8(bytes.strip_suffix(b"\r").unwrap_or(bytes)) else { continue };
                note_held();
                match &self.seal {
                    Some(seal) => match seal.read(text) {
                        Ok(plain) => f(&plain),
                        Err(e) if e.key_missing() => drop(failed.get_or_insert(Error::other(format!("a line of its file is {e}: {}", crate::at_rest::RESTORE_KEYS)))),
                        Err(_) => {}
                    },
                    None => f(text),
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Each run it keeps, oldest first, read and parsed a line at a time: none of the others held
    /// meanwhile (release audit D11: read into lists, a server starting held a log's runs whole,
    /// three times over). A line its file holds past what it keeps (until the next cut-back) is
    /// left out, as `Log::after` leaves it.
    fn each_kept(self, mut f: impl FnMut(LogEntry)) -> std::io::Result<()> {
        let Some(first) = self.first_kept else { return Ok(()) };
        self.each(|line| {
            if let Ok(entry) = crate::wire::read_json::<LogEntry>(line.as_bytes())
                && entry.seq >= first
            {
                f(entry);
            }
        })
    }
}

/// What a read of a log's runs needs, planned under its lock (`Log::plan`) and read with it
/// released (`Wanted::read`): the runs it keeps in memory, cloned, and where in its file the
/// older ones are, the file opened. A file is only ever replaced whole, renamed over, so the one
/// opened holds those lines as they were whatever is written or cut meanwhile.
pub struct Wanted {
    memory: Vec<LogEntry>,
    file: Option<(std::fs::File, Vec<At>)>,
    /// The older runs in sealed segments: each segment, and each run's place in it and seq.
    sealed: Vec<(PathBuf, Vec<(usize, u64)>)>,
    /// How the file's lines are sealed.
    line_seal: Option<LineSeal>,
    /// Why the runs wanted can't all be read, known as they were planned: what of the log
    /// couldn't be read as it opened (`Log::unread`), or its file that didn't open. Reading them
    /// fails on it, rather than give fewer runs (release audit R92).
    failed: Option<std::io::Error>,
    /// Where what reading them fails on is noted ([`noted`]), and whether they are all the log
    /// keeps (a read of them that goes through takes the note away).
    notes: Option<(Place, String)>,
    whole: bool,
    /// How much of what is asked for a page holds ([`Log::plan_page`]).
    page: Page,
}

/// How much a read of a log's runs holds ([`Log::plan_page`]): unbounded, or a page of at most so
/// many bytes of their lines.
#[derive(Debug, Clone, Copy)]
struct Page {
    /// Whether the page is bounded by bytes.
    bounded: bool,
    /// The bytes of the sealed runs' lines it may read yet, the newest first: what those in memory
    /// and in the file left of the page.
    sealed_budget: u64,
    /// Whether a run of the file's or memory's is on the page: else the newest sealed one is, however
    /// long it is.
    some: bool,
    /// The newest run asked for it leaves out, known as it was planned.
    earlier: Option<u64>,
}

#[cfg(test)]
impl Page {
    /// Every run asked for, unbounded.
    const ALL: Page = Page { bounded: false, sealed_budget: u64::MAX, some: false, earlier: None };
}

/// The most of a log's lines one page of its runs reads whole (`GET /deployments/<slug>/log`): 16
/// MiB, as a run reads from databases by default (`max_db_read_bytes`) and a feed's websocket message
/// holds at most (ws.rs). What the page then holds, its runs parsed and written as the answer, is
/// a few times that, and the answer is within the 64 MiB an agent's client reads of one (mcp.rs).
/// A run longer than it is read alone, as its own page. Asking for more gives the newest that fit
/// and, as `earlier`, the newest left out: `through` it asks for the next page.
pub(crate) const PAGE_BYTES: u64 = 16 << 20;

/// The bound a page of whole runs is read to ([`PAGE_BYTES`]); a test's own on its thread, so a
/// page past it shows with runs of kilobytes.
#[cfg(not(test))]
pub(crate) fn page_bytes() -> u64 {
    PAGE_BYTES
}

#[cfg(test)]
pub(crate) fn page_bytes() -> u64 {
    PAGE_BYTES_HERE.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    /// A test's [`page_bytes`] on its thread.
    pub(crate) static PAGE_BYTES_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(PAGE_BYTES) };
}

/// Where a run's line is in a log's file: its offset, its length, and the run's seq.
type At = (u64, usize, u64);

/// Run `seq`, as `line` holds it: none if it doesn't parse or is another run's, as the log leaves
/// such a line out as it opens.
fn run_of(line: &str, seq: u64) -> Option<LogEntry> {
    crate::wire::read_json::<LogEntry>(line.as_bytes()).ok().filter(|e| e.seq == seq)
}

impl Wanted {
    /// The runs, oldest first: those read from the file (each checked to be the run it should be:
    /// a line that isn't is left out), then those from memory. An error if what the log holds of
    /// them is there and can't all be read (`read_if`).
    pub fn read(self) -> std::io::Result<Vec<LogEntry>> {
        self.read_if(|_| true)
    }

    /// The runs, as `read` gives them, and the newest asked for that the page leaves out, if any
    /// ([`Log::plan_page`]): older than every run on it.
    pub fn read_page(self) -> std::io::Result<(Vec<LogEntry>, Option<u64>)> {
        let mut out = Vec::new();
        let earlier = self.read_each(|e| out.push(e))?;
        Ok((out, earlier))
    }

    /// The runs, oldest first, each given to `f` as it is read, none of the others held meanwhile
    /// (but those the page holds of a sealed segment, read before they are given): what lists
    /// them shortened (a run's head, a brief) holds one run whole at a time. The newest asked
    /// for that the page leaves out, as [`read_page`](Wanted::read_page).
    pub fn read_each(mut self, f: impl FnMut(LogEntry)) -> std::io::Result<Option<u64>> {
        let (notes, whole) = (self.notes.take(), self.whole);
        noted(notes, self.read_unnoted(|_| true, f), whole)
    }

    /// As `read`, parsing only the file's lines `keep` says may hold what is looked for.
    ///
    /// An error, never fewer runs, when what holds them is there and can't be read: what was
    /// known as they were planned (`failed`), a segment that doesn't read, the file's read that
    /// fails, a line whose key is missing. A segment let go of since they were planned holds no
    /// run kept, and a line cut short or changed (or whose bytes the file no longer has, cut short
    /// outside holon) is left out, as the log leaves it out as it opens.
    fn read_if(mut self, keep: impl Fn(&str) -> bool) -> std::io::Result<Vec<LogEntry>> {
        let (notes, whole) = (self.notes.take(), self.whole);
        let mut out = Vec::new();
        noted(notes, self.read_unnoted(keep, |e| out.push(e)), whole)?;
        Ok(out)
    }

    /// [`read_if`](Wanted::read_if), its outcome noted by it, each run given to `f`; the newest
    /// asked for that the page leaves out.
    fn read_unnoted(self, keep: impl Fn(&str) -> bool, mut f: impl FnMut(LogEntry)) -> std::io::Result<Option<u64>> {
        use std::io::{Error, ErrorKind, Read, Seek, SeekFrom};
        if let Some(e) = self.failed {
            return Err(e);
        }
        let mut page = self.page;
        let segment_unread = |path: &Path, e: Error| reading(format!("its sealed segment {} can't be read", segment_name(path)), e);
        if page.bounded {
            // The newest segment first, what is left of the page spent on its newest runs; those
            // kept read whole, then given oldest first.
            let mut kept: Vec<Vec<(u64, String)>> = Vec::new();
            let segments = self.sealed.into_iter().rev();
            for (path, picks) in segments {
                if page.sealed_budget == 0 && page.some {
                    page.earlier = picks.last().map(|(_, seq)| *seq);
                    break;
                }
                let mut held: VecDeque<(u64, String)> = VecDeque::new();
                let mut bytes = 0u64;
                let mut dropped = None;
                let read = each_segment_line(&path, &picks, |seq, line| {
                    if !keep(line) {
                        return;
                    }
                    bytes += line.len() as u64;
                    held.push_back((seq, line.to_string()));
                    while bytes > page.sealed_budget && (held.len() > 1 || page.some) {
                        let Some((seq, line)) = held.pop_front() else { break };
                        bytes -= line.len() as u64;
                        dropped = Some(seq);
                    }
                });
                match read {
                    Ok(()) => {}
                    Err(e) if holon_host::no_file_at(&path, &e) => continue,
                    Err(e) => return Err(segment_unread(&path, e)),
                }
                page.some |= !held.is_empty();
                page.sealed_budget = page.sealed_budget.saturating_sub(bytes);
                kept.push(held.into());
                if dropped.is_some() {
                    page.earlier = dropped;
                    break;
                }
            }
            for (seq, line) in kept.into_iter().rev().flatten() {
                count_built(line.len());
                run_of(&line, seq).into_iter().for_each(&mut f);
            }
        } else {
            for (path, picks) in &self.sealed {
                let read = each_segment_line(path, picks, |seq, line| {
                    if keep(line) {
                        count_built(line.len());
                        run_of(line, seq).into_iter().for_each(&mut f);
                    }
                });
                match read {
                    Ok(()) => {}
                    Err(e) if holon_host::no_file_at(path, &e) => continue,
                    Err(e) => return Err(segment_unread(path, e)),
                }
            }
        }
        if let Some((mut file, at)) = self.file {
            let mut buf = Vec::new();
            for (offset, len, seq) in at {
                buf.resize(len, 0);
                match file.seek(SeekFrom::Start(offset)).and_then(|_| file.read_exact(&mut buf)) {
                    Ok(()) => {}
                    // Its bytes gone (the file cut short outside holon): the line isn't there, and
                    // is left out as a changed one is.
                    Err(e) if e.kind() == ErrorKind::UnexpectedEof => continue,
                    Err(e) => return Err(reading("its file can't be read".into(), e)),
                }
                let Ok(line) = std::str::from_utf8(&buf) else { continue };
                let line = match &self.line_seal {
                    Some(seal) => match seal.read(line) {
                        Ok(plain) => Cow::Owned(plain),
                        Err(e) if e.key_missing() => return Err(Error::other(format!("a line of its file is {e}: {}", crate::at_rest::RESTORE_KEYS))),
                        Err(_) => continue,
                    },
                    None => Cow::Borrowed(line),
                };
                if !keep(&line) {
                    continue;
                }
                count_built(line.len());
                run_of(&line, seq).into_iter().for_each(&mut f);
            }
        }
        self.memory.into_iter().for_each(f);
        Ok(page.earlier)
    }
}

/// One deployment's log behind a lock of its own (docs/L4s/request-path-L4.md, C2): runs of one
/// deployment append one at a time, in one order, and runs of different deployments never wait
/// for each other. The deployments table is never taken while this lock is held. `next_seq` is
/// mirrored outside the lock, for a reader that holds the table and needs only that.
///
/// It syncs its file too (C2 d and e): `synced` is the seq up to which every line is on disk, and
/// a sync holds its lock, so one run's sync covers every line written before it started, and a
/// run that waited for it finds its own line covered and returns without one of its own (group
/// commit). The log's lock is taken only to read what to sync, never across the sync itself, so
/// runs go on writing while one syncs.
#[derive(Debug)]
pub struct LogCell {
    log: Mutex<Log>,
    next_seq: AtomicU64,
    /// Every entry before this seq is on disk.
    synced: Mutex<u64>,
    /// How many times its file was synced, since the server started.
    syncs: AtomicU64,
    /// Whether a recent entry's line couldn't be written (`Log::unkept` holds any), as of the
    /// last use of the log: read without its lock.
    lost: AtomicBool,
    /// Its file's sealing, for a line's body sealed before its lock is taken.
    seal: Option<LineSeal>,
}

impl LogCell {
    pub fn new(mut log: Log) -> LogCell {
        log.defer_cuts = true;
        let next_seq = AtomicU64::new(log.next_seq);
        let synced = Mutex::new(log.next_seq);
        let seal = log.line_seal.clone();
        LogCell { log: Mutex::new(log), next_seq, synced, syncs: AtomicU64::new(0), lost: AtomicBool::new(false), seal }
    }

    /// `made` with its body sealed for this log's file, outside its lock ([`Made::sealed`]).
    pub fn seal_ahead(&self, made: Made) -> Made {
        made.sealed(self.seal.as_ref())
    }

    /// Return once entry `seq` is on disk, with every entry before it: at once if a sync since it
    /// was written covered it, or after one sync, which covers every entry written so far, its
    /// own and others' (a strict run, before its answer). An error if its line was never written,
    /// or the sync failed.
    ///
    /// Whether its line was written is asked whichever sync covered its seq, its own or another
    /// run's before it: a sync puts what was written on disk, and says nothing of an entry that
    /// wasn't. With no line lost lately, which is the usual case, the log's lock isn't taken to
    /// ask (`lost`).
    ///
    /// The error is said to the run's caller, a flow's caller among them: that the record isn't
    /// on disk, not where its file is or the sync's own error (audit R71). The admin hears both
    /// from the syncer's `sync` (failing.rs), which fails the same way within a second.
    pub fn sync_through(&self, seq: u64) -> Result<(), String> {
        let mut synced = self.synced.lock().unwrap();
        if *synced <= seq {
            self.sync_locked(&mut synced).map_err(|why| crate::failing::Failed::new(UNSYNCED, why).told())?;
        }
        if self.lost.load(Ordering::Acquire) && self.with(|log| log.unkept.contains(&seq)) {
            return Err(format!("its record (entry {seq}) couldn't be written to the log's file"));
        }
        Ok(())
    }

    /// Sync whatever was written since the last sync (the syncer, each `SYNC_EVERY`).
    pub fn sync(&self) -> Result<(), String> {
        self.sync_locked(&mut self.synced.lock().unwrap())
    }

    /// Every entry before this seq is on disk.
    pub fn synced(&self) -> u64 {
        *self.synced.lock().unwrap()
    }

    fn sync_locked(&self, synced: &mut u64) -> Result<(), String> {
        let (path, upto) = self.with(|log| (log.take_dirty(), log.next_seq));
        if let Some(path) = path {
            self.syncs.fetch_add(1, Ordering::Relaxed);
            let done = sync_file(&path);
            #[cfg(test)]
            let done = if self.with(|log| log.fail_syncs) { Err(std::io::Error::other("a sync a test failed")) } else { done };
            if let Err(e) = done {
                self.with(Log::still_dirty);
                return Err(format!("could not sync the run log {}: {e}", path.display()));
            }
        }
        *synced = upto;
        Ok(())
    }

    /// How many times its file was synced (`GET /deployments/<slug>/log`'s `syncs`).
    pub fn syncs(&self) -> u64 {
        self.syncs.load(Ordering::Relaxed)
    }

    /// The seq the next entry will get, without taking the lock.
    pub fn next_seq(&self) -> u64 {
        self.next_seq.load(Ordering::Acquire)
    }

    /// Run `f` on the log, under its lock.
    pub fn with<T>(&self, f: impl FnOnce(&mut Log) -> T) -> T {
        let mut log = self.log.lock().unwrap();
        let out = f(&mut log);
        self.next_seq.store(log.next_seq, Ordering::Release);
        self.lost.store(!log.unkept.is_empty(), Ordering::Release);
        let gone = std::mem::take(&mut log.gone);
        drop(log);
        // The entries it let go of, freed with the lock released.
        drop(gone);
        out
    }

    /// Each of the log's lines, oldest first, as `Log::lines` has them, given to `f`: a file's read
    /// with the lock released, a line at a time, so no run waits for it and no more than a line is
    /// held (docs/L4s/resilience-audit-L4.md, R5). A file is only ever replaced whole (renamed
    /// over, by a cut-back), so what is read is one file's lines; the newest may be one being
    /// written, cut short, which `f` finds isn't whole. A log kept in memory only is read under
    /// the lock.
    ///
    /// An error, partway or before a line, when what it holds can't all be read (`Lines::each`):
    /// what reads every line to tell what the log names (the sweeps) then names nothing it could
    /// take as gone.
    pub fn each_line(&self, f: impl FnMut(&str)) -> std::io::Result<()> {
        // Its file opened and its segments named under the lock, so they agree: a cut sealing lines
        // after this leaves them in the file opened, and one letting a segment go drops runs no
        // longer kept.
        self.with(|log| log.its_lines()).each(f)
    }

    /// The log's lines as `Log::lines` has them, and the head they end at: the head taken with
    /// the file under the lock, the lines read with it released ([`each_line`](LogCell::each_line)),
    /// so an export, a replay or a removal's records of a big sealed log, each line opened, holds
    /// up none of its runs (release audit R45). Lines written after the head was taken are left
    /// out: the lines end at the head, as they did read under the lock. Lines that don't reach it
    /// (the file changed outside holon) are given as read, for the check to say so.
    ///
    /// An error, never fewer lines, when what the log holds is there and can't all be read
    /// (`Lines::each`): an export missing them would verify as a log that holds less, a replay
    /// would leave runs out unsaid (release audit R92).
    pub fn lines_to_head(&self) -> std::io::Result<(Vec<String>, String)> {
        let (its, head) = self.with(|log| (log.its_lines(), log.head().to_string()));
        let mut lines = Vec::new();
        each_to_head(its, &head, |l| lines.push(l.to_string()))?;
        Ok((lines, head))
    }

    /// Its lines to its head, as [`lines_to_head`](LogCell::lines_to_head) reads them, for its
    /// deployment's removal, giving up `give_up` ([`to_remove`](LogCell::to_remove)), read whole.
    #[cfg(test)]
    pub fn lines_to_head_giving_up(&self, give_up: &[(u64, u64)]) -> Result<GivenUpRead, NotGivenUp> {
        let removal = self.to_remove(give_up)?;
        let (head, given_up, segments) = (removal.head.clone(), removal.given_up.clone(), removal.segments.clone());
        let mut lines = Vec::new();
        removal.each_to_head(|l| lines.push(l.to_string())).map_err(NotGivenUp::Read)?;
        Ok(GivenUpRead { lines, head, given_up, segments })
    }

    /// What its deployment's removal reads of it, giving up `give_up`: the runs of its sealed
    /// segments that couldn't be read as it opened (`Log::unread`), on an admin's word (deploy.rs,
    /// release audit R110). Read after, a line at a time ([`Removal::each_to_head`]), as the
    /// removal writes its records: its lines to its head, as `lines_to_head` reads them but for
    /// the runs given up.
    ///
    /// Each such segment is read again first: one that reads now is read with the rest, and
    /// nothing of it is given up. The runs of those that still don't are what it can't read now;
    /// read over only when they are `give_up` exactly (as runs: `joined`), else
    /// [`NotGivenUp::Named`] with them, and nothing is read. None left: its lines whole, nothing
    /// given up, whatever was named. What isn't known by run can't be given up
    /// ([`NotGivenUp::Unknown`]); and any other read that fails fails it, as `lines_to_head`.
    pub fn to_remove(&self, give_up: &[(u64, u64)]) -> Result<Removal, NotGivenUp> {
        let (mut its, head, unread) = self.with(|log| (log.its_lines(), log.head().to_string(), log.unread.as_ref().map(|_| (log.unread_segments.clone(), log.unread_unknown))));
        let mut still: Vec<(u64, u64, PathBuf)> = Vec::new();
        if let Some((segments, unknown)) = unread {
            if unknown {
                return Err(NotGivenUp::Unknown);
            }
            for (first, last, path) in segments {
                // A segment that reads now (inflated through, a line at a time, none kept) is read
                // again below, in its place among the others (their names sort by run); one that
                // doesn't, or is gone, can't be read now. Why, for the admin, is in the warning
                // noted as it opened.
                match segment_lines(&path, |_, _| true) {
                    Ok(()) => its.segments.push(path),
                    Err(_) => still.push((first, last, path)),
                }
            }
            its.segments.sort();
            let now = joined(still.iter().map(|(a, b, _)| (*a, *b)));
            if !now.is_empty() && now != joined(give_up.iter().copied()) {
                return Err(NotGivenUp::Named(now));
            }
            // What it couldn't read as it opened is read again, or given up.
            its.unread = None;
        }
        let given_up = joined(still.iter().map(|(a, b, _)| (*a, *b)));
        Ok(Removal { lines: its, head, given_up, segments: still.into_iter().map(|(.., p)| p).collect() })
    }

    /// The runs it keeps, read a run at a time, and whether they could all be read: what a
    /// server starting asks of a mail or a queue's message a run spooled that isn't marked
    /// landed (spools.rs).
    pub fn kept_runs(&self) -> KeptRuns {
        let mut kept = KeptRuns::default();
        // A log refused holds runs this can't read: none is taken as not there.
        if let Some(why) = self.with(|log| log.refused().map(String::from)) {
            kept.unread = Some(why);
            return kept;
        }
        let read = self.with(|log| log.its_lines()).each_kept(|e| {
            kept.runs.insert(e.run_id, e.error.is_none() && e.parked.is_empty());
        });
        if let Err(e) = read {
            // For the admin (spools.rs: the warnings, stderr): what failed and why, as the log's
            // own warnings say it; a failure's Display is only what whoever asked is told.
            kept.unread = Some(Failed::in_io(&e).map_or_else(|| e.to_string(), |f| format!("{f}: {}", f.for_the_admin())));
        }
        kept
    }

    /// The runs it keeps after `after`, the newest `limit` of them, oldest first (`Log::after`):
    /// planned under the lock, read from the file with it released, so a page reading old runs
    /// holds up none of the deployment's runs.
    ///
    /// An error, never fewer runs, when those wanted are there and can't all be read
    /// (`Wanted::read`), noted in the admin's warnings (release audit R92).
    pub fn after(&self, after: Option<u64>, limit: usize) -> std::io::Result<Vec<LogEntry>> {
        self.with(|log| log.plan(after, limit)).read()
    }

    /// Whether some run it keeps had `text` in cell `key` before it ran: a collection root this
    /// deployment's log has seen. Its file read with the lock released. An error, never "no",
    /// when its runs are there and can't all be read.
    pub fn shows(&self, key: &str, text: &str) -> std::io::Result<bool> {
        shows_in(self.with(|log| log.plan(None, usize::MAX)), key, text)
    }

    /// The log's lines that hold `needle`, oldest first (`each_line`); an error if they can't all
    /// be read.
    pub fn lines_holding(&self, needle: &str) -> std::io::Result<Vec<String>> {
        let mut held = Vec::new();
        self.each_line(|l| {
            if l.contains(needle) {
                held.push(l.to_string());
            }
        })?;
        Ok(held)
    }

    /// Make the cut-back a run left, if one did: with the lock released, then swapped in under it
    /// (docs/L4s/resilience-audit-L4.md, R4). Called by the logs' periodic sync (`sync_logs`), so
    /// no run waits for it, its own included: until then the file holds past twice what it keeps,
    /// by what a second brings.
    pub fn cut_if_planned(&self) {
        let Some(plan) = self.log.lock().unwrap().plan_cut() else { return };
        let generation = plan.generation;
        let mut made = plan.make();
        // Caught up with what runs write meanwhile, with the lock released, until what is left for
        // the swap is small (or the file changed under the cut, which the swap then finds).
        if let Ok(Some(cut)) = &mut made {
            for _ in 0..8 {
                let Some(upto) = self.log.lock().unwrap().cut_still_good(generation) else { break };
                if upto.saturating_sub(cut.copied) <= 64 << 10 {
                    break;
                }
                if let Err(e) = cut.catch_up(upto) {
                    made = Err(e);
                    break;
                }
            }
        }
        self.log.lock().unwrap().finish_cut(made);
    }
}

impl Default for Log {
    fn default() -> Log {
        Log::open(None)
    }
}

/// Where `slug`'s log is kept for the deployments file at `deployments_path`, if anywhere.
pub fn file_for(deployments_path: &Place, slug: &str) -> Option<PathBuf> {
    deployments_path.beside("logs").map(|logs| logs.join(format!("{slug}.jsonl")).into())
}

impl Log {
    /// The log kept at `file` (none: in memory only), keeping as many entries as the host set,
    /// with the newest it holds read back and its chain checked.
    pub fn open(file: Option<PathBuf>) -> Log {
        Log::open_keeping(file, keep())
    }

    /// The log of deployment `slug`, kept beside the deployments file at `deployments_path`: its
    /// heads go to the witness, if one is set.
    pub fn for_deployment(deployments_path: &Place, slug: &str) -> Log {
        Log::for_deployment_as(deployments_path, slug, false)
    }

    /// [`Log::for_deployment`] as a start opens it: what opening it, and its retention, would
    /// write is held until [`Log::settle`], called once nothing can refuse the start (a start
    /// refused after it has written nothing of it). Until then it reads as it will: what it keeps
    /// is pruned in memory, and its file, not yet cut back, still holds every line it reads.
    pub fn for_deployment_held(deployments_path: &Place, slug: &str) -> Log {
        Log::for_deployment_as(deployments_path, slug, true)
    }

    fn for_deployment_as(deployments_path: &Place, slug: &str, hold: bool) -> Log {
        let mut log = Log::open_as(file_for(deployments_path, slug), keep(), None, hold);
        log.slug = Some(slug.to_string());
        log.notes = Some(deployments_path.clone());
        // What it couldn't read as it opened, in the admin's warnings until the server starts
        // again (or the deployment is removed): nothing reads it again before (release audit R92).
        if let Some(place) = log.place() {
            let unread = log.unread.as_ref().map(|why| Failed::new(RUNS_UNREAD_AT_START, why.clone()));
            crate::failing::note_file(deployments_path, RUNS_UNREAD_AT_START, &place, unread.as_ref().map_or(Ok(()), Err));
        }
        log
    }

    /// Its file's path, as the admin's warnings name it: none for a log in memory only.
    fn place(&self) -> Option<String> {
        self.file.as_ref().map(|f| f.display().to_string())
    }

    /// Where its reads' failures are noted, and as what place (`notes`).
    fn notes(&self) -> Option<(Place, String)> {
        Some((self.notes.clone()?, self.place()?))
    }

    /// [`Log::open`], keeping `keep` entries.
    pub fn open_keeping(file: Option<PathBuf>, keep: usize) -> Log {
        Log::open_retaining(file, keep, None)
    }

    /// [`Log::open`], keeping `keep` entries, none older than `max_age_ms`.
    pub fn open_retaining(file: Option<PathBuf>, keep: usize, max_age_ms: Option<u64>) -> Log {
        Log::open_as(file, keep, max_age_ms, false)
    }

    /// [`Log::open_retaining`]; with `hold`, what opening it would write (its file written again
    /// without runs sealed twice, what a cut that crashed left aside, a cut back for its age)
    /// held until [`Log::settle`].
    fn open_as(file: Option<PathBuf>, keep: usize, max_age_ms: Option<u64>, hold: bool) -> Log {
        let line_seal = file.as_deref().map(|f| LineSeal::of(&slug_of(f), role::LOG));
        let mut log = Log {
            next_seq: 0,
            entries: VecDeque::new(),
            kept: VecDeque::new(),
            failed: BTreeSet::new(),
            entry_lines: VecDeque::new(),
            entry_bytes: 0,
            keep: keep.max(1),
            max_age_ms,
            file_oldest_ms: 0,
            file,
            line_seal,
            written: 0,
            cut: false,
            head: String::new(),
            lost_since: None,
            breaks: Vec::new(),
            slug: None,
            handle: None,
            lines: VecDeque::new(),
            file_len: 0,
            dirty: false,
            unkept: VecDeque::new(),
            closed: false,
            #[cfg(test)]
            fail_writes: false,
            #[cfg(test)]
            fail_partway: false,
            #[cfg(test)]
            fail_syncs: false,
            #[cfg(test)]
            cuts_holding_lock: 0,
            #[cfg(test)]
            fail_cut_write: false,
            #[cfg(test)]
            trims: Vec::new(),
            held: None,
            gone: Vec::new(),
            defer_cuts: false,
            cut_wanted: false,
            cutting: false,
            cut_failures: 0,
            cut_paused_until: 0,
            generation: 0,
            backup: None,
            backup_error: None,
            sealed: Vec::new(),
            hot: HOT,
            refused: None,
            refused_for_a_key: false,
            unread: None,
            unread_segments: Vec::new(),
            unread_unknown: false,
            notes: None,
        };
        let Some(path) = log.file.clone() else { return log };
        if hold {
            log.held = Some(HeldWrites::default());
        }
        let mut chained = false;
        // Its sealed segments first, oldest first, each read as the file's lines are; what a cut
        // that crashed left aside, removed.
        let dir = sealed_dir(&path);
        let mut segments: Vec<PathBuf> = Vec::new();
        // What a cut that crashed left aside: taken away once the log has opened, never by one
        // that is refused, which writes nothing (a start refused for it leaves all as it was).
        let mut aside: Vec<PathBuf> = Vec::new();
        let clear = |log: &mut Log, aside: Vec<PathBuf>| match log.held.as_mut() {
            Some(held) => held.aside = aside,
            None => aside.iter().for_each(|p| drop(std::fs::remove_file(p))),
        };
        // A folder there that can't be listed is noted: its runs are missing from what the log
        // keeps, not gone (`Log::unread`). Where and why are on stderr already (at_rest::disk).
        let listed = holon_host::listed(&dir, crate::at_rest::disk::read_dir(&dir)).unwrap_or_else(|e| {
            eprintln!("holon: the sealed segments in {} can't be listed, their runs are missing from the log", dir.display());
            log.unread = Some(format!("its sealed segments' folder can't be listed: {e}"));
            log.unread_unknown = true;
            Vec::new()
        });
        for e in listed {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".jsonl.gz") {
                segments.push(p);
            } else if name.contains(".cut-") {
                aside.push(p);
            }
        }
        segments.sort();
        for p in segments {
            let text = match read_segment(&p) {
                Ok(t) => t,
                Err(e) if crate::at_rest::key_missing_in(&e) => {
                    return log.refuse_for_a_key(format!("its sealed segment {} is {e}: {}", p.display(), crate::at_rest::RESTORE_KEYS));
                }
                Err(e) => {
                    eprintln!("holon: the sealed segment {} can't be read, its runs are missing from the log: {e}", p.display());
                    log.unread = Some(format!("its sealed segment {} can't be read: {e}", segment_name(&p)));
                    match segment_runs(&p) {
                        Some((first, last)) => log.unread_segments.push((first, last, p)),
                        None => log.unread_unknown = true,
                    }
                    continue;
                }
            };
            let size = std::fs::metadata(&p).map_or(0, |m| m.len());
            let mut runs = Vec::new();
            let mut first_prev = None;
            for (_, read, _, _) in lines_of(&text, None) {
                if let Some((line, entry)) = read {
                    if entry.seq < log.next_seq {
                        continue;
                    }
                    first_prev.get_or_insert_with(|| entry.prev.clone());
                    runs.push((entry.seq, entry.at_ms));
                    log.read_line(&line, entry, &mut chained);
                }
            }
            if !runs.is_empty() {
                log.sealed.push(Sealed { path: p, runs, first_prev: first_prev.unwrap_or_default(), size });
            }
        }
        // None yet: a new log. One that is there but can't be read is refused, not taken as
        // empty: its runs would be numbered again from 0, over the ones it holds.
        let bytes = match crate::at_rest::disk::read(&path) {
            Ok(b) => b,
            Err(e) if holon_host::no_file_at(&path, &e) => {
                clear(&mut log, aside);
                return log.opened();
            }
            Err(e) => return log.refuse(format!("its file {} can't be read: {e}", path.display())),
        };
        // Bytes that aren't text (damage) are read as the lines around them: such a line doesn't
        // open, as a changed one doesn't.
        let text = String::from_utf8_lossy(&bytes);
        log.cut = !text.is_empty() && !text.ends_with('\n');
        log.file_len = bytes.len() as u64;
        let sealed_up_to = log.next_seq;
        let mut twice = false;
        let seal = log.line_seal.clone();
        for (len, read, offset, missing) in lines_of(&text, seal.as_ref()) {
            log.written += 1;
            if let Some(why) = missing {
                let why = format!("line {} of {} is {why}: {}", log.written, path.display(), crate::at_rest::RESTORE_KEYS);
                return log.refuse_for_a_key(why);
            }
            // A line a crash cut short is skipped, not fatal: the others still replay, and the
            // chain goes on from the line before it. So is one that doesn't open (changed
            // outside holon), and the chain says so at the next.
            if let Some((line, entry)) = read {
                // Sealed already: a cut that crashed between sealing it and replacing the file.
                if entry.seq < sealed_up_to {
                    twice = true;
                    continue;
                }
                log.lines.push_back(LineAt { offset, len, at_ms: entry.at_ms, seq: entry.seq, prev: entry.prev.clone() });
                if (chained || !entry.prev.is_empty()) && !log.head.is_empty() && entry.prev != log.head {
                    log.breaks.push(entry.seq);
                }
                chained |= !entry.prev.is_empty();
                if log.kept.is_empty() {
                    log.file_oldest_ms = entry.at_ms;
                }
                log.head = line_hash(&line);
                log.next_seq = log.next_seq.max(entry.seq + 1);
                log.kept.push_back((entry.seq, entry.at_ms, entry.duration_ms));
                log.note_failed(&entry);
                log.entries.push_back(entry);
                log.entry_lines.push_back(line.len());
                log.entry_bytes += line.len() as u64;
                // Only the newest few stay in memory as it reads them.
                if log.entries.len() > IN_MEMORY {
                    log.entries.pop_front();
                    log.entry_bytes -= log.entry_lines.pop_front().unwrap_or(0) as u64;
                }
            }
        }
        if twice {
            match log.held.as_mut() {
                Some(held) => held.rewrite = true,
                None => log.rewrite_twice(),
            }
        }
        clear(&mut log, aside);
        log.opened()
    }

    /// Its file written again without the lines sealed already (a cut that crashed between
    /// sealing them and replacing the file).
    fn rewrite_twice(&mut self) {
        self.cut_wanted = false;
        if let Err(e) = self.rewrite_file() {
            eprintln!("holon: could not write the flow log {:?} again without the runs sealed already: {e}", self.file);
        }
    }

    /// What opening it held back ([`Log::for_deployment_held`]), done: its file written again
    /// without runs sealed twice, what a cut that crashed left aside taken away, and its file cut
    /// back if it is past its age (the witness told of the trim, its sender running by now). A
    /// failure is said as it is when nothing is held: the start goes on.
    pub fn settle(&mut self) {
        let Some(held) = self.held.take() else { return };
        if held.rewrite {
            // Wanted again as opening it wanted it (`opened`), after the write that clears it.
            let wanted = self.cut_wanted;
            self.rewrite_twice();
            self.cut_wanted |= wanted;
        }
        held.aside.iter().for_each(|p| drop(std::fs::remove_file(p)));
        if held.cut {
            self.cut_back_if_aged();
        }
    }

    /// Refused, for `why`: a log in memory only, so nothing of its file is read, numbered over,
    /// cut or written, and [`Log::refused`] says why. Who opens a deployment's log asks that
    /// first, and doesn't run it (persist.rs, deploy.rs).
    fn refuse(self, why: String) -> Log {
        let mut log = Log::open_retaining(None, self.keep, self.max_age_ms);
        log.refused = Some(why);
        log
    }

    /// [`Log::refuse`], for a line or segment whose key the keys don't have.
    fn refuse_for_a_key(self, why: String) -> Log {
        let mut log = self.refuse(why);
        log.refused_for_a_key = true;
        log
    }

    /// The log of a deployment held as the server started (persist.rs, `Held`): refused for `why`
    /// with no file opened, so nothing of its file is read, numbered over, cut or written.
    pub fn held(why: String) -> Log {
        Log::open(None).refuse(why)
    }

    /// Why its file isn't read or written, if it isn't: a line or segment whose key `keys.json`
    /// doesn't have (`keys.json` older than the log, or not the one that goes with the folder),
    /// or a file that couldn't be read. Taken as empty, it would be numbered again from 0, with a
    /// new key minted at a version already used, and the next cut-back would drop what it holds.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// Whether it is refused for a line or segment whose key `keys.json` doesn't have.
    pub fn is_refused_for_a_key(&self) -> bool {
        self.refused_for_a_key
    }

    /// The last of opening it: what it keeps pruned, the file cut back when it is past its age; and
    /// a file holding more than a cut-back leaves it (one written before logs sealed their older
    /// runs, or a log not written to since) cut back by the next sync, so an idle log seals too.
    fn opened(mut self) -> Log {
        self.prune(now_ms());
        self.cut_back_if_aged();
        if self.written > 2 * self.keep.min(self.hot) {
            self.want_cut();
        }
        self
    }

    /// Take in one of its lines read as it opens (a sealed segment's): the chain checked, the run
    /// numbered and kept, the newest few kept in memory.
    fn read_line(&mut self, line: &str, entry: LogEntry, chained: &mut bool) {
        if (*chained || !entry.prev.is_empty()) && !self.head.is_empty() && entry.prev != self.head {
            self.breaks.push(entry.seq);
        }
        *chained |= !entry.prev.is_empty();
        if self.kept.is_empty() {
            self.file_oldest_ms = entry.at_ms;
        }
        self.head = line_hash(line);
        self.next_seq = self.next_seq.max(entry.seq + 1);
        self.kept.push_back((entry.seq, entry.at_ms, entry.duration_ms));
        self.note_failed(&entry);
        self.entries.push_back(entry);
        self.entry_lines.push_back(line.len());
        self.entry_bytes += line.len() as u64;
        if self.entries.len() > IN_MEMORY {
            self.entries.pop_front();
            self.entry_bytes -= self.entry_lines.pop_front().unwrap_or(0) as u64;
        }
    }

    /// Write its file again as its index says it is (without lines it skipped reading).
    fn rewrite_file(&mut self) -> std::io::Result<()> {
        let Some(path) = self.file.clone() else { return Ok(()) };
        let bytes = crate::at_rest::disk::read(&path)?;
        let mut all = Vec::with_capacity(bytes.len());
        let mut index = VecDeque::with_capacity(self.lines.len());
        for at in &self.lines {
            let Some(b) = bytes.get(at.offset as usize..at.offset as usize + at.len) else { continue };
            index.push_back(LineAt { offset: all.len() as u64, ..at.clone() });
            all.extend_from_slice(b);
            all.push(b'\n');
        }
        self.handle = None;
        crate::sealing::write_private(&path, &all)?;
        sync_dir_of(&path);
        self.written = index.len();
        self.file_len = all.len() as u64;
        self.lines = index;
        self.cut = false;
        self.generation += 1;
        Ok(())
    }

    /// Keep `hot` of its newest runs in its file as written (`HOT`), for a test.
    #[cfg(test)]
    pub fn set_hot(&mut self, hot: usize) {
        self.hot = hot.max(1);
    }

    /// Its sealed segments: how many, how many runs in them, their bytes on disk.
    pub fn sealed_holds(&self) -> (usize, usize, u64) {
        (self.sealed.len(), self.sealed.iter().map(|s| s.runs.len()).sum(), self.sealed.iter().map(|s| s.size).sum())
    }

    /// Where the runs it lets go of are written first, and whether a cut may go on without
    /// (storage.rs keeps it as `[storage] backup` says).
    pub fn set_backup(&mut self, backup: Option<(PathBuf, bool)>) {
        // Another backup, or one a cut may now go on without: a cut that failed for the last is
        // tried again at once, not after its pause. The host sets it on each look, the same.
        if backup != self.backup {
            self.cut_failures = 0;
            self.cut_paused_until = 0;
        }
        self.backup = backup;
    }

    /// Why the last cut-back couldn't write what it let go of to the backup, if it couldn't.
    pub fn backup_error(&self) -> Option<&str> {
        self.backup_error.as_deref()
    }

    /// How old a run it keeps, at most, in milliseconds (none: any age).
    pub fn max_age_ms(&self) -> Option<u64> {
        self.max_age_ms
    }

    /// Ask for its file to be cut back to what it keeps, as a run finding it full does: by the
    /// periodic sync, with the lock released (R4). The host, freeing disk (storage.rs).
    pub fn want_cut(&mut self) {
        if self.file.is_some() {
            self.cut_wanted = true;
        }
    }

    /// Keep `keep` entries from now on, none older than `max_age_ms` (none: any age): the
    /// deployment's retention, set at deploy and load and when its grant changes, and by the host
    /// rolling a full disk. Keeping more than it did keeps again what its segments and file still
    /// hold.
    pub fn retain(&mut self, keep: usize, max_age_ms: Option<u64>) {
        let keep = keep.max(1);
        if (keep, max_age_ms) == (self.keep, self.max_age_ms) {
            return;
        }
        let older = match (max_age_ms, self.max_age_ms) {
            (None, Some(_)) => true,
            (Some(new), Some(old)) => new > old,
            _ => false,
        };
        if (keep > self.keep || older) && self.file.is_some() {
            // Keeping more: the runs its segments and file still hold, kept again, from the index
            // it has of them (each run's seq and when it ran; how long it took is known only of
            // those it kept already), with the file and every flag as they are: nothing read, and
            // nothing it was doing forgotten (whether its newest lines are synced, those that
            // couldn't be written, its backup).
            let mut runs: BTreeMap<u64, (u64, f64)> = self.sealed.iter().flat_map(|s| s.runs.iter().map(|(seq, at)| (*seq, (*at, f64::NAN)))).collect();
            runs.extend(self.lines.iter().map(|l| (l.seq, (l.at_ms, f64::NAN))));
            runs.extend(self.kept.iter().map(|(seq, at, took)| (*seq, (*at, *took))));
            self.kept = runs.into_iter().map(|(seq, (at, took))| (seq, at, took)).collect();
        }
        (self.keep, self.max_age_ms) = (keep, max_age_ms);
        self.prune(now_ms());
        self.cut_back_if_aged();
    }

    /// Drop the entries past what it keeps: the oldest past `keep`, and any older than its age.
    /// Only the entries kept count for breaks (the oldest has nothing before it to check).
    fn prune(&mut self, now_ms: u64) {
        let cutoff = self.max_age_ms.map(|age| now_ms.saturating_sub(age));
        while self.kept.len() > self.keep || self.kept.front().is_some_and(|(_, at, _)| cutoff.is_some_and(|c| *at < c)) {
            self.kept.pop_front();
        }
        // In memory: what it keeps, and with a file only the newest few of it.
        let oldest = self.kept.front().map_or(u64::MAX, |(seq, ..)| *seq);
        self.failed = self.failed.split_off(&oldest);
        let most = if self.file.is_some() { IN_MEMORY } else { usize::MAX };
        while self.entries.front().is_some_and(|e| e.seq < oldest) || self.entries.len() > most {
            if let Some(n) = self.entry_lines.pop_front() {
                self.entry_bytes -= n as u64;
            }
            if let Some(old) = self.entries.pop_front() {
                // Freed after the lock, unless nobody frees them (a log used without its cell).
                if self.gone.len() < 64 {
                    self.gone.push(old);
                }
            }
        }
        // The breaks of runs still in its segments or file are kept, for keeping more again.
        let on_disk = self.sealed.first().map(Sealed::first).or_else(|| self.lines.front().map(|l| l.seq)).map_or(oldest, |s| s.min(oldest));
        self.breaks.retain(|seq| *seq >= on_disk);
    }

    /// Whether the file's oldest line is a day past the age it keeps: time to cut it back.
    fn file_aged(&self, now_ms: u64) -> bool {
        const DAY_MS: u64 = 24 * 3600 * 1000;
        self.file.is_some()
            && self.file_oldest_ms != 0
            && self.max_age_ms.is_some_and(|age| self.file_oldest_ms.saturating_add(age).saturating_add(DAY_MS) < now_ms)
    }

    /// Cut the file back when its oldest line is past the age it keeps, a run or not.
    fn cut_back_if_aged(&mut self) {
        if let Some(held) = self.held.as_mut() {
            held.cut = true;
            return;
        }
        if self.file_aged(now_ms())
            && let Err(e) = self.cut_back(None)
        {
            eprintln!("holon: could not cut back the flow log in {:?}: {e}", self.file);
        }
    }

    /// Append `entry`, numbering it and chaining it to the one before, and drop the oldest past
    /// what it keeps; keep it in the file.
    #[cfg(test)]
    pub fn push(&mut self, entry: LogEntry) -> u64 {
        let made = Made::of(&entry);
        self.push_made(entry, made)
    }

    /// [`push`](Log::push), with `entry`'s line made beforehand ([`Made::of`]), before this log's
    /// lock was taken: under it, only its seq and the hash of the line before go in front.
    pub fn push_made(&mut self, mut entry: LogEntry, made: Made) -> u64 {
        let seq = self.next_seq;
        entry.seq = seq;
        self.next_seq += 1;
        entry.prev = self.head.clone();
        // After lines that couldn't be written, made here, saying so.
        entry.lost_since = self.lost_since;
        // The line on disk, framed to be written as it is, sealed for the file (at_rest.rs, §5.1);
        // and the line as made, which the chain hashes: its hash and its length.
        let sealing = self.line_seal.is_some();
        let (mut on_disk, made_len, hash) = match (entry.lost_since, made) {
            // Its body sealed before the lock was taken (`Made::sealed`): only its seq and prev go
            // in front, in clear, into the room left for them, and the line as made is hashed in
            // its parts. Nothing as long as a line is made or copied here: under the lock, a copy
            // costs every run waiting on it (docs/engineering/themes/performance.md).
            (None, Made(Some(text), Some(mut framed))) if sealing => {
                LineSeal::number(&mut framed, seq, &entry.prev);
                let (hash, len) = chain_hash(seq, &entry.prev, &text[Made::START.len() - 1..]);
                (framed, len, hash)
            }
            (lost_since, made) => {
                let line = if lost_since.is_none() { made.line(seq, &entry.prev) } else { None };
                let line = match line.map_or_else(|| serde_json::to_string(&entry), Ok) {
                    Ok(line) => line,
                    Err(e) => {
                        eprintln!("holon: could not write a flow log entry: {e}");
                        self.unkept(seq);
                        return seq;
                    }
                };
                let on_disk = match self.line_seal.as_ref().map(|seal| seal.seal(&line)) {
                    Some(Ok(sealed)) => Framed::of(&sealed),
                    Some(Err(e)) => {
                        eprintln!("holon: could not seal a flow log entry: {e}");
                        self.unkept(seq);
                        return seq;
                    }
                    None => Framed::of(&line),
                };
                (on_disk, line.len(), line_hash(&line))
            }
        };
        let (at, at_ms) = (LineAt { offset: 0, len: on_disk.line().len(), at_ms: entry.at_ms, seq: entry.seq, prev: entry.prev.clone() }, entry.at_ms);
        self.kept.push_back((entry.seq, entry.at_ms, entry.duration_ms));
        self.note_failed(&entry);
        self.entries.push_back(entry);
        self.entry_lines.push_back(made_len);
        self.entry_bytes += made_len as u64;
        self.prune(now_ms());
        // The chain goes on from lines in the file, and the witness is sent only their heads: a
        // line that couldn't be written is said lost by the next that is.
        match self.keep_line(&mut on_disk, at) {
            Ok(()) => {
                self.head = hash;
                self.lost_since = None;
                self.export("run", seq, &self.head, at_ms);
            }
            Err(e) => {
                eprintln!("holon: could not keep the flow log in {:?}: {e}", self.file);
                self.unkept(seq);
            }
        }
        seq
    }

    /// Whether entry `seq`, the newest pushed, has its line written: not when its write failed
    /// (`unkept`), whatever its level. What it sends goes out only if it has.
    pub fn wrote(&self, seq: u64) -> bool {
        self.unkept.back() != Some(&seq)
    }

    /// Entry `seq`'s line isn't in the file: a strict run is told so, and the next line written
    /// says so.
    fn unkept(&mut self, seq: u64) {
        const KEPT: usize = 1024;
        if self.unkept.len() == KEPT {
            self.unkept.pop_front();
        }
        self.unkept.push_back(seq);
        self.lost_since.get_or_insert(seq);
    }

    /// Write the newest entry's `line` (a run at `at_ms`) to the file: appended, or, once the
    /// file would hold twice what the log keeps or its oldest line is past the age it keeps, the
    /// file cut back to what it keeps.
    fn keep_line(&mut self, line: &mut Framed, mut at: LineAt) -> std::io::Result<()> {
        if self.closed {
            return Err(std::io::Error::other("its deployment is being removed"));
        }
        let Some(path) = self.file.clone() else { return Ok(()) };
        #[cfg(test)]
        if self.fail_writes {
            return Err(std::io::Error::other("a write a test failed"));
        }
        if self.handle.is_none()
            && let Some(dir) = path.parent()
        {
            std::fs::create_dir_all(dir)?;
        }
        let past = self.written + 1 > 2 * self.keep.min(self.hot) || self.file_aged(now_ms());
        // Cut holding the lock (a log used on its own); one that couldn't keep what it lets go of
        // aside didn't cut, and the line is appended as any is.
        if past && !self.defer_cuts && self.cut_back(Some((std::str::from_utf8(line.line()).expect("a line is made from a str"), at.clone())))? {
            return Ok(());
        }
        if self.written == 0 {
            self.file_oldest_ms = at.at_ms;
        }
        let after_cut = std::mem::take(&mut self.cut);
        let text = line.text(after_cut);
        if self.handle.is_none() {
            let new = !path.exists();
            let mut options = std::fs::OpenOptions::new();
            options.append(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&path)?;
            if new {
                crate::sealing::restrict_to_owner(&path)?;
            }
            self.handle = Some(file);
        }
        let bytes = text;
        #[cfg(test)]
        let bytes = if self.fail_partway { &bytes[..bytes.len() / 2] } else { bytes };
        let (put, wrote) = write_counted(self.handle.as_mut().expect("opened above"), bytes);
        #[cfg(test)]
        let wrote = if self.fail_partway { wrote.and(Err(std::io::Error::other("a write a test cut short"))) } else { wrote };
        if let Err(e) = wrote {
            // Part of the line may be in the file: counted in its length, and the next line starts
            // on a line of its own, as after a crash, so it isn't lost joined to the part. Opened
            // again for the next line, in case the file went away under it; a file of another
            // length is read afresh by the next cut-back.
            self.file_len += put as u64;
            self.cut = after_cut || put > 0;
            self.handle = None;
            return Err(e);
        }
        at.offset = self.file_len + u64::from(after_cut);
        self.file_len += text.len() as u64;
        self.lines.push_back(at);
        self.written += 1;
        self.dirty = true;
        // Past what it keeps: a cut is wanted, to be made with the lock released, the line already
        // in the file (R4).
        if past {
            self.cut_wanted = true;
        }
        Ok(())
    }

    /// The cut-back wanted, as the file is now, to be made with the lock released: none if none is
    /// wanted, one is being made, or the log keeps no file.
    fn plan_cut(&mut self) -> Option<CutPlan> {
        if !self.cut_wanted || self.cutting || now_ms() < self.cut_paused_until {
            return None;
        }
        let path = self.file.clone()?;
        self.cut_wanted = false;
        self.cutting = true;
        let cutoff = self.max_age_ms.map(|age| now_ms().saturating_sub(age));
        Some(CutPlan { path, line_seal: self.line_seal.clone(), backup: self.backup.clone(), sealed: self.sealed.clone(), hot: self.hot, generation: self.generation, file_len: self.file_len, lines: self.lines.clone(), keep: self.keep, cutoff })
    }

    /// How long the file is, as this log has written it, while the cut planned at `generation` is
    /// still good for it: what a cut-back catching up copies to.
    fn cut_still_good(&self, generation: u64) -> Option<u64> {
        (self.generation == generation && self.cutting).then_some(self.file_len)
    }

    /// Swap in a cut-back made with the lock released (`CutPlan::make`): the lines written since
    /// it was planned copied after the kept ones and synced, then the file replaced. One the file
    /// moved under (changed outside holon), or whose swap failed, is made here instead, from the
    /// file read afresh. One that failed as it was made (the backup unwritable, the disk full) is
    /// tried again after a pause (`cut_failed`), not here: made holding the lock it failed the same
    /// way, each second, reading the whole file as the runs waited (release audit R46).
    fn finish_cut(&mut self, made: std::io::Result<Option<CutMade>>) {
        self.cutting = false;
        let mut made = match made {
            Ok(Some(made)) => made,
            Ok(None) => return self.cut_done(),
            Err(e) if e.get_ref().is_some_and(|r| r.is::<FileMoved>()) => return self.cut_here(),
            Err(e) => return self.cut_failed(&e),
        };
        // A log no longer kept in that file (deleted, or moved) has nothing to cut.
        if self.file.as_deref() != Some(made.path.as_path()) || !made.path.exists() {
            let _ = std::fs::remove_file(&made.tmp);
            if let Some((_, aside, _)) = &made.seal {
                let _ = std::fs::remove_file(aside);
            }
            return;
        }
        let swapped = (|| -> std::io::Result<bool> {
            // The file as this log left it, or it is read afresh by the cut made here instead.
            if made.generation != self.generation || std::fs::metadata(&made.path)?.len() != self.file_len || self.file_len < made.file_len {
                return Ok(false);
            }
            // What the log wrote since the cut last caught up: small, the rest copied already.
            made.catch_up(self.file_len)?;
            // The runs it seals, in beside the file before the file is replaced: a crash between
            // leaves them in both, which opening the log reads once (`open_retaining`).
            if let Some((path, aside, _)) = &made.seal {
                std::fs::rename(aside, path)?;
                sync_dir_of(path);
            }
            // Closed before the file is replaced: the next line opens the new one.
            self.handle = None;
            std::fs::rename(&made.tmp, &made.path)?;
            // The rename on disk too, so a crash can't bring back the file it replaced, whose
            // newest lines may not have been synced.
            sync_dir_of(&made.path);
            if let Some((_, _, sealed)) = made.seal.take() {
                self.sealed.push(sealed);
            }
            self.drop_segments(&made.drop);
            let shift = made.len as i64 - made.file_len as i64;
            let moved: Vec<LineAt> = self.lines.iter().filter(|at| at.offset >= made.file_len).map(|at| LineAt { offset: (at.offset as i64 + shift) as u64, ..at.clone() }).collect();
            let mut index = std::mem::take(&mut made.index);
            index.extend(moved);
            self.written = index.len();
            self.file_len = made.len + (made.copied - made.file_len);
            self.lines = index;
            self.file_oldest_ms = made.oldest_ms;
            // Everything in it is on disk: the kept lines synced as they were written, the rest now.
            self.dirty = false;
            Ok(true)
        })();
        match swapped {
            Ok(true) => {
                // What it let go of was written to the backup (`CutPlan::make`): it can be again.
                self.cut_done();
                if let Some((seq, prev)) = &made.trimmed {
                    self.trimmed(*seq, prev);
                }
            }
            other => {
                let _ = std::fs::remove_file(&made.tmp);
                // The segment it sealed, aside or renamed in already: its runs are in the file
                // still, and the cut made here seals them as it does.
                if let Some((path, aside, _)) = &made.seal {
                    let _ = std::fs::remove_file(aside);
                    if !self.sealed.iter().any(|s| s.path == *path) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                // The swap failed, or the file moved under the cut: made here, from the file read
                // afresh; paused, as any, if that fails too.
                if let Err(e) = other {
                    eprintln!("holon: the flow log {:?} is cut back holding its lock: {e}", self.file);
                }
                self.cut_here();
            }
        }
    }

    /// A cut made with the lock released whose swap failed, or that the file moved under (changed
    /// outside holon): made here, from the file read afresh, as it always was; a pause after it,
    /// if it fails too (`cut_failed`).
    fn cut_here(&mut self) {
        match self.cut_back(None) {
            Ok(true) => self.cut_done(),
            Ok(false) => {
                let why = self.backup_error.clone().unwrap_or_default();
                self.cut_failed(&std::io::Error::other(BackupUnwritten(why)));
            }
            Err(e) => self.cut_failed(&e),
        }
    }

    /// A cut-back was made, or found nothing to cut: the next is begun when a run wants one.
    fn cut_done(&mut self) {
        self.backup_error = None;
        self.cut_failures = 0;
        self.cut_paused_until = 0;
    }

    /// A cut-back failed: still wanted, and begun again after a pause, twice the last one's while
    /// it fails, up to [`CUT_PAUSE_MAX_MS`]; said once, as it starts failing. A backup that
    /// couldn't be written is the log's `backup_error`, which the host warns of while it lasts.
    fn cut_failed(&mut self, e: &std::io::Error) {
        if e.get_ref().is_some_and(|r| r.is::<BackupUnwritten>()) {
            self.backup_error = Some(e.to_string());
        }
        if self.cut_failures == 0 {
            eprintln!("holon: could not cut back the flow log in {:?}, tried again after a pause, longer while it fails: {e}", self.file);
        }
        let pause = CUT_PAUSE_MS.saturating_mul(1 << self.cut_failures.min(16)).min(CUT_PAUSE_MAX_MS);
        self.cut_failures = self.cut_failures.saturating_add(1);
        self.cut_paused_until = now_ms().saturating_add(pause);
        self.cut_wanted = true;
    }

    /// Rewrite the file as the lines it keeps, byte for byte, then `line` (the newest entry's,
    /// when there is one): the newest `keep`, none older than its age, but always the newest
    /// line, which carries the numbering and the chain on.
    fn cut_back(&mut self, line: Option<(&str, LineAt)>) -> std::io::Result<bool> {
        let Some(path) = self.file.clone() else { return Ok(true) };
        #[cfg(test)]
        {
            self.cuts_holding_lock += 1;
        }
        // Closed before the file is replaced: a handle would go on writing to the old one (and
        // Windows won't replace an open file). The next line opens the new one.
        self.handle = None;
        let cutoff = self.max_age_ms.map(|age| now_ms().saturating_sub(age));
        let bytes = crate::at_rest::disk::read(&path).unwrap_or_default();
        // A file this log didn't leave as it is (changed, cut or grown outside holon) is read
        // afresh, as a log opening it would; otherwise the index says where each line is.
        if bytes.len() as u64 != self.file_len {
            let text = String::from_utf8_lossy(&bytes);
            let seal = self.line_seal.clone();
            let mut lines = VecDeque::new();
            for (len, read, offset, missing) in lines_of(&text, seal.as_ref()) {
                // A line whose key is missing is whole, and only the file holds it: never cut.
                if let Some(why) = missing {
                    return Err(std::io::Error::other(format!("{} holds a line {why}: not cut back. {}", path.display(), crate::at_rest::RESTORE_KEYS)));
                }
                if let Some((_, e)) = read {
                    lines.push_back(LineAt { offset, len, at_ms: e.at_ms, seq: e.seq, prev: e.prev });
                }
            }
            self.lines = lines;
        }
        // Each line it could keep, oldest first: the file's that parsed, then the newest entry's.
        let in_file = |at: &LineAt| bytes.get(at.offset as usize..at.offset as usize + at.len);
        let mut lines: Vec<(&[u8], &LineAt)> = self.lines.iter().filter_map(|at| in_file(at).map(|b| (b, at))).collect();
        if let Some((line, at)) = &line {
            lines.push((line.as_bytes(), at));
        }
        let split = split(&self.sealed, &lines, self.keep, self.keep.min(self.hot), cutoff);
        if split.seal.is_empty() && split.gone.is_empty() && split.drop.is_empty() && line.is_none() {
            return Ok(true);
        }
        // What it lets go of, written to the backup first; if it can't be, no cut: the file
        // holds them until it can, and the host warns (storage.rs).
        // Opened only for a backup to keep: with none, a line leaving is let go of as it is (a
        // decrypt a run, for nothing: docs/engineering/themes/performance.md, encryption at rest).
        let gone = if self.backup.is_some() { opened(self.line_seal.as_ref(), split.gone.iter().map(|i| &lines[*i])) } else { Vec::new() };
        let dropped: Vec<Sealed> = split.drop.iter().map(|j| self.sealed[*j].clone()).collect();
        let aside = keep_aside(self.backup.as_ref(), &path, &gone).and_then(|()| keep_segments_aside(self.backup.as_ref(), &path, &dropped.iter().collect::<Vec<_>>()));
        match aside {
            Ok(()) => self.backup_error = None,
            Err(e) => {
                // Not cut: the newest line, if one waits, is appended as any line is.
                self.backup_error = Some(e.to_string());
                return Ok(false);
            }
        }
        // What it keeps older than the newest `hot`, sealed beside the file, in before the file
        // is replaced.
        let to_seal = opened(self.line_seal.as_ref(), split.seal.iter().map(|i| &lines[*i]));
        let seal = if to_seal.is_empty() { None } else { Some(write_segment(&path, &to_seal)?) };
        if let Some((final_path, aside, _)) = &seal {
            std::fs::rename(aside, final_path)?;
            sync_dir_of(final_path);
        }
        let kept: Vec<&(&[u8], &LineAt)> = split.stay.iter().map(|i| &lines[*i]).collect();
        let mut all = Vec::with_capacity(kept.iter().map(|(b, _)| b.len() + 1).sum());
        let mut index = VecDeque::with_capacity(kept.len());
        for (b, at) in &kept {
            index.push_back(LineAt { offset: all.len() as u64, ..(*at).clone() });
            all.extend_from_slice(b);
            all.push(b'\n');
        }
        let (trimmed, oldest_ms) = oldest_kept(&self.sealed, &split, seal.as_ref().map(|s| &s.2), &kept, !split.gone.is_empty() || !split.drop.is_empty());
        // Written whole and synced (write_private), the newest line with it. If it can't be, the
        // segment sealed goes again: its runs are in the file still.
        #[cfg(test)]
        let fault = std::mem::take(&mut self.fail_cut_write);
        #[cfg(not(test))]
        let fault = false;
        let written = if fault { Err(std::io::Error::other("a write made to fail")) } else { crate::sealing::write_private(&path, &all) };
        if let Err(e) = written {
            if let Some((final_path, _, _)) = &seal
                && !self.sealed.iter().any(|s| s.path == *final_path)
            {
                let _ = std::fs::remove_file(final_path);
            }
            return Err(e);
        }
        sync_dir_of(&path);
        // Only now, the cut on disk, does the witness hear that the runs before the oldest kept
        // are gone by the host's choice, as the cut made outside the lock tells it after its swap.
        // Told before, a write that failed left the witness told of a trim the log never made, and
        // the runs it named still there (release audit C11).
        self.generation += 1;
        self.written = kept.len();
        self.file_len = all.len() as u64;
        self.lines = index;
        if let Some((seq, prev)) = trimmed {
            self.trimmed(seq, &prev);
        }
        self.file_oldest_ms = oldest_ms;
        self.cut = false;
        self.dirty = false;
        if let Some((_, _, sealed)) = seal {
            self.sealed.push(sealed);
        }
        self.drop_segments(&dropped.iter().map(|s| s.path.clone()).collect::<Vec<_>>());
        Ok(true)
    }

    /// Let go of the sealed segments at `paths`: none of their runs is kept any more.
    fn drop_segments(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        self.sealed.retain(|s| !paths.contains(&s.path));
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    }

    /// The file to sync, if lines were written since it last was: the flag is cleared, and put
    /// back with `still_dirty` if the sync fails.
    pub fn take_dirty(&mut self) -> Option<PathBuf> {
        std::mem::take(&mut self.dirty).then(|| self.file.clone()).flatten()
    }

    /// Its file still needs syncing: the last sync of it failed.
    pub fn still_dirty(&mut self) {
        self.dirty = true;
    }

    /// Queue a head for the witness (heads.rs), when this is a deployment's log.
    /// The witness told that the runs before `seq` (whose `prev` is `prev`) are gone by the
    /// host's choice: only once the cut that let them go is on disk.
    fn trimmed(&mut self, seq: u64, prev: &str) {
        #[cfg(test)]
        self.trims.push(seq);
        self.export("trim", seq, prev, now_ms());
    }

    fn export(&self, kind: &str, seq: u64, head: &str, at_ms: u64) {
        if let Some(slug) = &self.slug {
            crate::heads::note(crate::heads::Head { deployment: slug.clone(), kind: kind.into(), seq, head: head.into(), at_ms });
        }
    }

    /// The hash of the newest entry's line: what the next entry's `prev` will be, and what a copy
    /// of the log can be checked up to.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// The log's lines exactly as written, oldest first, so a copy checks against the chain: the
    /// file's (every line it holds, a cut one too), or, kept in memory only, each entry as it was
    /// written. Read under the lock: what the server reads is read with it released
    /// (`LogCell::lines_to_head`); the tests hold that to this.
    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        if let Some(path) = &self.file {
            // Its sealed segments' first, oldest first, then its file's.
            let mut lines: Vec<String> = self.sealed.iter().filter_map(|s| read_segment(&s.path).ok()).flat_map(|t| t.lines().map(str::to_string).collect::<Vec<_>>()).collect();
            // Each opened; one that doesn't (cut short, changed) is left out, and the chain says so at
            // the line after it.
            match &self.line_seal {
                Some(seal) => lines.extend(seal.read_lines(path)),
                None => lines.extend(crate::at_rest::disk::read_to_string(path).map(|t| t.lines().map(str::to_string).collect::<Vec<_>>()).unwrap_or_default()),
            }
            return lines;
        }
        self.entries.iter().filter_map(|e| serde_json::to_string(e).ok()).collect()
    }

    /// What it holds, for the host's view: the runs it keeps, those of them in memory and the
    /// bytes of the lines they were written as; the lines its file holds.
    pub fn holds(&self) -> (usize, usize, u64, usize) {
        (self.kept.len(), self.entries.len(), self.entry_bytes, self.written)
    }

    /// The seqs of the entries kept that don't follow the line before them: the log was changed
    /// outside holon there.
    pub fn breaks(&self) -> &[u64] {
        let oldest = self.kept.front().map_or(u64::MAX, |(seq, ..)| *seq);
        &self.breaks[self.breaks.partition_point(|seq| *seq < oldest)..]
    }

    /// Write no line from now on: its deployment is being removed, and what is kept of it is
    /// taken next (`closed`). Undone by [`reopen`](Log::reopen) if the removal doesn't go through.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Write lines again: its deployment's removal didn't go through. The lines refused meanwhile
    /// are said lost by the next one written.
    pub fn reopen(&mut self) {
        self.closed = false;
    }

    /// Tell the witness its deployment is removed (heads.rs, `"removed"`): `seq` the run it would
    /// have numbered next, `head` the hash of its last line. The slug deployed again starts a new
    /// chain at 0, and what the witness holds of the old one stays apart from it.
    pub fn note_removed(&self) {
        self.export(crate::heads::REMOVED, self.next_seq, &self.head, now_ms());
    }

    /// Delete the file: its deployment was deleted.
    pub fn delete_file(&mut self) {
        self.handle = None;
        self.lines.clear();
        self.file_len = 0;
        self.generation += 1;
        self.sealed.clear();
        if let Some(path) = &self.file {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_dir_all(sealed_dir(path));
        }
        // What the admin was warned of it goes with it.
        if let Some((at, place)) = self.notes() {
            crate::failing::note_file(&at, RUNS_UNREAD, &place, Ok(()));
            crate::failing::note_file(&at, RUNS_UNREAD_AT_START, &place, Ok(()));
        }
    }

    /// The runs it keeps after `after` (all of them for `None`), oldest first, at most `limit`
    /// (the newest `limit`, when there are more): those in memory, and the older ones read from
    /// its file. Read here, with whatever lock it is under held; a `LogCell`'s `after` reads them
    /// with its lock released.
    #[cfg(test)]
    pub fn after(&self, after: Option<u64>, limit: usize) -> Vec<LogEntry> {
        self.plan(after, limit).read().expect("its runs read")
    }

    /// What reading its lines needs (`Lines`), taken here, with whatever lock it is under held.
    pub fn its_lines(&self) -> Lines {
        let file = self.file.as_ref().map(|path| (path.clone(), crate::at_rest::disk::open(path)));
        let memory = if file.is_none() { self.entries.iter().filter_map(|e| serde_json::to_string(e).ok()).collect() } else { Vec::new() };
        Lines {
            file,
            segments: self.sealed.iter().map(|s| s.path.clone()).collect(),
            seal: self.line_seal.clone(),
            memory,
            first_kept: self.kept.front().map(|(seq, ..)| *seq),
            unread: self.unread.clone(),
            notes: self.notes(),
        }
    }

    /// Each run it keeps, oldest first, read a line at a time (`Lines::each_kept`): what a
    /// server starting rebuilds from its log (channels.rs, mails.rs, queues.rs), with no more
    /// than a run held at once.
    pub fn each_kept(&self, f: impl FnMut(LogEntry)) {
        if let Err(e) = self.its_lines().each_kept(f) {
            eprintln!("holon: a run log's runs can't all be read, what reads them has those it could: {e}");
        }
    }

    /// What reading the runs it keeps after `after`, the newest `limit` of them, needs (`Wanted`).
    ///
    /// What it couldn't read as it opened (`unread`) fails the read when the runs wanted may reach
    /// back to it: into its sealed segments (one it couldn't read may lie between two it could),
    /// or past the oldest it keeps (fewer than `limit` after `after`) when `after` is older than
    /// its file's first run. Those it couldn't read were sealed out of its file, older than every
    /// run the file holds, so the newest `limit` taken from the file, and the runs after one the
    /// file holds (a view asking for what is new), are whole without them.
    pub fn plan(&self, after: Option<u64>, limit: usize) -> Wanted {
        self.plan_through(after, None, limit)
    }

    /// [`plan`](Self::plan) for the runs after `after` up to `through` (that one included): the
    /// newest `limit` of those. A page asking for one run by its seq (and the runs beside it) reads
    /// those alone, however many came after it.
    pub fn plan_through(&self, after: Option<u64>, through: Option<u64>, limit: usize) -> Wanted {
        self.plan_page(after, through, limit, u64::MAX)
    }

    /// [`plan_through`](Self::plan_through) for a page of at most `most_bytes` of the runs' lines
    /// (as kept: the line in memory or in the file, a sealed segment's opened): the newest of those
    /// asked for that fit, and always the newest of them, however long it is, so any one run can be
    /// read. What a page holds of the runs, parsed and answered as JSON, is a few times their lines
    /// (`GET …/log`, [`PAGE_BYTES`]): a page asking for runs many megabytes long, hundreds of them,
    /// built gigabytes. The runs it leaves out, by `limit` or by bytes, are older than every run it
    /// holds; `earlier` says the newest of them (`Wanted::read_page`), for the next page to ask
    /// `through` it.
    pub fn plan_page(&self, after: Option<u64>, through: Option<u64>, limit: usize, most_bytes: u64) -> Wanted {
        let wanted = |seq: u64| after.is_none_or(|a| seq > a) && through.is_none_or(|t| seq <= t);
        let newer = self.kept.iter().filter(|(seq, ..)| wanted(*seq));
        let n = newer.clone().count();
        let mut from = newer.clone().nth(n.saturating_sub(limit)).map_or(u64::MAX, |(seq, ..)| *seq);
        // The newest left out by `limit`.
        let mut earlier = n.checked_sub(limit.saturating_add(1)).and_then(|i| newer.clone().nth(i)).map(|(seq, ..)| *seq);
        let in_memory_from = self.entries.front().map_or(u64::MAX, |e| e.seq);
        // By bytes, the newest first: those in memory and in the file, whose lines' lengths it
        // keeps; a sealed run's is known as its segment is read, which spends what is left
        // (`sealed_budget`).
        let (mut used, mut some, mut sealed_budget) = (0u64, false, most_bytes);
        for seq in newer.clone().map(|(seq, ..)| *seq).filter(|seq| *seq >= from).collect::<Vec<_>>().into_iter().rev() {
            let len = if seq >= in_memory_from {
                self.entries.binary_search_by_key(&seq, |e| e.seq).ok().and_then(|i| self.entry_lines.get(i).copied())
            } else {
                self.lines.binary_search_by_key(&seq, |l| l.seq).ok().map(|i| self.lines[i].len)
            };
            let Some(len) = len.map(|l| l as u64) else {
                sealed_budget = most_bytes.saturating_sub(used);
                break;
            };
            if some && used.saturating_add(len) > most_bytes {
                (from, earlier, sealed_budget) = (seq + 1, Some(seq), 0);
                break;
            }
            (used, some) = (used.saturating_add(len), true);
            sealed_budget = most_bytes.saturating_sub(used);
        }
        let memory: Vec<LogEntry> = self
            .entries
            .iter()
            .zip(&self.entry_lines)
            .filter(|(e, _)| e.seq >= from && wanted(e.seq))
            .map(|(e, len)| {
                count_built(*len);
                e.clone()
            })
            .collect();
        let mut older: Vec<u64> = newer.map(|(seq, ..)| *seq).filter(|seq| *seq >= from && *seq < in_memory_from).collect();
        // Those sealed, by segment: each its place in it.
        let mut sealed: Vec<(PathBuf, Vec<(usize, u64)>)> = Vec::new();
        older.retain(|seq| {
            let Some(s) = self.sealed.iter().find(|s| s.first() <= *seq && *seq <= s.last()) else { return true };
            if let Ok(i) = s.runs.binary_search_by_key(seq, |r| r.0) {
                match sealed.last_mut() {
                    Some((p, picks)) if *p == s.path => picks.push((i, *seq)),
                    _ => sealed.push((s.path.clone(), vec![(i, *seq)])),
                }
            }
            false
        });
        let in_file_from = self.lines.front().map_or(self.next_seq, |l| l.seq);
        let reaches_back = !sealed.is_empty() || (n < limit && after.is_none_or(|a| a.saturating_add(1) < in_file_from));
        let mut failed = self.unread.as_deref().filter(|_| reaches_back).map(latched);
        let file = match (&self.file, older.is_empty()) {
            (Some(path), false) => match crate::at_rest::disk::open(path) {
                Ok(f) => {
                    let at = older
                        .iter()
                        .filter_map(|seq| {
                            let i = self.lines.binary_search_by_key(seq, |l| l.seq).ok().or_else(|| self.lines.iter().position(|l| l.seq == *seq))?;
                            let l = &self.lines[i];
                            Some((l.offset, l.len, l.seq))
                        })
                        .collect();
                    Some((f, at))
                }
                // Removed with its deployment since: it holds no run kept.
                Err(e) if holon_host::no_file_at(path, &e) => None,
                Err(e) => {
                    failed.get_or_insert(reading("its file can't be opened".into(), e));
                    None
                }
            },
            _ => None,
        };
        let page = Page { bounded: most_bytes != u64::MAX, sealed_budget, some, earlier };
        Wanted { memory, file, sealed, line_seal: self.line_seal.clone(), failed, notes: self.notes(), whole: after.is_none() && limit == usize::MAX && earlier.is_none(), page }
    }

    /// The seq the next entry will get.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Note `entry` failed, if it did.
    fn note_failed(&mut self, entry: &LogEntry) {
        if ran_failed(entry) {
            self.failed.insert(entry.seq);
        }
    }

    /// The runs it keeps that started in each of `hours` hours ending at `to_ms` (the oldest
    /// first), and how many of them failed: counted from what it keeps of each run, no line read.
    pub fn hourly(&self, to_ms: u64, hours: usize) -> (Vec<u64>, Vec<u64>) {
        const HOUR_MS: u64 = 3600 * 1000;
        if hours == 0 {
            return (Vec::new(), Vec::new());
        }
        let from_ms = to_ms.saturating_sub(hours as u64 * HOUR_MS);
        let (mut runs, mut failed) = (vec![0; hours], vec![0; hours]);
        // Newest first, so a log keeping a year stops at the window's start.
        for (seq, at, _) in self.kept.iter().rev().take_while(|(_, at, _)| *at >= from_ms) {
            if *at > to_ms {
                continue;
            }
            // A run stamped in the very millisecond the window ends counts in its last hour.
            let hour = (((at - from_ms) / HOUR_MS) as usize).min(hours - 1);
            runs[hour] += 1;
            if self.failed.contains(seq) {
                failed[hour] += 1;
            }
        }
        (runs, failed)
    }

    /// How long the runs it keeps that started in the `hours` hours ending at `to_ms` took, the
    /// middle of them (the lower of two), in milliseconds: none if none did. Counted from what it
    /// keeps of each run, no line read; a run whose time isn't known is left out.
    pub fn median_ms(&self, to_ms: u64, hours: usize) -> Option<f64> {
        let from_ms = to_ms.saturating_sub(hours as u64 * 3600 * 1000);
        let mut took: Vec<f64> = self
            .kept
            .iter()
            .rev()
            .take_while(|(_, at, _)| *at >= from_ms)
            .filter(|(_, at, took)| *at <= to_ms && !took.is_nan())
            .map(|(.., took)| *took)
            .collect();
        if took.is_empty() {
            return None;
        }
        let middle = (took.len() - 1) / 2;
        Some(*took.select_nth_unstable_by(middle, f64::total_cmp).1)
    }

    /// How many runs it keeps.
    pub fn runs_kept(&self) -> usize {
        self.kept.len()
    }

    /// The newest of the runs it keeps in memory, the newest first: at most `IN_MEMORY`.
    pub fn newest(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter().rev()
    }

}

/// Whether a run `wanted` reads had `text` in cell `key` before it ran: only the file's lines
/// holding `text` are parsed.
fn shows_in(wanted: Wanted, key: &str, text: &str) -> std::io::Result<bool> {
    let want = SValue::from_core(&holon_core::Value::Text(text.to_string()));
    Ok(wanted.read_if(|line| line.contains(text))?.iter().any(|e| e.state_before.get(key) == Some(&want)))
}

/// Now, in milliseconds since the epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A response body as log text: lossy UTF-8, whole. What a line keeps of it is cut where the
/// line is made, once each value in it is its mark (`secrets::cut_written`): cut before, a value
/// lying across the cut would leave its first part in the line, no longer whole to be found.
pub fn body_text(body: &[u8]) -> String {
    String::from_utf8_lossy(body).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::at_rest::testing::{open_lines, seal_of, sealed, write_lines};

    /// Guards: the chain's hash of a line made in parts (its seq and prev, then its body) is the
    /// hash of the line made whole, and its length the line's: with a prev and without, at seq 0
    /// and the longest.
    /// Why: under the log's lock the line as made isn't made again, only hashed in its parts
    /// (`chain_hash`); a hash that differed would break every chain.
    #[test]
    fn a_line_hashed_in_parts_hashes_as_the_line_made_whole() {
        let body = r#","at_ms":1,"answer":"‹a›"}"#;
        for (seq, prev) in [(0, String::new()), (7, "ab".repeat(32)), (u64::MAX, "cd".repeat(32))] {
            let whole = crate::at_rest::rejoin(seq, &prev, body);
            assert_eq!(chain_hash(seq, &prev, body), (line_hash(&whole), whole.len()), "{whole}");
        }
    }

    fn entry() -> LogEntry {
        LogEntry {
            lines: vec![],
            unit: String::new(),
            seq: 0,
            prev: String::new(),
            lost_since: None,
            format: Format::default(),
            holon: Writer::default(),
            session: 1,
            at_ms: 0,
            duration_ms: 0.0,
            kind: "tick".into(),
            route: None,
            method: None,
            url: None,
            status: None,
            request: None,
            body: None,
            sourced: vec![],
            state_before: BTreeMap::new(),
            state_after: None,
            commit: None,
            outputs: vec![],
            performed: vec![],
            skipped: vec![],
            response_body: None,
            error: None,
            uncaught: None,
            timeline: vec![],
            rounds: vec![],
            stopped: vec![],
            dropped: None,
            run_id: String::new(),
            nonce: String::new(),
            grant: String::new(),
            parked: vec![],
            progress: vec![],
            events: BTreeMap::new(),
            reads: vec![],
            retries: 0,
            saving: None,
            claims: vec![],
            by: None,
            secrets: BTreeMap::new(),
            committed: BTreeMap::new(),
            escaped: false,
            answered: AnswerTokens::default(),
            derived: Vec::new(),
            withheld: false,
            born: Born::default(),
            mails: Vec::new(),
            queued: Vec::new(),
        }
    }

    #[test]
    fn numbers_entries_reads_past_a_seq_and_keeps_the_newest() {
        let keep = 20;
        let mut log = Log::open_keeping(None, keep);
        for _ in 0..(keep + 5) {
            log.push(entry());
        }
        assert_eq!(log.next_seq(), (keep + 5) as u64);
        let all = log.after(None, usize::MAX);
        assert_eq!(all.len(), keep);
        assert_eq!(all[0].seq, 5, "the five oldest dropped off");
        let newer = log.after(Some((keep + 2) as u64), 10);
        assert_eq!(newer.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![(keep + 3) as u64, (keep + 4) as u64]);
        assert_eq!(log.after(None, 3).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![22, 23, 24], "the newest 3");
    }

    /// Guards: a record whose key `keys.json` doesn't have (one older than the data, or another
    /// folder's) is never taken as gone. A run log or events holding a line under it refuse to
    /// open, say why, and leave their file byte for byte; a cut-back of a file that gained one
    /// cuts nothing; a log file that is there but can't be read refuses too, rather than open
    /// empty (D14); a listener's record of what it has seen is an error, never none; the access
    /// history refuses. A line cut short as it was written is still skipped.
    /// Why: taken as torn or empty, the runs were numbered again from 0 under a key minted again
    /// at a version already used, the next cut-back dropped the old lines unbacked, and a
    /// mailbox, queue, feed or folder ran again what it ran, or marked seen what waited (R6).
    #[test]
    fn a_record_whose_key_is_missing_is_never_taken_as_gone() {
        use crate::at_rest::testing::{file_of_missing_key, line_of_missing_key};
        use std::io::Write;
        let dir = temp_dir("key-missing");
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        let place = Place::from(dir.join("deployments.json").to_string_lossy().into_owned());
        let append = |path: &Path, text: &str| std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();

        // A run log of three runs, then a line under a version the keys lack (as a key rotated
        // after this keys.json was copied would seal), then the log as it was cuts back.
        let path = file_for(&place, "keyless").unwrap();
        let mut log = Log::open_keeping(Some(path.clone()), 3);
        for _ in 0..3 {
            log.push(entry());
        }
        assert_eq!(Log::open_keeping(Some(path.clone()), 3).next_seq(), 3, "it opens while its keys are there");
        append(&path, &(line_of_missing_key(Some((3, log.head()))) + "\n"));
        let before = std::fs::read(&path).unwrap();
        let cut = log.cut_back(None).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(cut.contains("not cut back"), "{cut}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "nothing cut");
        drop(log);
        let opened = Log::open_keeping(Some(path.clone()), 3);
        let why = opened.refused().unwrap_or_else(|| panic!("opened with next seq {}", opened.next_seq()));
        assert!(why.contains("version 999") && why.contains("keys.json") && why.contains("line 4"), "{why}");
        drop(opened);
        assert_eq!(std::fs::read(&path).unwrap(), before, "nothing of it written");

        // A line cut short as it was written is still skipped: that log opens.
        let torn = file_for(&place, "torn").unwrap();
        let mut log = Log::open_keeping(Some(torn.clone()), 3);
        log.push(entry());
        log.push(entry());
        drop(log);
        let whole = crate::at_rest::testing::sealed(&torn, &serde_json::to_string(&entry()).unwrap());
        append(&torn, &whole[..whole.len() / 2]);
        let opened = Log::open_keeping(Some(torn), 3);
        assert!(opened.refused().is_none() && opened.next_seq() == 2, "a torn line: {:?}", opened.refused());

        // A file there that can't be read (here a folder) refuses, rather than open empty (D14).
        let unreadable = file_for(&place, "unreadable").unwrap();
        std::fs::create_dir_all(&unreadable).unwrap();
        assert!(Log::open_keeping(Some(unreadable), 3).refused().is_some_and(|w| w.contains("can't be read")));

        // Events: the same.
        let events = path.with_extension("events.jsonl");
        append(&events, &(line_of_missing_key(None) + "\n"));
        let opened = crate::events::Events::for_deployment(&place, "keyless");
        assert!(opened.refused().is_some_and(|w| w.contains("version 999")), "{:?}", opened.refused());

        // What a mailbox, queue, feed or folder watch has seen: an error, never none.
        let seen = dir.join("seen.json");
        assert!(crate::at_rest::read_seen::<serde_json::Value>(&seen, &crate::at_rest::deployment("keyless"), crate::at_rest::role::MAIL_SEEN).unwrap().is_none(), "none yet");
        std::fs::write(&seen, file_of_missing_key(&crate::at_rest::deployment("keyless"))).unwrap();
        let read = crate::at_rest::read_seen::<serde_json::Value>(&seen, &crate::at_rest::deployment("keyless"), crate::at_rest::role::MAIL_SEEN);
        assert!(read.as_ref().is_err_and(|e| e.for_the_admin().contains("version 999")), "{read:?}");
        std::fs::write(&seen, b"{}").unwrap();
        assert!(crate::at_rest::read_seen::<serde_json::Value>(&seen, &crate::at_rest::deployment("keyless"), crate::at_rest::role::MAIL_SEEN).is_err(), "plain where sealed belongs: not none");

        // The access history: a version under a missing key is an error, never passed over.
        let access = dir.join("access.json");
        append(&crate::bindings::history(&access), &(line_of_missing_key(None) + "\n"));
        let said = crate::bindings::Bindings::open(access).err().map(String::from).unwrap_or_default();
        assert!(said.contains("version 999"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh directory for one test's log files.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("holon-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn each_entry_names_the_line_before_it_and_the_chain_survives_cutting_back() {
        let dir = temp_dir("chain");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 3);
        for _ in 0..3 {
            log.push(entry());
        }
        // Each line sealed on disk (at_rest.rs); the chain is over the lines as made.
        assert!(std::fs::read_to_string(&path).unwrap().lines().all(|l| l.starts_with("a1.") || l.starts_with("r2.")), "sealed");
        let lines = open_lines(&path);
        let first: LogEntry = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(first.prev, "", "the first entry has nothing before it");
        for pair in lines.windows(2) {
            let next: LogEntry = serde_json::from_str(&pair[1]).unwrap();
            assert_eq!(next.prev, line_hash(&pair[0]));
        }
        assert_eq!(log.head(), line_hash(&lines[2]));

        // Past twice what it keeps, the file is cut back to the newest lines as they were: the
        // chain still checks, from the oldest kept, and a reopened log goes on from its head.
        for _ in 0..4 {
            log.push(entry());
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 3, "cut back to the newest 3 on the 7th");
        let back = Log::open_keeping(Some(path.clone()), 3);
        assert!(back.breaks().is_empty(), "{:?}", back.breaks());
        assert_eq!(back.head(), log.head());
        assert_eq!(back.after(None, 10).iter().map(|e| e.seq).collect::<Vec<_>>(), [4, 5, 6]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run's entry holds the state it began with, so a value stored nested deep is in every line
    /// after it. Past 41 records deep (serde_json's own stop) those lines didn't read back, and a
    /// reopened log skipped them as cut short: their runs gone, the line after them a break. They
    /// read back up to a value as deep as one may be.
    #[test]
    fn a_log_holding_a_value_as_deep_as_one_may_be_reopens_whole() {
        let dir = temp_dir("deep");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for depth in [41, 42, 100, holon_core::MAX_VALUE_DEPTH] {
            let stored = (0..depth).fold(holon_core::Value::Number(1.0), |v, _| holon_core::Value::Record([("k".to_string(), v)].into_iter().collect()));
            log.push(LogEntry { state_before: [("notes".to_string(), SValue::from_core(&stored))].into_iter().collect(), ..entry() });
        }
        log.push(entry());
        let back = Log::open_keeping(Some(path.clone()), 10);
        assert!(back.breaks().is_empty(), "{:?}", back.breaks());
        assert_eq!(back.head(), log.head());
        assert_eq!(back.after(None, 10).iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_line_changed_removed_or_inserted_outside_holon_is_a_break_at_the_entry_after_it() {
        let dir = temp_dir("breaks");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for _ in 0..5 {
            log.push(entry());
        }
        let lines = open_lines(&path);
        let write = |lines: &[String]| write_lines(&path, lines);
        let breaks = || Log::open_keeping(Some(path.clone()), 10).breaks().to_vec();
        assert!(breaks().is_empty());

        // A sealed line changed on disk doesn't open: it is skipped, and the entry after it no
        // longer follows.
        let on_disk = std::fs::read_to_string(&path).unwrap();
        let mut raw: Vec<String> = on_disk.lines().map(str::to_string).collect();
        let flip = if raw[1].ends_with('A') { 'B' } else { 'A' };
        raw[1].pop();
        raw[1].push(flip);
        std::fs::write(&path, raw.join("\n") + "\n").unwrap();
        assert_eq!(breaks(), [2]);
        // As does a plain line where a sealed one belongs.
        let mut plain = raw.clone();
        plain[1] = lines[1].clone();
        std::fs::write(&path, plain.join("\n") + "\n").unwrap();
        assert_eq!(breaks(), [2]);

        // A run's outcome changed: the entry after it no longer follows.
        let mut changed = lines.clone();
        changed[1] = changed[1].replace("\"tick\"", "\"trigger\"");
        write(&changed);
        assert_eq!(breaks(), [2]);

        // A run removed.
        let mut removed = lines.clone();
        removed.remove(2);
        write(&removed);
        assert_eq!(breaks(), [3]);

        // The newest run removed leaves no break: what proves it is the head, kept elsewhere.
        write(&lines[..4]);
        assert!(breaks().is_empty());
        assert_ne!(Log::open_keeping(Some(path.clone()), 10).head(), log.head());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entries_from_before_the_chain_read_back_and_the_chain_starts_after_them() {
        let dir = temp_dir("legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("slug.jsonl");
        let old: Vec<String> = (0..3)
            .map(|seq| serde_json::to_string(&LogEntry { seq, ..entry() }).unwrap())
            .collect();
        write_lines(&path, &old);
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        assert!(log.breaks().is_empty());
        log.push(entry());
        let back = Log::open_keeping(Some(path.clone()), 10);
        assert!(back.breaks().is_empty());
        assert_eq!(back.after(None, 10).last().unwrap().prev, line_hash(&old[2]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A line made before the lock is, byte for byte, what serializing the numbered and chained
    /// entry writes, with a prev and without; one already numbered is made under the lock instead;
    /// and a log written so reads back with its chain whole.
    #[test]
    fn a_line_made_before_the_lock_is_the_one_serializing_writes() {
        let full = LogEntry { route: Some("GET /a \"quoted\"".into()), error: Some("ü\n".into()), duration_ms: 1.5, ..entry() };
        let made = Made::of(&full);
        assert!(made.0.is_some());
        for (seq, prev) in [(0u64, ""), (7, "ab12"), (123_456, &"f".repeat(64)[..])] {
            let numbered = LogEntry { seq, prev: prev.to_string(), ..full.clone() };
            assert_eq!(made.line(seq, prev).unwrap(), serde_json::to_string(&numbered).unwrap(), "seq {seq}, prev {prev:?}");
        }
        assert!(Made::of(&LogEntry { seq: 3, ..entry() }).0.is_none(), "already numbered: made under the lock");
        let dir = temp_dir("made");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for _ in 0..3 {
            log.push_made(full.clone(), Made::of(&full));
        }
        let back = Log::open_keeping(Some(path), 10);
        assert!(back.breaks().is_empty(), "the chain reads back whole");
        assert_eq!(back.after(None, 10).iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1, 2]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A timer that is off keeps nothing, at any depth: a run that won't be logged (§4.5 a).
    #[test]
    fn a_timer_that_is_off_keeps_nothing() {
        use holon_core::Observer;
        let mut t = Timer::off();
        t.enter(&[0]);
        t.produced(&[0], &[]);
        t.failed(&[0], "why");
        t.leave(&[0]);
        assert!(t.timeline.is_empty());
    }

    #[test]
    fn the_timer_records_each_step_up_to_its_depth_in_order_of_finishing() {
        use holon_core::Observer;
        let mut t = Timer::new();
        for path in [&[0u32][..], &[0, 0], &[0, 0, 1], &[0, 0, 1, 0]] {
            t.enter(path);
        }
        for path in [&[0u32, 0, 1, 0][..], &[0, 0, 1], &[0, 0], &[0]] {
            t.leave(path);
        }
        let paths: Vec<Vec<u32>> = t.timeline.iter().map(|n| n.path.clone()).collect();
        assert_eq!(paths, vec![vec![0, 0, 1], vec![0, 0], vec![0]], "depth 4 left out; inner steps finish first");
        assert!(t.timeline.iter().all(|n| n.end_us >= n.start_us));
        assert!(t.timeline[2].start_us <= t.timeline[0].start_us, "the outer step started first");
    }

    /// A deployment's retention by age: runs older than it keeps drop from memory, the file is
    /// cut back once its oldest line is a day past it (the newest line always kept, so numbering
    /// and the chain go on), and keeping more again reads back what the file still holds.
    #[test]
    fn a_log_keeps_runs_by_age_and_reads_back_more_when_it_keeps_more() {
        const DAY: u64 = 24 * 3600 * 1000;
        let dir = temp_dir("age");
        let path = dir.join("slug.jsonl");
        let now = now_ms();
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for days_ago in [40, 35, 3, 1] {
            log.push(LogEntry { at_ms: now - days_ago * DAY, ..entry() });
        }
        let seqs = |log: &Log| log.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>();
        let lines = || std::fs::read_to_string(&path).unwrap().lines().count();

        log.retain(10, Some(30 * DAY));
        assert_eq!(seqs(&log), [2, 3], "the two older than 30 days dropped");
        assert_eq!(lines(), 2, "and the file was cut back to the two it keeps");
        let back = Log::open_retaining(Some(path.clone()), 10, Some(30 * DAY));
        assert!(back.breaks().is_empty(), "the chain checks from the oldest kept: {:?}", back.breaks());
        assert_eq!(back.head(), log.head());

        // All of them past the age: the newest line stays in the file, so the next run goes on
        // from it.
        log.retain(10, Some(DAY / 2));
        assert_eq!(seqs(&log), Vec::<u64>::new());
        assert_eq!(lines(), 1);
        log.push(LogEntry { at_ms: now, ..entry() });
        assert_eq!(seqs(&log), [4]);
        let back = Log::open_retaining(Some(path.clone()), 10, Some(DAY / 2));
        assert_eq!((back.next_seq(), back.head()), (5, log.head()));

        // Fewer by count, then more again: what the file holds comes back.
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for _ in 0..4 {
            log.push(LogEntry { at_ms: now, ..entry() });
        }
        log.retain(2, None);
        assert_eq!(seqs(&log), [7, 8]);
        log.retain(10, None);
        assert_eq!(seqs(&log), [3, 4, 5, 6, 7, 8], "read back from the file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a log a start opens ([`Log::for_deployment_held`]) writes nothing as it opens
    /// and as its retention is set: what it keeps is pruned in memory at once, and read from its
    /// file as it is; its file is cut back for its age, and the witness told of the trim, only
    /// when it settles, which a start does after its heads' sender is up.
    ///
    /// **Why:** a start cut back a log past its age as it loaded the flow, before the heads'
    /// sender started: the trim's notice was dropped, and the witness saw runs gone with none.
    ///
    /// **Break:** drop the hold in `cut_back_if_aged`: the file is cut and the trim told as the
    /// retention is set.
    ///
    /// Held here alone, not by the real-start test (`tests/at_rest.rs`): a log's age limit is in
    /// whole days and its lines are sealed, so that test can't give the server a run a day old
    /// without moving its clock.
    #[test]
    fn a_log_a_start_opens_is_cut_back_and_tells_the_trim_only_when_it_settles() {
        const DAY: u64 = 24 * 3600 * 1000;
        let dir = temp_dir("held-cut");
        let path = dir.join("slug.jsonl");
        let now = now_ms();
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for days_ago in [40, 35, 3, 1] {
            log.push(LogEntry { at_ms: now - days_ago * DAY, ..entry() });
        }
        drop(log);
        let was = std::fs::read(&path).unwrap();
        let mut held = Log::open_as(Some(path.clone()), keep(), None, true);
        held.retain(10, Some(30 * DAY));
        let seqs = held.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>();
        assert_eq!(seqs, [2, 3], "pruned in memory at once, and read from the file as it is");
        assert_eq!(std::fs::read(&path).unwrap(), was, "the file cut back before the start settled");
        assert!(held.trims.is_empty(), "the witness told of a trim before the start settled: {:?}", held.trims);
        held.settle();
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2, "cut back as it settled");
        assert_eq!(held.trims.len(), 1, "and the witness told of it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a start tells the witness of the trim a flow's log makes as it settles: the
    /// heads' sender is started first, then the logs settle (`persist::export_then_settle`,
    /// which the start runs). A sender that can't start settles nothing.
    ///
    /// **Why:** a start cut back a log past its age before the sender started: the trim's notice
    /// was dropped, and the witness saw runs gone with no word of it.
    ///
    /// **Break:** in `export_then_settle`, settle before starting the sender: the trim is queued
    /// with no sender, and none is heard.
    #[test]
    fn a_start_tells_the_witness_of_the_trim_its_logs_make_as_they_settle() {
        const DAY: u64 = 24 * 3600 * 1000;
        let dir = temp_dir("held-trim-told");
        let path = dir.join("slug.jsonl");
        let now = now_ms();
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for days_ago in [40, 35, 3, 1] {
            log.push(LogEntry { at_ms: now - days_ago * DAY, ..entry() });
        }
        drop(log);
        let mut held = Log::open_as(Some(path.clone()), keep(), None, true);
        held.slug = Some("pay".into());
        held.retain(10, Some(30 * DAY));
        crate::heads::in_test::heard();
        // The sender up (here, this thread's heads kept for the test), then the logs settled.
        crate::persist::export_then_settle(|| {
                crate::heads::in_test::listen();
                Ok(())
            }, || held.settle()).unwrap();
        let heard = crate::heads::in_test::heard();
        assert!(heard.iter().any(|h| h.kind == "trim" && h.deployment == "pay"), "the witness told of the trim: {heard:?}");
        let refused = crate::persist::export_then_settle(|| Err("no sender".to_string()), || panic!("settled with no sender"));
        assert_eq!(refused, Err("no sender".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a log a start opens ([`Log::for_deployment_held`]) whose file still holds runs
    /// a cut sealed already (the cut crashed between sealing them and replacing the file) is
    /// written again without them only when it settles: a start refused before leaves the file
    /// as it was. It reads the same either way.
    ///
    /// **Why:** a start refused after its flows loaded had rewritten that file already.
    ///
    /// **Break:** in `open_as`, rewrite at once though the log holds its writes: the file
    /// changes as it opens.
    #[test]
    fn a_log_a_start_opens_writes_its_file_without_runs_sealed_twice_only_when_it_settles() {
        let dir = temp_dir("held-twice");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        log.set_hot(2);
        log.defer_cuts = true;
        for _ in 0..6 {
            log.push(entry());
        }
        let whole = std::fs::read(&path).unwrap();
        let made = log.plan_cut().expect("a cut wanted").make().unwrap().expect("something to cut");
        log.finish_cut(Ok(Some(made)));
        drop(log);
        assert!(sealed_dir(&path).read_dir().unwrap().flatten().next().is_some(), "a segment sealed");
        // The cut crashed after sealing: the file still holds every run.
        std::fs::write(&path, &whole).unwrap();
        let mut held = Log::open_as(Some(path.clone()), 10, None, true);
        let seqs = |log: &Log| log.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>();
        assert_eq!(seqs(&held), [0, 1, 2, 3, 4, 5], "each run once");
        assert_eq!(std::fs::read(&path).unwrap(), whole, "the file written again before the start settled");
        held.settle();
        let lines = std::fs::read_to_string(&path).unwrap().lines().count();
        assert!(lines < 6, "written again without the runs sealed already as it settled: {lines} lines");
        assert_eq!(seqs(&held), [0, 1, 2, 3, 4, 5]);
        assert_eq!(seqs(&Log::open_keeping(Some(path.clone()), 10)), [0, 1, 2, 3, 4, 5], "and read back the same");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cut made with the lock released whose swap fails leaves no segment the log doesn't
    /// know of: the one it sealed goes, and the cut made holding the lock instead seals the runs.
    #[test]
    fn a_cut_whose_swap_fails_leaves_no_segment_behind() {
        let dir = temp_dir("swap-fails");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        log.set_hot(2);
        log.defer_cuts = true;
        for _ in 0..6 {
            log.push(entry());
        }
        let made = log.plan_cut().expect("a cut wanted").make().unwrap().expect("something to cut");
        assert!(made.seal.is_some());
        // Its file gone from under it, the swap fails once its segment is renamed in; and the log
        // keeping fewer meanwhile, the cut made instead seals other runs.
        std::fs::remove_file(&made.tmp).unwrap();
        log.retain(3, None);
        log.finish_cut(Ok(Some(made)));
        let on_disk: Vec<PathBuf> = {
            let mut p: Vec<PathBuf> = std::fs::read_dir(sealed_dir(&path)).unwrap().flatten().map(|e| e.path()).collect();
            p.sort();
            p
        };
        let known: Vec<PathBuf> = log.sealed.iter().map(|s| s.path.clone()).collect();
        assert_eq!(on_disk, known, "every segment on disk is one the log knows");
        let back = Log::open_keeping(Some(path.clone()), 10);
        assert_eq!(back.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>(), [3, 4, 5]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log in a folder whose files' names run past Windows' 260 characters seals its older runs
    /// as any does: a segment written aside there is made its owner's alone, as the rest of the
    /// log's files are (`restrict_to_owner`), however long its name.
    #[test]
    fn a_log_in_a_deep_folder_seals_its_runs() {
        let dir = temp_dir("long-folder");
        let deep = dir.join("a-folder-name-long-enough-to-push-the-segments-past-what-windows-allows".repeat(3));
        let path = deep.join("slug.jsonl");
        assert!(sealed_dir(&path).join(format!("{:020}-{:020}.jsonl.gz.cut-0-0", 0, 0)).as_os_str().len() > 260);
        for deferred in [true, false] {
            let _ = std::fs::remove_dir_all(&deep);
            let mut log = Log::open_keeping(Some(path.clone()), 10);
            log.set_hot(2);
            log.defer_cuts = deferred;
            for _ in 0..6 {
                log.push(entry());
            }
            if deferred {
                let made = log.plan_cut().expect("a cut wanted").make();
                assert!(made.as_ref().is_ok_and(|m| m.is_some()), "deferred: {:?}", made.err());
                log.finish_cut(made);
            }
            assert!(!log.sealed.is_empty(), "deferred {deferred}: no segment sealed");
            let back = Log::open_keeping(Some(path.clone()), 10);
            assert_eq!(back.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5], "deferred {deferred}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A backup that couldn't be written to is said until one can be: by a cut made with the
    /// lock released as by one made holding it.
    #[test]
    fn a_backup_written_to_again_is_no_longer_an_error() {
        let dir = temp_dir("backup-again");
        let path = dir.join("slug.jsonl");
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&blocked, "a file where the folder would be").unwrap();
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 3));
        cell.with(|l| l.set_backup(Some((blocked.clone(), false))));
        let push = |n: usize| {
            for _ in 0..n {
                cell.with(|l| l.push(entry()));
            }
            cell.cut_if_planned();
        };
        push(8);
        assert!(cell.with(|l| l.backup_error().map(str::to_string)).is_some_and(|e| e.contains("backup")), "can't be written to");
        assert!(cell.with(|l| l.holds().3) > 6, "and nothing cut");
        let backup = dir.join("backup");
        cell.with(|l| l.set_backup(Some((backup.clone(), false))));
        push(1);
        assert_eq!(cell.with(|l| l.backup_error().map(str::to_string)), None, "written to again");
        assert_eq!(cell.with(|l| l.holds().3), 3, "cut back");
        assert!(std::fs::read_dir(backup.join("slug")).unwrap().count() > 0, "what it let go of is there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** the witness is told of a trim only by a cut that is on disk, whichever way it
    /// is made: holding the lock or outside it, a cut whose write or swap fails tells it nothing,
    /// and the cut made after tells it once (release audit C11).
    ///
    /// **Why:** the cut made holding the lock told the witness before writing its file: a write
    /// that failed left the witness told the runs before a seq were gone, with every one of them
    /// still in the log.
    ///
    /// **If it fails:** a witness's record says runs were let go of that a copy of the log still
    /// holds, and an operator comparing the two is told the log is not what the witness heard.
    #[test]
    fn the_witness_hears_of_a_trim_only_once_the_cut_is_on_disk() {
        let dir = temp_dir("trim-order");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 3);
        log.defer_cuts = true;
        let push = |log: &mut Log, n: usize| {
            for _ in 0..n {
                log.push(entry());
            }
        };
        let on_disk = || Log::open_keeping(Some(path.clone()), 1000).after(None, 1000).len();
        push(&mut log, 8);
        // Holding the lock, its write failing: nothing told, every run on disk still.
        log.fail_cut_write = true;
        log.cut_here();
        assert!(log.trims.is_empty(), "told of a trim never made: {:?}", log.trims);
        assert_eq!(on_disk(), 8);
        // Made again (the pause past): written, then told, once.
        log.cut_paused_until = 0;
        log.cut_here();
        assert_eq!((log.trims.len(), on_disk()), (1, 3));
        // Outside the lock, its swap failing: the cut made instead holding the lock tells once.
        push(&mut log, 4);
        let made = log.plan_cut().expect("a cut wanted").make().unwrap().expect("something to cut");
        std::fs::remove_file(&made.tmp).unwrap();
        log.finish_cut(Ok(Some(made)));
        assert_eq!((log.trims.len(), on_disk()), (2, 3));
        // Outside the lock, swapped: told once.
        push(&mut log, 4);
        let made = log.plan_cut().expect("a cut wanted").make().unwrap().expect("something to cut");
        log.finish_cut(Ok(Some(made)));
        assert_eq!((log.trims.len(), on_disk()), (3, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a cut-back that fails (the backup unwritable, the disk full) is not made again
    /// holding the log's lock: it is still wanted, and tried again after a pause that doubles
    /// while it fails, up to [`CUT_PAUSE_MAX_MS`]; a backup set again cuts at once (release audit
    /// R46, D7).
    ///
    /// **Why:** a cut made with the lock released that failed was made again under the lock, and
    /// failed the same way: each second, the whole file read with every run waiting, and said.
    ///
    /// **If it fails:** with the backup unwritable, a busy flow's runs wait each second on a read
    /// of its whole log, and the console fills with the same line.
    #[test]
    fn a_cut_back_that_fails_waits_longer_each_time_and_is_never_made_holding_the_lock() {
        let dir = temp_dir("cut-pause");
        let path = dir.join("slug.jsonl");
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&blocked, "a file where the folder would be").unwrap();
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 3));
        cell.with(|l| l.set_backup(Some((blocked.clone(), false))));
        for _ in 0..8 {
            cell.with(|l| l.push(entry()));
        }
        for failed in 0..12u32 {
            let before = now_ms();
            cell.cut_if_planned();
            // Asked again at once, as the next second's sync does: paused, nothing begun.
            cell.cut_if_planned();
            let (until, failures, wanted, error, held) = cell.with(|l| (l.cut_paused_until, l.cut_failures, l.cut_wanted, l.backup_error.clone(), l.cuts_holding_lock));
            assert_eq!((failures, held), (failed + 1, 0), "tried once, never holding the lock");
            assert!(wanted, "still wanted");
            assert!(error.is_some_and(|e| e.contains("backup")), "the backup's error, for the host to warn of");
            let pause = until.saturating_sub(before);
            let expected = (CUT_PAUSE_MS << failed).min(CUT_PAUSE_MAX_MS);
            assert!(pause >= expected.saturating_sub(5) && pause <= expected + 1_000, "failure {}: paused {pause} ms, not {expected}", failed + 1);
            // As if the pause had run out.
            cell.with(|l| l.cut_paused_until = 0);
        }
        assert!(cell.with(|l| l.holds().3) > 6, "nothing let go of unbacked");
        // Put right: a backup that can be written to cuts at the next sync, the pause let go.
        cell.with(|l| l.cut_paused_until = u64::MAX);
        let backup = dir.join("backup");
        cell.with(|l| l.set_backup(Some((backup.clone(), false))));
        cell.cut_if_planned();
        assert_eq!(cell.with(|l| (l.holds().3, l.cut_failures, l.backup_error.clone(), l.cuts_holding_lock)), (3, 0, None, 0), "cut back, with the lock released");
        assert!(std::fs::read_dir(backup.join("slug")).unwrap().count() > 0, "what it let go of is there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Keeping fewer runs then more again keeps again what the file holds, and forgets nothing
    /// the log was doing: that its newest line isn't synced yet, its backup, the breaks in what
    /// it keeps again (docs/L4s/storage-L4.md, the review of steps 1 to 10).
    #[test]
    fn keeping_more_again_forgets_nothing_the_log_was_doing() {
        let dir = temp_dir("keep-more");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        for _ in 0..5 {
            log.push(entry());
        }
        let mut lines = open_lines(&path);
        lines[1] = lines[1].replace("\"tick\"", "\"trigger\"");
        write_lines(&path, &lines);
        let mut log = Log::open_keeping(Some(path.clone()), 10);
        assert_eq!(log.breaks(), [2]);
        log.push(entry());
        let backup = Some((dir.join("backup"), false));
        log.set_backup(backup.clone());
        log.retain(2, None);
        assert_eq!(log.breaks(), &[] as &[u64], "the break is before what it keeps");
        log.retain(10, None);
        assert_eq!(log.after(None, 100).iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5], "kept again from the file");
        assert_eq!(log.breaks(), [2], "and its break with it");
        assert_eq!(log.backup, backup, "its backup kept");
        assert_eq!(log.take_dirty(), Some(path.clone()), "its newest line still to be synced");
        // And by age: none kept past a millisecond, then every one again once any age may be.
        log.retain(10, Some(1));
        assert_eq!(log.after(None, 100).len(), 0);
        log.retain(10, None);
        assert_eq!(log.after(None, 100).len(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kept_log_reads_back_after_a_restart_skips_a_cut_line_and_stays_bounded() {
        const KEEP: usize = 20;
        let dir = temp_dir("restart");
        let path = dir.join("nested").join("slug.jsonl");
        let open = || Log::open_keeping(Some(path.clone()), KEEP);
        let mut log = open();
        for _ in 0..3 {
            log.push(entry());
        }
        // A restart: the entries come back, and numbering carries on.
        let mut again = open();
        assert_eq!(again.after(None, 10).iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(again.next_seq(), 3);
        again.push(entry());
        assert_eq!(open().next_seq(), 4);

        // A line a crash cut short is skipped; the rest still read, and the next entry starts a
        // line of its own, chained to the last whole one.
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"seq\": 9, \"sess");
        std::fs::write(&path, text).unwrap();
        let mut cut = open();
        assert_eq!(cut.after(None, 10).len(), 4);
        cut.push(entry());
        let back = open();
        assert_eq!(back.after(None, 10).len(), 5);
        assert!(back.breaks().is_empty(), "{:?}", back.breaks());

        // Bounded: past twice what it keeps, the file is cut back to the newest it keeps.
        let mut big = open();
        for _ in 0..(2 * KEEP) {
            big.push(entry());
        }
        let lines = std::fs::read_to_string(&path).unwrap().lines().count();
        assert!((KEEP..=2 * KEEP).contains(&lines), "{lines}");
        let back = open();
        assert_eq!(back.after(None, usize::MAX).len(), KEEP);
        assert_eq!(back.next_seq(), big.next_seq());
        assert!(back.breaks().is_empty());
        big.delete_file();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn body_text_is_lossy_and_bounded() {
        assert_eq!(body_text(b"ok"), "ok");
        assert_eq!(body_text(&[0xff]), "\u{fffd}");
        // Whole: it is cut as the line writes it, where the line is made.
        assert_eq!(body_text(&vec![b'a'; 70_000]).len(), 70_000);
    }

    /// What a cut-back wrote before it kept an index (step 4 of docs/L4s/request-path-plan.md):
    /// every line of `text` parsed, those that parse kept by the rule, then `line`. The index must
    /// write exactly this.
    fn cut_back_as_before(path: &Path, text: &str, keep: usize, line: &str) -> String {
        let seal = seal_of(path);
        let mut lines: Vec<&str> = text.lines().filter(|l| seal.open(l).is_some_and(|p| serde_json::from_str::<LogEntry>(&p).is_ok())).collect();
        lines.push(line);
        let (newest, start) = (lines.len() - 1, lines.len().saturating_sub(keep));
        lines.iter().enumerate().filter(|(i, _)| *i == newest || *i >= start).map(|(_, l)| format!("{l}\n")).collect()
    }

    #[test]
    fn a_cut_back_keeps_its_lines_byte_for_byte_without_parsing_them() {
        use std::io::Write;
        let dir = temp_dir("cut-bytes");
        let path = dir.join("slug.jsonl");
        {
            let mut log = Log::open_keeping(Some(path.clone()), 100);
            for _ in 0..3 {
                log.push(entry());
            }
        }
        // A line with a field this build doesn't know, then one a crash cut short.
        let unknown = serde_json::to_string(&LogEntry { seq: 3, ..entry() }).unwrap().replacen('{', "{\"later\":1,", 1);
        let cut = sealed(&path, &serde_json::to_string(&LogEntry { seq: 4, ..entry() }).unwrap());
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(format!("{}\n{}", sealed(&path, &unknown), &cut[..cut.len() / 2]).as_bytes()).unwrap();
        let mut log = Log::open_keeping(Some(path.clone()), 2);
        let before = std::fs::read_to_string(&path).unwrap();
        log.push(entry()); // past twice what it keeps: cut back
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, cut_back_as_before(&path, &before, 2, after.lines().last().unwrap()));

        // Lines appended after a cut-back land in the new file at the offsets the index says, so
        // cut-back after cut-back the chain checks, and a reopened log goes on from its head.
        for _ in 0..9 {
            log.push(entry());
        }
        let back = Log::open_keeping(Some(path.clone()), 2);
        assert!(back.breaks().is_empty(), "{:?}", back.breaks());
        assert_eq!(back.head(), log.head());
        let mut back = back;
        for _ in 0..5 {
            back.push(entry());
        }
        let again = Log::open_keeping(Some(path.clone()), 2);
        assert!(again.breaks().is_empty(), "{:?}", again.breaks());
        assert_eq!(again.after(None, 10).iter().map(|e| e.seq).collect::<Vec<_>>(), [17, 18]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cut-back made with the lock released (R4) leaves the file a cut made holding it leaves,
    /// byte for byte, cut after cut, and a log opened on it reads the chain unbroken.
    #[test]
    fn a_cut_made_outside_the_lock_leaves_the_file_one_made_holding_it_leaves() {
        let dir = temp_dir("cut-outside");
        let (held, cell) = (dir.join("held.jsonl"), dir.join("cell.jsonl"));
        let mut alone = Log::open_keeping(Some(held.clone()), 3);
        let celled = LogCell::new(Log::open_keeping(Some(cell.clone()), 3));
        for i in 0..20 {
            let e = LogEntry { at_ms: 1_000 + i, ..entry() };
            alone.push(e.clone());
            celled.with(|log| log.push(e));
            celled.cut_if_planned();
            assert_eq!(open_lines(&cell), open_lines(&held), "after entry {i}");
            assert_eq!(std::fs::metadata(&cell).unwrap().len(), std::fs::metadata(&held).unwrap().len(), "after entry {i}");
        }
        let back = Log::open_keeping(Some(cell.clone()), 3);
        assert!(back.breaks().is_empty(), "the chain unbroken");
        assert_eq!(back.next_seq(), 20);
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".cut-")), "no cut left beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs logging from several threads while their log's file is cut back outside the lock: every
    /// entry is numbered once, the file holds the newest ones in order, chained, and stays within
    /// twice what the log keeps and the few that came during a cut.
    #[test]
    fn lines_written_while_a_cut_is_made_outside_the_lock_are_all_kept_in_order() {
        let dir = temp_dir("cut-threads");
        let path = dir.join("slug.jsonl");
        let cell = std::sync::Arc::new(LogCell::new(Log::open_keeping(Some(path.clone()), 50)));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let cell = std::sync::Arc::clone(&cell);
                std::thread::spawn(move || {
                    for i in 0..250 {
                        let e = entry();
                        let made = Made::of(&e);
                        cell.with(|log| log.push_made(e, made));
                        // The periodic sync's part, from one of the threads now and then.
                        if i % 25 == 0 {
                            cell.cut_if_planned();
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        cell.cut_if_planned();
        let seqs: Vec<u64> = open_lines(&path).iter().filter_map(|l| serde_json::from_str::<LogEntry>(l).ok()).map(|e| e.seq).collect();
        assert_eq!(seqs.last(), Some(&1999), "the newest entry is the last line");
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "in order, none missing between the oldest kept and the newest");
        assert!(seqs.len() >= 50 && seqs.len() <= 2 * 50 + 8 * 25, "{} lines kept", seqs.len());
        let back = Log::open_keeping(Some(path.clone()), 50);
        assert!(back.breaks().is_empty(), "the chain unbroken");
        assert_eq!(back.next_seq(), 2000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log on file keeps only its newest runs in memory (R8), and reads the others it keeps from
    /// its file: every read gives what a log keeping them all in memory gives, run for run, as it
    /// cuts back and as the keep changes; what it holds in memory stays bounded.
    #[test]
    fn a_log_on_file_keeps_its_newest_runs_in_memory_and_reads_the_rest_from_its_file() {
        let dir = temp_dir("in-memory");
        let path = dir.join("slug.jsonl");
        let mut on_file = Log::open_keeping(Some(path.clone()), 100);
        let mut in_memory = Log::open_keeping(None, 100);
        let numbered = |i: u64| LogEntry { at_ms: 1_000 + i, state_before: BTreeMap::from([("n".to_string(), SValue::Text(format!("root-{i}")))]), ..entry() };
        // Run for run: each as its line says it.
        let lines = |runs: Vec<LogEntry>| runs.iter().map(|e| serde_json::to_string(e).unwrap()).collect::<Vec<_>>();
        for i in 0..250 {
            on_file.push(numbered(i));
            in_memory.push(numbered(i));
            if i % 37 == 0 {
                for (after, limit) in [(None, usize::MAX), (None, 5), (Some(i.saturating_sub(60)), 10), (Some(i), 3)] {
                    assert_eq!(lines(on_file.after(after, limit)), lines(in_memory.after(after, limit)), "after {after:?}, the newest {limit}, at run {i}");
                }
            }
        }
        let (kept, held, bytes, _) = on_file.holds();
        assert_eq!((kept, held), (100, IN_MEMORY), "it keeps 100, the newest {IN_MEMORY} in memory");
        assert!(bytes < 32 * 2048, "{bytes} bytes of lines in memory");
        assert_eq!(in_memory.holds().1, 100, "a log in memory only keeps them all there");
        assert_eq!(on_file.after(None, usize::MAX).iter().map(|e| e.seq).collect::<Vec<_>>(), (150..250).collect::<Vec<_>>());
        // Opened again, it reads them as it did; told to keep more, it reads more back from its file.
        let mut back = Log::open_keeping(Some(path.clone()), 100);
        assert_eq!(lines(back.after(None, usize::MAX)), lines(in_memory.after(None, usize::MAX)));
        assert_eq!(back.holds().1, IN_MEMORY);
        back.retain(150, None);
        assert!(back.after(None, usize::MAX).len() > 100, "its file holds past what it kept");
        // A state only an old run's line still shows is found in the file.
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 100));
        assert!(cell.shows("n", "root-160").unwrap(), "an old run's state, from the file");
        assert!(cell.shows("n", "root-249").unwrap(), "the newest, from memory");
        assert!(!cell.shows("n", "root-10").unwrap(), "one it no longer keeps");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Guards: a planned read of a log's runs (`Wanted::read`) is whole or an error. A segment
    /// that doesn't read, its file's read failing (Windows: locked), a line whose key is missing,
    /// each fail it; a segment let go of since, a line changed, and one whose bytes its file no
    /// longer has, are none and left out, as the log leaves them as it opens. What couldn't be read
    /// as the log opened (`Log::unread`) fails a read reaching back to it, and no other: the newest
    /// runs, and those after one its file holds, are whole without it (release audit R92).
    /// Why: read as none, a page, a history or a restore's preview gave fewer runs as if they were
    /// all it keeps.
    /// If it fails: `Wanted::read_unnoted` or `Log::plan`'s `failed` takes an error as none again,
    /// or fails a read that can't reach what it couldn't read.
    #[test]
    fn a_planned_read_is_whole_or_an_error() {
        let dir = temp_dir("planned");
        let path = dir.join("planned.jsonl");
        // Its file holding past the newest kept in memory (`IN_MEMORY`), the older runs sealed.
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 200));
        cell.with(|l| l.set_hot(40));
        for i in 0..120 {
            cell.with(|l| l.push(LogEntry { at_ms: 1_000 + i, ..entry() }));
            cell.cut_if_planned();
        }
        let seqs = |read: std::io::Result<Vec<LogEntry>>| read.map(|r| r.iter().map(|e| e.seq).collect::<Vec<_>>());
        assert_eq!(seqs(cell.after(None, usize::MAX)).unwrap(), (0..120).collect::<Vec<_>>());
        let mut segments: Vec<PathBuf> = std::fs::read_dir(sealed_dir(&path)).unwrap().flatten().map(|e| e.path()).collect();
        segments.sort();
        // The oldest: its runs are none of the newest kept in memory.
        let segment = segments[0].clone();
        let aside = segment.with_extension("aside");
        // A folder where a segment is: there, and it doesn't read.
        std::fs::rename(&segment, &aside).unwrap();
        std::fs::create_dir(&segment).unwrap();
        assert!(cell.after(None, usize::MAX).is_err(), "a segment that doesn't read");
        assert_eq!(seqs(cell.after(Some(115), 10)).unwrap(), [116, 117, 118, 119], "the newest, none of it reached");
        // Gone: let go of, its runs none.
        std::fs::remove_dir(&segment).unwrap();
        let fewer = seqs(cell.after(None, usize::MAX)).unwrap();
        assert!(fewer.len() < 120 && fewer.ends_with(&[118, 119]), "a segment let go of: {fewer:?}");
        std::fs::rename(&aside, &segment).unwrap();
        // Its file locked as it is read (Windows): it opens, and its reads fail.
        #[cfg(windows)]
        {
            let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
            file.lock().unwrap();
            assert!(cell.after(None, usize::MAX).is_err(), "its file's read failing");
            drop(file);
            assert_eq!(seqs(cell.after(None, usize::MAX)).unwrap().len(), 120);
        }
        // A file's lines as planned: a line whose key is missing fails the read; one changed, and
        // one past the file's end, are left out.
        let odd = dir.join("odd.jsonl");
        let missing = crate::at_rest::testing::line_of_missing_key(Some((7, "")));
        let read = |at: Vec<At>| Wanted { memory: Vec::new(), file: Some((std::fs::File::open(&odd).unwrap(), at)), sealed: Vec::new(), line_seal: Some(seal_of(&odd)), failed: None, notes: None, whole: true, page: Page::ALL }.read();
        std::fs::write(&odd, format!("{missing}
not a sealed line
")).unwrap();
        assert!(read(vec![(0, missing.len(), 7)]).is_err_and(|e| e.to_string().contains("keys.json")), "a line whose key is missing");
        assert_eq!(read(vec![(missing.len() as u64 + 1, 17, 8)]).unwrap().len(), 0, "a line changed: left out");
        assert_eq!(read(vec![(10_000, 17, 9)]).unwrap().len(), 0, "a line past the file's end: left out");
        // Opened with its segments' folder unlistable: a read reaching back fails, no other.
        let folder = sealed_dir(&path);
        std::fs::rename(&folder, folder.with_extension("aside")).unwrap();
        std::fs::write(&folder, b"not a folder").unwrap();
        let log = Log::open_keeping(Some(path.clone()), 200);
        assert!(log.refused().is_none());
        let planned = |after, limit| seqs(log.plan(after, limit).read());
        assert!(planned(None, usize::MAX).is_err(), "all it keeps");
        assert!(planned(Some(1), 100).is_err(), "after one older than its file holds");
        assert_eq!(planned(None, 3).unwrap(), [117, 118, 119], "the newest");
        assert_eq!(planned(Some(100), 100).unwrap(), (101..120).collect::<Vec<_>>(), "after one its file holds");
        std::fs::remove_file(&folder).unwrap();
        std::fs::rename(folder.with_extension("aside"), &folder).unwrap();
        let log = Log::open_keeping(Some(path.clone()), 200);
        assert_eq!(seqs(log.plan(None, usize::MAX).read()).unwrap().len(), 120, "listed again, as it opens");
        // One run by its seq, however many came after it, from a sealed segment, the file and
        // memory alike; and the runs beside one (what a run's page asks for).
        let through = |after, through| seqs(log.plan_through(Some(after), Some(through), 200).read()).unwrap();
        assert_eq!(through(4, 5), [5], "a run in a sealed segment, alone");
        assert_eq!(through(100, 101), [101], "a run in the file, alone");
        assert_eq!(through(118, 119), [119], "the newest, alone");
        assert_eq!(through(9, 12), [10, 11, 12], "a run and those beside it");
        assert_eq!(seqs(log.plan_through(Some(9), Some(80), 3).read()).unwrap(), [78, 79, 80], "the newest of those, up to it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Guards: a removal's read giving up runs (`lines_to_head_giving_up`) reads over the sealed
    /// segments that couldn't be read as the log opened only when the runs named are exactly those
    /// it can't read now, in any order (as runs: segments side by side are one span), and gives
    /// their files to keep; else `Named` with what it can't read now, nothing named included. A
    /// segment that reads again by then is read with the rest, never given up; none left, its
    /// lines are whole whatever was named. A folder that couldn't be listed isn't known by run:
    /// `Unknown`. The lines are `lines_to_head`'s, those runs left out.
    /// Why: a deployment whose sealed segment was damaged couldn't be removed at all (500), and
    /// the segment taken out by hand, its records failed their own check for good (release audit
    /// R110).
    /// If it fails: what `lines_to_head_giving_up` compares, or reads again, changed.
    #[test]
    fn a_removal_gives_up_exactly_the_runs_it_cant_read() {
        assert_eq!(joined([(148, 285), (137, 147), (300, 300), (290, 295)]), vec![(137, 285), (290, 295), (300, 300)]);
        assert_eq!(segment_runs(Path::new("00000000000000000137-00000000000000000147.jsonl.gz")), Some((137, 147)));
        assert_eq!(segment_runs(Path::new("x-147.jsonl.gz")), None);
        let dir = temp_dir("give-up");
        let path = dir.join("give.jsonl");
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 200));
        cell.with(|l| l.set_hot(20));
        for i in 0..120 {
            cell.with(|l| l.push(LogEntry { at_ms: 1_000 + i, ..entry() }));
            cell.cut_if_planned();
        }
        let (whole, head) = cell.lines_to_head().unwrap();
        drop(cell);
        let seqs = |lines: &[String]| lines.iter().map(|l| crate::wire::read_json::<LogEntry>(l.as_bytes()).unwrap().seq).collect::<Vec<_>>();
        let mut segments: Vec<PathBuf> = std::fs::read_dir(sealed_dir(&path)).unwrap().flatten().map(|e| e.path()).collect();
        segments.sort();
        assert!(segments.len() >= 3, "three segments or more: {segments:?}");
        // The oldest and the third, cut short: two spans apart.
        let (a, b) = (segments[0].clone(), segments[2].clone());
        let (sa, sb) = (segment_runs(&a).unwrap(), segment_runs(&b).unwrap());
        let (bytes_a, bytes_b) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        std::fs::write(&a, &bytes_a[..bytes_a.len() - 10]).unwrap();
        std::fs::write(&b, &bytes_b[..bytes_b.len() - 10]).unwrap();
        let damaged = LogCell::new(Log::open_keeping(Some(path.clone()), 200));
        assert!(damaged.lines_to_head().is_err(), "a plain read fails on it, as before");
        let named = |give_up: &[(u64, u64)]| match damaged.lines_to_head_giving_up(give_up) {
            Err(NotGivenUp::Named(now)) => now,
            other => panic!("{give_up:?}: {other:?}"),
        };
        assert_eq!(named(&[]), vec![sa, sb], "nothing named");
        assert_eq!(named(&[sa]), vec![sa, sb], "one of the two");
        assert_eq!(named(&[sa, sb, (500, 510)]), vec![sa, sb], "more than it can't read");
        let read = damaged.lines_to_head_giving_up(&[sb, sa]).unwrap();
        assert_eq!((read.given_up.clone(), read.segments.clone(), read.head.clone()), (vec![sa, sb], vec![a.clone(), b.clone()], head.clone()));
        let without: Vec<u64> = seqs(&whole).into_iter().filter(|s| !(sa.0..=sa.1).contains(s) && !(sb.0..=sb.1).contains(s)).collect();
        assert_eq!(seqs(&read.lines), without, "every other run, in order");
        // One read again meanwhile: what it can't read now is the other alone.
        std::fs::write(&b, &bytes_b).unwrap();
        assert_eq!(named(&[sa, sb]), vec![sa], "one healed meanwhile");
        let read = damaged.lines_to_head_giving_up(&[sa]).unwrap();
        assert_eq!((read.given_up, read.segments), (vec![sa], vec![a.clone()]));
        assert_eq!(seqs(&read.lines), seqs(&whole).into_iter().filter(|s| !(sa.0..=sa.1).contains(s)).collect::<Vec<_>>(), "the healed one's runs read with the rest");
        // Both: its lines whole, nothing given up, whatever was named.
        std::fs::write(&a, &bytes_a).unwrap();
        let read = damaged.lines_to_head_giving_up(&[sa]).unwrap();
        assert_eq!((read.lines, read.given_up, read.segments), (whole.clone(), vec![], vec![]));
        // A folder that couldn't be listed as it opened: not known by run.
        let folder = sealed_dir(&path);
        std::fs::rename(&folder, folder.with_extension("aside")).unwrap();
        std::fs::write(&folder, b"not a folder").unwrap();
        let unlisted = LogCell::new(Log::open_keeping(Some(path.clone()), 200));
        assert!(matches!(unlisted.lines_to_head_giving_up(&[sa]), Err(NotGivenUp::Unknown)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log keeping more than `hot` runs seals the older ones it keeps, gzipped, beside its file
    /// (storage step 9): it gives what a log keeping them all in memory gives, run for run and line
    /// for line, as it cuts back (with the lock released, or holding it, the same), as segments go
    /// with retention (to the backup first), and opened again.
    #[test]
    fn a_log_seals_its_older_runs_and_reads_them_back_as_it_wrote_them() {
        let dir = temp_dir("sealed");
        let (cell_path, held_path) = (dir.join("cell.jsonl"), dir.join("held.jsonl"));
        let backup = dir.join("backup");
        let cell = LogCell::new(Log::open_keeping(Some(cell_path.clone()), 300));
        cell.with(|l| {
            l.set_hot(20);
            l.set_backup(Some((backup.clone(), false)));
        });
        let mut held = Log::open_keeping(Some(held_path.clone()), 300);
        held.set_hot(20);
        let mut in_memory = Log::open_keeping(None, 300);
        let numbered = |i: u64| LogEntry { at_ms: 1_000 + i, state_before: BTreeMap::from([("n".to_string(), SValue::Text(format!("root-{i}")))]), ..entry() };
        let lines = |runs: Vec<LogEntry>| runs.iter().map(|e| serde_json::to_string(e).unwrap()).collect::<Vec<_>>();
        for i in 0..1000 {
            cell.with(|l| l.push(numbered(i)));
            cell.cut_if_planned();
            held.push(numbered(i));
            in_memory.push(numbered(i));
            if i % 97 == 0 {
                for (after, limit) in [(None, usize::MAX), (None, 5), (Some(i.saturating_sub(250)), 40), (Some(i), 3)] {
                    let want = lines(in_memory.after(after, limit));
                    assert_eq!(lines(cell.after(after, limit).unwrap()), want, "the cell, after {after:?}, the newest {limit}, at run {i}");
                    assert_eq!(lines(held.after(after, limit)), want, "held, after {after:?}, the newest {limit}, at run {i}");
                }
                // Read a run at a time, as a server starting rebuilds from them (D11): the same
                // runs, its file holding more than it keeps (until the next cut-back) or not.
                let want = lines(in_memory.after(None, usize::MAX));
                let (mut from_cell, mut from_held, mut from_memory) = (Vec::new(), Vec::new(), Vec::new());
                cell.with(|l| l.its_lines()).each_kept(|e| from_cell.push(e)).unwrap();
                held.each_kept(|e| from_held.push(e));
                in_memory.each_kept(|e| from_memory.push(e));
                assert_eq!(lines(from_cell), want, "the cell's, a run at a time, at run {i}");
                assert_eq!(lines(from_held), want, "held, a run at a time, at run {i}");
                assert_eq!(lines(from_memory), want, "in memory, a run at a time, at run {i}");
                let kept: BTreeMap<String, bool> = in_memory.after(None, usize::MAX).into_iter().map(|e| (e.run_id, true)).collect();
                let read = cell.kept_runs();
                assert!(read.runs == kept && read.unread.is_none(), "{read:?}");
            }
        }
        let (segments, sealed_runs, sealed_bytes) = cell.with(|l| l.sealed_holds());
        assert!(segments > 1 && sealed_runs >= 300 - 40, "{segments} segments, {sealed_runs} runs");
        let raw: usize = cell.with(|l| l.lines()).iter().take(sealed_runs).map(|l| l.len() + 1).sum();
        assert!((sealed_bytes as usize) * 5 < raw, "gzipped: {sealed_bytes} bytes for {raw}");
        // Every line, as written: the export's and the sweeps' (each_line), the same, and the
        // cut made holding the lock leaves what the one made without it leaves.
        let all = cell.with(|l| l.lines());
        assert_eq!(all, held.lines(), "sealed alike, with the lock released or held");
        let mut seen = Vec::new();
        cell.each_line(|l| seen.push(l.to_string())).unwrap();
        assert_eq!(seen, all);
        let seqs: Vec<u64> = all.iter().map(|l| serde_json::from_str::<LogEntry>(l).unwrap().seq).collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1) && seqs.last() == Some(&999), "in order, none twice");
        assert!(cell.shows("n", "root-750").unwrap(), "a sealed run's state, found");
        // What retention let go of went to the backup first, segments too, each batch sealed whole.
        let batch = |p: &Path| String::from_utf8(crate::at_rest::read_sealed(p, &crate::at_rest::role::batch("cell")).unwrap().unwrap().to_vec()).unwrap();
        let backed: usize = std::fs::read_dir(backup.join("cell")).unwrap().flatten().map(|e| batch(&e.path()).lines().count()).sum();
        assert_eq!(backed + seqs.len(), 1000, "every run backed up or still in the log, once");
        // Opened again: the same runs, the chain unbroken.
        let back = Log::open_keeping(Some(cell_path.clone()), 300);
        assert!(back.breaks().is_empty(), "{:?}", back.breaks());
        assert_eq!(back.next_seq(), 1000);
        assert_eq!(lines(back.after(None, usize::MAX)), lines(in_memory.after(None, usize::MAX)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cut that crashed between sealing runs and replacing the file leaves them in both: opening
    /// the log reads each once, and writes its file again without them.
    #[test]
    fn a_run_sealed_and_still_in_the_file_after_a_crash_is_read_once() {
        let dir = temp_dir("sealed-crash");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 100);
        log.set_hot(1000);
        for i in 0..30 {
            log.push(LogEntry { at_ms: 1_000 + i, ..entry() });
        }
        // The crash: the oldest 20 sealed, the file not yet replaced.
        let bytes = std::fs::read(&path).unwrap();
        let first: Vec<(&[u8], LineAt)> = log.lines.iter().take(20).map(|at| (&bytes[at.offset as usize..at.offset as usize + at.len], at.clone())).collect();
        let refs: Vec<(&[u8], &LineAt)> = first.iter().map(|(b, at)| (*b, at)).collect();
        let (to, aside, _) = write_segment(&path, &opened(log.line_seal.as_ref(), refs.iter())).unwrap();
        std::fs::rename(aside, to).unwrap();
        let back = Log::open_keeping(Some(path.clone()), 100);
        let seqs: Vec<u64> = back.after(None, usize::MAX).iter().map(|e| e.seq).collect();
        assert_eq!(seqs, (0..30).collect::<Vec<_>>(), "each once");
        assert!(back.breaks().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 10, "the file written again without the 20 sealed");
        assert_eq!(back.lines().len(), 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read is planned with the lock held and read with it released: a cut-back and more lines
    /// coming between them change nothing it reads (the file opened is the one planned on).
    #[test]
    fn a_read_planned_before_a_cut_back_reads_the_runs_it_planned() {
        let dir = temp_dir("planned-read");
        let path = dir.join("slug.jsonl");
        let cell = LogCell::new(Log::open_keeping(Some(path.clone()), 40));
        for i in 0..60 {
            cell.with(|log| log.push(LogEntry { at_ms: 1_000 + i, ..entry() }));
        }
        let planned = cell.with(|log| log.plan(None, usize::MAX));
        // Past twice what it keeps, then cut back, with the plan still unread.
        for i in 60..200 {
            cell.with(|log| log.push(LogEntry { at_ms: 1_000 + i, ..entry() }));
            cell.cut_if_planned();
        }
        let read: Vec<u64> = planned.read().unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(read, (20..60).collect::<Vec<_>>(), "the 40 it kept when planned, from the file it planned on");
        assert_eq!(cell.after(None, usize::MAX).unwrap().iter().map(|e| e.seq).collect::<Vec<_>>(), (160..200).collect::<Vec<_>>());
        // Read while four threads log and cut back: each read the runs it keeps, in order.
        let cell = std::sync::Arc::new(cell);
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let cell = std::sync::Arc::clone(&cell);
                std::thread::spawn(move || {
                    for i in 0..300 {
                        cell.with(|log| log.push(entry()));
                        if i % 25 == 0 {
                            cell.cut_if_planned();
                        }
                    }
                })
            })
            .collect();
        let mut reads = 0;
        while !writers.iter().all(|w| w.is_finished()) || reads == 0 {
            let seqs: Vec<u64> = cell.after(None, usize::MAX).unwrap().iter().map(|e| e.seq).collect();
            assert!(seqs.len() >= 39 && seqs.len() <= 40, "{} runs read", seqs.len());
            assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "in order, none missing: {seqs:?}");
            reads += 1;
        }
        for w in writers {
            w.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log read a line at a time (the sweeps', R5) is read with its lock let go, so a run can log
    /// meanwhile, its own reader's included; it gives the lines `lines` does; and read while runs
    /// log and its file is cut back, what it gives is one file's lines, in order, none missing,
    /// only the newest maybe cut short.
    #[test]
    fn a_log_read_a_line_at_a_time_holds_no_lock_and_sees_one_file_whole() {
        let dir = temp_dir("each-line");
        let path = dir.join("slug.jsonl");
        for file in [Some(path.clone()), None] {
            let cell = LogCell::new(Log::open_keeping(file, 1_000));
            for i in 0..10 {
                cell.with(|log| log.push(LogEntry { at_ms: 1_000 + i, ..entry() }));
            }
            let mut read = Vec::new();
            cell.each_line(|l| {
                // The lock is free: taking it again here would never return otherwise.
                cell.with(|log| log.next_seq());
                read.push(l.to_string());
            })
            .unwrap();
            assert_eq!(read, cell.with(|log| log.lines()));
            assert_eq!(cell.lines_to_head().unwrap(), cell.with(|log| (log.lines(), log.head().to_string())), "as read under the lock (release audit R45)");
            assert_eq!(cell.lines_holding("\"at_ms\":1003").unwrap().len(), 1);
        }
        let _ = std::fs::remove_file(&path);
        let cell = std::sync::Arc::new(LogCell::new(Log::open_keeping(Some(path.clone()), 40)));
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let cell = std::sync::Arc::clone(&cell);
                std::thread::spawn(move || {
                    for i in 0..300 {
                        cell.with(|log| log.push(entry()));
                        if i % 20 == 0 {
                            cell.cut_if_planned();
                        }
                    }
                })
            })
            .collect();
        let mut reads = 0;
        while !writers.iter().all(|w| w.is_finished()) || reads == 0 {
            let mut lines = Vec::new();
            cell.each_line(|l| lines.push(l.to_string())).unwrap();
            let whole = lines.len().saturating_sub(1);
            let seqs: Vec<u64> = lines[..whole].iter().map(|l| serde_json::from_str::<LogEntry>(l).expect("a line before the last is whole").seq).collect();
            assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "in order, none missing: {seqs:?}");
            // Read to the head taken with them: every line whole, the last the head's.
            let (lines, head) = cell.lines_to_head().unwrap();
            let seqs: Vec<u64> = lines.iter().map(|l| serde_json::from_str::<LogEntry>(l).expect("every line to the head is whole").seq).collect();
            assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "in order, none missing: {seqs:?}");
            assert_eq!(lines.last().map_or(String::new(), |l| line_hash(l)), head, "ending at the head (none before the first run)");
            reads += 1;
        }
        for w in writers {
            w.join().unwrap();
        }
        assert!(reads > 1, "read while the runs logged");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cut planned, then the file rewritten under the lock before it is swapped in (the log
    /// told to keep fewer): the stale cut is dropped and made afresh; and one whose log was deleted
    /// meanwhile brings no file back.
    #[test]
    fn a_cut_overtaken_by_the_file_changing_is_made_afresh_and_a_deleted_log_stays_deleted() {
        let dir = temp_dir("cut-stale");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 3);
        log.defer_cuts = true;
        for _ in 0..7 {
            log.push(entry());
        }
        let plan = log.plan_cut().expect("past twice what it keeps: a cut planned");
        log.retain(2, None);
        log.push(entry());
        let made = plan.make();
        log.finish_cut(made);
        let back = Log::open_keeping(Some(path.clone()), 2);
        assert!(back.breaks().is_empty(), "the chain unbroken");
        assert_eq!(back.next_seq(), 8);
        // A cut planned, then the log deleted: the file stays gone.
        let mut log = Log::open_keeping(Some(path.clone()), 3);
        log.defer_cuts = true;
        for _ in 0..7 {
            log.push(entry());
        }
        let plan = log.plan_cut().expect("a cut planned");
        log.delete_file();
        log.finish_cut(plan.make());
        assert!(!path.exists(), "a deleted log isn't brought back");
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".cut-")), "no cut left beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_changed_outside_holon_is_read_afresh_by_its_cut_back() {
        use std::io::Write;
        let dir = temp_dir("cut-changed");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 2);
        for _ in 0..3 {
            log.push(entry());
        }
        // A line added by hand: the file is no longer the length this log left it.
        let added = serde_json::to_string(&LogEntry { seq: 40, ..entry() }).unwrap();
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(format!("{}\n", sealed(&path, &added)).as_bytes()).unwrap();
        log.push(entry());
        let before = std::fs::read_to_string(&path).unwrap();
        log.push(entry()); // the fifth line this log wrote: cut back
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, cut_back_as_before(&path, &before, 2, after.lines().last().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_is_dirty_from_a_write_until_it_is_synced_and_a_cut_back_syncs_it() {
        let dir = temp_dir("dirty");
        let path = dir.join("slug.jsonl");
        let mut log = Log::open_keeping(Some(path.clone()), 2);
        assert_eq!(log.take_dirty(), None, "nothing written yet");
        log.push(entry());
        assert_eq!(log.take_dirty(), Some(path.clone()));
        assert_eq!(log.take_dirty(), None, "taken: clean until the next line");
        log.push(entry());
        log.still_dirty();
        assert_eq!(log.take_dirty(), Some(path.clone()), "a failed sync puts it back");
        for _ in 0..2 {
            log.push(entry());
        }
        assert!(log.take_dirty().is_some());
        log.push(entry()); // the fifth line: cut back, written whole and synced
        assert_eq!(log.take_dirty(), None);
        assert!(sync_file(&dir.join("gone.jsonl")).is_ok(), "a file deleted with its deployment has nothing to sync");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a run is told its record is on disk exactly when its line is in the file and a
    /// sync since went through, whichever writes and syncs fail and in whatever order the runs
    /// that share a sync and the syncer ask (docs/engineering/themes/resilience.md, G1); a sync
    /// that failed leaves the file to be synced again; a write cut short partway leaves the next
    /// line whole, on a line of its own, and the log's count of the file's length true; and the
    /// file, opened again and checked as `holon verify` checks a copy, is a whole chain, the runs
    /// whose lines weren't written said lost by the line after them, and no other.
    ///
    /// **Why:** runs share syncs. Whether a sync has passed a run's entry and whether that entry's
    /// line was ever written are two facts, and a run needs both; they were once taken for one,
    /// in the one order where it mattered (a run whose line was lost, asking after the next run
    /// had synced).
    ///
    /// **If it fails:** a run answers its caller as done with nothing on record, the one thing a
    /// strict run promises not to do (a payout made and no line of it); or it answers 500 for a
    /// run that is on record, and its caller sends it again; or a log whose sync failed is never
    /// synced, and a power loss takes runs already answered; or the line after a write cut short
    /// is joined to its part, unreadable, and a run told kept has no line (and a cut-back,
    /// counting from a wrong length, copies the wrong bytes); or a full disk reads as the log
    /// changed outside holon (the chain broken at the line after a lost one), or a lost run
    /// isn't said, and nothing tells it from one removed.
    ///
    /// A model, not a case: entries are written, some of their writes failing (`fail_writes`, as
    /// a full disk fails one, or `fail_partway`, part of the line in), and asked for in an order
    /// that is drawn, between the syncer's
    /// ticks, some syncs failing (`fail_syncs`); then by runs side by side. The model says what
    /// the cell has synced and how many syncs it made; each run is told what its own write and
    /// sync did, and at the end the file holds the lines of those told kept, and of those told
    /// their sync failed, and no other; opened again and verified, it says lost the runs whose
    /// writes failed before the newest line written.
    #[test]
    fn a_run_is_told_its_record_is_kept_exactly_when_its_line_is_in_the_file() {
        struct Rng(u64);
        impl Rng {
            fn below(&mut self, m: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % m as u64) as usize
            }
        }
        // An entry written, its write failing when `fail`, with part of its line in when
        // `partway`: its seq.
        let write = |cell: &LogCell, fail: bool, partway: bool| {
            cell.with(|log| {
                (log.fail_writes, log.fail_partway) = (fail && !partway, fail && partway);
                let seq = log.push(entry());
                (log.fail_writes, log.fail_partway) = (false, false);
                seq
            })
        };
        // The entries whose lines are whole in the file; the parts of lines cut short are skipped,
        // as the log skips them when it reads the file.
        let on_disk = |file: &Path| -> BTreeSet<u64> {
            open_lines(file).iter().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).map(|v| v["seq"].as_u64().unwrap()).collect()
        };
        // The file's length as the log counts it, and as it is.
        let lengths = |cell: &LogCell, file: &Path| (cell.with(|log| log.file_len), std::fs::metadata(file).map_or(0, |m| m.len()));
        // The file opened again, and checked as `holon verify` checks a copy: a whole chain with
        // no run missing that no line says, and the runs said lost those whose writes failed
        // (`unwritten`) before the newest line written; how many.
        let read_back = |file: &Path, unwritten: &BTreeSet<u64>, what: &str| {
            let back = Log::open_keeping(Some(file.to_path_buf()), 100_000);
            assert!(back.breaks().is_empty(), "{what}: opened again, the chain breaks at {:?}", back.breaks());
            let export = serde_json::json!({ "export": crate::verify::FORMAT, "deployment": "slug", "head": back.head(), "lines": back.lines(), "units": {} });
            let report = crate::verify::check(&serde_json::from_value(export).unwrap(), None, &BTreeMap::new());
            assert!(report.breaks.is_empty() && report.gaps.is_empty() && report.head_matches, "{what}: {}", crate::verify::describe(&report, None));
            let newest = on_disk(file).last().copied().unwrap_or(0);
            let want: BTreeSet<u64> = unwritten.iter().copied().filter(|seq| *seq < newest).collect();
            let said: BTreeSet<u64> = report.lost.iter().flat_map(|(a, b)| *a..=*b).collect();
            assert_eq!(said, want, "{what}: the runs said lost");
            want.len()
        };
        // A sync, the run's or the syncer's, its file's failing when `fail`.
        let sync = |cell: &LogCell, fail: bool, ask: &dyn Fn(&LogCell) -> Result<(), String>| {
            cell.with(|log| log.fail_syncs = fail);
            let told = ask(cell);
            cell.with(|log| log.fail_syncs = false);
            told
        };

        // What the cell should have done, as the model has it: every entry before `synced` on
        // disk, whether lines were written since the last sync that went through, the syncs made.
        #[derive(Default)]
        struct Model {
            synced: u64,
            dirty: bool,
            syncs: u64,
            /// A sync failed, and no line was written since: only its flag says the file is to sync.
            after_failure: bool,
            failed: usize,
            again: usize,
        }
        impl Model {
            /// A sync asked for, `next` the seq the next entry gets: whether it went through.
            fn sync(&mut self, next: u64, fail: bool) -> bool {
                if self.dirty {
                    self.syncs += 1;
                    self.again += usize::from(self.after_failure);
                    if fail {
                        (self.after_failure, self.failed) = (true, self.failed + 1);
                        return false;
                    }
                }
                (self.dirty, self.after_failure, self.synced) = (false, false, next);
                true
            }
        }

        // One after another, in every order a schedule draws: written, and asked for later, or at
        // once, or after others written since have been asked for; the syncer's ticks between.
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let (mut lost, mut cut_short, mut covered_first, mut syncs_failed, mut again, mut said_lost) = (0, 0, 0, 0, 0, 0);
        for round in 0..60 {
            let dir = temp_dir(&format!("kept-{round}"));
            let file = dir.join("slug.jsonl");
            let cell = LogCell::new(Log::open_keeping(Some(file.clone()), 100_000));
            let mut model = Model { synced: cell.synced(), ..Model::default() };
            let (mut waiting, mut kept, mut unsynced): (Vec<(u64, bool)>, BTreeSet<u64>, BTreeSet<u64>) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
            let mut unwritten = BTreeSet::new();
            let mut ask = |cell: &LogCell, model: &mut Model, (seq, failed): (u64, bool), fail: bool| {
                // The order that was wrong: its line lost, and a sync already past its seq.
                covered_first += usize::from(failed && cell.synced() > seq);
                let told = sync(cell, fail, &|cell| cell.sync_through(seq));
                // A sync of its own unless one since it was written went through; then its line.
                let synced = model.synced > seq || model.sync(cell.next_seq(), fail);
                let want = if !synced { Some(UNSYNCED) } else if failed { Some("couldn't be written") } else { None };
                match (&told, want) {
                    (Ok(()), None) => {
                        kept.insert(seq);
                    }
                    // Its line in the file, though the sync that would have covered it failed.
                    (Err(why), Some(reason)) if why.contains(reason) => {
                        if !failed {
                            unsynced.insert(seq);
                        }
                    }
                    _ => panic!("round {round}, entry {seq}: told {told:?}, the model says {want:?}"),
                }
                assert_eq!((cell.synced(), cell.syncs()), (model.synced, model.syncs), "round {round}, entry {seq}: synced through, and syncs made");
            };
            for _ in 0..120 {
                if waiting.is_empty() || rng.below(3) > 0 {
                    let fail = rng.below(5) == 0;
                    let partway = fail && rng.below(2) == 0;
                    (lost, cut_short) = (lost + usize::from(fail), cut_short + usize::from(partway));
                    let seq = write(&cell, fail, partway);
                    if fail {
                        unwritten.insert(seq);
                    }
                    waiting.push((seq, fail));
                    // A line written leaves its file to be synced; a write that failed wrote none.
                    if !fail {
                        (model.dirty, model.after_failure) = (true, false);
                    }
                } else if rng.below(4) == 0 {
                    let fail = rng.below(3) == 0;
                    let told = sync(&cell, fail, &|cell| cell.sync());
                    assert_eq!(told.is_ok(), model.sync(cell.next_seq(), fail), "round {round}, the syncer: told {told:?}");
                    assert_eq!((cell.synced(), cell.syncs()), (model.synced, model.syncs), "round {round}, the syncer: synced through, and syncs made");
                } else {
                    let next = waiting.swap_remove(rng.below(waiting.len()));
                    ask(&cell, &mut model, next, rng.below(6) == 0);
                }
            }
            for next in std::mem::take(&mut waiting) {
                ask(&cell, &mut model, next, rng.below(6) == 0);
            }
            let told: BTreeSet<u64> = kept.union(&unsynced).copied().collect();
            assert_eq!(on_disk(&file), told, "round {round}: the file holds the lines told kept, and told unsynced, and no other");
            let (counted, is) = lengths(&cell, &file);
            assert_eq!(counted, is, "round {round}: the file's length, as the log counts it");
            said_lost += read_back(&file, &unwritten, &format!("round {round}"));
            (syncs_failed, again) = (syncs_failed + model.failed, again + model.again);
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert!(lost > 500 && cut_short > 200 && covered_first > 100, "{lost} writes failed, {cut_short} of them partway, {covered_first} asked for after a sync had passed them");
        assert!(syncs_failed > 100 && again > 20, "{syncs_failed} syncs failed, {again} times the next sync had only the failure's flag to go on");
        assert!(said_lost > 500, "{said_lost} runs said lost");

        // Side by side: each run writes and asks at once, as a strict run does.
        let dir = temp_dir("kept-together");
        let file = dir.join("slug.jsonl");
        let cell = LogCell::new(Log::open_keeping(Some(file.clone()), 100_000));
        let (kept, unwritten): (Vec<u64>, Vec<u64>) = std::thread::scope(|s| {
            let runs: Vec<_> = (0..8u64)
                .map(|t| {
                    let (cell, write) = (&cell, &write);
                    s.spawn(move || {
                        let mut rng = Rng(0x2545_f491_4f6c_dd1d ^ (t + 1));
                        let (mut kept, mut unwritten) = (Vec::new(), Vec::new());
                        for _ in 0..150 {
                            let fail = rng.below(4) == 0;
                            let seq = write(cell, fail, fail && rng.below(2) == 0);
                            let told = cell.sync_through(seq);
                            assert_eq!(told.is_err(), fail, "entry {seq}: told {told:?}");
                            if fail { unwritten.push(seq) } else { kept.push(seq) }
                        }
                        (kept, unwritten)
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).fold((Vec::new(), Vec::new()), |(mut k, mut u), (k1, u1)| {
                k.extend(k1);
                u.extend(u1);
                (k, u)
            })
        });
        assert_eq!(on_disk(&file), kept.into_iter().collect(), "side by side: the file holds the lines told kept, and no other");
        let (counted, is) = lengths(&cell, &file);
        assert_eq!(counted, is, "side by side: the file's length, as the log counts it");
        assert!(read_back(&file, &unwritten.into_iter().collect(), "side by side") > 100);
        // One sync covers every entry written before it: none syncs more than once, and nothing
        // written is left unsynced.
        assert!(cell.syncs() <= 8 * 150, "{}", cell.syncs());
        assert_eq!(cell.with(Log::take_dirty), None, "side by side: every entry written is synced");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The timer keeps a node's outputs exactly when their JSON is at most `MAX_RECORDED_BYTES`,
/// measured without writing it (interpreter-path-L4.md, step 2), as writing it out measured it.
#[cfg(test)]
mod measured {
    use super::*;

    /// The bound is never below what the JSON takes, for values of every kind, the worst
    /// escapes and the longest numbers included.
    #[test]
    fn the_bound_is_never_below_the_json() {
        use holon_core::Slot;
        let text = |s: &str| Value::Text(s.into());
        let worst = "\u{1}\u{1f}\"\\\n\t é ‹secret:x› 😀".repeat(3);
        let leaves = vec![
            Value::Number(-2.2250738585072014e-308),
            Value::Number(1.7976931348623157e308),
            Value::Number(0.1),
            Value::Number(-0.0),
            Value::Boolean(true),
            text(""),
            text(&worst),
        ];
        let mut values = leaves.clone();
        values.push(Value::List(leaves.clone()));
        values.push(Value::List(vec![]));
        values.push(Value::Record(leaves.iter().enumerate().map(|(i, v)| (format!("{worst}{i}"), v.clone())).collect()));
        values.push(Value::Record(BTreeMap::new()));
        values.push(Value::Effect { sink: worst.clone(), payload: Box::new(Value::List(leaves.clone())) });
        values.push(Value::Sum { arm: usize::MAX, payload: Box::new(text(&worst)) });
        let nested = Value::List(values.clone());
        values.push(Value::Record(BTreeMap::from([(worst.clone(), nested.clone())])));
        values.push(Value::Sum { arm: 0, payload: Box::new(nested) });
        for v in &values {
            let slots = [Slot::Value(v.clone()), Slot::Absent, Slot::Pending];
            let json = serde_json::to_vec(&slots.iter().map(|o| o.value().map(SValue::from_core)).collect::<Vec<_>>()).unwrap().len();
            match outputs_bound(&slots) {
                Some(bound) => assert!(bound >= json, "{bound} < {json} for {v:?}"),
                None => assert!(json > Timer::MAX_RECORDED_BYTES / 7, "given up on {json} bytes"),
            }
        }
        // A number that isn't finite: no bound, so counting its JSON decides.
        assert_eq!(outputs_bound(&[Slot::Value(Value::Number(f64::INFINITY))]), None);
    }

    /// The bound holds over random values too (D4): 20,000 of every kind, nested, from tiny to well
    /// past the limit (long texts of awkward characters, numbers of every size and none, records
    /// with awkward keys): never below the JSON, and the timer keeps exactly what writing the JSON
    /// would have kept.
    #[test]
    fn the_bound_holds_over_random_values_of_every_kind() {
        use holon_core::{Observer, Slot};
        let mut seed = 0x0dd_ba11_cafe_f00du64;
        let mut next = move |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m.max(1)
        };
        fn text(next: &mut impl FnMut(u64) -> u64, most: u64) -> String {
            const PIECES: [&str; 12] = ["a", "\"", "\\", "\n", "\u{1}", "\u{7f}", "é", "😀", "‹", "/", " ", "0"];
            let n = next(most);
            (0..n).map(|_| PIECES[next(PIECES.len() as u64) as usize]).collect()
        }
        fn value(next: &mut impl FnMut(u64) -> u64, depth: u32) -> Value {
            let numbers = [0.0, -0.0, 1.0, 0.1, -2.2250738585072014e-308, 1.7976931348623157e308, 5e-324, 123456789.125, f64::NAN, f64::INFINITY];
            match next(if depth > 3 { 3 } else { 7 }) {
                0 => Value::Number(numbers[next(numbers.len() as u64) as usize]),
                1 => Value::Boolean(next(2) == 0),
                2 => Value::Text(text(next, 400)),
                3 => Value::List((0..next(12)).map(|_| value(next, depth + 1)).collect()),
                4 => Value::Record((0..next(8)).map(|_| (text(next, 20), value(next, depth + 1))).collect()),
                5 => Value::Effect { sink: text(next, 12), payload: Box::new(value(next, depth + 1)) },
                _ => Value::Sum { arm: next(1 << 40) as usize, payload: Box::new(value(next, depth + 1)) },
            }
        }
        let most = Timer::MAX_RECORDED_BYTES;
        let (mut kept, mut not) = (0, 0);
        for _ in 0..20_000 {
            let slots: Vec<Slot> = (0..1 + next(3)).map(|_| if next(5) == 0 { Slot::Absent } else { Slot::Value(value(&mut next, 0)) }).collect();
            let json = serde_json::to_vec(&slots.iter().map(|o| o.value().map(SValue::from_core)).collect::<Vec<_>>()).unwrap().len();
            if let Some(bound) = outputs_bound(&slots) {
                assert!(bound >= json, "{bound} < {json}");
            }
            let mut timer = Timer::new();
            timer.enter(&[0]);
            timer.produced(&[0], &slots);
            timer.leave(&[0]);
            assert_eq!(timer.timeline[0].outputs.is_some(), json <= most, "{json} bytes");
            if json <= most { kept += 1 } else { not += 1 }
        }
        assert!(kept > 1000 && not > 100, "both sides of the limit tried: {kept} kept, {not} not");
    }

    /// Kept exactly when the JSON fits, through the timer itself, across the limit.
    #[test]
    fn the_timer_keeps_outputs_exactly_when_their_json_fits() {
        use holon_core::{Observer, Slot};
        let most = Timer::MAX_RECORDED_BYTES;
        for n in (most - 60..most + 10).chain([0, 1, 100, most / 6, most / 5, 3 * most]) {
            // A text, one that escapes, and a text with an absent output after it.
            for (s, absent) in [("x".repeat(n), false), ("\n".repeat(n / 2), false), ("x".repeat(n), true)] {
                let mut slots = vec![Slot::Value(Value::Text(s.clone()))];
                let mut outputs = vec![Some(SValue::Text(s))];
                if absent {
                    slots.push(Slot::Absent);
                    outputs.push(None);
                }
                let mut timer = Timer::new();
                timer.enter(&[0]);
                timer.produced(&[0], &slots);
                timer.leave(&[0]);
                let json = serde_json::to_vec(&outputs).unwrap().len();
                assert_eq!(timer.timeline[0].outputs.is_some(), json <= most, "{json} bytes");
            }
        }
        // A number that isn't finite is written as `null`, and kept, as writing it out found.
        let mut timer = Timer::new();
        timer.enter(&[0]);
        timer.produced(&[0], &[Slot::Value(Value::Number(f64::NAN))]);
        timer.leave(&[0]);
        let json = serde_json::to_vec(&vec![Some(SValue::Number(f64::NAN))]).unwrap().len();
        assert_eq!(timer.timeline[0].outputs.is_some(), json <= most);
    }

}
