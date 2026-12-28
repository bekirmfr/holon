//! Exporting a deployment's runs, and checking an export anywhere, offline: `holon verify`.
//!
//! An export holds what checking a run log needs without the server: the log's lines exactly as
//! written (so the hash chain checks), its head, and every unit the runs ran, as canonical bytes
//! (so each checks against its hash). `holon verify` checks the chain, then runs each run again
//! from its entry: the same unit, request, state, clock and random, the same outbound answers and
//! collection reads, through the same core and rounds as the server; and compares what it
//! produces with what the log says the run produced: its run id, its outputs, the effects it
//! performed and the status it answered. And it checks that each run's state follows from the one
//! before (`check_states`): that it began from the state the run before it left, and left what its
//! writes make of the state it began with.
//!
//! A node that computed with a secret or a resume token can't be computed again: the log holds a
//! placeholder, never the value. What the log kept for that node stands in (`Asserting`), as in
//! the editor's replay, and the rest of the run is checked against it; the report says for how
//! many runs, and for how many nodes. What such a node produced is taken from the log, not
//! checked. A run that received one (a resume route's token, a bearer token equal to a secret)
//! keeps its logged run id, made from the value; the report says for which runs. Only a mark the
//! log wrote is a placeholder: a look-alike a caller sent is logged escaped, read back as the text
//! it was, and computed with (`Marks`).
//!
//! A run that failed is run again too: what it computed before it failed, and what its writes made
//! of its state, are checked as any run's; its status may be its failure's. Some runs can't be run
//! again at all: one that crashed (its record says what it did by then isn't in it, and is checked
//! to), one whose such node the log keeps no outputs for (computed from a secret, which it never
//! keeps; too large; or too deep), one that read a file whose text neither the export nor
//! `--files` holds (its folder keeps only hashes). They are counted, not failed, and an export with
//! any checks only so far: `holon verify` exits 3, not 0. So does one with a run whose state isn't
//! checked (`States::unchecked`), and one the server dropped past a limit its deployment or its
//! queue sets (`unchecked_drop`): nothing in it fails, and not everything in it was checked. One
//! that failed is held to all its line says: where a limit stopped it (`stopped`), which limit the
//! server dropped what it did past (`dropped`), or that a claim found a key busy, each run again to
//! there; one that says none of those and, run again, gets further differs. A request no route
//! took, and a run turned away before it began, ran nothing: there is nothing to run again, and
//! their entries are checked to say they did nothing.

use std::collections::BTreeSet;

use crate::*;
use holon_core::Observer;
use holon_host::{Claim, Exchange, Limits, Performer, Waiting, Waits};
use recorder::{line_hash, LogEntry};

mod replay;
pub(crate) use replay::{handle_get_replay, Replays};
#[cfg(test)]
pub(crate) use replay::{replay, Granted, USES_MORE_THAN_A_ROUND, USES_WHAT_IS_NEVER_HELD};

/// What an export says it is.
pub(crate) const FORMAT: &str = "holon-runs/1";

// Why a run computed from a secret isn't run again, in the owner's plain words (relayed
// 2026-12-27, "Yes, as drafted"; the rule of 2026-12-05: the plain cause first, no internal
// names). Each says "it" of one run and "the record" of its line, so `said_of` puts several runs
// in as it puts one ("runs 3, 5 and 9 made a number from …").

/// Why a run isn't run again when a node it needs computed something from a secret: the log keeps
/// none of that (`firing::without_secret_derived`), and only the secret's value could make it again.
pub(crate) const WITHHELD_NODE: &str = "it made something from a secret, which the record never keeps, and only the secret could work it out again";

/// It computed with a secret where the log follows no steps (`SecretFed::followed_to`): inside a
/// function applied to each item, a module, or deeper than [`recorder::Timer::DEPTH`].
pub(crate) const WITHHELD_DEEP: &str = "it used a secret inside a function run on each item of a list, inside a module, or deeper than the record follows a run's steps, so the record leaves out what was made there, and only the secret could work it out again";

/// It wrote, past a step its line doesn't keep, what it may have read out of a reply that echoed
/// a secret, a write the server refuses (`secrets::echoed`).
pub(crate) const REPLY_STORED: &str = "it stored something taken from a reply that sent a secret back, through a step the record doesn't keep, so Holon can't tell whether the server refused to store it";

/// The same for its answer to its caller.
pub(crate) const REPLY_ANSWERED: &str = "it answered with something taken from a reply that sent a secret back, through a step the record doesn't keep, so Holon can't tell whether the server refused to answer with it";

/// Run again, it writes a secret's value or one computed from it, which the server refuses.
pub(crate) const SECRET_STORED: &str = "it tried to store a secret, or something made from one, which the server refuses to do";

/// It computed a step the log left out (too large) on a record keyed by a mark (`keyed`).
pub(crate) const KEYED_BY_SECRET: &str = "it made an object whose key came from a secret, in a step too large for the record to keep; Holon checks with a stand-in for the secret, and an object orders and finds its keys by the stand-in, so the step may come out otherwise";

/// It computed with a secret or a resume token at a node whose outputs the log doesn't keep.
pub(crate) const NO_RESULTS_KEPT: &str = "it used a secret or a resume token in a step whose results the record doesn't keep, as they were too large or too deeply nested";

/// How a reason ends where a step gave a number, a true or false, a list or an object from a
/// secret: what no mark stands for ([`withheld_why`]).
pub(crate) const ONLY_A_LONG_TEXT: &str = "Holon can check only a text of 6 characters or more made from one";

/// How a reason ends where the line doesn't say why a step's text from a secret was left out.
pub(crate) const RECORD_DOESNT_SAY: &str = "and the record doesn't say which";

/// What Holon can't check of a run the server dropped past a limit (`unchecked_drop`): how the run
/// ended, for one that failed and for a part that waits; and why, for a limit its deployment or its
/// queue sets and for one of the server's own that such a limit may have come before. Then the
/// limit's words.
pub(crate) const DROPPED: &str = "it went past a limit at which the server fails a run and drops all it did";
pub(crate) const PARKED_DROPPED: &str = "it began to wait with packs to send past a limit, none of which the server sent";
pub(crate) const PAST_UNHELD: &str = "and the export does not hold that limit (the deployment's or a queue's), so Holon cannot check the number the record gives for it";
pub(crate) const PAST_OWN: &str = "and that limit is the server's own, but one the export does not hold (the deployment's or a queue's) may have been passed first";
/// The same two for a part that waits, whose pack limits only its deployment sets (no queue's).
pub(crate) const PARKED_UNHELD: &str = "and the export does not hold that limit (the deployment's), so Holon cannot check the number the record gives for it";
pub(crate) const PARKED_OWN: &str = "and that limit is the server's own, but one the export does not hold (the deployment's, on packs) may have been passed first";

/// Why a run that failed, run again, differs: it gets further than its entry says, and nothing
/// explains the failure (no place a limit stopped it, no key another run held, no refusal to answer
/// with a secret on either side, nothing dropped past a limit run again); or its entry says other
/// than that.
pub(crate) const SAYS_NO_PLACE: &str = "its record says the run failed, but when run again the run does all its record says and more, and nothing explains the failure: its record names no limit that stopped the run and no key another run held, neither its record nor the run again shows a refusal to answer with a secret, and nothing is dropped past a limit when run again";
pub(crate) const SAYS_OTHER: &str = "its record says the run failed, and when run again the run does other than its record says, not just more";

/// What of a run's line `holon verify` doesn't hold it to by running the run again, by field (a
/// field's path, as `tests::changes_of` names it, `*` any index), and what it is as `describe`
/// says it: the server's account of when, where and for whom it ran, which no run again can make.
/// Each is held by the chain alone, and so by a witness's head (`--head`): changed and the lines
/// chained again, it passes without one, and fails with one. Anything else changed in a line is
/// found (`tests::no_line_changed_and_chained_again_passes_as_checked`, audit R26).
///
/// A commit's number and cell say which run's state it began after and whether others landed
/// beside it: changed, verify may check less of its state, and says which runs it didn't. `by`
/// is the server's account of its caller, no more; an approval's decisions are held to it
/// (whoever started the run decides only a step that takes them, `decided_as`). `grant` names the
/// grant it ran under by its hash: the export holds the units the runs ran, not the grants.
pub(crate) const NOT_HELD: &[(&str, &str)] = &[
    ("holon", "which Holon wrote its record"),
    ("at_ms", "when it began"),
    ("duration_ms", "how long it took"),
    ("timeline/*/start_us", "when each step began"),
    ("timeline/*/end_us", "when each step ended"),
    ("session", "which run session it ran in (a deployment begins one each time it is started or restored)"),
    ("commit/cell", "which load of the state it committed to"),
    ("commit/n", "its commit's number"),
    ("retries", "how many times the server tried it again before its commit landed (its tries)"),
    // What other runs did: which of the keys it read another held, how long it waited, and
    // whether one overtook it, sending it round again (`retries`).
    ("claims", "which keys it claimed before calling out, how long each waited and was held, and whether another run overtook it"),
    // The server's clock, as it saved what the run changed.
    ("saving", "how long each part of saving what it changed took"),
    ("by", "who called it (the server's account of its caller)"),
    ("grant", "the grant it ran under (by its fingerprint)"),
    ("rounds/*/exchanges/*/start_us", "when each call began"),
    ("rounds/*/exchanges/*/end_us", "when each call ended"),
    // What only whoever holds the secret can hold: verify holds their form, each mark to the
    // start of a hash, and one commitment for one value across the export (`listed_secrets`).
    ("derived/*", "the rest of each fingerprint of a value computed from a secret, past what its stand-in shows (only the secret makes the value again)"),
    ("committed", "the commitments to its secrets (only a secret and its salt make one again)"),
];

/// Why a run whose line is in a shape this Holon doesn't write (`recorder::RECORD_FORMAT`) isn't
/// run again: which Holon wrote it, and what to do (the owner's words, relayed 2026-12-26, "With
/// what to do"). Read by nothing but the person: the words may change here alone.
fn in_another_shape(entry: &LogEntry) -> String {
    let this = recorder::RECORD_FORMAT;
    // The line's say-so, printed as advice: only a version's shape is taken as one.
    let holon = entry.holon.0.as_ref();
    let holon = if a_version(holon) { holon } else { "" };
    match (entry.format.0, holon) {
        (0, _) => format!("it was recorded by a Holon from before records named their format; {THIS_HOLON_CHECKS} {this}; check the export with that Holon"),
        (n, "") => format!("it was recorded by a Holon the record does not name (record format {n}); {THIS_HOLON_CHECKS} {this}; check the export with a Holon that checks format {n}"),
        (n, holon) => format!("it was recorded by Holon {holon} (record format {n}); {THIS_HOLON_CHECKS} {this}; check the export with Holon {holon}"),
    }
}

/// Whether `text` has a version's shape (`0.1.0-rc.42`, `1.2.3+build.5`): a digit first, then
/// letters, digits, dots, hyphens and pluses, 64 at most. A line's writer is its say-so, which
/// the report would print as what to do: any other text is a writer the line doesn't name.
fn a_version(text: &str) -> bool {
    text.len() <= 64 && text.starts_with(|c: char| c.is_ascii_digit()) && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// `text` as the report shows it: each character that would move or recolour what a terminal
/// shows, end the line, or turn the text around (a control character, a direction or zero-width
/// mark) written as its escape (`\n`, `\u{1b}`, `\u{202e}`), so no text from an export makes
/// a line of the report, or changes how one reads, that `describe` didn't write.
pub(crate) fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    let hidden = |c: char| c.is_control() || matches!(c, '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}');
    if !text.chars().any(hidden) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            c if c.is_control() => out.extend(c.escape_debug()),
            c if hidden(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

impl Report {
    /// The report with every text it took from the export as [`shown`]: what `describe` writes.
    /// Each field is named, so a new one doesn't compile here until it is said whether it holds
    /// such a text (`tests::kept_records`' poisoned lines hold the rule).
    fn shown(&self) -> Report {
        let mut r = self.clone();
        let s = |t: &mut String| {
            if let std::borrow::Cow::Owned(o) = shown(t) {
                *t = o;
            }
        };
        let Report {
            deployment,
            runs: _,
            first: _,
            last: _,
            trimmed: _,
            after,
            bad_lines: _,
            malformed,
            breaks: _,
            lost: _,
            gaps: _,
            given_up,
            given_up_unmatched: _,
            given_up_unsealed: _,
            head,
            head_matches: _,
            witnessed: _,
            bad_units,
            reruns,
            given,
            ids_given: _,
            called_out: _,
            events: _,
            bad_event_lines: _,
            event_breaks: _,
            events_lost: _,
            event_gaps: _,
            events_head_matches: _,
            witnessed_event: _,
            states,
            secret_requests: _,
            secrets_outside,
            token_requests: _,
            tokens_outside,
        } = &mut r;
        s(deployment);
        s(after);
        s(head);
        malformed.iter_mut().for_each(|(_, why)| s(why));
        given_up.iter_mut().filter_map(|g| g.by.as_mut()).for_each(s);
        bad_units.iter_mut().for_each(s);
        for (_, came) in reruns.iter_mut() {
            match came {
                Rerun::Differs(why) | Rerun::Skipped(why) | Rerun::NothingRan(why) => s(why),
                Rerun::Matched => {}
            }
        }
        for stood in given.values_mut().flatten() {
            let Stood { leaf, secrets, tokens, tainted, never_kept, derived: _, respelled: _ } = stood;
            s(leaf);
            secrets.iter_mut().chain(tokens.iter_mut()).chain(tainted.iter_mut()).chain(never_kept.iter_mut()).for_each(s);
        }
        for (_, name, host) in secrets_outside.iter_mut().chain(tokens_outside.iter_mut()) {
            s(name);
            s(host);
        }
        if let Some(States { began: _, beside: _, restored: _, fresh: _, left: _, unchecked: _, breaks }) = states {
            breaks.iter_mut().for_each(|(_, how)| s(how));
        }
        r
    }
}

/// What every reason [`in_another_shape`] gives says, which tells it from the others.
pub(crate) const THIS_HOLON_CHECKS: &str = "this Holon checks format";

/// Why a run after one whose line is in another shape isn't checked where it began: that run may
/// have left the state it began from, and only the Holon that wrote it reads what it left.
pub(crate) const OTHER_SHAPE_BEFORE: &str = "where it began: a run before it in the export is in a record format this Holon does not check, and may have left the state it began with";

/// A line in a shape this Holon doesn't write, which doesn't read as its entries do: its number,
/// its chain and its shape, the rest left to the Holon that wrote it. None for a line in this
/// Holon's shape (it is changed into something else) or that doesn't say these.
fn in_another_shape_heading(line: &str) -> Option<LogEntry> {
    #[derive(Deserialize)]
    struct Heading {
        seq: u64,
        #[serde(default)]
        prev: String,
        #[serde(default)]
        lost_since: Option<u64>,
        #[serde(default = "recorder::Format::none")]
        format: recorder::Format,
        #[serde(default = "recorder::Writer::none")]
        holon: recorder::Writer,
    }
    let h: Heading = crate::wire::read_json(line.as_bytes()).ok()?;
    (!h.format.is_this_holons()).then(|| LogEntry { seq: h.seq, prev: h.prev, lost_since: h.lost_since, format: h.format, holon: h.holon, ..LogEntry::default() })
}


/// Why a run that came out other than its entry says isn't said to differ, if the log left out
/// what it would take to run it again: the outputs of a node that may compute from a secret,
/// which the run ran ([`withheld_why`]), or of a node this check asked for (`unrecorded`) that
/// was too large or too deep to keep; or where it computed a step the log left out on a record
/// keyed by a mark (`keyed`, [`Asserting`]). None: the log kept all it keeps, and the run
/// differs.
fn left_out(root: &holon_core::Unit, resolver: &impl Resolver, entry: &LogEntry, unrecorded: &BTreeSet<Vec<u32>>, keyed: bool, never_keep: &[String]) -> Option<String> {
    let fed = taint::SecretFed::of(root, resolver);
    // A step of a request's run as deep as the log follows is in its timeline, its outputs kept
    // or not (`recorder::Timer`): a request's run never waits, so its steps are all its own. One
    // this check needed and the timeline doesn't hold at all was taken out: the run differs.
    let deep = |p: &Vec<u32>| p.len() > recorder::Timer::DEPTH;
    if entry.kind == "request" && unrecorded.iter().any(|p| !deep(p) && !entry.timeline.iter().any(|t| t.path == *p)) {
        return None;
    }
    let derived_missing = entry.timeline.iter().any(|t| t.outputs.is_none() && fed.derives(&t.path)) || unrecorded.iter().any(|p| fed.derives(p));
    if entry.withheld && derived_missing {
        return Some(withheld_why(root, resolver, &fed, entry, never_keep));
    }
    // A line that says it marked every value the run computed from a secret kept each step this
    // check takes from it (`secrets::born`, `SecretFed::taken`), as deep as the log follows a
    // run's steps: one without is taken out, and the run differs.
    let taken_missing = entry.timeline.iter().any(|t| t.outputs.is_none() && fed.taken(&t.path)) || unrecorded.iter().any(|p| fed.taken(p) && !deep(p));
    if !entry.withheld && taken_missing {
        return None;
    }
    if keyed {
        return Some(KEYED_BY_SECRET.into());
    }
    (!unrecorded.is_empty()).then(|| NO_RESULTS_KEPT.into())
}

/// Whether output `port` of `unit` is declared a true or false.
fn port_is_boolean(unit: &holon_core::Unit, port: usize) -> bool {
    unit.outputs.get(port).is_some_and(|p| p.ty == holon_core::Type::Boolean)
}

/// Why the log withheld what `entry`'s run computed from a secret, so that it isn't run again:
/// which leaf, from which secret, and why no mark stands for what it gave. The leaf is one that
/// computes something of its own from a secret (`SecretFed::computes`) and ran; one whose output
/// is declared as something a mark can't be (a number, a true or false, a list) is named before
/// one that gives a text, which may have been too short, or given by a step the log doesn't
/// keep (too large even with its marks, `secrets::Measured`, or carrying a file it keeps by
/// its hash): the line doesn't say which. A run that computed where the log follows no steps
/// says that. Of a flow that never keeps some keys, a text may be withheld for holding one's
/// value under its key, of which the record keeps no hash (`secrets::born`): said too, as the
/// log can't tell which.
fn withheld_why(root: &holon_core::Unit, resolver: &impl Resolver, fed: &taint::SecretFed, entry: &LogEntry, never_keep: &[String]) -> String {
    if !fed.followed_to(recorder::Timer::DEPTH) {
        return WITHHELD_DEEP.into();
    }
    let unit_at = |path: &[u32]| {
        path.iter().try_fold(root, |unit, &child| match &unit.body {
            holon_core::UnitBody::Composite { children, .. } => resolver.resolve(children.get(child as usize)?),
            _ => None,
        })
    };
    // What a leaf's declared output says it gives, where that is no text.
    let gives = |unit: &holon_core::Unit, path: &[u32]| {
        // (A true or false that only steers stands in the record: not why, S2 2i.)
        let steers = |port: usize| port_is_boolean(unit, port) && fed.steers_only(path, port);
        unit.outputs.iter().enumerate().filter(|(port, _)| fed.output(path, *port).is_derived() && !fed.is_failure(path, *port) && !steers(*port)).find_map(|(_, port)| match &port.ty {
            holon_core::Type::Number => Some("a number"),
            holon_core::Type::Boolean => Some("a true or false"),
            holon_core::Type::List(_) | holon_core::Type::Product(_) => Some("a list"),
            holon_core::Type::Record => Some("an object"),
            _ => None,
        })
    };
    let ran: Vec<(&[u32], &holon_core::Unit)> = fed.computing().filter(|path| entry.timeline.iter().any(|t| t.path == *path)).filter_map(|path| Some((path, unit_at(path)?))).collect();
    let Some((path, unit, what)) = ran.iter().find_map(|(path, unit)| Some((*path, *unit, Some(gives(unit, path)?)))).or(ran.first().map(|(path, unit)| (*path, *unit, None))) else {
        return WITHHELD_NODE.into();
    };
    let in_step = match &unit.body {
        holon_core::UnitBody::Primitive { name } => format!(" in the step `{name}`"),
        _ => String::new(),
    };
    let from: Vec<&str> = entry.secrets.keys().filter(|name| taint::SecretFed::of_secret(root, resolver, name).derives(path)).map(String::as_str).collect();
    let (from, without) = match from.as_slice() {
        [] => ("a secret".to_string(), "the secret"),
        [name] => (format!("the secret {name}"), "the secret"),
        names => (format!("the secrets {}", names.join(", ")), "the secrets"),
    };
    // A text from a secret is left out too short, as no text, holding a value the flow never
    // keeps (`never_keep`, no hash of it kept), or in a step too large even marked or carrying a
    // file it keeps by its hash (`secrets::Measured`): the line doesn't say which.
    let never = if never_keep.is_empty() { String::new() } else { format!(" a text holding a value the flow never keeps ({}),", never_keep.join(", ")) };
    match what {
        Some(what) => format!("it made {what} from {from}{in_step}, and without {without} {ONLY_A_LONG_TEXT}"),
        None => format!(
            "it made something from {from}{in_step} that the record left out: a text shorter than 6 characters, something other than a text,{never} or the result of a step too large for the record or holding a file, {RECORD_DOESNT_SAY}"
        ),
    }
}

/// A deployment's runs, as `GET /deployments/<slug>/export` writes them.
#[derive(Serialize, Deserialize)]
pub(crate) struct Export {
    pub(crate) export: String,
    pub(crate) deployment: String,
    /// The hash of the newest line: what a witness was sent.
    pub(crate) head: String,
    /// The log's lines exactly as written, oldest first.
    pub(crate) lines: Vec<String>,
    /// Every unit the runs ran, by hash (hex): its canonical bytes (hex).
    pub(crate) units: BTreeMap<String, String>,
    /// The text of each file a run read that its log entry keeps by hash, and of each request body
    /// it keeps so (`LogEntry::body`), by its place in the content store (hex): checked against
    /// the file's or the body's hash, so it can't stand in for another.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) blobs: BTreeMap<String, String>,
    /// The bytes of each file a run read as bytes (`file_read_bytes`) that its log entry keeps by
    /// hash, as padded base64, by its place in the blob store: checked as a text is.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) blob_bytes: BTreeMap<String, String>,
    /// What of those texts it doesn't hold, when it was asked for less (`--max-files-bytes`,
    /// `--without-files`): runs that read them check only with the files given (`--files`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) files_left_out: Option<LeftOut>,
    /// How many of those texts the server no longer keeps (its folder's `keep: bytes for <d>` went
    /// by, and they were swept): runs that read them check only with the files given.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) files_not_kept: u64,
    /// The deployment's events (events.rs), their lines exactly as written, oldest first: their
    /// own chain, kept for good. Absent from exports before rc.30.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) events: Vec<String>,
    /// The hash of the newest event's line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) events_head: String,
    /// The runs given up when the deployment was removed, on an admin's word: those of its log's
    /// sealed segments that couldn't be read (deploy.rs `handle_delete_deployment`, release audit
    /// R110). The chain's break where they were is that gap, and no other: `holon verify` says
    /// them given up, not missing, and takes them only from an export the server sealed
    /// ([`Export::sealed`]), never from a plain one, whose list anyone could write.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) given_up: Vec<GivenUp>,
    /// Whether it was read sealed under the server's keys ([`read_export`]): what it says it gave
    /// up is then the server's word, held by the seal.
    #[serde(skip)]
    pub(crate) sealed: bool,
}

/// Runs given up removing a deployment ([`Export::given_up`]): the first and the last, who gave
/// them up and when (ms since the epoch).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct GivenUp {
    pub(crate) from: u64,
    pub(crate) to: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) by: Option<String>,
    pub(crate) at_ms: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The texts of files an export left out: how many, and how big in all.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct LeftOut {
    pub(crate) files: u64,
    pub(crate) bytes: u64,
}

/// `GET /deployments/<slug>/export` — the deployment's runs, and the units they ran, as one file;
/// with the texts of the files they read that their log keeps by hash, up to `?max_files_bytes=N`
/// in all (oldest run first), or none with `?without_files=1`. With `?run=N`, run N alone (web
/// console L4, Q3): its line as written, which names the hash of the line before it, and what it
/// ran and read; checked offline as any export, it runs again to its entry, and its hash is the
/// head. Not its timeline: its events are the whole log's.
pub(crate) fn handle_get_export(
    store: &SharedStore,
    folders: &folders::Folders,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    slug: &str,
    request: &Request,
) -> Response {
    let budget = if request.get_param("without_files").is_some_and(|v| v != "0" && v != "false") {
        0
    } else {
        match request.get_param("max_files_bytes").map(|v| v.parse::<u64>()) {
            None => u64::MAX,
            Some(Ok(n)) => n,
            Some(Err(_)) => return err(400, "max_files_bytes is a number of bytes"),
        }
    };
    let run = match request.get_param("run").map(|v| v.parse::<u64>()) {
        None => None,
        Some(Ok(n)) => Some(n),
        Some(Err(_)) => return err(400, "run is a run's number"),
    };
    let (log, redactor, events, events_head) = match deployments.lock().unwrap().get(slug) {
        Some(dep) => (std::sync::Arc::clone(&dep.log), crate::secrets::Redactor::of(&dep.secrets), dep.events.lines(), dep.events.head().to_string()),
        None => return err(404, format!("no deployment {slug:?}")),
    };
    // The lines end at the head taken with them, read with the log's lock released.
    let Ok((lines, head)) = log.lines_to_head() else { return err(500, crate::recorder::runs_unread(slug)) };
    let (lines, head, events, events_head, file) = match run {
        None => (lines, head, events, events_head, format!("{slug}-runs.json")),
        Some(n) => match lines.into_iter().find(|l| seq_of(l) == Some(n)) {
            Some(line) => (vec![line.clone()], line_hash(&line), Vec::new(), String::new(), format!("{slug}-run-{n}.json")),
            None => return err(404, format!("{slug:?}'s log holds no run {n}")),
        },
    };
    match export_of(store, folders, Some(&redactor), slug, lines, head, events, events_head, budget) {
        Ok(export) => Response::json(&export).with_additional_header("Content-Disposition", format!("attachment; filename=\"{file}\"")),
        Err(e) => err(500, e),
    }
}

/// The run a log's line is of, read without the rest of it.
fn seq_of(line: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Seq {
        seq: u64,
    }
    serde_json::from_str::<Seq>(line).ok().map(|s| s.seq)
}

/// An export of `lines` (a log's, as written), ending at `head`: every unit their runs ran, from
/// the store, and the file texts they read that the server keeps, up to `budget` bytes of them
/// (none holding one of the deployment's secrets, `redactor`'s; none at all without it). What
/// `GET /deployments/<slug>/export` answers, and what a backup of the runs a log lets go of is
/// (storage.rs).
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_of(
    store: &SharedStore,
    folders: &folders::Folders,
    redactor: Option<&crate::secrets::Redactor>,
    slug: &str,
    lines: Vec<String>,
    head: String,
    events: Vec<String>,
    events_head: String,
    budget: u64,
) -> Result<Export, String> {
    let budget = if redactor.is_some() { budget } else { 0 };
    let mut named = Named::default();
    lines.iter().for_each(|l| named.add(l));
    let (mut blobs, mut blob_bytes) = (BTreeMap::new(), BTreeMap::new());
    let (mut held, mut left_out, mut not_kept) = (0u64, LeftOut { files: 0, bytes: 0 }, 0u64);
    for (blob, bytes) in &named.files() {
        let Some(kept) = file_kept(store, folders, redactor, blob, *bytes)? else {
            not_kept += 1;
            continue;
        };
        let size = kept.len() as u64;
        if held.saturating_add(size) > budget {
            left_out.files += 1;
            left_out.bytes += size;
            continue;
        }
        held += size;
        // A file read as bytes is shipped as its bytes, in base64; one read as text, as its text.
        if *bytes {
            blob_bytes.insert(blob.clone(), holon_core::bytes_text(&kept, "base64").expect("base64 writes any bytes"));
        } else {
            blobs.insert(blob.clone(), String::from_utf8(kept).expect("a kept text is text"));
        }
    }
    let units = units_of(store, named.units)?;
    let files_left_out = (left_out.files > 0).then_some(left_out);
    Ok(Export {
        export: FORMAT.into(),
        deployment: slug.into(),
        head,
        lines,
        units,
        blobs,
        blob_bytes,
        files_left_out,
        files_not_kept: not_kept,
        events,
        events_head,
        given_up: Vec::new(),
        sealed: false,
    })
}

/// What an export's lines name, gathered a line at a time: the units their runs ran, and the
/// files they read (and request bodies) that their entries keep by hash, each once, in the order
/// an export's budget takes them: every run's reads, oldest first, then their bodies.
#[derive(Default)]
struct Named {
    units: BTreeSet<Hash>,
    /// Each file by its place in the content store, and whether it was read as bytes.
    reads: Vec<(String, bool)>,
    bodies: Vec<String>,
    seen: BTreeSet<(String, bool)>,
}

impl Named {
    /// What `line` names, if it is a run's: one that doesn't parse names nothing.
    fn add(&mut self, line: &str) {
        let Ok(e) = crate::wire::read_json::<LogEntry>(line.as_bytes()) else { return };
        for read in e.reads.iter().filter_map(|r| Some((r.file.as_ref()?.blob.clone()?, reads_bytes(&r.request)))) {
            if self.seen.insert(read.clone()) {
                self.reads.push(read);
            }
        }
        // And each request body kept by hash (`LogEntry::body`), as a text: shipped as a file's is.
        self.bodies.extend(e.body.and_then(|b| b.blob));
        self.units.extend(parse_hash(&e.unit));
    }

    /// The files named, each once: the reads, then the bodies not read as a text already.
    fn files(&mut self) -> Vec<(String, bool)> {
        let mut files = std::mem::take(&mut self.reads);
        for body in std::mem::take(&mut self.bodies) {
            if self.seen.insert((body.clone(), false)) {
                files.push((body, false));
            }
        }
        files
    }
}

/// The text (or bytes, `bytes`) of the file at `blob` in the content store, as an export ships
/// it: none if the server doesn't keep it, or it holds one of the deployment's secrets
/// (`redactor`'s; none at all without one), and verify asks for the file instead.
fn file_kept(store: &SharedStore, folders: &folders::Folders, redactor: Option<&crate::secrets::Redactor>, blob: &str, bytes: bool) -> Result<Option<Vec<u8>>, String> {
    let kept = if bytes { folders.blobs.get(blob)? } else { folders::kept_text(folders, store, blob)?.map(String::into_bytes) };
    Ok(kept.filter(|kept| redactor.is_some_and(|r| !crate::secrets::bytes_hold(kept, &|t| r.holds(t)))))
}

/// Every unit `roots` ran, and those they call, from the store: by hash (hex), their canonical
/// bytes (hex).
fn units_of(store: &SharedStore, roots: BTreeSet<Hash>) -> Result<BTreeMap<String, String>, String> {
    let mut units = BTreeMap::new();
    let mut queue: Vec<Hash> = roots.into_iter().collect();
    while let Some(h) = queue.pop() {
        let key = to_hex(&h);
        if units.contains_key(&key) {
            continue;
        }
        let unit = match store.get(&h) {
            Ok(Some(unit)) => unit,
            Ok(None) => continue,
            Err(e) => return Err(format!("store error: {e:?}")),
        };
        queue.extend(child_refs(&unit));
        if let Ok(bytes) = encode_preimage(&unit) {
            units.insert(key, hex_of(&bytes));
        }
    }
    Ok(units)
}

/// What [`write_export`] writes, but its lines: the deployment's timeline and what was given up.
pub(crate) struct Around<'a> {
    pub(crate) slug: &'a str,
    pub(crate) head: &'a str,
    pub(crate) events: &'a [String],
    pub(crate) events_head: &'a str,
    pub(crate) given_up: &'a [GivenUp],
}

/// An export written to `out` as it is made, its lines given by `lines` one at a time (to the
/// function it is handed): what serde_json writes of [`export_of`]'s export of them, with every
/// file text the server keeps (no budget), its `given_up` set, byte for byte (a test holds this),
/// and none of its lines held but the one being written. The files' texts are read twice, once to
/// tell which it ships and once as each is written, so they too are held one at a time. What a
/// removed deployment's records are (deploy.rs) and a backup's archive of what a log let go
/// (storage.rs). How many lines it wrote; an error from `lines` is answered as it is.
pub(crate) fn write_export(
    into: &mut dyn std::io::Write,
    store: &SharedStore,
    folders: &folders::Folders,
    redactor: Option<&crate::secrets::Redactor>,
    around: Around<'_>,
    lines: impl FnOnce(&mut dyn FnMut(&str)) -> std::io::Result<()>,
) -> std::io::Result<u64> {
    use std::io::Write;
    fn string(out: &mut dyn Write, s: &str) -> std::io::Result<()> {
        serde_json::to_writer(out, s).map_err(std::io::Error::from)
    }
    // Buffered: serde_json writes a string a piece at a time, between each character it escapes,
    // and a line is JSON inside a string, so each run's line is thousands of small writes. Handed
    // to a gzip one at a time, each is a call into the compressor: removing a board of 486 kept
    // runs (a 735 MB log) took about a minute so, 8 seconds buffered, 10 read whole. Not to be
    // taken out.
    let mut buffered = std::io::BufWriter::with_capacity(64 << 10, into);
    let out: &mut dyn Write = &mut buffered;
    write!(out, "{{\"export\":")?;
    string(out, FORMAT)?;
    write!(out, ",\"deployment\":")?;
    string(out, around.slug)?;
    write!(out, ",\"head\":")?;
    string(out, around.head)?;
    write!(out, ",\"lines\":[")?;
    let (mut named, mut written, mut failed) = (Named::default(), 0u64, None);
    lines(&mut |line: &str| {
        if failed.is_some() {
            return;
        }
        named.add(line);
        let wrote = if written == 0 { Ok(()) } else { out.write_all(b",") }.and_then(|()| string(out, line));
        written += 1;
        if let Err(e) = wrote {
            failed = Some(e);
        }
    })?;
    if let Some(e) = failed {
        return Err(e);
    }
    write!(out, "],\"units\":{{")?;
    fn to_io(e: impl ToString) -> std::io::Error {
        std::io::Error::other(e.to_string())
    }
    for (i, (hash, bytes)) in units_of(store, std::mem::take(&mut named.units)).map_err(to_io)?.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        string(out, hash)?;
        out.write_all(b":")?;
        string(out, bytes)?;
    }
    out.write_all(b"}")?;
    // Which files it ships, each read and let go; then each, read again as it is written: kept by
    // its hash, the text is the same.
    let mut shipped: BTreeSet<(bool, &str)> = BTreeSet::new();
    let mut not_kept = 0u64;
    let files = named.files();
    for (blob, bytes) in &files {
        match file_kept(store, folders, redactor, blob, *bytes).map_err(to_io)? {
            Some(_) => drop(shipped.insert((*bytes, blob.as_str()))),
            None => not_kept += 1,
        }
    }
    for (bytes, field) in [(false, "blobs"), (true, "blob_bytes")] {
        let mut first = true;
        for (_, blob) in shipped.range((bytes, "")..).take_while(|(b, _)| *b == bytes) {
            let kept = file_kept(store, folders, redactor, blob, bytes).map_err(to_io)?;
            let Some(kept) = kept else { return Err(to_io(format!("a file its runs read went while their records were written ({blob}): try again"))) };
            write!(out, "{}", if first { format!(",\"{field}\":{{") } else { ",".into() })?;
            first = false;
            string(out, blob)?;
            out.write_all(b":")?;
            if bytes {
                string(out, &holon_core::bytes_text(&kept, "base64").expect("base64 writes any bytes"))?;
            } else {
                string(out, std::str::from_utf8(&kept).map_err(to_io)?)?;
            }
        }
        if !first {
            out.write_all(b"}")?;
        }
    }
    if not_kept > 0 {
        write!(out, ",\"files_not_kept\":{not_kept}")?;
    }
    if !around.events.is_empty() {
        write!(out, ",\"events\":")?;
        serde_json::to_writer(&mut *out, around.events)?;
    }
    if !around.events_head.is_empty() {
        write!(out, ",\"events_head\":")?;
        string(out, around.events_head)?;
    }
    if !around.given_up.is_empty() {
        write!(out, ",\"given_up\":")?;
        serde_json::to_writer(&mut *out, around.given_up)?;
    }
    out.write_all(b"}")?;
    buffered.flush()?;
    Ok(written)
}

/// An export from its file: as written, or gzipped (a backup's, storage.rs).
/// The export at `path`: plain as `holon export` writes it, gzipped, or sealed as the server
/// keeps one on disk (a backup's archive, a removed deployment's records; at_rest.rs §5.5), which
/// `keys` opens: asked for only then, so a plain export needs none. Read as it is opened and
/// gunzipped (one sealed in pieces a piece at a time, at_rest.rs `open_export_reader`): what is
/// held whole is its JSON text and the export made of it.
pub(crate) fn read_export(path: &Path, keys: impl FnOnce() -> Result<std::sync::Arc<crate::at_rest::Keyring>, String>) -> Result<Export, String> {
    use std::io::{BufRead, Read};
    let mut file = std::io::BufReader::with_capacity(64 << 10, std::fs::File::open(path).map_err(|e| e.to_string())?);
    let sealed = crate::at_rest::is_sealed(file.fill_buf().map_err(|e| e.to_string())?);
    let opened: Box<dyn Read> = if sealed {
        let keys = keys()?;
        crate::at_rest::open_export_reader(&keys, file).map_err(|e| format!("it is sealed, and doesn't open: {e}"))?
    } else {
        Box::new(file)
    };
    // A piece that doesn't open is said as the file not opening, wherever it is met.
    let said = |e: std::io::Error, otherwise: &dyn Fn(std::io::Error) -> String| {
        if e.get_ref().is_some_and(|inner| inner.is::<crate::at_rest::Unreadable>()) { format!("it is sealed, and doesn't open: {e}") } else { otherwise(e) }
    };
    let mut opened = std::io::BufReader::with_capacity(64 << 10, opened);
    let mut text = String::new();
    if opened.fill_buf().map_err(|e| said(e, &|e| e.to_string()))?.starts_with(&[0x1f, 0x8b]) {
        flate2::bufread::GzDecoder::new(opened).read_to_string(&mut text).map_err(|e| said(e, &|e| format!("it is gzipped, but what it holds cannot be read ({e})")))?;
    } else {
        opened.read_to_string(&mut text).map_err(|e| said(e, &|e| e.to_string()))?;
    }
    let mut export: Export = serde_json::from_str(&text).map_err(|e| format!("it is not a run export ({e})"))?;
    export.sealed = sealed;
    Ok(export)
}

fn hex_of(bytes: &[u8]) -> String {
    holon_core::hex(bytes)
}

pub(crate) fn bytes_of(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

/// What one run came to when run again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Rerun {
    /// It produced what the log says.
    Matched,
    /// It didn't: what differs.
    Differs(String),
    /// It can't be run again: why. The export then checks only so far (`Report::complete`).
    Skipped(String),
    /// Nothing ran, and its entry says it did nothing: why (no route took the request, or the run
    /// was turned away before it began).
    NothingRan(String),
}

/// What checking an export found.
#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    pub(crate) deployment: String,
    /// The runs in it, oldest and newest seq.
    pub(crate) runs: usize,
    pub(crate) first: Option<u64>,
    pub(crate) last: Option<u64>,
    /// Whether the oldest run follows one no longer in the export (the log was trimmed, or it is
    /// one run's), and the hash of the line it names before it.
    pub(crate) trimmed: bool,
    pub(crate) after: String,
    /// Lines that aren't runs (1-based): changed into something else. An export never holds one a
    /// crash cut short (the log leaves out a line that doesn't open, recorder.rs `lines`), so
    /// one here fails it: left out, it would let the lines that are runs pass as the whole log
    /// (audit R26: an export of lines that are none read `0 runs … ok`).
    pub(crate) bad_lines: Vec<usize>,
    /// Runs whose line isn't one the server writes, by seq, and how (`ill_formed`): numbered
    /// out of order, of a kind it doesn't run, a request's method, URL or status not its own, a
    /// value no run holds, a run said lost that is here, its commit numbered other than commits
    /// are. Each is a line changed and chained again, which running it again may not show: a
    /// field it doesn't compute, or one that only chooses what it is compared with (audit R26).
    pub(crate) malformed: Vec<(u64, String)>,
    /// Runs that don't follow the line before them.
    pub(crate) breaks: Vec<u64>,
    /// Runs whose lines the server couldn't write, as the line after them says
    /// (`LogEntry::lost_since`): the first and the last of each run of them. Not a break: the
    /// chain goes on from the line before them.
    pub(crate) lost: Vec<(u64, u64)>,
    /// Runs missing between two lines that no line says were lost: the first and the last of each.
    /// The server numbers runs one after another and says each it couldn't write, so a gap nothing
    /// says is runs removed, the lines after them chained again.
    pub(crate) gaps: Vec<(u64, u64)>,
    /// Runs given up removing the deployment, as a sealed export names them ([`Export::given_up`]),
    /// each the chain's gap where they were, with its break, or the runs just before its first: not
    /// a gap nor a break, and not checked ([`Report::complete`]: `holon verify` exits 3).
    pub(crate) given_up: Vec<GivenUp>,
    /// Runs a sealed export names given up that are no such gap, nor just before its first run: it
    /// fails. The server names only what it left out, so the export was changed.
    pub(crate) given_up_unmatched: Vec<(u64, u64)>,
    /// Whether a plain export names runs given up: none taken, its gaps missing as any are.
    pub(crate) given_up_unsealed: bool,
    /// Its newest line's hash, and whether that is the head the export names.
    pub(crate) head: String,
    pub(crate) head_matches: bool,
    /// For a head given to check against (a witness's): the run it is the hash of, if any.
    pub(crate) witnessed: Option<Option<u64>>,
    /// Units whose bytes don't hash to the name they're under, or don't decode.
    pub(crate) bad_units: Vec<String>,
    /// Each run, by seq, with what running it again came to.
    pub(crate) reruns: Vec<(u64, Rerun)>,
    /// The runs checked using what the log kept for nodes that can't be computed again (fed a
    /// secret or a token): by seq, each such node, so the report names what it took on trust.
    pub(crate) given: BTreeMap<u64, Vec<Stood>>,
    /// The runs whose run id was taken from the log, not made again: it was made from a secret or
    /// a resume token the run received (in its request, its state or what it read), which the log
    /// never holds.
    pub(crate) ids_given: Vec<u64>,
    /// The runs that called out: what each call was answered is as the line says, held by the
    /// chain alone (and a witnessed head), for every call, with a secret or without.
    pub(crate) called_out: Vec<u64>,
    /// The events in it (events.rs), the event lines that aren't one (1-based), the events that
    /// don't follow the line before them (their chain starts at the first: they are kept for
    /// good), and whether the newest's hash is the events head the export names.
    pub(crate) events: usize,
    pub(crate) bad_event_lines: Vec<usize>,
    pub(crate) event_breaks: Vec<u64>,
    /// Events whose lines the server couldn't write, as the event after them says, and events
    /// missing that no event says were lost: the first and the last of each run of them, as for
    /// runs (`lost`, `gaps`).
    pub(crate) events_lost: Vec<(u64, u64)>,
    pub(crate) event_gaps: Vec<(u64, u64)>,
    pub(crate) events_head_matches: bool,
    /// For a head given to check against: the event it is the hash of, if it is one.
    pub(crate) witnessed_event: Option<u64>,
    /// Whether each run's state follows from the one before; none when no run kept the state it
    /// left (a deployment without state, or a log from before rc.30).
    pub(crate) states: Option<States>,
    /// Where the secrets went: the outbound requests that carried one (its mark in the request),
    /// and those that went to a host its unit doesn't send it to (`sent_secrets`): by seq,
    /// secret and host.
    pub(crate) secret_requests: usize,
    pub(crate) secrets_outside: Vec<(u64, String, String)>,
    /// Where the tokens went: the outbound requests that carried one a call answered to a secret
    /// (`‹token:answer access_token #…›`), and those that went to a host its unit doesn't send
    /// what is answered to that secret to (its `answer:` destinations): by seq, token and host.
    pub(crate) token_requests: usize,
    pub(crate) tokens_outside: Vec<(u64, String, String)>,
}

/// What checking that each run's state follows from the one before found (`check_states`).
#[derive(Clone, Debug, Default)]
pub(crate) struct States {
    /// The runs that began from the state the run before them left; of those, the ones that ran
    /// beside another run (`beside`), whose state may be one an earlier run left or began with,
    /// and the ones after a restore of a run's state (`restored`), from the state it put back.
    pub(crate) began: Vec<u64>,
    pub(crate) beside: Vec<u64>,
    pub(crate) restored: Vec<u64>,
    /// The runs that began from nothing, as a deployment's first run does: an empty state, after
    /// no commit, in an export from the log's first line ([`began_from_nothing`]).
    pub(crate) fresh: Vec<u64>,
    /// The runs that left what their writes make of the state they began with.
    pub(crate) left: Vec<u64>,
    /// What wasn't checked, by why.
    pub(crate) unchecked: BTreeMap<&'static str, Vec<u64>>,
    /// The runs whose state doesn't follow, and how.
    pub(crate) breaks: Vec<(u64, String)>,
}

impl States {
    fn unchecked(&mut self, why: &'static str, seq: u64) {
        self.unchecked.entry(why).or_default().push(seq);
    }
}

/// What a run's writes make of the state it began with, run again: its cells, each it wrote set
/// to what it wrote (`wrote`); and the collections it wrote (their keys in the state), whose
/// roots only their tries would give.
struct Left {
    state: State,
    wrote: BTreeSet<String>,
    collections: BTreeSet<String>,
}

/// A secret's mark, as its parts: `‹secret:name v3 #a1b2c3d4›` is the name, 3 and the
/// fingerprint. None for a mark of another kind, or one from before marks named a version.
fn secret_mark(mark: &str) -> Option<(&str, u32, &str)> {
    let (name, shown) = mark.strip_prefix("‹secret:")?.strip_suffix('›')?.split_once(' ')?;
    let (version, print) = shown_parts(shown)?;
    Some((name, version, print))
}

/// `v3 #a1b2c3d4`, as an entry's list of secrets has it, as the version and the fingerprint.
fn shown_parts(shown: &str) -> Option<(u32, &str)> {
    let (version, print) = shown.strip_prefix('v')?.split_once(" #")?;
    Some((version.parse().ok()?, print))
}

/// Whether what `entry` says of its secrets holds together, and with the runs before it: why
/// not, if it doesn't.
///
/// - Its list is well made: a kind that is one, a commitment that is a SHA-256's hex.
/// - A mark anywhere in its line that names the version the run was given of a secret kept here
///   carries the fingerprint its list has for it: one version, one value. (Not held of a
///   reference, whose value can change under a version while a run goes on.) And two marks of
///   one other version carry one fingerprint.
/// - One value has one commitment: the same owner, name, version and fingerprint, in any run of
///   the export, is the same commitment (`committed`: the first seen of each).
///
/// - What it lists as computed from a secret is hashes: each 64 hex digits, in order, none twice;
///   and a mark of such a value anywhere in its line (`‹derived #7c1e9a02›`) is the start of one
///   of them, so each mark is held to a whole hash the chain keeps.
///
/// It doesn't say the commitment is the value's: that takes the value and its salt.
fn listed_secrets(entry: &LogEntry, line: &str, committed: &mut BTreeMap<(bool, String, u32, String), (u64, String)>) -> Option<String> {
    for (name, c) in &entry.committed {
        if !matches!(c.kind.as_str(), "local" | "reference") || c.commitment.len() != 64 || !c.commitment.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Some(format!("its record's commitment to the secret {name:?} is not written as the server writes one (a kind, local or reference, and 64 hex digits)"));
        }
        let Some((version, print)) = entry.secrets.get(name).and_then(|shown| shown_parts(shown)) else {
            return Some(format!("its record holds a commitment to the secret {name:?}, but does not say which version of it the run was given"));
        };
        match committed.get(&(c.server, name.clone(), version, print.to_string())) {
            Some((first, other)) if *other != c.commitment => {
                return Some(format!(
                    "its record's commitment to version {version} of the secret {name:?} (fingerprint #{print}) is not the one run {first}'s record gives for the same value"
                ));
            }
            Some(_) => {}
            None => {
                committed.insert((c.server, name.clone(), version, print.to_string()), (entry.seq, c.commitment.clone()));
            }
        }
    }
    let hash = |h: &String| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !entry.derived.iter().all(hash) || !entry.derived.windows(2).all(|pair| pair[0] < pair[1]) {
        return Some("the fingerprints its record lists of values computed from a secret are not each 64 hex digits, once each and in order".into());
    }
    if !line.contains("‹secret:") && !line.contains(secrets::DERIVED_MARK) {
        return None;
    }
    // Every mark in the line as the log wrote it: its request, its outputs, its nodes' records.
    let mut prints: BTreeMap<(String, u32), String> = BTreeMap::new();
    for (name, shown) in &entry.secrets {
        if entry.committed.get(name).is_some_and(|c| c.kind == "local")
            && let Some((version, print)) = shown_parts(shown)
        {
            prints.insert((name.clone(), version), print.to_string());
        }
    }
    let mut odd = None;
    let mut texts = vec![serde_json::from_str::<serde_json::Value>(line).ok()?];
    while let Some(v) = texts.pop() {
        match v {
            serde_json::Value::String(s) => {
                for (piece, mark) in secrets::read_marked(&s, entry.escaped) {
                    if mark && let Some(print) = piece.strip_prefix(secrets::DERIVED_MARK).and_then(|rest| rest.strip_suffix('›')) {
                        if print.len() != 8 || !entry.derived.iter().any(|h| h.starts_with(print)) {
                            odd = odd.or(Some(format!(
                                "a stand-in in its record for a value computed from a secret reads #{print}, which is not the first 8 digits of any fingerprint its record lists"
                            )));
                        }
                        continue;
                    }
                    let Some((name, version, print)) = mark.then(|| secret_mark(&piece)).flatten() else { continue };
                    let kept = prints.entry((name.to_string(), version)).or_insert_with(|| print.to_string());
                    if kept != print {
                        odd = odd.or(Some(format!(
                            "a stand-in in its record for version {version} of the secret {name:?} reads #{print}, where its record's list of secrets, or another stand-in for the same version, reads #{kept}"
                        )));
                    }
                }
            }
            serde_json::Value::Array(items) => texts.extend(items),
            serde_json::Value::Object(fields) => texts.extend(fields.into_iter().flat_map(|(k, v)| [serde_json::Value::String(k), v])),
            _ => {}
        }
    }
    odd
}

/// What the log's record stood in for, running one run again.
#[derive(Default)]
struct Given {
    /// Nodes fed a secret or a token (`Asserting`).
    nodes: Vec<Stood>,
    /// The run id.
    id: bool,
    /// What was taken from the log for a leaf that is a function of its inputs, each of which
    /// tells its value from another (`Asserting::taken`).
    taken: Vec<Taken>,
    /// Where it settled waiting, run again, by name: an approval's steps, none for an event's.
    /// What a later part of its run is delivered there is held to it (`rerun`'s `waited`).
    waited: BTreeMap<String, Option<String>>,
}

/// What the log recorded for one leaf fed what it never holds, taken as recorded: what the leaf
/// and its inputs are (a hash of them), its name, and the outputs. Two of these for one leaf and
/// the same inputs, anywhere in an export, are the same outputs, or one of them isn't the leaf's.
#[derive(Clone)]
struct Taken {
    of: [u8; 32],
    leaf: String,
    outputs: Vec<Option<Value>>,
}

/// A node whose outputs were taken from the log, not computed again: its leaf, and what it was
/// fed that the log never holds. A unit names no composite it sits in, so the leaf is all there
/// is to name it by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stood {
    /// The leaf's name (`hmac_sha256`), or `a module`.
    pub(crate) leaf: String,
    /// The secrets in its inputs, each as the run's entry shows it (`api_token v3 #a1b2c3d4`).
    pub(crate) secrets: Vec<String>,
    /// The tokens in its inputs, each as its mark reads (`answer access_token #a1b2c3d4`).
    pub(crate) tokens: Vec<String>,
    /// The tainted keys in its inputs (`authorization`): values of the request's the host never
    /// keeps.
    pub(crate) tainted: Vec<String>,
    /// The keys its flow never keeps in its inputs (`cvc`): values of the request's the host
    /// never keeps, at any length (`never_keep.rs`).
    pub(crate) never_kept: Vec<String>,
    /// Whether its inputs held a value the run computed from a secret (`‹derived #7c1e9a02›`).
    /// Not which: such a mark is a run's own, and the same step in two runs reads as one here.
    pub(crate) derived: bool,
    /// Whether its inputs held a text the record withheld whole, for holding a secret spelled as
    /// no mark could stand for (`‹respelled:secret:name›`), or its own record is one.
    pub(crate) respelled: bool,
}

impl Stood {
    /// What it was fed, as the report says it: `version 3 of the secret "api_token" (fingerprint
    /// #a1b2c3d4)`.
    fn fed(&self) -> String {
        let some = |one: &str, many: &str, items: &[String]| match items {
            [] => None,
            [item] => Some(format!("{one} {item}")),
            items => Some(format!("{many} {}", items.join(", "))),
        };
        // Each secret as the run's entry shows it (`api_token v3 #a1b2c3d4`), by its parts; one
        // the entry doesn't show so (from before marks named a version), as it is.
        let secret = |item: &String| match item.split_once(' ').and_then(|(name, shown)| Some((name, shown_parts(shown)?))) {
            Some((name, (version, print))) => format!("version {version} of the secret {name:?} (fingerprint #{print})"),
            None => format!("the secret {item}"),
        };
        let fed: Vec<String> = [
            (!self.secrets.is_empty()).then(|| self.secrets.iter().map(secret).collect::<Vec<_>>().join(" and ")),
            some("the token", "the tokens", &self.tokens),
            some("the request's", "the request's", &self.tainted).map(|t| t + ", which the record never keeps"),
            some("the request's", "the request's", &self.never_kept).map(|t| t + ", which its flow never keeps"),
            self.derived.then(|| "a value computed from a secret".to_string()),
            self.respelled.then(|| "a text that held a secret spelled another way, which the record withholds whole".to_string()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if fed.is_empty() { "a stand-in".into() } else { fed.join(" and ") }
    }
}

impl Report {
    /// Whether the export checks: the chain unbroken up to its head (and the given one), every
    /// unit what it says, and every run that could be run again producing what the log says.
    pub(crate) fn ok(&self) -> bool {
        self.bad_lines.is_empty()
            && self.malformed.is_empty()
            && self.breaks.is_empty()
            && self.gaps.is_empty()
            && self.head_matches
            && self.event_breaks.is_empty()
            && self.event_gaps.is_empty()
            && self.bad_event_lines.is_empty()
            && self.events_head_matches
            && (self.witnessed != Some(None) || self.witnessed_event.is_some())
            && self.bad_units.is_empty()
            && !self.reruns.iter().any(|(_, r)| matches!(r, Rerun::Differs(_)))
            && self.states.as_ref().is_none_or(|s| s.breaks.is_empty())
            && self.secrets_outside.is_empty()
            && self.tokens_outside.is_empty()
            && self.given_up_unmatched.is_empty()
    }

    /// Whether everything in it was checked: every run run again (none [`Rerun::Skipped`]), and
    /// every run's state (none [`States::unchecked`]). An export that checks but isn't complete
    /// has nothing found wrong in it, and not everything in it checked: `holon verify` exits 3,
    /// so a script reading its exit code doesn't take it as checked.
    pub(crate) fn complete(&self) -> bool {
        self.all_run_again() && self.states.as_ref().is_none_or(|s| s.unchecked.is_empty()) && self.given_up.is_empty()
    }

    /// Whether every run was run again: none [`Rerun::Skipped`].
    fn all_run_again(&self) -> bool {
        !self.reruns.iter().any(|(_, r)| matches!(r, Rerun::Skipped(_)))
    }
}

/// The runs `export` says were given up removing its deployment ([`Export::given_up`]), as its
/// chain shows them: each span (those side by side joined, as segments are) the gap where they
/// were, with the break at the run after it, both then said given up and no longer a failure; or
/// runs before its first, in an export that begins after the log's first run. Any other is
/// unmatched, and
/// fails: the server names only what it left out, and never chains a line over a gap. A plain
/// export's list is taken for nothing: only the server's seal holds it.
fn given_up(export: &Export, entries: &[(LogEntry, &str)], report: &mut Report) {
    if export.given_up.is_empty() {
        return;
    }
    if !export.sealed {
        report.given_up_unsealed = true;
        return;
    }
    let first = entries.first().map(|(e, _)| e.seq);
    for (from, to) in crate::recorder::joined(export.given_up.iter().map(|g| (g.from, g.to))) {
        let said = export.given_up.iter().find(|g| from <= g.from && g.to <= to).cloned();
        let span = GivenUp { from, to, ..said.unwrap_or(GivenUp { from, to, by: None, at_ms: 0 }) };
        let after = entries.iter().map(|(e, _)| e.seq).find(|seq| *seq > to);
        let gap = report.gaps.iter().position(|g| *g == (from, to));
        let broken = after.and_then(|seq| report.breaks.iter().position(|b| *b == seq));
        match (gap, broken) {
            (Some(gap), Some(broken)) => {
                report.gaps.remove(gap);
                report.breaks.remove(broken);
                report.given_up.push(span);
            }
            // Before its first run, which follows one not here: those runs aren't here either way
            // (a segment past what its retention keeps, not yet let go of, may be one given up).
            _ if report.trimmed && first.is_some_and(|first| to < first) => report.given_up.push(span),
            _ => report.given_up_unmatched.push((from, to)),
        }
    }
}

/// Check `export`: its chain, its units, and each run, run again. `witnessed`: a head to find in
/// it (one a witness holds). `files`: files the runs read, by hash (`--files`), for reads the
/// export keeps only the hash of.
pub(crate) fn check(export: &Export, witnessed: Option<&str>, files: &BTreeMap<String, PathBuf>) -> Report {
    let mut report = Report { deployment: export.deployment.clone(), ..Report::default() };
    let marks = Marks::new();

    // The chain, as the server checks it when it opens a log (recorder.rs).
    let mut entries: Vec<(LogEntry, &str)> = Vec::new();
    let mut head = String::new();
    let mut chained = false;
    let mut last: Option<u64> = None;
    let mut numbered: BTreeMap<(String, u64), u64> = BTreeMap::new();
    for (i, line) in export.lines.iter().enumerate() {
        let Some(entry) = crate::wire::read_json::<LogEntry>(line.as_bytes()).ok().or_else(|| in_another_shape_heading(line)) else {
            report.bad_lines.push(i + 1);
            continue;
        };
        // A line in another shape is chained and numbered as any is; what it says of its run is
        // read by the Holon that wrote it.
        let ours = entry.format.is_this_holons();
        if head.is_empty() {
            report.trimmed = !entry.prev.is_empty();
            report.after = entry.prev.clone();
        } else if (chained || !entry.prev.is_empty()) && entry.prev != head {
            report.breaks.push(entry.seq);
        }
        // Numbered after the line before it, and what it says was lost before it not here.
        if let Some(before) = last
            && entry.seq <= before
        {
            report.malformed.push((entry.seq, format!("its record comes after run {before}'s, but the server numbers each run higher than the one before it")));
        }
        match entry.lost_since {
            Some(from) if from >= entry.seq => report.malformed.push((
                entry.seq,
                format!("its record says the server could not write the records of the runs before it from run {from} on, but no such run comes before run {}", entry.seq),
            )),
            Some(from) if last.is_some_and(|before| from <= before) => report.malformed.push((
                entry.seq,
                format!("its record says the server could not write the records of the runs before it from run {from} on, but run {}'s record is in the export", last.unwrap_or(0)),
            )),
            _ => {}
        }
        if let Some(why) = ill_formed(&entry, &marks).filter(|_| ours) {
            report.malformed.push((entry.seq, why));
        }
        // A commit is counted once in its state's count.
        if ours
            && let Some(c) = &entry.commit
            && let Some(n) = c.n
            && let Some(other) = numbered.insert((c.cell.clone(), n), entry.seq)
        {
            report.malformed.push((entry.seq, format!("its record numbers the run's commit {n}, as run {other}'s does in the same load of the state, where the server gives each number once")));
        }
        // The runs missing before it, but those it says were lost.
        let said = lost_before(&entry);
        if let Some(before) = last
            && let from = said.map_or(entry.seq, |(from, _)| from)
            && from > before + 1
        {
            report.gaps.push((before + 1, from - 1));
        }
        last = Some(entry.seq);
        report.lost.extend(said);
        chained |= !entry.prev.is_empty();
        head = line_hash(line);
        if witnessed == Some(head.as_str()) {
            report.witnessed = Some(Some(entry.seq));
        }
        entries.push((entry, line));
    }
    if witnessed.is_some() && report.witnessed.is_none() {
        report.witnessed = Some(None);
    }
    given_up(export, &entries, &mut report);
    check_events(export, witnessed, &mut report);
    report.head_matches = head == export.head;
    report.head = head;
    report.runs = entries.len();
    report.first = entries.first().map(|(e, _)| e.seq);
    report.last = entries.last().map(|(e, _)| e.seq);

    // The units, each checked against its name, and what each references, for the bounds a
    // rerun is held to.
    let mut resolver = MapResolver::new();
    let mut refs: std::collections::BTreeMap<Hash, Vec<Hash>> = std::collections::BTreeMap::new();
    for (name, hex) in &export.units {
        let unit = bytes_of(hex).and_then(|b| decode_preimage(&b).ok());
        match unit.map(|u| (hash_unit(&u).map(|h| to_hex(&h)), u)) {
            Some((Ok(h), unit)) if &h == name => {
                let children = child_refs(&unit);
                if let Ok(hash) = resolver.insert(unit) {
                    refs.insert(hash, children);
                }
            }
            _ => report.bad_units.push(name.clone()),
        }
    }

    let texts = Texts { blobs: &export.blobs, blob_bytes: &export.blob_bytes, files };
    let mut lefts = Vec::new();
    // What each leaf taken from the log gave, by the leaf and its inputs: the first run that
    // recorded it, and what it recorded.
    let mut taken: BTreeMap<[u8; 32], (u64, Vec<Option<Value>>)> = BTreeMap::new();
    // The commitment each value of a secret was recorded with: by whose secret it is, its name
    // and version and the value's fingerprint, the first run that recorded it, and what.
    let mut committed: BTreeMap<(bool, String, u32, String), (u64, String)> = BTreeMap::new();
    // Where each run settled waiting, run again ([`Given::waited`]).
    let mut waited: Vec<BTreeMap<String, Option<String>>> = Vec::new();
    for (i, (entry, line)) in entries.iter().enumerate() {
        if !entry.format.is_this_holons() {
            lefts.push(None);
            waited.push(BTreeMap::new());
            report.reruns.push((entry.seq, Rerun::Skipped(in_another_shape(entry))));
            continue;
        }
        let same_run = |e: &LogEntry| !entry.run_id.is_empty() && e.run_id == entry.run_id;
        // Its earlier parts: each line of its run before it, one in another record format among
        // them as this Holon reads it (their rounds answer this part's calls, the first names who
        // started the run, the last's events are held to this one's). Fine while format 1 is the
        // only one written: such a line is from before formats, which nothing promises to check
        // (owner, "Start at the launch"). How a part after a line of another format reads once
        // there is a second (as a state after one, OTHER_SHAPE_BEFORE, say) is the owner's.
        let earlier: Vec<&LogEntry> = entries[..i].iter().map(|(e, _)| e).filter(|e| same_run(e)).collect();
        let waited_before: BTreeMap<String, Option<String>> = entries[..i].iter().zip(&waited).filter(|((e, _), _)| same_run(e)).flat_map(|(_, w)| w.clone()).collect();
        let mut given = Given::default();
        let mut left = None;
        let came_to = match past_bounds(&entry.unit, &refs, &resolver) {
            Some(why) => Rerun::Differs(why),
            None => rerun(entry, &earlier, &waited_before, &texts, &holon_module::WithEngine::new(&resolver, holon_module::shared()), &marks, &mut given, &mut left),
        };
        lefts.push(left);
        waited.push(std::mem::take(&mut given.waited));
        // A leaf is a function of its inputs: what the log recorded for it here is what it
        // recorded for the same leaf and inputs in every other run, or one of the two isn't what
        // the leaf gave. Which one, only the secret could say; the later one is said to differ.
        let mut belied = None;
        for t in &given.taken {
            match taken.get(&t.of) {
                Some((first, outputs)) if *outputs != t.outputs => belied = belied.or(Some((t.leaf.clone(), *first))),
                Some(_) => {}
                None => {
                    taken.insert(t.of, (entry.seq, t.outputs.clone()));
                }
            }
        }
        let came_to = match (came_to, belied) {
            (Rerun::Differs(why), _) => Rerun::Differs(why),
            (_, Some((leaf, first))) => Rerun::Differs(format!("its record and run {first}'s record give different values for a {leaf} step fed the same inputs")),
            (came_to, None) => came_to,
        };
        // What it says of its secrets agrees with itself, and with the runs before it.
        let came_to = match (came_to, listed_secrets(entry, line, &mut committed)) {
            (Rerun::Differs(why), Some(also)) => Rerun::Differs(format!("{why}; {also}")),
            (Rerun::Differs(why), None) => Rerun::Differs(why),
            (_, Some(why)) => Rerun::Differs(why),
            (came_to, None) => came_to,
        };
        if !given.nodes.is_empty() {
            report.given.insert(entry.seq, given.nodes);
        }
        if given.id {
            report.ids_given.push(entry.seq);
        }
        if entry.rounds.iter().any(|r| !r.exchanges.is_empty()) {
            report.called_out.push(entry.seq);
        }
        report.reruns.push((entry.seq, came_to));
    }
    let events: Vec<crate::events::Event> = export.events.iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let given: Vec<(u64, u64)> = report.given_up.iter().map(|g| (g.from, g.to)).collect();
    // Of lines in another shape, only where they are: what their runs began from and left is read
    // by the Holon that wrote them.
    let other: Vec<(u64, u64)> = entries.iter().filter(|(e, _)| !e.format.is_this_holons()).map(|(e, _)| (e.seq, e.seq)).collect();
    let lefts: Vec<Option<Left>> = lefts.into_iter().zip(&entries).filter(|(_, (e, _))| e.format.is_this_holons()).map(|(l, _)| l).collect();
    let entries: std::borrow::Cow<[(LogEntry, &str)]> = match other.is_empty() {
        true => std::borrow::Cow::Borrowed(&entries),
        false => std::borrow::Cow::Owned(entries.iter().filter(|(e, _)| e.format.is_this_holons()).cloned().collect()),
    };
    report.states = check_states(&entries, &lefts, &events, &marks, &resolver, !report.trimmed, &given, &other);
    check_sends(&entries, &resolver, &marks, &mut report);
    report
}

/// Why the server could not have run `unit` (an entry's, hex), when it could not: it holds a
/// deployment's closure to the bounds `units::closure` checks before it runs one, so a unit past
/// them never ran there, and isn't evaluated here either. The evaluator recurses once or more for
/// each level a closure nests, so a record of units nested deeper than any the server runs could
/// otherwise exhaust this process's stack. Nor does it run a closure with a unit that doesn't
/// validate.
fn past_bounds(unit: &str, refs: &std::collections::BTreeMap<Hash, Vec<Hash>>, resolver: &MapResolver) -> Option<String> {
    use crate::units::{closure_depth, invalid, MAX_CLOSURE_DEPTH, MAX_CLOSURE_UNITS};
    let root = parse_hash(unit)?;
    // Counted as the server counts them: each unit present once; one missing is no unit.
    let mut seen = BTreeSet::new();
    let mut queue = vec![root];
    while let Some(h) = queue.pop() {
        let Some(children) = refs.get(&h) else { continue };
        if !seen.insert(h) {
            continue;
        }
        if seen.len() > MAX_CLOSURE_UNITS {
            return Some(format!("its record says the run ran a version of the flow made of more than {MAX_CLOSURE_UNITS} parts, more than the server runs"));
        }
        queue.extend(children.iter().copied());
    }
    if closure_depth(root, refs) > MAX_CLOSURE_DEPTH {
        return Some(format!("its record says the run ran a version of the flow whose parts nest more than {MAX_CLOSURE_DEPTH} levels deep, deeper than the server runs"));
    }
    seen.iter().find_map(|h| {
        Some(format!(
            "its record says the run ran a version of the flow with a part that fails the server's checks, and the server does not run such a version (part {} {})",
            to_hex(h),
            invalid(resolver.resolve(h)?, resolver)?
        ))
    })
}

/// What a request failed with before it left the host: it went nowhere.
const NOT_SENT: &[&str] = &["blocked_secret", "blocked_host", "blocked_scheme", "blocked_address", "blocked_channel", "revoked", "bad_url", "bad_header", "bad_request"];

/// Where the secrets went: each outbound request that carried a secret's value (the log marks it
/// in the request) went to a host its unit sends that secret to (core's `sent_secrets`, what the
/// approval showed). A request refused before it left went nowhere.
///
/// And where the tokens went: a token a call answered (`‹token:answer access_token #…›` in its
/// response) is what is answered to the secrets its request carried, or to those of a token it
/// carried; each request that carried it went to a host its unit sends what is answered to one of
/// them to (an `answer:` destination). A token whose request carried no secret's mark (one
/// computed from a secret, withheld) is held to every secret's.
fn check_sends(entries: &[(LogEntry, &str)], resolver: &impl holon_core::Resolver, marks: &Marks, report: &mut Report) {
    let mut sent_by_unit: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for (entry, _) in entries {
        // Each token this run got, and the secrets it was answered to.
        let mut answered: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for x in entry.rounds.iter().flat_map(|r| &r.exchanges) {
            let request = marks.read(&x.request, entry.escaped);
            let response = marks.read(&x.response, entry.escaped);
            let named = marks.secrets_in(&request);
            let tokens = marks.tokens_in(&request);
            let owners: BTreeSet<String> = named.iter().cloned().chain(tokens.iter().flat_map(|t| answered.get(t).cloned().unwrap_or_default())).collect();
            for token in marks.tokens_in(&response) {
                answered.entry(token).or_default().extend(owners.iter().cloned());
            }
            if named.is_empty() && tokens.is_empty() {
                continue;
            }
            if let Value::Record(r) = &response
                && let Some(Value::Text(error)) = r.get("error")
                && NOT_SENT.contains(&error.as_str())
            {
                continue;
            }
            let host = match &request {
                Value::Record(r) => match r.get("url") {
                    Some(Value::Text(url)) => outbound::authority_of(url).unwrap_or_default(),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            let sent = sent_by_unit
                .entry(entry.unit.clone())
                .or_insert_with(|| parse_hash(&entry.unit).and_then(|h| resolver.resolve(&h)).map(|u| holon_core::sent_secrets(u, resolver)).unwrap_or_default());
            if !named.is_empty() {
                report.secret_requests += 1;
            }
            for name in named {
                if !sent.get(&name).is_some_and(|hosts| hosts.contains(&host)) {
                    report.secrets_outside.push((entry.seq, name, host.clone()));
                }
            }
            if !tokens.is_empty() {
                report.token_requests += 1;
            }
            let shown = format!("{}{host}", holon_core::ANSWER);
            for token in tokens {
                let owners = answered.get(&token).filter(|o| !o.is_empty()).cloned().unwrap_or_else(|| sent.keys().cloned().collect());
                if !owners.iter().any(|name| sent.get(name).is_some_and(|to| to.contains(&shown))) {
                    let name = token.split(" #").next().unwrap_or(&token).to_string();
                    report.tokens_outside.push((entry.seq, name, host.clone()));
                }
            }
        }
    }
}

/// Whether a log entry is of a run the state follows from: a request no route took ran nothing,
/// and nor did a run turned away before it began (it read no state, and left none). A run that
/// panicked ran, but its entry keeps nothing of it (`firing::panicked`): no state it began from or
/// left.
fn ran(e: &LogEntry) -> bool {
    !e.run_id.is_empty() && !e.error.as_deref().is_some_and(|e| e.ends_with(firing::TURNED_AWAY) || firing::crashed(e))
}

/// When a run ran, to the millisecond, its commit included (`duration_ms` is taken as it returns).
fn span(e: &LogEntry) -> (u64, u64) {
    (e.at_ms, e.at_ms + e.duration_ms.max(0.0).ceil() as u64)
}

/// Whether an event puts a state in place: a deploy, a restore, a stop and run again. Not one
/// saying which state the server loaded after a crash (`Event::loaded`), which only the run that
/// began from that very state is taken after (`check_states`).
pub(crate) fn moves_state(ev: &crate::events::Event) -> bool {
    matches!(ev.kind.as_str(), "deploy" | "restore" | "lifecycle") && ev.loaded.is_none()
}

/// The runs whose lines the server couldn't write before `entry`'s, as it says: the first and the
/// last.
fn lost_before(entry: &LogEntry) -> Option<(u64, u64)> {
    entry.lost_since.filter(|from| *from < entry.seq).map(|from| (from, entry.seq - 1))
}

/// Whether two runs ran at once, give or take a millisecond.
fn beside(a: &LogEntry, b: &LogEntry) -> bool {
    let ((a0, a1), (b0, b1)) = (span(a), span(b));
    a0 <= b1 + 1 && b0 <= a1 + 1
}

/// Why a run with no run before it here isn't checked where it began, in an export that begins
/// after the log's first line: the runs before it would check it.
pub(crate) const NONE_BEFORE: &str = "where it began: the export begins after the deployment's first run and holds no run it could have begun after (the runs before it would check it)";

/// Why a run with no run before it here, in an export from the log's first line, isn't checked
/// where it began: its line says it began from a state, or after a commit, as no log's first run does.
pub(crate) const NOT_FROM_NOTHING: &str = "where it began: the export begins at the deployment's first run and holds no run it could have begun after, yet its record does not say it began from nothing (an empty state, after no commit)";

/// Whether `b`'s line says it began from nothing, as a log's first run does: an empty state, after
/// no commit (`after` 0, or none in a line written before commits were numbered).
fn began_from_nothing(b: &LogEntry) -> bool {
    b.state_before.is_empty() && b.commit.as_ref().and_then(|c| c.after).unwrap_or(0) == 0
}

/// Why a run after runs given up removing the deployment ([`Report::given_up`]) isn't checked where
/// it began.
pub(crate) const GIVEN_UP_BEFORE: &str = "where it began: runs since the run before it were given up when the deployment was removed, and may have left the state it began with";

/// Why a run that began from the state the server loaded after a crash isn't checked where it began.
pub(crate) const CUT_OFF: &str =
    "where it began: from the state the server loaded after a crash, which a run cut off between its commit and its record may have left (the flow's timeline says so)";

/// What a run a start named lost is said for what it left (`Event::lost`, persist.rs's
/// `lost_lines`): the state it committed isn't the one on disk. The owner's words, settled 2026-12-11.
pub(crate) const LOST_AT_START: &str = "what it left: the state it saved didn't reach the disk before the server stopped; the next start recorded this in the flow's timeline";

/// Why a run after one a start named lost, begun from the state on disk, isn't checked where it
/// began. The owner's words, settled 2026-12-11.
pub(crate) const AFTER_LOST: &str = "where it began: from the state on disk, after an earlier run whose saved state didn't reach the disk; the next start recorded this in the flow's timeline";

/// Whether each run's state follows from the one before (docs/L4s/history-L4.md §6): it began
/// from the state the run before it left, and left what its writes make of the state it began
/// with. States compare by their snapshot's hash (`restore::snapshot_hash`), made again from each
/// run's `state_before`; a collection by its root, not its items.
///
/// Runs of one deployment run side by side and commit in turn, each only if the cells it could
/// read are as it found them (firing.rs), and its line is written after its commit. So a run that
/// ran beside another may have begun from a state an earlier one left or began with, and may have
/// left cells it couldn't read as the other wrote them: of those, only the cells it wrote are
/// checked, in a state a later run began from. Two runs committing close together may even be
/// numbered the other way round: the run before a run is the one whose commit it began after, as
/// its entry says (`recorder::Commit`), wherever its line is; and whether another commit landed
/// while it ran is said by their numbers. One that began after a commit older than every one here
/// has no run before it here, as the first hasn't. A line without them is taken by its place and
/// its times.
///
/// A run with no run before it here began, in an export from the log's first line
/// (`from_the_first`), from nothing: an empty state, after no commit ([`began_from_nothing`]); one
/// whose line says otherwise, or in an export that begins later (a trimmed log, one run's), isn't
/// checked where it began ([`NOT_FROM_NOTHING`], [`NONE_BEFORE`]).
///
/// A run the server cut off between its commit and its line, crashing, isn't in the log either:
/// the server, started again from the state it left, says so as an event naming that state
/// (`Event::loaded`, persist.rs), and the run after it here, if it began from that very state, is
/// said unchecked ([`CUT_OFF`]). One that began from another, or after a stop that left its mark
/// (stopping.rs), as no event then says, is a break.
///
/// A run of an unrecorded handler isn't in the log, nor a lazy one's whose record a power loss lost:
/// where every cell that doesn't follow is one such a handler may write, it is said unchecked, as
/// its author chose, not a break. A cell no such handler writes, a handler whose units aren't all
/// here, or a run before it that couldn't be run again leaves it a break. Nor is a run whose line
/// the server couldn't write, which the line after it says: a run after the one before it here,
/// and after it, may have begun from what it left, and is said unchecked. Nor are runs given up
/// removing the deployment (`given_up`, [`Report::given_up`]): a run after them may have begun
/// from what they left.
#[allow(clippy::too_many_arguments)]
fn check_states(
    entries: &[(LogEntry, &str)],
    lefts: &[Option<Left>],
    events: &[crate::events::Event],
    marks: &Marks,
    resolver: &impl holon_core::Resolver,
    from_the_first: bool,
    given_up: &[(u64, u64)],
    other_shape: &[(u64, u64)],
) -> Option<States> {
    if !entries.iter().any(|(e, _)| e.state_after.is_some()) {
        return None;
    }
    let mut states = States::default();
    let mut light: BTreeMap<&str, Light> = BTreeMap::new();
    for (e, _) in entries {
        light.entry(e.unit.as_str()).or_insert_with(|| Light::of(&e.unit, resolver));
    }
    let light = |e: &LogEntry| &light[e.unit.as_str()];
    // Each run's state as it began: its snapshot's hash, and the state.
    let began: Vec<Option<(String, State)>> = entries
        .iter()
        .map(|(e, _)| {
            let values: BTreeMap<String, Value> = e.state_before.iter().map(|(k, v)| (k.clone(), marks.read(v, e.escaped))).collect();
            if values.values().any(|v| marks.carried(v)) {
                return None;
            }
            let state = State::from_values(values).ok()?;
            Some((restore::snapshot_hash(&state).ok()?, state))
        })
        .collect();
    let hash = |i: usize| began[i].as_ref().map(|(h, _)| h);
    let lost: Vec<(u64, u64)> = entries.iter().filter_map(|(e, _)| lost_before(e)).collect();
    // The lines a start named lost: their state isn't on disk (`Event::lost`).
    // By their commit, never their seq: a log that lost its tail gives a seq again to a new run.
    let named: BTreeSet<(String, u64)> = events.iter().flat_map(|ev| ev.lost.iter().map(|l| (l.cell.clone(), l.n))).collect();
    let named_lost = |e: &crate::recorder::LogEntry| crate::events::commit_key(e.commit.as_ref()).is_some_and(|k| named.contains(&k));
    for (i, (b, _)) in entries.iter().enumerate() {
        if !ran(b) {
            continue;
        }
        let others = || entries.iter().enumerate().filter(move |(a, (e, _))| *a != i && ran(e));
        // Whether another commit landed between its beginning and its own, as their numbers say.
        let landed_beside = b.commit.as_ref().and_then(|c| Some(c.n? > c.after? + 1));
        let side_by_side = landed_beside.unwrap_or_else(|| others().any(|(_, (a, _))| beside(a, b)));
        let first_part = entries[..i].iter().position(|(e, _)| e.run_id == b.run_id);
        let resumed = first_part.is_some() || !b.events.is_empty();

        // Where it began.
        match hash(i) {
            None => states.unchecked("where it began: the state it began with holds a stand-in for a secret or a token", b.seq),
            Some(h) if resumed => match first_part {
                Some(f) if hash(f) == Some(h) => states.began.push(b.seq),
                Some(f) => states.breaks.push((
                    b.seq,
                    format!("it is a later part of a run, which begins from the state the run's first part (run {}) began with, but its record says it began from another", entries[f].0.seq),
                )),
                None => states.unchecked(
                    "where it began: it is a later part of a run, which begins from the state the run's first part began with, and the export does not hold that first part",
                    b.seq,
                ),
            },
            // The run whose commit it began after left the state it began from.
            Some(h) if began_after(entries, b).is_some_and(|p| p.state_after.as_ref() == Some(h)) => states.began.push(b.seq),
            // And from no other: the commit it began after is read with the state it began from,
            // under the state's lock (firing.rs), so where that commit's run is here, it left the
            // state this one began from, unless a deploy, a restore, a stop or a load put one in
            // place between them, or a line between them is lost. Not a state a run beside it by
            // the clock left or began from: a run begun within a millisecond of the one before it
            // is beside it, and a line's start is the chain's say-so (R62).
            Some(_)
                if let Some(p) = began_after(entries, b)
                    && p.state_after.is_some()
                    && !events.iter().any(|ev| (moves_state(ev) || ev.loaded.is_some()) && p.seq < ev.run_seq && ev.run_seq <= b.seq)
                    && !lost.iter().chain(given_up).chain(other_shape).any(|(from, to)| p.seq < *to && *from < b.seq) =>
            {
                states.breaks.push((b.seq, format!("its record says it began after run {0}'s commit, but the state it says it began with is not the one run {0} left", p.seq)));
            }
            Some(h) => {
                // The run before it that committed: one that failed did only if it left a state.
                match entries[..i].iter().rposition(|(e, _)| ran(e) && (e.error.is_none() || e.state_after.is_some())) {
                    None if other_shape.iter().any(|(from, _)| *from < b.seq) => states.unchecked(OTHER_SHAPE_BEFORE, b.seq),
                    None if from_the_first && began_from_nothing(b) => states.fresh.push(b.seq),
                    None => states.unchecked(if from_the_first { NOT_FROM_NOTHING } else { NONE_BEFORE }, b.seq),
                    Some(pi) => match &entries[pi].0.state_after {
                        None => states.unchecked(
                            "where it began: the record of the run before it keeps no copy of the state that run left (its version held no state, or it changed nothing and its state could not be kept)",
                            b.seq,
                        ),
                        Some(left) if left == h => states.began.push(b.seq),
                        // A deploy, a restore or a stop between them put a state in place: a
                        // restore of a run's state, the one that run left (deploy.rs).
                        Some(_) if let Some(ev) = events.iter().rfind(|ev| moves_state(ev) && entries[pi].0.seq < ev.run_seq && ev.run_seq <= b.seq) => {
                            let from = ev.from.as_deref().and_then(|f| f.strip_prefix("run ")).and_then(|n| n.parse::<u64>().ok());
                            match from.and_then(|n| entries.iter().find(|(e, _)| e.seq == n)).and_then(|(e, _)| e.state_after.as_ref().map(|s| (e.seq, s))) {
                                Some((_, put)) if ev.kind == "restore" && put == h => {
                                    states.began.push(b.seq);
                                    states.restored.push(b.seq);
                                }
                                Some((n, _)) if ev.kind == "restore" => {
                                    states.breaks.push((b.seq, format!("the state its record says it began with is not the one the restore before it put back (the state run {n} left)")))
                                }
                                _ => states.unchecked(
                                    "where it began: since the run before it, a deploy, a stop, or a restore of a state the export does not hold put a state in place (the flow's timeline says which)",
                                    b.seq,
                                ),
                            }
                        }
                        Some(_) => {
                            let p = &entries[pi].0;
                            let ends = span(b).1 + 1;
                            let from_before =
                                beside(p, b) && others().any(|(a, (e, _))| e.at_ms <= ends && (e.state_after.as_ref() == Some(h) || hash(a) == Some(h)));
                            let from_beside = others().any(|(_, (e, _))| beside(e, b) && e.state_after.as_ref() == Some(h));
                            if from_before || from_beside {
                                states.began.push(b.seq);
                                states.beside.push(b.seq);
                            } else if other_shape.iter().any(|(from, to)| p.seq < *to && *from < b.seq) {
                                states.unchecked(OTHER_SHAPE_BEFORE, b.seq);
                            } else if before_the_first(entries, b) {
                                states.unchecked(if from_the_first { NOT_FROM_NOTHING } else { NONE_BEFORE }, b.seq);
                            } else if named_lost(p) && events.iter().any(|ev| ev.loaded.as_ref() == Some(h) && p.seq < ev.run_seq && ev.run_seq <= b.seq) {
                                states.unchecked(AFTER_LOST, b.seq);
                            } else if let Some(why) = began[i]
                                .as_ref()
                                .and_then(|(_, now)| moved(p, lefts[pi].as_ref(), now))
                                .and_then(|moved| lightly(&moved, light(p), light(b)))
                            {
                                states.unchecked(why, b.seq);
                            } else if lost.iter().any(|(from, to)| p.seq < *to && *from < b.seq) {
                                states.unchecked("where it began: a run since the run before it, whose record the server could not write, may have left the state it began with", b.seq);
                            } else if given_up.iter().any(|(from, to)| p.seq < *to && *from < b.seq) {
                                states.unchecked(GIVEN_UP_BEFORE, b.seq);
                            } else if events.iter().any(|ev| ev.loaded.as_ref() == Some(h) && p.seq < ev.run_seq && ev.run_seq <= b.seq) {
                                states.unchecked(CUT_OFF, b.seq);
                            } else {
                                states.breaks.push((b.seq, format!("the state its record says it began with is not the one the run before it (run {}) left, nor one a run beside it left", p.seq)));
                            }
                        }
                    },
                }
            }
        }

        // What it left. An unrecorded handler's runs may have written the cells it writes beside
        // it, as another run may any.
        if named_lost(b) {
            states.unchecked(LOST_AT_START, b.seq);
            continue;
        }
        let (Some(after), Some(left)) = (&b.state_after, &lefts[i]) else { continue };
        let unrecorded = &light(b).unrecorded;
        // Numbered, an unrecorded handler's commits are counted too.
        let (ran_beside, side_by_side) = (side_by_side, side_by_side || (landed_beside.is_none() && !unrecorded.is_empty()));
        // Its writes landed on the state the commit before its own left (each commit's state is
        // kept, then counted, the state's lock held: firing.rs). A resumed part's land on the
        // state as it is by then, as one's beside another run's do.
        let on_the_one_before = b.commit.as_ref().and_then(|c| state_at(entries, lefts, &began, &c.cell, c.n?.checked_sub(1)?));
        if left.collections.is_empty()
            && let Some(then) = on_the_one_before
            && (resumed || side_by_side)
        {
            match written_on(then, left) {
                Some(h) if &h == after => states.left.push(b.seq),
                _ => states.breaks.push((b.seq, "the state its record says it left is not what its writes, when run again, make of the state the commit before its own left".into())),
            }
            continue;
        }
        if resumed {
            states.unchecked(
                "what it left: it is a later part of a run, whose writes land on the state as it is by then, and the export does not hold the state the commit before its own left, or it wrote a collection",
                b.seq,
            );
            continue;
        }
        if !side_by_side && left.collections.is_empty() {
            match restore::snapshot_hash(&left.state) {
                Ok(h) if &h == after => states.left.push(b.seq),
                _ => states.breaks.push((b.seq, "the state its record says it left is not what its writes, when run again, make of the state it began with".into())),
            }
            continue;
        }
        // The state it left, as a run that began from it found it.
        let Some((_, then)) = began.iter().flatten().find(|(h, _)| h == after) else {
            states.unchecked(
                if ran_beside {
                    "what it left: it ran beside another run, and no run in the export began from the state it left"
                } else if side_by_side {
                    "what it left: an unrecorded handler that writes the state may have run beside it, and no run in the export began from the state it left"
                } else {
                    "what it left: it wrote a collection, and no run in the export began from the state it left"
                },
                b.seq,
            );
            continue;
        };
        let same = |k: &String| then.hash_of(k) == left.state.hash_of(k);
        let rest = || then.iter().chain(left.state.iter()).map(|(k, _)| k).filter(|k| !left.collections.contains(*k) && !unrecorded.contains(*k)).all(same);
        if !left.wrote.iter().all(same) {
            states.breaks.push((b.seq, "the state its record says it left does not hold what it writes when run again".into()));
        } else if !ran_beside && !rest() {
            states.breaks.push((b.seq, "the state its record says it left is not what its writes, when run again, make of the state it began with".into()));
        } else {
            states.left.push(b.seq);
        }
    }
    Some(states)
}

/// The state the commit numbered `k` of `cell` left (0: the one the server loaded), where this
/// log shows it whole: as a run that began after it found it, or as the run that made it left it
/// (its writes run again, or a run that began from it), by the hash its line names.
fn state_at<'a>(entries: &[(LogEntry, &str)], lefts: &'a [Option<Left>], began: &'a [Option<(String, State)>], cell: &str, k: u64) -> Option<&'a State> {
    let commit = |e: &LogEntry| e.commit.clone().filter(|c| c.cell == cell);
    let after_it = entries.iter().zip(began).find(|((e, _), _)| ran(e) && commit(e).is_some_and(|c| c.after == Some(k)));
    if let Some((_, Some((_, state)))) = after_it {
        return Some(state);
    }
    let (i, (made, _)) = entries.iter().enumerate().find(|(_, (e, _))| ran(e) && commit(e).is_some_and(|c| c.n == Some(k)))?;
    let kept = made.state_after.as_ref()?;
    began.iter().flatten().find(|(h, _)| h == kept).map(|(_, s)| s).or_else(|| {
        lefts[i].as_ref().filter(|l| l.collections.is_empty() && restore::snapshot_hash(&l.state).ok().as_ref() == Some(kept)).map(|l| &l.state)
    })
}

/// The hash of the state `left`'s writes make of `then`, as the commit writes them: every one, or
/// none if one can't be (firing.rs).
fn written_on(then: &State, left: &Left) -> Option<String> {
    let mut on = then.clone();
    for k in &left.wrote {
        let landed = match left.state.get(k) {
            Some(v) => on.insert(k.clone(), v.clone()).is_ok(),
            None => {
                on.remove(k);
                true
            }
        };
        if !landed {
            return restore::snapshot_hash(then).ok();
        }
    }
    restore::snapshot_hash(&on).ok()
}

/// The run whose commit `b` began after (`recorder::Commit`), wherever its line is; none for a
/// line without one, one that began from the state as the server loaded it or put it in place,
/// or after a run the log doesn't hold.
fn began_after<'a>(entries: &'a [(LogEntry, &str)], b: &LogEntry) -> Option<&'a LogEntry> {
    let c = b.commit.as_ref()?;
    let after = c.after?;
    entries.iter().map(|(e, _)| e).find(|e| ran(e) && e.commit.as_ref().is_some_and(|p| p.cell == c.cell && p.n == Some(after)))
}

/// Whether `b` began after a run's commit older than every one here, before the first of those
/// landed: the run that made it is before the first here, as in a log trimmed to its newest runs,
/// where runs beside each other began after commits whose lines are gone. Not one that began from
/// the state as the server loaded it (`after` 0), whose run before it may be here.
fn before_the_first(entries: &[(LogEntry, &str)], b: &LogEntry) -> bool {
    let Some(c) = &b.commit else { return false };
    let Some(after) = c.after.filter(|a| *a > 0) else { return false };
    let numbered = entries.iter().map(|(e, _)| e).filter(|e| ran(e)).filter_map(|e| Some((e.commit.as_ref().filter(|d| d.cell == c.cell)?.n?, e)));
    numbered.min_by_key(|(n, _)| *n).is_some_and(|(n, first)| after < n && b.at_ms <= span(first).1 + 1)
}

/// The cells a run began with otherwise than the run before it (`p`) left them: as its writes made
/// of the state it began with, run again (`left`). A collection it wrote, whose root only its trie
/// gives, is taken as it is now if that makes the state `p` says it left; if not, it moved.
/// `None`: `p` couldn't be run again, so what it left isn't known.
fn moved(p: &LogEntry, left: Option<&Left>, now: &State) -> Option<BTreeSet<String>> {
    let left = left?;
    let keys = || left.state.iter().chain(now.iter()).map(|(k, _)| k);
    let mut moved: BTreeSet<String> = keys().filter(|k| !left.collections.contains(*k) && left.state.hash_of(k) != now.hash_of(k)).cloned().collect();
    let mut guess = left.state.clone();
    for k in &left.collections {
        match now.get(k) {
            Some(v) => guess.insert(k.clone(), v.clone()).ok()?,
            None => drop(guess.remove(k)),
        }
    }
    if restore::snapshot_hash(&guess).ok() != p.state_after {
        moved.extend(left.collections.iter().cloned());
    }
    Some(moved)
}

/// Why the cells that `moved` between two runs (of `p`'s version, then `b`'s) are left unchecked:
/// each is one a handler whose runs the log doesn't hold may write, an unrecorded one, or a lazy
/// one, whose last second of records, or of the state it saved, a crash may have lost (nothing
/// in the log says one came between them, or a start said its state was lost). `None`: one isn't, which is a break.
fn lightly(moved: &BTreeSet<String>, p: &Light, b: &Light) -> Option<&'static str> {
    let unrecorded = |k: &String| p.unrecorded.contains(k) || b.unrecorded.contains(k);
    let lazy = |k: &String| p.lazy.contains(k) || b.lazy.contains(k);
    if moved.is_empty() || !moved.iter().all(|k| unrecorded(k) || lazy(k)) {
        None
    } else if moved.iter().all(unrecorded) {
        Some("where it began: the state's keys that changed since the run before it are all written by unrecorded handlers, one of which may have run in between")
    } else {
        Some("where it began: the state's keys that changed since the run before it are all written by lazy or unrecorded handlers, and a lazy one may have run in between, its record or saved state lost to a crash")
    }
}

/// The cells a version's (its unit, hex) handlers whose runs the log may not hold may write: its
/// unrecorded handlers', and its lazy ones' (a collection's by its key in the state). A handler
/// whose units aren't all here may write any, so it gives none: what moved stays a break.
#[derive(Default)]
struct Light {
    unrecorded: BTreeSet<String>,
    lazy: BTreeSet<String>,
}

impl Light {
    fn of(unit: &str, resolver: &impl holon_core::Resolver) -> Light {
        let mut light = Light::default();
        let Some(server) = parse_hash(unit).and_then(|h| resolver.resolve(&h)).and_then(|u| read_server(u, resolver).ok()) else { return light };
        for (_, level, handler) in server.handlers() {
            let cells = match level {
                holon_core::LogLevel::Unrecorded => &mut light.unrecorded,
                holon_core::LogLevel::Lazy => &mut light.lazy,
                holon_core::LogLevel::Strict => continue,
            };
            let Some(unit) = resolver.resolve(&handler).filter(|u| whole(u, resolver)) else { continue };
            cells.extend(capabilities(unit, resolver).iter().filter_map(|c| match c {
                Capability::StateWrite(key) => Some(key),
                Capability::CollectionWrite(name) => Some(collections::cell_key(&name)),
                _ => None,
            }));
        }
        light
    }
}

/// Whether every unit `unit` references is here, and every one those reference.
fn whole(unit: &holon_core::Unit, resolver: &impl holon_core::Resolver) -> bool {
    let (mut seen, mut stack) = (BTreeSet::new(), vec![unit]);
    while let Some(unit) = stack.pop() {
        for h in holon_core::child_refs(unit) {
            if seen.insert(h) {
                match resolver.resolve(&h) {
                    Some(child) => stack.push(child),
                    None => return false,
                }
            }
        }
    }
    true
}

/// The events' chain: unbroken from the first (nothing before it, as they are kept for good) to
/// the head the export names.
fn check_events(export: &Export, witnessed: Option<&str>, report: &mut Report) {
    let mut head = String::new();
    // The seq the next event has, unless the server says it lost those before it.
    let mut next = 0;
    for (i, line) in export.events.iter().enumerate() {
        let Ok(event) = serde_json::from_str::<crate::events::Event>(line) else {
            report.bad_event_lines.push(i + 1);
            continue;
        };
        if event.prev != head {
            report.event_breaks.push(event.seq);
        }
        // Events the server couldn't write, which the next it wrote says (`Event::lost_since`):
        // not a break. Events missing that no line says were lost were removed, the lines after
        // them chained again.
        let said = event.lost_since.filter(|from| *from < event.seq);
        if let Some(from) = said {
            report.events_lost.push((from, event.seq - 1));
        }
        if event.seq > next && said.is_none_or(|from| from > next) {
            report.event_gaps.push((next, event.seq - 1));
        }
        next = event.seq + 1;
        head = line_hash(line);
        if witnessed == Some(head.as_str()) {
            report.witnessed_event = Some(event.seq);
        }
        report.events += 1;
    }
    report.events_head_matches = head == export.events_head;
}

/// Where the text of a file a run read comes from when its log entry keeps only the hash: the
/// export's blobs, or the files given with `--files`; its bytes, for a file read as bytes.
struct Texts<'a> {
    blobs: &'a BTreeMap<String, String>,
    blob_bytes: &'a BTreeMap<String, String>,
    files: &'a BTreeMap<String, PathBuf>,
}

/// Whether a read asks for a whole file (`{folder, read}`), as text or as bytes: not a part of
/// one, a listing or a handle.
fn reads_a_file(request: &SValue) -> bool {
    matches!(request.clone().into_core(), Value::Record(r) if r.contains_key("folder") && r.contains_key("read"))
}

/// Whether a logged read asked for its file's bytes (`folders::reads_bytes`).
fn reads_bytes(request: &SValue) -> bool {
    matches!(request, SValue::Record(pairs) if pairs.iter().any(|(k, v)| k == "bytes" && *v == SValue::Boolean(true)))
}

impl Texts<'_> {
    /// `entry` with its request's body put back, when its entry keeps it by hash
    /// (`LogEntry::body`): from the export's texts, checked against its hash. None: it keeps its
    /// own. `Err`: the export doesn't hold it, or holds another text under its name.
    fn with_body(&self, entry: &LogEntry) -> Result<Option<LogEntry>, Rerun> {
        let Some(body) = &entry.body else { return Ok(None) };
        let Some(text) = body.blob.as_ref().and_then(|b| self.blobs.get(b)) else {
            return Err(Rerun::Skipped(format!(
                "it was sent a request body of {} bytes, of which the export holds only the fingerprint (the server could not keep it, or the export left it out)",
                body.size
            )));
        };
        if blake3::hash(text.as_bytes()).to_hex().as_str() != body.hash {
            return Err(Rerun::Differs("the text kept for the request's body is not the body the run was sent".into()));
        }
        let mut filled = entry.clone();
        filled.put_body(text);
        Ok(Some(filled))
    }

    /// The text a logged file read answered: the entry's own, or found by its blob or its hash.
    /// `Err`: none here (what the run read), or a blob that isn't the file it says.
    /// `marks`, `escaped`: an answer the entry holds is read as the run had it (`Marks::read`).
    fn answer(&self, read: &recorder::LoggedRead, marks: &Marks, escaped: bool) -> Result<Option<Value>, Rerun> {
        let Some(file) = &read.file else {
            // The server keeps the hash and size of every whole file a run read (folders.rs).
            if read.answer.is_some() && reads_a_file(&read.request) {
                return Err(Rerun::Differs(format!("its record keeps no fingerprint or size for {}, which the run read", what(read))));
            }
            return Ok(read.answer.as_ref().map(|a| marks.read(a, escaped)));
        };
        if let Some(range) = &file.range {
            return self.range(read, file, range);
        }
        if let Some(answer) = &read.answer {
            let answer = marks.read(answer, escaped);
            // Kept in the line as the run had it (no mark in it): it is the file the line names.
            let bytes = match &answer {
                Value::Text(t) => Some(t.as_bytes()),
                Value::Bytes(b) => Some(b.as_slice()),
                _ => None,
            };
            if let Some(bytes) = bytes.filter(|_| !marks.carried(&answer))
                && (blake3::hash(bytes).to_hex().as_str() != file.hash || bytes.len() as u64 != file.size)
            {
                return Err(Rerun::Differs(format!("the text its record keeps for {} does not match the fingerprint and size the record gives for that file", what(read))));
            }
            return Ok(Some(answer));
        }
        let what = || what(read);
        if reads_bytes(&read.request) {
            return self.bytes(file, &what());
        }
        if let Some(text) = file.blob.as_ref().and_then(|b| self.blobs.get(b)) {
            if blake3::hash(text.as_bytes()).to_hex().as_str() != file.hash || text.len() as u64 != file.size {
                return Err(Rerun::Differs(format!("the text the export keeps for {} does not match the fingerprint and size its record gives for that file", what())));
            }
            return Ok(Some(Value::Text(text.clone())));
        }
        match self.files.get(&file.hash) {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => Ok(Some(Value::Text(text))),
                Err(e) => Err(Rerun::Skipped(format!("it read {}, and the matching file in the --files folder ({}) cannot be read as text: {e}", what(), path.display()))),
            },
            None => Err(Rerun::Skipped(format!(
                "it read {}, whose text the export does not hold, because its folder keeps only fingerprints (--keep hash), the server no longer keeps the text, or the export left it out: give it with --files",
                what()
            ))),
        }
    }

    /// The answer of a read of a file's bytes its entry doesn't hold: from the export's bytes or a
    /// file given with `--files`, checked against the file's hash.
    fn bytes(&self, file: &recorder::LoggedFile, what: &str) -> Result<Option<Value>, Rerun> {
        if let Some(kept) = file.blob.as_ref().and_then(|b| self.blob_bytes.get(b)) {
            let bytes = holon_core::text_bytes(kept, "base64").ok_or_else(|| Rerun::Differs(format!("the bytes kept for {what} cannot be read (they are not base64)")))?;
            if blake3::hash(&bytes).to_hex().as_str() != file.hash || bytes.len() as u64 != file.size {
                return Err(Rerun::Differs(format!("the bytes the export keeps for {what} do not match the fingerprint and size its record gives for that file")));
            }
            return Ok(Some(Value::Bytes(bytes)));
        }
        match self.files.get(&file.hash) {
            Some(path) => std::fs::read(path).map(|b| Some(Value::Bytes(b))).map_err(|e| Rerun::Skipped(format!("it read the bytes of {what}, and the matching file in the --files folder ({}) cannot be read: {e}", path.display()))),
            None => Err(Rerun::Skipped(format!(
                "it read the bytes of {what}, which the export does not hold, because its folder keeps only fingerprints (--keep hash), the server no longer keeps them, or the export left them out: give it with --files"
            ))),
        }
    }

    /// The answer of a read of part of a file: its text from the entry, the export's blobs or a
    /// file given with `--files`; proved part of the file it says by its hashes (ranges.rs), or
    /// taken from the file whole. `Err`: none here, or bytes that aren't that file's.
    fn range(&self, read: &recorder::LoggedRead, file: &recorder::LoggedFile, range: &recorder::LoggedRange) -> Result<Option<Value>, Rerun> {
        let lines = matches!(read.request.clone().into_core(), Value::Record(r) if r.contains_key("lines"));
        let kept = range.text.clone().or_else(|| file.blob.as_ref().and_then(|b| self.blobs.get(b)).cloned());
        if let Some(text) = kept {
            let proof: Option<Vec<[u8; 32]>> = range.proof.iter().map(|h| blake3::Hash::from_hex(h).ok().map(|h| *h.as_bytes())).collect();
            let (Some(before), Some(after), Some(proof)) = (ranges::unhex(&range.before), ranges::unhex(&range.after), proof) else {
                return Err(Rerun::Differs(format!("the proof its record keeps for the part of {} it read cannot be read (it is not hex)", what(read))));
            };
            let bytes = [before.as_slice(), text.as_bytes(), after.as_slice()].concat();
            let a = range.start.checked_sub(before.len() as u64);
            let fits = range.end.checked_sub(range.start) == Some(text.len() as u64)
                && a.and_then(|a| ranges::root_of(file.size, a, &bytes, &proof)).is_some_and(|h| h.to_hex().as_str() == file.hash);
            if !fits {
                return Err(Rerun::Differs(format!("bytes {} to {} kept for {} are not part of the file the run read", range.start, range.end, what(read))));
            }
            return Ok(Some(folders::range_answer(lines, &text)));
        }
        let Some(path) = self.files.get(&file.hash) else {
            return Err(Rerun::Skipped(format!(
                "it read part of {}, whose text the export does not hold, because its folder keeps only fingerprints (--keep hash), the server no longer keeps the text, or the export left it out: give the file with --files",
                what(read)
            )));
        };
        let mut part = vec![0u8; range.end.saturating_sub(range.start) as usize];
        let got = std::fs::File::open(path).and_then(|mut f| {
            use std::io::{Read, Seek};
            f.seek(std::io::SeekFrom::Start(range.start))?;
            f.read_exact(&mut part)
        });
        match got.map(|_| String::from_utf8(part)) {
            Ok(Ok(text)) => Ok(Some(folders::range_answer(lines, &text))),
            _ => Err(Rerun::Skipped(format!("it read part of {}, and that part of the matching file in the --files folder ({}) cannot be read as text", what(read), path.display()))),
        }
    }
}

/// The file a logged read read, as `folder/name`.
fn what(read: &recorder::LoggedRead) -> String {
    let Value::Record(r) = read.request.clone().into_core() else { return "?".into() };
    let name = |v: Option<&Value>| match v {
        Some(Value::Text(t)) => Some(t.clone()),
        Some(Value::Record(q)) => match q.get("name") {
            Some(Value::Text(t)) => Some(t.clone()),
            _ => None,
        },
        _ => None,
    };
    let folder = name(r.get("folder")).unwrap_or_else(|| "?".into());
    let file = name(r.get("read")).or_else(|| name(r.get("lines"))).or_else(|| name(r.get("slice"))).unwrap_or_else(|| "?".into());
    format!("{folder}/{file}")
}

/// The handler a run of `kind` labelled `label` ran in `server`, and whether it is given what the
/// run was sent (a request, an action's input, a WebSocket block's record) or finds its start
/// among what it sourced (a clock's tick, a new file, a mail, a feed's event, a queue's message);
/// or, when `server` has none, what it would be, as a person names it. A resumed run's later part
/// is its first part's handler's, of whichever kind its label names. The one place a run's kind is
/// read for its handler, so `holon verify` and a replay run each kind again alike.
pub(crate) fn handler_of(server: &Server, kind: &str, label: &str) -> Result<(Hash, bool), &'static str> {
    if kind == "resume" {
        let started = ["request", "websocket", "tick", "file", "mail", "feed", "queue", "trigger"];
        return started.into_iter().find_map(|kind| handler_of(server, kind, label).ok()).ok_or("handler");
    }
    let found = match kind {
        "tick" => server.clocks.iter().find(|c| c.label == label).map(|c| c.handler),
        "file" => server.files.iter().find(|f| f.label == label).map(|f| f.handler),
        "mail" => server.mails.iter().find(|m| m.label == label).map(|m| m.handler),
        "feed" => server.feeds.iter().find(|f| f.label == label).map(|f| f.handler),
        "queue" => server.queues.iter().find(|q| q.label == label).map(|q| q.handler),
        "websocket" => server.websockets.iter().flat_map(|w| w.blocks()).find(|b| b.label == label).map(|b| b.handler),
        "trigger" => server.actions.iter().find(|a| a.label == label).map(|a| a.handler),
        "request" => server.routes.iter().find(|r| format!("{} {}", r.method, r.path) == label).map(|r| r.endpoint),
        _ => return Err("handler of its kind"),
    };
    let (what, sent) = match kind {
        "tick" => ("clock", false),
        "file" => ("file handler", false),
        "mail" => ("mail handler", false),
        "feed" => ("feed handler", false),
        "queue" => ("queue handler", false),
        "websocket" => ("WebSocket block", true),
        "trigger" => ("action", true),
        _ => ("route", true),
    };
    found.map(|handler| (handler, sent)).ok_or(what)
}

/// Run `entry` again from what it records (and what the earlier parts of the same run, `earlier`,
/// record: a resumed run's outbound answers and reads), and compare. `given` is set to what the
/// log's record stood in for: nodes (`Asserting`), and the run id.
#[allow(clippy::too_many_arguments)]
fn rerun(
    entry: &LogEntry,
    earlier: &[&LogEntry],
    waited: &BTreeMap<String, Option<String>>,
    texts: &Texts,
    resolver: &impl holon_core::Resolver,
    marks: &Marks,
    given: &mut Given,
    left: &mut Option<Left>,
) -> Rerun {
    if entry.run_id.is_empty() {
        return nothing_ran(entry, "no route took the request");
    }
    let filled = match texts.with_body(entry) {
        Ok(filled) => filled,
        Err(why) => return why,
    };
    let entry = filled.as_ref().unwrap_or(entry);
    match &entry.error {
        Some(e) if e.ends_with(firing::TURNED_AWAY) => return nothing_ran(entry, "the run was turned away before it began: it waited too long for its turn to run"),
        // As the server writes it (`firing::panicked`): nothing it did is in it, so nothing is
        // checked, and one that says it did something is no such entry.
        Some(e) if firing::crashed(e) && did_something(entry) => {
            return Rerun::Differs("its record says the run crashed, and yet says it did something".into());
        }
        Some(e) if firing::crashed(e) => return Rerun::Skipped(format!("it crashed, and the record keeps nothing done before the crash (the record's error: {e})")),
        _ => {}
    }
    let Some(deployment) = parse_hash(&entry.unit) else {
        return Rerun::Differs("its record does not name the version of the flow that ran".into());
    };
    let Some(deployed) = resolver.resolve(&deployment) else {
        return Rerun::Differs(format!("the version of the flow that ran ({}) is not in the export", holon_author::first_chars(&entry.unit, 12)));
    };

    // What it ran: the handler its kind and label name (`handler_of`), with what was sent, or
    // finding its start among the sourced values; with no label, the whole unit.
    let (root, inputs) = match &entry.route {
        Some(label) => {
            let Ok(server) = read_server(deployed, resolver) else {
                return Rerun::Differs("its record names a handler, but the version that ran has no handlers".into());
            };
            let (handler, sent) = match handler_of(&server, &entry.kind, label) {
                Ok(found) => found,
                Err(what) => return Rerun::Differs(format!("the version that ran has no {what} {label:?}")),
            };
            let Some(root) = resolver.resolve(&handler) else {
                return Rerun::Differs(format!("the handler of {label:?} is not in the export"));
            };
            (root, if sent { vec![entry.request.as_ref().map(|r| marks.read(r, entry.escaped))] } else { Vec::new() })
        }
        None => (deployed, Vec::new()),
    };

    let mut extra = Vec::new();
    for (name, value) in &entry.sourced {
        let Some(cap) = durable::capability_named(name) else {
            return Rerun::Skipped(format!("it read a value of a kind this Holon does not know ({name}), so Holon cannot give it again"));
        };
        extra.push((cap, marks.read(value, entry.escaped)));
    }
    let values: BTreeMap<String, Value> = entry.state_before.iter().map(|(k, v)| (k.clone(), marks.read(v, entry.escaped))).collect();
    let Ok(state) = State::from_values(values) else {
        return Rerun::Differs("the state its record says the run began with is not something a flow's state can hold".into());
    };

    // A secret stands in as its placeholder (a token too: `Logged::token`), as the marks the log
    // wrote do (`Marks`). A node that only passes one along computes the same; one that computes
    // with it can't be computed again, and what the log kept for it stands in (`Asserting`).
    let caps = capabilities(root, resolver);
    // With the version and fingerprint the run was given (an entry from before names none).
    let mut placeholders = Vec::new();
    for cap in caps.iter() {
        if let Capability::SecretRead(name) = cap {
            let shown = entry.secrets.get(&name).map_or(name.clone(), |shown| format!("{name} {shown}"));
            placeholders.push((Capability::SecretRead(name.clone()), Value::Text(marks.of("secret", &shown))));
        }
    }
    // Lent to its reads as they are (`run_rounds`): what it read from the world, read back from
    // the log, must be data, as its state is (`State` holds nothing else).
    let sourced: Vec<(Capability, &Value)> = state
        .iter()
        .map(|(k, v)| (Capability::StateRead(k.clone()), v))
        .chain(extra.iter().filter(|(_, v)| holon_host::is_storable(v)).chain(&placeholders).map(|(cap, value)| (cap.clone(), value)))
        .collect();

    let mut differs: Vec<String> = Vec::new();
    let nonce = bytes_of(&entry.nonce).and_then(|b| <[u8; 16]>::try_from(b).ok());
    // A run's id hashes what started it as its record writes it (`firing::run_id_of`, R80), so
    // it is made again from the record's own values as they are, marks and all. A run whose
    // record marks in what started it a value found only as it went (a token, a guarded value a
    // call answered or a row held, a value computed from a secret: `data::start_marks`) hashed
    // that value as it was, which the log never holds: its id can't be made again, and the log's
    // stands, as what the log kept stands in for a node fed one. Only a mark the log wrote
    // counts: a look-alike a caller sent is computed with, and an id that isn't made again from
    // a record without one is not the run's.
    let written = |v: &crate::wire::SValue| v.clone().into_core();
    let id_inputs: Vec<Option<Value>> = inputs.iter().map(|_| entry.request.as_ref().map(written)).collect();
    let id_extra: Vec<(Capability, Value)> = entry.sourced.iter().zip(&extra).map(|((_, v), (cap, _))| (cap.clone(), written(v))).collect();
    let id_state = State::from_values(entry.state_before.iter().map(|(k, v)| (k.clone(), written(v))).collect()).ok();
    let made = nonce.is_some_and(|nonce| {
        let id = |state: Option<&State>| to_hex(&run_id_of(deployment, &id_inputs, state, &id_extra, &nonce, None));
        id_state.as_ref().is_some_and(|s| id(Some(s)) == entry.run_id) || (state.is_empty() && id(None) == entry.run_id)
    });
    // The log's id stands only where a mark in what started the run is one the start couldn't have
    // written (`data::start_marks`), so the id hashed what it stood for as it was: a token's, a
    // value computed from a secret's, a guarded value the run met first in a call's answer or a
    // row and the record then marked where else it stood. The start writes a secret's mark wherever
    // its value is, and a guarded key's where it finds it by that key (`data::keyed_at_start`, run
    // here on the record): a record whose marks are all such makes its id again, or the id isn't
    // the run's.
    let (taint, never_keep) = read_server(deployed, resolver).map(|s| (s.taint, s.never_keep)).unwrap_or_default();
    let started: Vec<&Value> = inputs.iter().flatten().chain(state.iter().map(|(_, v)| v)).chain(extra.iter().map(|(_, v)| v)).collect();
    // Counted a place each: a guarded key's mark names its key, not its value, so the same mark
    // outside a value under a guarded key may stand for one met as the run went.
    let mut everywhere = BTreeMap::new();
    started.iter().for_each(|v| marks.count_in_value(v, &mut everywhere));
    let mut keyed = BTreeMap::new();
    data::keyed_at_start(&taint, &never_keep, started.iter().copied()).iter().for_each(|s| marks.count_in(s, &mut keyed));
    let at_start = |placeholder: &str, places: usize| {
        let stands_for = placeholder.strip_prefix(marks.start.as_str()).unwrap_or(placeholder);
        let stands_for = stands_for.strip_prefix("respelled:").unwrap_or(stands_for);
        let by_key = stands_for.starts_with("taint:") || stands_for.starts_with(Marks::NEVER_KEPT);
        stands_for.starts_with("secret:") || (by_key && keyed.get(placeholder).is_some_and(|under_key| *under_key >= places))
    };
    given.id = !made && everywhere.iter().any(|(p, places)| !at_start(p, *places));
    let id_matches = made || given.id;
    if !id_matches {
        differs.push("the run's id in its record is not the one made from what started it".into());
    }

    // Its outbound requests are answered from the record, never sent again: the earlier parts' as
    // answered before it began, as the server answers them (and, for a run that ran again, its
    // earlier tries': `firing.rs`, a retry sends nothing twice); its own as it sends them, so it
    // takes its steps in the rounds it took them (each round's steps are in its timeline).
    let own: Vec<Round> = entry.rounds.iter().map(|r| round_of(r, marks, entry.escaped)).collect();
    // Its last try's rounds, the newest: as many as the rounds after the first its steps say.
    let last_try = match entry.retries {
        0 => own.len(),
        _ => entry.timeline.iter().map(|t| t.round as usize).max().unwrap_or(0).min(own.len()),
    };
    let (tried, sent) = own.split_at(own.len() - last_try);
    let prior: Vec<Round> = earlier.iter().flat_map(|e| e.rounds.iter().map(|r| round_of(r, marks, e.escaped))).chain(tried.iter().cloned()).collect();
    let network = Answering::new(sent.iter().flat_map(|r| &r.exchanges).map(|x| (x.path.clone(), x.request.clone(), x.response.clone())).collect());
    // Its reads, its own first: a resumed part reads again what it shares (files, databases), and
    // its last part's answers are the ones it finished with.
    let mut reads: Vec<LoggedRead> = Vec::new();
    // The texts of the files it read that the log keeps by their hash, as a node carries them.
    let mut kept: Vec<String> = Vec::new();
    let own = entry.reads.iter().map(|r| (r, entry.escaped));
    for (read, escaped) in own.chain(earlier.iter().rev().flat_map(|e| e.reads.iter().map(|r| (r, e.escaped)))) {
        // One the host couldn't do fails again as it did, by its kind (S2 step 4).
        if let Some(failed) = &read.failed {
            reads.push((read.path.clone(), marks.read(&read.request, escaped), Err(failed.kind.clone())));
            continue;
        }
        let answer = match texts.answer(read, marks, escaped) {
            Ok(answer) => answer,
            Err(not) => return not,
        };
        if read.file.is_some() && read.answer.is_none() {
            kept.extend(answer.as_ref().and_then(carried_text));
        }
        reads.push((read.path.clone(), marks.read(&read.request, escaped), Ok(answer)));
    }
    // Where its line says a key it claimed was held by another run past its wait: run again, that
    // claim finds it so, and the run fails there, as the server's did.
    let busy = busy_at(entry);
    let mut waits = Logged {
        reads,
        asked: vec![false; entry.reads.len()],
        events: entry.events.iter().map(|(k, v)| (k.clone(), marks.read(v, entry.escaped))).collect(),
        reached: BTreeMap::new(),
        marks: marks.clone(),
        unrecorded: false,
        busy: busy.clone(),
        claims: 0,
    };
    let limits = rerun_limits();
    // Where its line says each of its limits ran out (`stopped`): run again, it stops there, each
    // limit counted by none of this build's steps, fuel, bytes or time (owner 2026-12-26, "Yes,
    // in stage 3"). A line that says none is run to its end.
    let mut stops = Vec::new();
    for stop in &entry.stopped {
        match stop.to_host() {
            Ok(stop) => stops.push(stop),
            Err(why) => return Rerun::Differs(format!("where its record says a limit stopped the run cannot be read ({why})")),
        }
    }
    let mut host = RecordingHost::new();
    // What may be computed from a secret it was given, by the walk the server withholds and
    // marks it by (`firing::without_secret_derived`, `FiredRun::withholds_output`,
    // `secrets::born`), of the same unit: which steps the check takes from the log, and which
    // it computes again on its marks (`SecretFed::taken`).
    let given_one = entry.secrets.keys().any(|name| caps.iter().any(|c| matches!(c, Capability::SecretRead(s) if s == *name)));
    let fed = if given_one { taint::SecretFed::of(root, resolver) } else { taint::SecretFed::default() };
    let mut observer = Asserting::from_timeline(&entry.timeline, marks, entry.escaped, fed.clone());
    // Its earlier tries hold back a call they don't answer from a node they called out from, as
    // the server's did (R115): a run that failed so fails so again. A retry's earlier parts
    // (before a wait) hold back theirs too (firing.rs).
    let held_by: &[Round] = if entry.retries > 0 { &prior } else { tried };
    let outcome = holon_host::run_rounds_stopping(root, &inputs, &sourced, resolver, &mut host, &network, &limits, &mut observer, &mut waits, &prior, held_by, marks, &stops);
    // A node computed on its placeholders gives what the run gave, written with them; the log
    // recording other for it is a record that isn't the run's.
    if observer.belied {
        differs.push("a step that only passes on or compares a hidden secret gives, when run again, something other than its record says".into());
    }
    // What is taken from the log can't be computed, but it can be what its leaf never gives.
    if observer.misshapen {
        differs.push("its record says a step gave a kind of value that step can never give".into());
    }
    // Each call its line records was made: by the node at its path, with that very request.
    if network.unasked() {
        differs.push("its record lists a call that the run does not make when run again".into());
    }
    // And each read: the server records one once, however often the run asks it (`RunWaits`).
    if waits.unasked() {
        differs.push("its record lists a read that the run does not make when run again".into());
    }
    if waits.unrecorded {
        differs.push("the run makes a read when run again that its record does not list".into());
    }
    given.taken = observer.taken.values().cloned().collect();
    // Each node stood in for, its secrets as the run's entry shows them (their version and
    // fingerprint), as a request that carried one is said (`check_sends`).
    given.nodes = observer
        .stood_in
        .values()
        .map(|stood| Stood {
            secrets: stood.secrets.iter().map(|name| entry.secrets.get(name).map_or(name.clone(), |shown| format!("{name} {shown}"))).collect(),
            ..stood.clone()
        })
        .collect();
    // What holds a value its flow never keeps, under its key, is refused where it runs
    // (never_keep.rs), and so here: its mark stands where the value stood. A log line too. Each
    // is noted as the server notes it (skipped.rs), to hold the line's notes to.
    let mut noted: Vec<(Capability, &'static str)> = Vec::new();
    host.performed.retain(|(c, p)| {
        let kept = crate::never_keep::refused(c, p, &never_keep).is_none();
        if !kept {
            noted.push((c.clone(), skipped::NEVER_KEPT));
        }
        kept
    });
    for (level, line) in &host.logs {
        let log = Capability::Log(level.clone());
        if crate::never_keep::refused(&log, line, &never_keep).is_some() {
            noted.push((log, skipped::NEVER_KEPT));
        }
    }
    // A write of a secret's value is refused where it runs (firing.rs), and run again here with
    // its placeholder it can't be told from one that was performed (a file's text, logged by
    // hash, differs too): the run isn't checked.
    let keeps = |c: &holon_core::Capability| {
        use holon_core::Capability::*;
        matches!(c, StateWrite(_) | CollectionWrite(_) | DbWrite(_) | ChannelSend(_) | MailSend(_) | QueueSend(_) | FileWrite(_))
    };
    // A write of what is computed from a secret is refused there by where it came from, whatever
    // its value (`SecretFed::derives_effect`), after one of a never-kept value and before one of
    // what a reply sent back, as the server says it: noted here, in that order. One whose value
    // the record writes as a mark has the run not checked (below); the rest are taken out there.
    noted.extend(host.performed.iter().filter(|(c, _)| keeps(c) && fed.derives_effect(c)).map(|(c, _)| (c.clone(), skipped::DERIVED)));
    // A write of what the run read out of a reply that sent a secret back is refused where it runs
    // too (`firing::Echoed`, R70), by where it came from and what kind of value each step gave,
    // which run again says as well as the run did: the calls whose recorded reply holds a
    // secret's mark, the trail from them, and the steps that gave only a number, a true or false
    // or a short text (a mark stands for a text no shorter than a part, so a step is as long
    // here as it was there). So what the server refused is refused here, and the rest compared
    // as any run's: a line changed to drop a write that landed, or to add one that was refused,
    // differs. But where a step on the way can't be told long from short (its outputs withheld,
    // or written as a mark that may stand for a short text; a node that couldn't be computed):
    // then a write the line doesn't have may have been refused, and the run isn't checked.
    // The secrets a recorded reply holds, by name: by their marks, and those it held in a spelling
    // no mark stands for (`secrets::RESPELLED`).
    let secrets_held = |v: &Value| -> BTreeSet<String> {
        let mut names = marks.secrets_in(v);
        let respelled = marks.rest_of(&secrets::RESPELLED['‹'.len_utf8()..], v);
        names.extend(respelled.iter().filter_map(|of| of.strip_prefix("secret:")).map(|rest| rest[..rest.find(' ').unwrap_or(rest.len())].to_string()));
        names
    };
    // The calls whose reply held one, in the order the server reads them (`secrets::echoing`):
    // their paths, the secrets, and the hosts they went to.
    let (mut echoed, mut echo_names, mut echo_hosts): (BTreeSet<Vec<u32>>, BTreeSet<String>, Vec<String>) = Default::default();
    for x in prior.iter().chain(sent).flat_map(|r| &r.exchanges).filter(|_| !fed.is_empty()) {
        let held = secrets_held(&x.response);
        if held.is_empty() {
            continue;
        }
        echoed.insert(x.path.clone());
        echo_names.extend(held);
        let url = match &x.request {
            Value::Record(fields) => fields.get("url"),
            _ => None,
        };
        if let Some(Value::Text(url)) = url
            && let Some(host) = crate::outbound::authority_of(url)
            && !echo_hosts.contains(&host)
        {
            echo_hosts.push(host);
        }
    }
    // Whether a write or a send with this capability was refused there.
    let mut refused: Box<dyn Fn(&Capability) -> bool> = Box::new(|_| false);
    // The trail from those calls as far as it may have gone there, and as far as it went for sure.
    let mut trail: Option<(taint::SecretFed, taint::SecretFed)> = None;
    if !echoed.is_empty() {
        // Each step run again: short for sure, or perhaps (the server may have seen it either way).
        // Perhaps where it holds a mark as long whatever it stands for: what is withheld, a
        // token's, a tainted value's, one its flow never keeps (stood in at any length where it
        // stands under its key: a form's `pin=1` is a short text there, and isn't here).
        let never_kept = format!("{}{}", marks.start, Marks::NEVER_KEPT);
        let unsure = |v: &SValue| {
            let found = std::cell::Cell::new(false);
            secrets::value_holds(&v.clone().into_core(), &|t: &str| {
                found.set(
                    t.contains(taint::WITHHELD) || t.contains(&format!("{}token:", marks.start)) || t.contains(&format!("{}taint:", marks.start)) || t.contains(never_kept.as_str()),
                );
                found.get()
            });
            found.get()
        };
        let mut short: BTreeSet<&[u32]> = BTreeSet::new();
        let mut perhaps: BTreeSet<&[u32]> = BTreeSet::new();
        let mut long: BTreeSet<&[u32]> = BTreeSet::new();
        // A run that kept no timeline was followed without one (`secrets::short_steps`).
        for node in observer.timer.timeline.iter().filter(|_| !entry.timeline.is_empty()) {
            match &node.outputs {
                Some(outputs) if outputs.iter().flatten().any(&unsure) || !observer.unrecorded.is_empty() => perhaps.insert(&node.path),
                Some(outputs) if !outputs.iter().flatten().any(secrets::may_hold_a_part) => short.insert(&node.path),
                _ => long.insert(&node.path),
            };
        }
        let ends = |sets: &[&BTreeSet<&[u32]>]| -> BTreeSet<Vec<u32>> { sets.iter().flat_map(|set| set.iter()).filter(|path| !long.contains(*path)).map(|path| path.to_vec()).collect() };
        let sure = ends(&[&short]).into_iter().filter(|path| !perhaps.contains(path.as_slice())).collect();
        // The trail as far as it may have gone there, and as far as it went for sure.
        let most = taint::SecretFed::echoed_at(root, resolver, &echoed, &sure);
        let least = taint::SecretFed::echoed_at(root, resolver, &echoed, &ends(&[&short, &perhaps]));
        // A step on the trail the line leaves out was run again here all the same: one the run
        // computes again gave what it gives here, and one taken from the line (it reads on a
        // mark) gave nothing, so it is long, as the server takes a step its record doesn't keep
        // (`secrets::short_steps`). Left out of a line that should keep it, it differs as any
        // step does (`steps_of`: the server keeps a step holding a secret when it fits as its
        // record writes it, `secrets::Measured`).
        let waiting = if outcome.waiting.is_empty() { Vec::new() } else { channels::settled_sends(&outcome.outputs) };
        let logged = |c: &Capability| entry.performed.iter().chain(&entry.progress).any(|l| l.capability == format!("{c:?}"));
        if host.performed.iter().chain(&waiting).any(|(c, _)| keeps(c) && most.feeds_effect(c) && !least.feeds_effect(c) && !logged(c)) {
            return Rerun::Skipped(REPLY_STORED.into());
        }
        // Each noted as the server notes it, in its order: one holding a secret's value by that
        // rule (`secrets::secret_in`: here its mark, or one for a spelling no mark stands for),
        // one computed from a secret noted already (above), the rest by the reply.
        host.performed.retain(|(c, p)| {
            let out = keeps(c) && least.feeds_effect(c);
            if out && !fed.derives_effect(c) {
                noted.push((c.clone(), if secrets_held(p).is_empty() { skipped::ECHOED } else { skipped::SECRET_VALUE }));
            }
            !out
        });
        let writes = least.clone();
        refused = Box::new(move |c| keeps(c) && writes.feeds_effect(c));
        trail = Some((most, least));
    }

    // What is left of its writes: one of those is refused there by its value.
    if host.performed.iter().any(|(c, p)| keeps(c) && marks.carries_secret(p)) {
        return Rerun::Skipped(SECRET_STORED.into());
    }
    // And one computed from a secret too short to be a mark (a number, a true or false): refused
    // there all the same, by where it came from (noted above).
    host.performed.retain(|(c, _)| !(keeps(c) && fed.derives_effect(c)));
    // What the server holds a run's writes and sends to once it is over (`firing::past_its_limits`):
    // past one of those limits it drops all the run did, and its line says which (`dropped`). Run
    // again, the same check drops it again, each limit at the server's own number or, where its
    // deployment or its queue sets it (the export holds neither), at the number its line keeps, the
    // others of those held to none ([`Held`]). So a line that names none is held to the server's own
    // limits, and one that names one to its number too.
    let held = Held::of(entry.dropped.as_ref());
    let past = firing::past_its_limits(&host.performed, files_read(entry), &held.files, &held.channels, |queue| held.largest(queue));
    let unchecked = past.as_ref().and_then(|past| unchecked_drop(past, &host.performed, entry));
    if past.is_some() {
        host.performed.clear();
    }
    // What it produced, as the log would write it, to compare with what the log wrote.
    let outputs: Vec<Option<SValue>> =
        outcome.outputs.iter().map(|o| o.as_ref().map(|v| marks.write(SValue::from_core(&folders::loggable_output(v))))).collect();
    if json(&outputs) != json(&entry.outputs) {
        differs.push("what the run produces when run again is not what its record says it produced".into());
    }
    let performed: Vec<PerformedEntry> = host
        .performed
        .iter()
        .map(|(c, p)| PerformedEntry { capability: format!("{c:?}"), payload: marks.write(SValue::from_core(&folders::loggable(c, p))) })
        .collect();
    if json(&performed) != json(&entry.performed) {
        differs.push("what the run does when run again (its writes, deletes, sends and log lines) is not what its record lists".into());
    }
    // The effects it held and didn't make, with why, and those refused (skipped.rs): worked out
    // again by the server's walk, on the steps run again and the reads the line keeps, for a run
    // that settled; one that failed or waits notes none. So a note dropped, added or changed
    // differs, and so does an effect moved out of what it performed into what it didn't make
    // (its effects differ too). A refusal by its grant, which the export doesn't hold, can't be
    // told here: such a run differs on its effects already.
    let notes = if outcome.waiting.is_empty() && outcome.error.is_none() && entry.error.is_none() {
        let read = |path: &[u32]| entry.reads.iter().position(|r| r.path == path);
        skipped::of(root, resolver, &observer.timer.timeline, &fed, &read, &noted, observer.timer.began_absent || !fed.is_empty())
    } else {
        Vec::new()
    };
    if json(&notes) != json(&entry.skipped) {
        differs.push("the things the run left undone or was refused, and why, are not what its record lists".into());
    }
    // A line that says its record withholds keeps nothing that may be computed from a secret,
    // and is one that computed with one: else it says other than the server writes. Nor is it
    // one where nothing made the record withhold (`secrets::born`): given a secret it had a
    // key for (it commits to one), each step that may compute from one followed and none of
    // them run, and each step the check takes from it kept (`SecretFed::taken`, R66).
    let nothing_withheld = given_one
        && !entry.committed.is_empty()
        && !entry.timeline.is_empty()
        && fed.followed_to(recorder::Timer::DEPTH)
        && !entry.timeline.iter().any(|t| fed.derives(&t.path))
        && entry.timeline.iter().filter(|t| fed.taken(&t.path)).all(|t| t.outputs.is_some());
    if entry.withheld && (fed.is_empty() || nothing_withheld || entry.timeline.iter().any(|t| t.outputs.is_some() && fed.derives(&t.path))) {
        return Rerun::Differs("its record says it withholds what the run computed from a secret, but that does not fit the run: it keeps a step that may hold such a value, or no step used a secret, or nothing called for withholding".into());
    }
    // And one that says it withholds nothing had a key to mark what it computed with: the
    // server has one just where the entry commits to a secret (its salt), and withholds
    // without one.
    if !entry.withheld && given_one && !fed.is_empty() && entry.committed.is_empty() {
        return Rerun::Differs("its record says it withholds nothing the run computed from a secret, but it holds no commitment to a secret, and without one the server withholds such values".into());
    }
    // The steps it took, as the log keeps them.
    kept.extend(folders::written_texts(&host.performed).into_iter().filter_map(|t| carried_text(&Value::Text(t.to_string()))));
    kept.extend(folders::written_bytes(&host.performed).into_iter().filter_map(|b| carried_text(&Value::Bytes(b.to_vec()))));
    let again = std::mem::take(&mut observer.timer.timeline);
    // Where the line says the run marked every value computed from a secret, the steps it kept
    // for it (`secrets::born`, by the same walk: those the check takes from it), and those it
    // kept unless too large as it writes them (one that only moves such a value).
    let whole = given_one && !entry.withheld;
    let steps = steps_of(
        &entry.timeline,
        &again,
        &|path| entry.withheld && fed.derives(path),
        &|path| whole && fed.taken(path),
        &|path| whole && fed.holds(path) && !fed.taken(path),
        &kept,
        !observer.unrecorded.is_empty(),
        !fed.is_empty(),
        marks,
        entry.escaped,
    );
    if !steps.whole {
        differs.push("the steps the run takes when run again, or what each step gives, are not the ones in its record".into());
    }
    // A part that settled waiting: the packs it sent as it parked are what it settled, unless they
    // were past its channel limits, held as above: then none, and its line says so (`dropped`).
    let settled: Vec<(Capability, Value)> = if outcome.waiting.is_empty() { Vec::new() } else { channels::settled_sends(&outcome.outputs) }.into_iter().filter(|(c, _)| !refused(c)).collect();
    let parked_past = channels::past_pack_limits(&settled, &held.channels);
    let progress: Vec<PerformedEntry> = settled
        .iter()
        .filter(|_| parked_past.is_none())
        .map(|(c, p)| PerformedEntry { capability: format!("{c:?}"), payload: marks.write(SValue::from_core(p)) })
        .collect();
    if json(&progress) != json(&entry.progress) {
        differs.push("the packs the run sends as it begins to wait, when run again, are not what its record lists".into());
    }
    if json(&past.as_ref().or(parked_past.as_ref()).map(firing::Past::logged)) != json(&entry.dropped) {
        differs.push("when run again, the run goes past another limit than its record says, or only one of the two goes past a limit".into());
    }
    // A file's status is the host's checks' too: a 304 for the request's cached copy, or what its
    // entry's error says they found.
    let answered = || {
        let answer = data::respond(outcome.outputs.first().and_then(Option::as_ref));
        let Some(file) = &answer.file else { return answer.status };
        let headers = match inputs.first() {
            Some(Some(Value::Record(r))) => r.get("headers"),
            _ => None,
        };
        let if_none_match = match headers {
            Some(Value::Record(h)) => match h.get("if-none-match") {
                Some(Value::Text(v)) => Some(v.as_str()),
                _ => None,
            },
            _ => None,
        };
        listeners::served_status(answer.status, file, if_none_match, entry.error.as_deref())
    };
    // Whether the server refused to answer: with a secret the answer holds, or with what the run
    // read out of a reply that sent one back, where the deployment wasn't approved to answer its
    // callers with that secret (listeners.rs, websockets.rs). Run again, the check decides it as
    // the server did, and holds the line to it: a refused run's error says why, and its caller
    // was told the plain sentence; one that wasn't refused says no such thing. Another failure is
    // held as any failed run's is (below): the server may have stopped before it answered.
    // As deployed and approved: what its graph derives, and `SecretAnswer` for each secret its
    // routes may answer with (the server's permit holds the same).
    let approved = holon_core::deployed_capabilities(deployed, resolver);
    let may_answer = |name: &String| approved.contains(Capability::SecretAnswer(name.clone()));
    let answers = matches!(entry.kind.as_str(), "request" | "websocket");
    let mut holding: BTreeSet<String> = outcome.outputs.first().and_then(Option::as_ref).filter(|_| answers && !fed.is_empty()).map(|a| marks.secrets_in(a)).unwrap_or_default();
    if answers && fed.reaches_output(0) {
        holding.extend(holon_core::answered_secrets(root, resolver));
    }
    let mut refusals: Vec<(String, String)> = holding.into_iter().filter(|n| !may_answer(n)).map(|n| (firing::secret_answer_refused(&n), n)).collect();
    if refusals.is_empty()
        && answers
        && let Some((most, least)) = &trail
    {
        let unapproved: Vec<&String> = echo_names.iter().filter(|n| !may_answer(n)).collect();
        if !unapproved.is_empty() && least.reaches_output(0) {
            refusals = unapproved.into_iter().map(|n| (firing::echo_refused(&echo_hosts, n), n.clone())).collect();
        } else if !unapproved.is_empty() && most.reaches_output(0) {
            return Rerun::Skipped(REPLY_ANSWERED.into());
        }
    }
    let says_refused = |e: &str| e.starts_with("refused to answer with the secret ") || e.starts_with("refused to answer with what ");
    // Refused here, or said to be refused there: the server's error is then the refusal, whatever
    // else stopped the run (it is put in place of the run's own), so the line is held to it, and
    // nothing excuses a difference as a limit's (below).
    let refusal_held = !refusals.is_empty() || entry.error.as_deref().is_some_and(says_refused);
    if refusal_held {
        let said = entry.error.as_deref();
        match refusals.iter().find(|(e, _)| Some(e.as_str()) == said) {
            Some((_, name)) => {
                let told = recorder::body_text(&data::DataResponse::json_error(500, &listeners::told_refused(name)).body);
                let body_as_told = entry.response_body.as_ref().is_some_and(|b| *b == told || (fed.derives_output(0) && b == taint::WITHHELD));
                if entry.kind == "request" && (entry.status != Some(500) || !body_as_told) {
                    differs.push("the server refused the run's answer, but the answer in its record is not the one the server gives then".into());
                }
            }
            None => differs.push("its record and the run, when run again, disagree on whether the server refused its answer for holding a secret, or for which secret".into()),
        }
    }
    if entry.kind == "request"
        && entry.error.is_none()
        && let Some(status) = entry.status
        && answered() != status
    {
        differs.push("the status code the run answers with when run again is not the one in its record".into());
    }
    // What it answered, as its line keeps it, made again where its status is: a run that
    // finished. A kind that answers nothing keeps none.
    if entry.error.is_none() && !answered_as_said(entry, outcome.outputs.first().and_then(Option::as_ref), fed.derives_output(0), marks) {
        differs.push("the answer the run gives when run again is not the answer in its record".into());
    }
    // Where it waits: the points it settled waiting at, as it parked (`durable::park_if_waiting`),
    // or none, where parking it failed (its error says so).
    let waits_at: Vec<&str> = outcome.waiting.iter().map(|w| w.name.as_str()).collect();
    let parked: Vec<&str> = entry.parked.iter().map(String::as_str).collect();
    if parked != waits_at && (entry.error.is_none() || !parked.is_empty()) {
        differs.push("the points where the run waits when run again are not the ones in its record".into());
    }
    // What was delivered to it: each at a point it reached waiting, and an approval's what its
    // decisions deliver, taken as the server takes them, by the steps it asks for there and
    // whoever started it (its first part's line says who). A part that failed before it got
    // there (its last try held back at a call before the point, say: its first took the event)
    // is held to the point its earlier part settled waiting at, run again: the waiting the server
    // kept and delivered it to (`durable::decide`, `resume_parked`).
    given.waited = outcome.waiting.iter().map(|w| (w.name.clone(), w.approval.clone())).collect();
    let starter = earlier.iter().find(|e| e.kind != "resume").and_then(|e| e.by.as_deref());
    let delivered = waits.events.iter().find_map(|(name, event)| match waits.reached.get(name).or(entry.error.as_ref().and(waited.get(name))) {
        None => Some(format!("when run again, the run does not wait at {name:?}")),
        Some(Some(steps)) => durable::StoredWaiting::decided_as(name, steps, event, starter).err(),
        Some(None) => None,
    });
    // Its why stands beside it, wherever it is in the line, and stays when a bracket about the
    // whole run follows (owner 2026-12-27, answer 5: "Yes, beside it").
    if let Some(why) = &delivered {
        differs.push(format!("its record says the run received something at a wait that it could not have received there ({why})"));
    }
    // A later part is delivered what its run was delivered so far, and the event that resumed
    // it: the server adds that one to the others (`durable::ParkedRun::resume`), so each event the
    // last earlier part that ran holds is in its line, the same, but at a point that part waits at
    // (delivered there now). Run again or not, what an earlier part took stays as it took it.
    let before = earlier.iter().rev().find(|e| !e.error.as_deref().is_some_and(|e| e.ends_with(firing::TURNED_AWAY)));
    let as_before = before.is_none_or(|b| {
        b.events.iter().all(|(name, was)| b.parked.contains(name) || entry.events.get(name).is_some_and(|is| marks.read(is, entry.escaped) == marks.read(was, b.escaped)))
    });
    if !as_before {
        differs.push("a later part of this run says it received something other than its earlier part recorded".into());
    }
    // A run that finished and changed its state kept the state it left (`firing::keep_state`), or
    // failed saying why: a line that keeps none is no such run's.
    let changed = host.performed.iter().any(|(c, p)| match c {
        Capability::StateWrite(key) => state.get(key) != Some(p),
        Capability::CollectionWrite(_) => true,
        _ => false,
    });
    if entry.error.is_none() && outcome.error.is_none() && changed && entry.state_after.is_none() {
        differs.push("the run changed its state, but its record keeps no copy of the state it left".into());
    }
    // One that failed may have failed here too, or after it finished: at its commit, or past a
    // limit of the server's.
    if outcome.error.is_some() && entry.error.is_none() {
        differs.push("its record says the run did not fail, but run again it fails".into());
    }
    // One the server dropped past a limit (`dropped`), run again to its end and dropped again, is
    // held to the limit's words as its error and to the server's answer to such a run. A refused
    // run's are the refusal's (above).
    if let Some(past) = &past
        && !refusal_held
    {
        if !entry.error.as_deref().is_some_and(|e| past.says(e)) {
            differs.push("the run goes past a limit when run again, but the error in its record is not that limit's message".into());
        }
        if !answered_dropped(entry, past, outcome.outputs.first().and_then(Option::as_ref), answered(), fed.derives_output(0), marks) {
            differs.push("the run goes past a limit when run again, but the answer in its record is not what the server answers then".into());
        }
    }
    // One a limit stopped where its line says, run again to that place, is held to all its line
    // says, as one that finished is, and to what the server says of such a run: where each limit
    // ran out (made again the server's way), its error (the limit's words, with the number its
    // line keeps) and what it answered (those words, `FiredRun::limit_said`); the state it left,
    // the one it began with, the states' check holds. A refused run's error and answer are the
    // refusal's (above).
    //
    // So is one whose line says a key it claimed was busy, run again to that claim: its error the
    // claim's words, and what it answered the server's answer to such a run.
    if !stops.is_empty() {
        let again: Vec<recorder::LoggedStop> = outcome.stops.iter().map(recorder::LoggedStop::from_host).collect();
        if json(&again) != json(&entry.stopped) {
            differs.push("when run again, a limit stops the run at another place than its record says, or not at all".into());
        }
        let said = outcome.error.as_ref().map(holon_host::RunError::message);
        if !refusal_held && said != entry.error {
            differs.push("a limit stopped the run, but the error in its record is not that limit's message".into());
        }
        if !refusal_held
            && let Some(said) = &said
            && !answered_failed(entry, said, false, fed.derives_output(0))
        {
            differs.push("a limit stopped the run, but the answer in its record is not that limit's message".into());
        }
    }
    if let Some((_, key)) = &busy
        && !refusal_held
    {
        if outcome.error != Some(holon_host::RunError::Busy { key: key.clone() }) {
            differs.push("its record says the run waited too long for a key another run held, but when run again it claims no such key there".into());
        } else if !answered_failed(entry, entry.error.as_deref().unwrap_or_default(), true, fed.derives_output(0)) {
            differs.push("the run waited too long for a key another run held, but the answer in its record is not what the server answers then".into());
        }
    }

    // What its writes make of the state it began with, for `check_states`: a placeholder in it
    // would hash as itself, not as the value it stands for.
    if differs.is_empty() && !state.iter().any(|(_, v)| marks.carried(v)) && !host.performed.iter().any(|(_, p)| marks.carried(p)) {
        let mut after = state.clone();
        let (mut wrote, mut collections) = (BTreeSet::new(), BTreeSet::new());
        // As the commit writes them (firing.rs): every one, or none if one can't be, or if its
        // error says so (a collection's write was refused).
        let mut landed = !entry.error.as_deref().is_some_and(|e| e.contains(firing::STATE_NOT_WRITTEN));
        for (cap, payload) in &host.performed {
            match cap {
                Capability::StateWrite(key) => {
                    landed &= after.insert(key.clone(), payload.clone()).is_ok();
                    wrote.insert(key.clone());
                }
                Capability::CollectionWrite(name) => {
                    collections.insert(collections::cell_key(name));
                }
                _ => {}
            }
        }
        if !landed {
            (after, wrote, collections) = (state.clone(), BTreeSet::new(), BTreeSet::new());
        }
        *left = Some(Left { state: after, wrote, collections });
    }

    // A drop at a limit the export doesn't hold, or one that such a limit may have come before.
    let unchecked = unchecked.or_else(|| parked_past.as_ref().map(unchecked_parked));
    match differs.is_empty() {
        true => unchecked.map_or(Rerun::Matched, Rerun::Skipped),
        // The log keeps no outputs for a node that may compute with a secret unless it has a mark
        // for every value the run computed from one, by the rule the server withholds them by
        // (`firing::without_secret_derived`): run again without them, such a run isn't the run
        // it was, whether or not a node here asked for what the log left out (one that reads a
        // secret inside a function applied to each item is asked for nothing). For other nodes,
        // the outputs were too large or too deep to keep. Each is a different thing to be told.
        false if let Some(why) = left_out(root, resolver, entry, &observer.unrecorded, observer.keyed, &never_keep) => Rerun::Skipped(why),
        // One that failed and, run again, gets further than its line says, saying no more than the
        // start of what it does: a limit stopped it and its line names no place (`stopped`), the
        // server dropped what it did and its line names no limit (`dropped`), or a claim found a
        // key busy and its line names another. Each is one the server writes with its place, and
        // a line without it isn't one the server wrote (owner 2026-12-27, "Yes, in stage 3"):
        // it differs, said so.
        false if let Some(e) = &entry.error
            && !refusal_held
            && stops.is_empty()
            && busy.is_none()
            && past.is_none() =>
        {
            let starts = |logged: &[PerformedEntry], again: &[PerformedEntry]| logged.len() <= again.len() && json(&logged) == json(&&again[..logged.len()]);
            let failure = |status: u16| status >= 500 || (status == 409 && e.starts_with(databases::UNMET));
            let less = id_matches
                && entry.outputs.len() <= outputs.len()
                && entry.outputs.iter().zip(&outputs).all(|(kept, again)| kept.is_none() || json(kept) == json(again))
                && starts(&entry.performed, &performed)
                && starts(&entry.progress, &progress)
                && steps.start
                && (entry.kind != "request" || entry.status.is_none_or(|status| failure(status) || answered() == status));
            Rerun::Differs(format!("{} ({})", differs.join("; "), if less { SAYS_NO_PLACE } else { SAYS_OTHER }))
        }
        false => Rerun::Differs(differs.join("; ")),
    }
}

/// The limits a run is run again with, here and by `replay`: no clock or count of requests to
/// stop it, and the most steps, fuel and memory any grant gives a round (`max_steps`,
/// `max_fuel`, `max_memory`), so a run within its own runs again in full; one its own stopped is
/// stopped again where its line says (`stopped`).
pub(crate) fn rerun_limits() -> Limits {
    let ceilings = Limits::ceilings();
    Limits {
        run_budget: Duration::from_secs(3600),
        max_requests: usize::MAX,
        max_steps: ceilings.max_steps,
        max_fuel: ceilings.max_fuel,
        max_memory: ceilings.max_memory,
        ..Limits::clock_run()
    }
}

/// The kinds of run the server logs, by what started it (`firing::run_entry`'s callers).
pub(crate) const KINDS: &[&str] = &["request", "trigger", "resume", "tick", "file", "mail", "feed", "queue", "websocket"];

/// How `entry` isn't a line the server writes, in what holds it together without running it
/// (`check` holds it to the lines beside it, `rerun` to what it does). Its kind is one the server
/// runs. A request says its method, URL and status, and the record its handler was given is the
/// one its method and URL make (`data::request_record`); no other kind says them but a
/// WebSocket's (its opening request's, its answer's) and an action's status (a failure's,
/// deploy.rs). What it read from the world it names as the server does, each once. Each value is
/// one a run can hold, as the log writes it (a record's keys once each, in order): one the log
/// reads back as another runs again as that other. Its commit is after
/// one before its own, a resumed part's after none (it began from its run's first), and it is
/// numbered once it kept the state it left. `None`: none of these.
fn ill_formed(entry: &LogEntry, marks: &Marks) -> Option<String> {
    let kind = entry.kind.as_str();
    if !KINDS.contains(&kind) {
        return Some(format!("its record names the kind of run {kind:?}, which is not a kind the server runs"));
    }
    let request = kind == "request";
    match (&entry.method, &entry.url) {
        (Some(_), Some(_)) if request || kind == "websocket" => {}
        (None, None) if !request => {}
        _ => return Some(format!("what its record says of a method and URL is not what the server writes for a run of its kind ({kind})")),
    }
    match entry.status {
        None if request => return Some("the run is a request, and its record gives no status code, where the server writes one for every request".into()),
        Some(s) if kind == "trigger" && s < 500 => {
            return Some(format!("the run is an action, and its record gives the status code {s}, where the server writes one for an action only when it failed (500 or above)"));
        }
        Some(_) if !matches!(kind, "request" | "trigger" | "websocket") => {
            return Some(format!("its record gives a status code, where the server writes none for a run of its kind ({kind})"));
        }
        _ => {}
    }
    if let (true, Some(method), Some(url), Some(record)) = (request, &entry.method, &entry.url, &entry.request) {
        let Value::Record(fields) = marks.read(record, entry.escaped) else {
            return Some("the request in its record is not an object, and the server writes every request as one".into());
        };
        let Value::Text(url) = marks.read(&SValue::Text(url.clone()), entry.escaped) else { unreachable!("a text reads as a text") };
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let Value::Record(made) = data::request_record(method, path, BTreeMap::new(), query, &[], "") else { unreachable!("a request's record") };
        // A value the log keeps out of it (a tainted query parameter) is marked where the log
        // found it, which a URL's percent-encoding may hide: only its method is then compared.
        // A mark in what the URL doesn't make (its body, its headers) leaves them compared.
        let marked = marks.carried(&Value::Text(url.clone())) || ["path", "query"].iter().any(|k| fields.get(*k).is_some_and(|v| marks.carried(v)));
        let differs = |k: &str| fields.get(k) != made.get(k);
        if differs("method") || (!marked && (differs("path") || differs("query"))) {
            return Some("the request in its record does not match the method and URL its record gives".into());
        }
    }
    // What it read from the world, each once, by a name the server writes (`durable::capability_named`).
    let mut read = BTreeSet::new();
    for (name, _) in &entry.sourced {
        if durable::capability_named(name).is_none() {
            return Some(format!("its record says the run read {name}, and no run reads anything by that name"));
        }
        if !read.insert(name) {
            return Some(format!("its record says the run read {name} twice, where the server records each such read once"));
        }
    }
    let mut held = true;
    entry.clone().values_mut(&mut |v| held &= SValue::from_core(&v.clone().into_core()) == *v);
    if !held {
        return Some("a value in its record is not one a run can hold (an object with a key twice, or with its keys out of order)".into());
    }
    // What was delivered to the points it waited at is given to a resumed part (durable.rs).
    if !entry.events.is_empty() && kind != "resume" {
        return Some("its record says what the run received where it waited, and only the record of a later part of a run says that".into());
    }
    if let Some(c) = &entry.commit {
        match (c.after, c.n) {
            (Some(after), Some(n)) if after >= n => {
                return Some(format!("its record numbers the run's commit {n}, which is not after commit {after}, the one it says the run began after"));
            }
            (Some(_), _) if kind == "resume" => {
                return Some("its record is of a later part of a run, yet says the part began after a commit, which the server never says of a later part".into());
            }
            (None, _) if kind != "resume" => {
                return Some("its record does not say which commit the run began after, which the server says of every run but a later part of a run".into());
            }
            (_, None) if entry.state_after.is_some() => {
                return Some("its record keeps a copy of the state the run left but no number for the run's commit, and the server writes the two together".into());
            }
            // Each commit counted names the state it left (`firing::keep_state`), kept or not.
            (_, Some(_)) if entry.state_after.is_none() => {
                return Some("its record numbers the run's commit but keeps no copy of the state the run left, and the server writes the two together".into());
            }
            _ => {}
        }
    } else if entry.state_after.is_some() {
        return Some("its record keeps a copy of the state the run left but says nothing of a commit, and the server writes such a copy only with one".into());
    }
    None
}

/// Whether `entry`'s answer (`response_body`) is the one its run gives with `first`, its first
/// output run again, as its line keeps it (listeners.rs, deploy.rs, websockets.rs): a request's
/// body, or the file it answered with; an action's answer as JSON; a WebSocket block's reply, its
/// open block's answer, a close block's none. Withheld where it may be computed from a secret
/// (`derived`), the run marking none of it (`FiredRun::withholds_output`). A kind that answers
/// nothing keeps none. A body past what the line keeps (64 KiB) is cut as the server cuts it, as
/// written, once its values are their marks (`secrets::cut_written`), and compared whole.
fn answered_as_said(entry: &LogEntry, first: Option<&Value>, derived: bool, marks: &Marks) -> bool {
    // Whole: cut below as the server cuts it, once its values are their marks.
    let kept = |body: &[u8]| recorder::body_text(body);
    let made = match entry.kind.as_str() {
        "request" => {
            let answer = data::respond(first);
            Some(answer.file.as_ref().map_or_else(|| kept(&answer.body), data::Served::line))
        }
        "trigger" => Some(deploy::action_json(deploy::action_answer(first.cloned()).1.as_ref()).unwrap_or_default()),
        "websocket" => match entry.route.as_deref().and_then(|r| r.rsplit(' ').next()) {
            Some("open") => Some(kept(&data::respond(first).body)),
            Some("message") => Some(kept(websockets::reply_of(first).unwrap_or_default().as_bytes())),
            _ => None,
        },
        _ => None,
    };
    let (Some(made), Some(said)) = (made, &entry.response_body) else {
        return entry.response_body.is_none() && made_none(entry);
    };
    if derived && said == taint::WITHHELD {
        return true;
    }
    // An answer the line withheld whole, for holding a value in a spelling no mark stands for
    // (`secrets::RESPELLED`), where the run again answers a text made of one so withheld: the
    // host wrote the answer out itself, no step did, so there is none to take as recorded. What
    // the line says stands, as a step's record does.
    let respelled = &secrets::RESPELLED['‹'.len_utf8()..];
    if said.starts_with(secrets::RESPELLED) && said.matches('›').count() == 1 && said.ends_with('›') && made.contains(&format!("{}{respelled}", marks.start)) {
        return true;
    }
    let SValue::Text(mut made) = marks.write(SValue::Text(made)) else { unreachable!("a text writes as a text") };
    // Cut as the server cuts it: as written, after its marks (`secrets::cut_written`).
    if matches!(entry.kind.as_str(), "request" | "websocket") {
        secrets::cut_written(&mut made);
    }
    made == *said
}

/// Whether `entry`'s status and answer are what the server keeps for a run a limit stopped,
/// `said` its error's words (listeners.rs, deploy.rs, websockets.rs: `FiredRun::limit_said`):
/// a route's caller, a person running its action and a WebSocket's block answered 500 with them
/// (an action `null`, its caller told them), the answer withheld where it may be computed from a
/// secret (`derived`), as a run's that finished is. Every other kind keeps neither (`ill_formed`).
/// Or, `busy`, for one that failed at a claim whose key another run held: a route's caller
/// answered 503 with its words, a block's told it failed (`websockets::BLOCK_FAILED`).
fn answered_failed(entry: &LogEntry, said: &str, busy: bool, derived: bool) -> bool {
    let told = |status: u16, words: &str| recorder::body_text(&data::DataResponse::json_error(status, words).body);
    let (status, body) = match entry.kind.as_str() {
        "request" if busy => (Some(503), Some(told(503, said))),
        "request" => (Some(500), Some(told(500, said))),
        "trigger" => (Some(500), Some(deploy::action_json(None).unwrap_or_default())),
        "websocket" => (Some(500), (entry.route.as_deref().and_then(|r| r.rsplit(' ').next()) != Some("close")).then(|| told(500, if busy { websockets::BLOCK_FAILED } else { said }))),
        _ => return true,
    };
    let body_as_said = entry.response_body == body || (derived && entry.response_body.as_deref() == Some(taint::WITHHELD));
    entry.status == status && body_as_said
}

/// The limits a run's writes and sends are held to again (`firing::past_its_limits`): the server's
/// own as they are, and each its deployment or its queue sets at the number its line keeps where
/// its `dropped` names it, else at none (the export holds neither).
struct Held {
    files: permissions::FileLimits,
    channels: channels::ChannelLimits,
    /// A queue's largest message, its line's.
    queue: Option<(String, u64)>,
}

impl Held {
    fn of(dropped: Option<&recorder::LoggedDrop>) -> Held {
        let named = |limit: &str| dropped.filter(|d| d.limit == limit).and_then(|d| d.max).unwrap_or(u64::MAX);
        Held {
            files: permissions::FileLimits { max_file_write_bytes: named("max_file_write_bytes"), max_files_per_run: named("max_files_per_run"), ..permissions::FileLimits::defaults() },
            channels: channels::ChannelLimits { max_packs_per_run: named("max_packs_per_run"), max_pack_bytes: named("max_pack_bytes"), ..channels::ChannelLimits::defaults() },
            queue: dropped.filter(|d| d.limit == "queue_largest").and_then(|d| Some((d.queue.clone()?, d.max?))),
        }
    }

    fn largest(&self, queue: &str) -> Option<u64> {
        Some(match &self.queue {
            Some((q, most)) if q == queue => *most,
            _ => u64::MAX,
        })
    }
}

/// How many files `entry`'s run read, as the server counts them toward `max_files_per_run`
/// (`folders::Readable`): each read of its line that counts as one (`folders::reads_a_file`),
/// refused or not, but one of a folder it wasn't granted (refused before it counts). A read whose
/// request is withheld (`taint::withhold_read`) shows only which it was, by its fields; nothing
/// answers it again, so its run isn't checked whatever this says.
fn files_read(entry: &LogEntry) -> u64 {
    let counts = |r: &recorder::LoggedRead| match r.request.clone().into_core() {
        Value::Record(request) if r.withheld => request.contains_key("folder") && ["handle", "lines", "slice", "read"].iter().any(|k| request.contains_key(*k)),
        Value::Record(request) => matches!(request.get("folder"), Some(Value::Text(_))) && folders::reads_a_file(&request),
        _ => false,
    };
    entry.reads.iter().filter(|r| r.failed.as_ref().is_none_or(|f| f.kind != "not_granted") && counts(r)).count() as u64
}

/// Why Holon can't check a run the server dropped past `past`, if it can't: its deployment or its
/// queue sets the limit, and the export holds neither, so its number is its line's; or the limit
/// is the server's own, but the run did what one of those, checked before it
/// (`firing::past_its_limits`), counts (`did`, run again: it wrote a file, a read was refused as
/// one too many, it sent a pack, or a message went before this one to a queue), and may have been
/// past that one first. The limit's words are the run's error as its record keeps it, which may be
/// a record kept before they changed (`firing::Past::says`).
fn unchecked_drop(past: &firing::Past, did: &[(Capability, Value)], entry: &LogEntry) -> Option<String> {
    let error = entry.error.as_deref().filter(|e| past.says(e)).map_or_else(|| past.error(), str::to_string);
    if !past.own {
        return Some(format!("{DROPPED}, {PAST_UNHELD}: {error}"));
    }
    let wrote = did.iter().any(|(c, _)| matches!(c, Capability::FileWrite(_)));
    let too_many = entry.reads.iter().any(|r| r.failed.as_ref().is_some_and(|f| f.kind == "too_many"));
    let packs = did.iter().any(|(c, _)| matches!(c, Capability::ChannelSend(_)));
    let before = past.limit == "queue_message" && past.after > 0;
    (wrote || too_many || packs || before).then(|| format!("{DROPPED}, {PAST_OWN}: {error}"))
}

/// Why Holon can't check a part that waits, whose settled packs the server didn't send past `past`
/// (its channel limits, its deployment's: or a pack with no JSON form, which its count may have
/// come before).
fn unchecked_parked(past: &firing::Past) -> String {
    format!("{PARKED_DROPPED}, {}: {}", if past.own { PARKED_OWN } else { PARKED_UNHELD }, past.why)
}

/// Whether `entry`'s status and answer are what the server keeps for a run whose writes and sends
/// it dropped past `past` (listeners.rs, deploy.rs, websockets.rs): a route's caller told that a
/// file wasn't written or its packs were past its limits (500), or else answered as the run
/// answers (`answered`, a mail or a queue's message dropped); a person running its action
/// answered as it answers, its status a failure's; a WebSocket's block told it failed. Withheld
/// where the answer may be computed from a secret (`derived`), as a run's that finished is.
/// Every other kind keeps neither.
fn answered_dropped(entry: &LogEntry, past: &firing::Past, first: Option<&Value>, answered: u16, derived: bool, marks: &Marks) -> bool {
    let told = |words: &str| recorder::body_text(&data::DataResponse::json_error(500, words).body);
    let withheld = || derived && entry.response_body.as_deref() == Some(taint::WITHHELD);
    let said = |body: Option<String>| entry.response_body == body || withheld();
    match entry.kind.as_str() {
        "request" if past.said == folders::WRITE_FAILED => entry.status == Some(500) && said(Some(told(firing::Unwritten::File.told()))),
        "request" if past.said == channels::SEND_FAILED => entry.status == Some(500) && said(Some(told(channels::PAST_LIMITS_TOLD))),
        "request" => entry.status == Some(answered) && answered_as_said(entry, first, derived, marks),
        // One that threw is answered its reason (its line's `uncaught`, withheld or not).
        "trigger" => {
            entry.status == Some(deploy::action_answer(first.cloned()).0.max(500))
                && match &entry.uncaught {
                    Some(r) if r == taint::WITHHELD => entry.response_body.as_deref() == Some(taint::WITHHELD),
                    Some(r) => entry.response_body == Some(serde_json::json!({ "error": r }).to_string()),
                    None => answered_as_said(entry, first, derived, marks),
                }
        }
        "websocket" => entry.status == Some(500) && said((!made_none(entry)).then(|| told(websockets::BLOCK_FAILED))),
        _ => true,
    }
}

/// Where `entry`'s line says a key its run claimed was held by another run for longer than it may
/// wait (`RunError::Busy`, its error in the words the server writes, not a run turned away before
/// it began, `firing::TURNED_AWAY`): at the claim made before the calls of the round after the
/// ones it records, the only place a run claims and the claim fails so (`run_rounds`), counted
/// from its first claim, and the key.
fn busy_at(entry: &LogEntry) -> Option<(usize, String)> {
    let error = entry.error.as_deref()?;
    let key = error.strip_prefix("busy: ")?.strip_suffix(" is held by another run")?;
    (holon_host::RunError::Busy { key: key.to_string() }.message() == error).then(|| (entry.rounds.len(), key.to_string()))
}

/// Whether `entry`'s kind keeps no answer: a WebSocket's close block, and every kind but a
/// request, an action and a WebSocket's.
fn made_none(entry: &LogEntry) -> bool {
    match entry.kind.as_str() {
        "request" | "trigger" => false,
        "websocket" => entry.route.as_deref().and_then(|r| r.rsplit(' ').next()) == Some("close"),
        _ => true,
    }
}

/// Whether an entry says its run did anything: computed, did, sent, called out, read or wrote.
fn did_something(entry: &LogEntry) -> bool {
    entry.outputs.iter().any(Option::is_some)
        || !entry.performed.is_empty()
        || !entry.progress.is_empty()
        || !entry.rounds.is_empty()
        || !entry.reads.is_empty()
        || entry.state_after.is_some()
}

/// What an entry of a run that didn't run comes to: nothing, if it says it did nothing.
fn nothing_ran(entry: &LogEntry, why: &str) -> Rerun {
    match did_something(entry) {
        true => Rerun::Differs(format!("{why}, and yet its record says it did something")),
        false => Rerun::NothingRan(why.into()),
    }
}

/// Whether the steps a run took again agree with the ones its entry says it took.
struct Steps {
    /// Each agrees, and there are as many.
    whole: bool,
    /// The entry's are the start of them, as far as a limit let the run go (`steps_of`): run
    /// again, a run a limit stopped goes further.
    start: bool,
}

/// Whether the steps a run took again (`again`, as the timer took them) are those its entry says it
/// took (`logged`), as the log keeps them (`firing::entry_with`): the same nodes in the same order
/// and rounds, each with what it gave, as the log writes it, and why it gave nothing (a thrown
/// message, a module's error). Where the log keeps no outputs, a node agrees with any: one that may
/// compute from a secret the run was given (`withheld`; unless the run marks each value computed
/// from one, and then the log's stand in for them, `Asserting`); one that carries the text of a
/// file the log keeps by its hash (`kept`, `firing::without_kept_files`); and one larger than the
/// log keeps (`Timer::MAX_RECORDED_BYTES`), which a value held by its mark may be, its own size not
/// known here. Why a node that may compute from a secret gave nothing is withheld too. Where the
/// run again asked for what the log keeps no outputs for (`short`: a node fed a secret deeper than
/// the log follows a run's steps), a node that gave nothing again is taken as the log says.
///
/// Before, verify read a node's logged outputs only where it stood them in for a node fed a secret:
/// the steps a run's view shows, each step's values and why one failed, were the line's say-so
/// (audit R26).
#[allow(clippy::too_many_arguments)]
fn steps_of(
    logged: &[recorder::NodeTiming],
    again: &[recorder::NodeTiming],
    withheld: &dyn Fn(&[u32]) -> bool,
    kept_whole: &dyn Fn(&[u32]) -> bool,
    moved: &dyn Fn(&[u32]) -> bool,
    kept: &[String],
    short: bool,
    measured: bool,
    marks: &Marks,
    escaped: bool,
) -> Steps {
    let carries_kept = |o: &[Option<SValue>]| serde_json::to_string(o).is_ok_and(|j| kept.iter().any(|t| j.contains(t.as_str())));
    let nothing = |n: &recorder::NodeTiming| n.outputs.as_ref().is_none_or(|o| o.iter().all(Option::is_none));
    let agrees = |l: &recorder::NodeTiming, a: &recorder::NodeTiming| {
        if l.path != a.path || l.round != a.round {
            return false;
        }
        if short && nothing(a) {
            return true;
        }
        let held = withheld(&l.path);
        let outputs = match (&l.outputs, &a.outputs) {
            (Some(l), Some(a)) => json(l) == json(&a.iter().map(|o| o.clone().map(|v| marks.write(v))).collect::<Vec<_>>()),
            (None, None) => true,
            // A step the line says the run kept whole (`kept_whole`: it marked every value
            // computed from a secret, and this is a step the check takes from the record,
            // `SecretFed::taken`; `secrets::born` asks the same, of the steps as the record keeps
            // them): one without is taken out, whatever it carries (R61, R66).
            (None, Some(_)) if kept_whole(&l.path) => false,
            (None, Some(a)) if held || carries_kept(a) => true,
            // One that only moves such a value, where the line says the same (`moved`): kept
            // unless too large as the record writes it, each value as its mark
            // (`secrets::Measured`), or written longer by a mark the measure doesn't know (a
            // token's, a tainted value's: only the whole entry makes those known). The check
            // computes it again on its marks.
            (None, Some(a)) if moved(&l.path) => {
                let written: Vec<Option<SValue>> = a.iter().map(|o| o.clone().map(|v| marks.write(v))).collect();
                let unknown = |v: &SValue| {
                    let v = v.clone().into_core();
                    !marks.tokens_in(&v).is_empty() || !marks.tainted_in(&v).is_empty()
                };
                !recorder::fits(&written) || a.iter().flatten().any(unknown)
            }
            // A step holding a mark: too large to keep as the run had it (the mark is shorter
            // than the value). Where the walk says clean, a mark is a copy a caller sent or a
            // host echoed, and explains it. But one whose marks are each of a value its flow
            // never keeps, or, in a run given a secret (`measured`), of a secret (a far side that
            // sent it back, R70), or of both, was measured as the record writes it
            // (`secrets::Measured`): left out only too large so, as one that only moves a
            // secret's value is. Whether it is kept doesn't say how long the value is.
            (None, Some(a)) => {
                let held: Vec<Value> = a.iter().flatten().map(|v| v.clone().into_core()).collect();
                let marked: Vec<&Value> = held.iter().filter(|v| marks.carried(v)).collect();
                let kinds: &[&str] = if measured { &["secret:", Marks::NEVER_KEPT] } else { &[Marks::NEVER_KEPT] };
                match !marked.is_empty() && marked.iter().all(|v| marks.only_of(v, kinds)) {
                    true => !recorder::fits(&a.iter().map(|o| o.clone().map(|v| marks.write(v))).collect::<Vec<_>>()),
                    false => !marked.is_empty(),
                }
            }
            (Some(l), None) => l.iter().flatten().any(|v| marks.carried(&marks.read(v, escaped))),
        };
        let reason = match (&l.reason, &a.reason) {
            (Some(r), _) if held => r == taint::WITHHELD,
            (None, _) if held => true,
            (Some(l), Some(a)) => marks.write(SValue::Text(a.clone())) == SValue::Text(l.clone()),
            (None, None) => true,
            _ => false,
        };
        outputs && reason
    };
    // Where a limit stopped it, the steps it took agree up to the first that gave nothing, where it
    // stopped. After it, each gave nothing (what the round was in the middle of, a step budget
    // ending it), or they are steps the run again takes too, in its order (a module that ran out
    // gave nothing, and the round went on without it: what they computed from it is less, not
    // checked). In its order, not at the same places: since stage 3 step 8 a read past the stop
    // can fail on what it left missing (`xs.reduce(…)` on the list the module didn't give), and
    // the round goes the failure's way to its answer, so the run again takes steps between them
    // that the entry doesn't have. Less, never other: a step it says it took that the run again
    // doesn't take, or takes in another order, still differs.
    let agreed = logged.iter().zip(again).take_while(|(l, a)| agrees(l, a)).count();
    let within = || {
        let mut taken = again[agreed..].iter();
        logged[agreed..].iter().all(|l| taken.any(|a| l.path == a.path && l.round == a.round))
    };
    let start = logged.len() <= again.len()
        && (agreed == logged.len() || (nothing(&logged[agreed]) && (logged[agreed..].iter().all(nothing) || within())));
    Steps { whole: agreed == logged.len() && logged.len() == again.len(), start }
}

/// A file's text, lines or bytes as a node that carries them is written (`firing::without_kept_files`):
/// a text as JSON writes it inside its quotes, lines as their list's JSON, bytes as their base64.
/// None for nothing.
fn carried_text(v: &Value) -> Option<String> {
    match v {
        Value::Text(t) if !t.is_empty() => serde_json::to_string(t).ok().map(|q| q[1..q.len() - 1].to_string()),
        Value::List(l) if !l.is_empty() => serde_json::to_string(&SValue::from_core(v)).ok(),
        Value::Bytes(b) if !b.is_empty() => holon_core::bytes_text(b, "base64"),
        _ => None,
    }
}

/// A logged shape as JSON: values compare as the log writes them.
fn json<T: Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
}

fn round_of(round: &recorder::LoggedRound, marks: &Marks, escaped: bool) -> Round {
    Round {
        exchanges: round
            .exchanges
            .iter()
            .map(|x| Exchange {
                path: x.path.clone(),
                request: marks.read(&x.request, escaped),
                response: marks.read(&x.response, escaped),
                start_us: x.start_us,
                end_us: x.end_us,
                // Keyed as the check asks it (`Marks` as `Keys`).
                key: None,
            })
            .collect(),
    }
}

/// A read a run's log holds: where it was asked from, what was asked, and what it came to (its
/// answer, or the kind of what kept the host from it, S2 step 4).
type LoggedRead = (Vec<u32>, Value, Result<Option<Value>, String>);

/// Answers a run's waiting points, collection reads and file reads from its log entries (a file's
/// text from the export or `--files`); its tokens as their placeholder (`Marks`).
struct Logged {
    /// The run's own reads first, then an earlier part's (a resumed part reads again only what it
    /// shares).
    reads: Vec<LoggedRead>,
    /// Which of its own reads a node asked for, the first that matches: one asked by none, a
    /// read put in twice among them, is one the run, run again, doesn't make.
    asked: Vec<bool>,
    events: BTreeMap<String, Value>,
    /// Each point it reached waiting that it was delivered an event at, by name: an approval's
    /// steps, none for an event's.
    reached: BTreeMap<String, Option<String>>,
    marks: Marks,
    /// Whether a node, run again, made a read its line doesn't record.
    unrecorded: bool,
    /// Where its line says a key it claimed was held by another run past its wait ([`busy_at`]):
    /// the claim, counted from the run's first, and the key.
    busy: Option<(usize, String)>,
    /// How many claims the run made so far, run again.
    claims: usize,
}

impl Logged {
    /// Whether a read of its own went unasked.
    fn unasked(&self) -> bool {
        self.asked.contains(&false)
    }
}

impl Waits for Logged {
    fn read(&mut self, path: &[u32], request: &Value) -> Result<Option<Value>, String> {
        // The server records every read a run makes, once (`RunWaits::read`): one its line doesn't
        // hold is one it leaves out, whatever the read answered (a key that wasn't there, say).
        let Some(at) = self.reads.iter().position(|(p, r, _)| p == path && r == request) else {
            self.unrecorded = true;
            return Ok(None);
        };
        if let Some(asked) = self.asked.get_mut(at) {
            *asked = true;
        }
        self.reads[at].2.clone()
    }
    fn event(&self, name: &str) -> Option<Value> {
        self.events.get(name).cloned()
    }
    fn event_at(&mut self, at: &Waiting) -> Option<Value> {
        let event = self.event(&at.name);
        if event.is_some() {
            self.reached.insert(at.name.clone(), at.approval.clone());
        }
        event
    }
    fn token(&mut self, name: &str) -> String {
        self.marks.of("token", name)
    }
    fn claim(&mut self) -> Claim {
        let at = self.claims;
        self.claims += 1;
        match &self.busy {
            Some((claim, key)) if *claim == at => Claim::Busy { key: key.clone() },
            _ => Claim::Held,
        }
    }
    fn all_made(&self) -> bool {
        !self.unasked() && self.events.keys().all(|name| self.reached.contains_key(name))
    }
}

/// Observes a run being checked: the server's timer (so its steps are reported the same way), and,
/// for a node whose inputs carry what the log never holds (a secret's or a token's placeholder),
/// the outputs the log kept for it in the last round it recorded, stood in for what core would
/// compute, as the editor's replay does (`editor/src/replay.ts`). The rest of the run is checked
/// against them; what such a node produced is taken from the log, not checked. A composite fed a
/// placeholder is opened instead: the leaves inside it that compute with it are stood in for,
/// and the rest of it checked.
///
/// Not every leaf fed a placeholder needs its record: one that only moves the value, or says
/// whether it is another, gives with the placeholder what it gave with the value
/// (`holon_core::taint::on_a_mark`). Those are computed, and what the log recorded for them is
/// held to what they give: a record that says other differs (`belied`). Unless a node before it
/// in the run couldn't be computed nor stood in for (`unrecorded`): what this run again computes
/// after that one isn't the run's, so the record is taken, as for any other leaf.
///
/// Where the log keeps no outputs for a leaf, one that only moves what it is handed by the walk
/// the record is kept by (`SecretFed::holds` and not `SecretFed::taken`, and acting on nothing)
/// is computed on its marks too: a record that marks every value computed from a secret may
/// leave it out, too large as it writes it (`secrets::born`, R66). Only a leaf the check takes
/// from the record is `unrecorded`. A mark that is a record's key in what such a leaf is fed
/// orders and finds by the mark (`keyed`): a run that then comes out other isn't run again.
struct Asserting {
    timer: recorder::Timer,
    /// Each node's outputs, by path and by the round the log recorded them in.
    recorded: BTreeMap<Vec<u32>, BTreeMap<u32, Vec<Option<Value>>>>,
    /// The round being run.
    round: u32,
    /// Whether a node computed on its placeholders gave other than the log recorded for it.
    belied: bool,
    /// What was taken from the log for a leaf that is a function of its inputs alone, where
    /// every placeholder in them tells its value from another's: by path, for `check` to hold
    /// the export's other runs to.
    taken: BTreeMap<Vec<u32>, Taken>,
    /// Whether something taken from the log isn't what its leaf can give: the wrong number of
    /// outputs, one of another type than the leaf declares, a hash that isn't 32 bytes.
    misshapen: bool,
    /// The nodes stood in for, by path: each one's leaf, and the secrets (by name) and tokens in
    /// its inputs.
    stood_in: BTreeMap<Vec<u32>, Stood>,
    /// The nodes that needed standing in for and that the log keeps no outputs for (computed from
    /// a secret, larger than the log keeps, or deeper than it records).
    unrecorded: BTreeSet<Vec<u32>>,
    /// Whether a leaf computed on its marks where the log keeps no outputs for it was fed a mark
    /// as a record's key.
    keyed: bool,
    /// What a secret the run was given reaches: which leaves the check takes from the log.
    fed: taint::SecretFed,
    marks: Marks,
}

impl Asserting {
    fn from_timeline(timeline: &[recorder::NodeTiming], marks: &Marks, escaped: bool, fed: taint::SecretFed) -> Asserting {
        let mut recorded: BTreeMap<Vec<u32>, BTreeMap<u32, Vec<Option<Value>>>> = BTreeMap::new();
        for t in timeline {
            let Some(outputs) = &t.outputs else { continue };
            recorded.entry(t.path.clone()).or_default().insert(t.round, outputs.iter().map(|o| o.as_ref().map(|v| marks.read(v, escaped))).collect());
        }
        Asserting {
            timer: recorder::Timer::new(),
            recorded,
            round: 0,
            belied: false,
            taken: BTreeMap::new(),
            misshapen: false,
            stood_in: BTreeMap::new(),
            unrecorded: BTreeSet::new(),
            keyed: false,
            fed,
            marks: marks.clone(),
        }
    }

    /// Whether the leaf `unit` at `path` only moves what it is handed, by the walk the record is
    /// kept by (`SecretFed::holds`, not `SecretFed::taken`), and acts on nothing: computed on its
    /// marks where the log keeps no outputs for it.
    fn moved(&self, path: &[u32], unit: &holon_core::Unit) -> bool {
        let holon_core::UnitBody::Primitive { name } = &unit.body else { return false };
        self.fed.holds(path)
            && !self.fed.taken(path)
            && !holon_core::taint::is_answered(name)
            && holon_core::capabilities_of(name, &unit.params).is_some_and(|c| c.is_pure())
    }

    /// What the log recorded for the node at `path` in this round, as it ran: in a round it
    /// recorded none for, the round's before it, else its last. `Err`: it waited on an answer here
    /// (nothing yet, and something in a later round), so it is run, and asks for it.
    fn at(&self, path: &[u32]) -> Result<Option<&Vec<Option<Value>>>, ()> {
        let Some(rounds) = self.recorded.get(path) else { return Ok(None) };
        let given = |o: &Vec<Option<Value>>| o.iter().any(Option::is_some);
        match rounds.get(&self.round) {
            Some(o) if !given(o) && rounds.range(self.round + 1..).any(|(_, o)| given(o)) => Err(()),
            Some(o) => Ok(Some(o)),
            None => Ok(rounds.range(..self.round).next_back().or(rounds.iter().next_back()).map(|(_, o)| o)),
        }
    }

    /// Whether `leaf`, fed `inputs`, is computed on the placeholders they carry, and how
    /// (`holon_core::taint::on_a_mark`), given what these inputs are:
    ///
    /// - a record's key that is a placeholder orders and finds by the placeholder, not the value:
    ///   not computed;
    /// - `as_text` writes anything but a text as JSON, where a placeholder is escaped as its value
    ///   wouldn't be: computed for a text only;
    /// - a comparison is of two texts, each placeholder in them one that tells its value from
    ///   another (a fingerprint): a tainted value's doesn't, nor a token's without one.
    fn computes(&self, leaf: &str, inputs: &[Option<&Value>]) -> Option<holon_core::taint::OnAMark> {
        use holon_core::taint::OnAMark;
        let how = holon_core::taint::on_a_mark(leaf)?;
        if inputs.iter().flatten().any(|v| self.marks.in_a_key(v)) {
            return None;
        }
        let texts = || inputs.iter().flatten().all(|v| matches!(v, Value::Text(_)));
        match how {
            OnAMark::Moves if leaf == "as_text" => texts().then_some(how),
            OnAMark::Moves => Some(how),
            OnAMark::Compares => (texts() && inputs.iter().flatten().all(|v| self.marks.told_apart(v))).then_some(how),
        }
    }

    /// What `unit`, a leaf that compares (`OnAMark::Compares`), gives for `inputs`: each
    /// placeholder read by its fingerprint, so one value under two names or two versions is one
    /// value. Nothing where an input didn't arrive, as core gives.
    fn compared(&self, name: &str, unit: &holon_core::Unit, inputs: &[Option<&Value>]) -> Vec<Option<Value>> {
        let by_print: Vec<Value> = inputs.iter().flatten().map(|v| self.marks.by_print(v)).collect();
        let all_here = by_print.len() == inputs.len();
        vec![all_here.then(|| holon_core::primitives::compute(name, &by_print.iter().collect::<Vec<_>>(), &unit.params)).flatten()]
    }
}

/// Whether `outputs`, what the log recorded for the leaf `name`, is something that leaf can
/// give: as many outputs as it has, each of the type it declares where it declares one, and a
/// SHA-256 or an HMAC of one 32 bytes in the encoding its node says, or the one mark the log
/// wrote for it (`computed`): a hash of a part of a secret, or of a value computed from one, says
/// that part, so the record marks it as it does any value computed from a secret. Nothing is what
/// any leaf gives when an input didn't arrive.
fn shaped(name: &str, unit: &holon_core::Unit, outputs: &[Option<Value>], computed: &str) -> bool {
    use holon_core::Type;
    if outputs.len() != unit.outputs.len().max(1) {
        return false;
    }
    let of_type = |ty: &Type, v: &Value| match ty {
        Type::Number => matches!(v, Value::Number(_)),
        Type::Boolean => matches!(v, Value::Boolean(_)),
        Type::Text => matches!(v, Value::Text(_)),
        Type::List(_) => matches!(v, Value::List(_)),
        Type::Record => matches!(v, Value::Record(_)),
        _ => true,
    };
    let typed = outputs.iter().zip(&unit.outputs).all(|(o, port)| o.as_ref().is_none_or(|v| of_type(&port.ty, v)));
    let digest = || match (&outputs[0], unit.params.iter().find(|p| p.name() == "encoding").and_then(|p| p.value())) {
        (Some(Value::Text(t)), _) if t.starts_with(computed) && t.find('›') == Some(t.len() - '›'.len_utf8()) => true,
        (Some(Value::Text(t)), Some(encoding)) => holon_core::text_bytes(t, encoding).is_some_and(|b| b.len() == 32),
        (None, _) => true,
        _ => false,
    };
    typed && (!matches!(name, "sha256" | "hmac_sha256") || digest())
}

impl Observer for Asserting {
    fn enter(&mut self, path: &[u32]) {
        self.timer.enter(path)
    }
    fn leave(&mut self, path: &[u32]) {
        self.timer.leave(path)
    }
    fn produced(&mut self, path: &[u32], outputs: &[holon_core::Slot]) {
        self.timer.produced(path, outputs)
    }
    fn round(&mut self, n: usize) {
        self.round = n as u32;
        self.timer.round(n)
    }
    // Where an absence began, heard as the server's `Timer` hears it: the notes of what the run
    // didn't make are worked out again by the same walk (skipped.rs).
    fn began_absent(&mut self) {
        self.timer.began_absent()
    }
    fn failed(&mut self, path: &[u32], reason: &str) {
        self.timer.failed(path, reason)
    }
    fn asserted(&mut self, path: &[u32], unit: &holon_core::Unit, inputs: &[Option<&Value>]) -> Option<Vec<Option<Value>>> {
        // A pure leaf that can fail takes its reach last (core's `given_nothing`, S2; a read of a
        // part and a comparison too, stage 3 steps 4 and 5: `pure_and_reached`): only
        // whether it arrived is read, never its value (with no reviver, which is handed it). So
        // what it carries (the request record, a secret's mark in it) isn't what the step was
        // fed: it is held as `true`, which computes the same.
        let reached = Value::Boolean(true);
        let standing: Vec<Option<&Value>>;
        let inputs = match &unit.body {
            // A read of the host's takes its reach too (S2 step 4): whether it was reached, never
            // what reached it.
            holon_core::UnitBody::Primitive { name }
                if ((holon_core::pure_and_reached(name) && !holon_core::tied_as_a_call(name, &unit.params)) || holon_core::is_read(name))
                    && unit.inputs.last().is_some_and(|p| p.name == holon_core::TRIGGER)
                    && inputs.len() == unit.inputs.len()
                    && inputs.last().is_some_and(Option::is_some) =>
            {
                standing = inputs[..inputs.len() - 1].iter().copied().chain([Some(&reached)]).collect();
                &standing[..]
            }
            _ => inputs,
        };
        if matches!(unit.body, holon_core::UnitBody::Composite { .. }) || !inputs.iter().flatten().any(|v| self.marks.carried(v)) {
            return None;
        }
        // A call moves what it is fed into its request and gives what was answered: computed on
        // its marks, it asks, and is answered only by the call its line records at its path with
        // that very request, each mark where it put it (R61). Not after a node that couldn't be
        // computed, where what it is fed isn't the run's.
        if let holon_core::UnitBody::Primitive { name } = &unit.body
            && holon_core::taint::is_answered(name)
            && self.unrecorded.is_empty()
        {
            return None;
        }
        if let holon_core::UnitBody::Primitive { name } = &unit.body
            && let Some(how) = self.computes(name, inputs)
        {
            let gave = match how {
                // A leaf: it resolves nothing.
                holon_core::taint::OnAMark::Moves => {
                    let inputs: Vec<Option<Value>> = inputs.iter().map(|v| v.cloned()).collect();
                    holon_core::eval(unit, &inputs, &holon_core::MapResolver::new()).into_vec()
                }
                holon_core::taint::OnAMark::Compares => self.compared(name, unit, inputs),
            };
            // A text the record withheld whole (`secrets::RESPELLED`) isn't one a mark was put
            // into: it held a value in a spelling no mark stands for, which only the value
            // tells. Computed on the marks, the step gives the text with a mark in place, and
            // can't give the record's; so such a record is taken, and named, as a step's that
            // computes with the value is.
            let whole = |recorded: &[Option<Value>]| recorded.iter().flatten().any(|v| !self.marks.rest_of(&secrets::RESPELLED['‹'.len_utf8()..], v).is_empty());
            match self.at(path).ok().flatten() {
                Some(recorded) if *recorded != gave && self.unrecorded.is_empty() && !whole(recorded) => {
                    self.belied = true;
                    return Some(gave);
                }
                // After a node that couldn't be computed, what it gives here isn't the run's.
                Some(recorded) if *recorded != gave => {}
                _ => return Some(gave),
            }
        }
        // A leaf that reads a value out of a text (`READS_ON_A_MARK`), fed one with a mark in it,
        // is taken from the log, as below: the record marks a value, and a part of one, each
        // where it finds it, in the text and in what is read out of it, so read here it may hold
        // other marks than the log's. But it is held to the text it was fed up to its marks:
        // the same shape, every key, number and true or false the same, and each text the same
        // around as many marks. Else the rest of what the log says it read (a name, a code
        // beside the part a reply sent back, R70) would be the line's say-so. Where the text
        // doesn't read here (a mark that cut an escape in two), it is taken as it was.
        if let holon_core::UnitBody::Primitive { name } = &unit.body
            && READS_ON_A_MARK.contains(&name.as_str())
            && !unit.params.iter().any(|p| p.name() == "fn" && p.value().is_some_and(|f| !f.is_empty()))
            && self.unrecorded.is_empty()
        {
            let fed: Vec<Option<Value>> = inputs.iter().map(|v| v.cloned()).collect();
            let read = holon_core::eval(unit, &fed, &holon_core::MapResolver::new()).into_vec();
            let belies = match self.at(path) {
                Ok(Some(recorded)) => {
                    // Read here, it gave its value (and so no failure, core's `failed`, which is
                    // nothing on both sides where they agree).
                    read.len() == recorded.len()
                        && read.first().is_some_and(Option::is_some)
                        && !read.iter().flatten().chain(recorded.iter().flatten()).any(|v| self.marks.in_a_key(v))
                        && !read.iter().zip(recorded).all(|(r, l)| match (r, l) {
                            (Some(r), Some(l)) => self.marks.alike(r, l),
                            (None, None) => true,
                            _ => false,
                        })
                }
                _ => false,
            };
            self.belied |= belies;
        }
        let Ok(at) = self.at(path) else { return None };
        match at.cloned() {
            Some(outputs) => {
                let leaf = match &unit.body {
                    holon_core::UnitBody::Primitive { name } => name.clone(),
                    _ => "a module".into(),
                };
                let mut fed = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
                let mut derived = false;
                for v in inputs.iter().flatten() {
                    fed.0.extend(self.marks.secrets_in(v));
                    fed.1.extend(self.marks.tokens_in(v));
                    fed.2.extend(self.marks.tainted_in(v));
                    fed.3.extend(self.marks.never_kept_in(v));
                    derived |= !self.marks.rest_of(Marks::DERIVED, v).is_empty();
                }
                let list = |set: BTreeSet<String>| set.into_iter().collect();
                // A pure leaf's record can be held to its shape, and, where its inputs tell
                // their values apart, to the export's other records of it.
                if let holon_core::UnitBody::Primitive { name } = &unit.body
                    && holon_core::capabilities_of(name, &unit.params).is_some_and(|c| c.is_pure())
                {
                    self.misshapen |= !shaped(name, unit, &outputs, &self.marks.of_computed());
                    // After a node that couldn't be computed, the inputs seen here aren't the
                    // run's (two runs that signed two messages both show none): nothing to hold
                    // one record to another by.
                    if self.unrecorded.is_empty() && inputs.iter().flatten().all(|v| self.marks.all_told_apart(v)) {
                        let of = *blake3::hash(format!("{name}\0{:?}\0{inputs:?}", unit.params).as_bytes()).as_bytes();
                        // Less the print of a value the run computed: that is the run's own.
                        let outputs = outputs.iter().map(|o| o.as_ref().map(|v| self.marks.across_runs(v))).collect();
                        self.taken.insert(path.to_vec(), Taken { of, leaf: leaf.clone(), outputs });
                    }
                }
                let respelled = inputs.iter().flatten().copied().chain(outputs.iter().flatten()).any(|v| !self.marks.rest_of(&secrets::RESPELLED['‹'.len_utf8()..], v).is_empty());
                self.stood_in.insert(path.to_vec(), Stood { leaf, secrets: list(fed.0), tokens: list(fed.1), tainted: list(fed.2), never_kept: list(fed.3), derived, respelled });
                Some(outputs)
            }
            // None kept, for a leaf that only moves what it is handed: computed on its marks,
            // as one that moves a value is above (R66), noting a mark in a record's key.
            None if self.moved(path, unit) => {
                self.keyed |= inputs.iter().flatten().any(|v| self.marks.in_a_key(v));
                let inputs: Vec<Option<Value>> = inputs.iter().map(|v| v.cloned()).collect();
                Some(holon_core::eval(unit, &inputs, &holon_core::MapResolver::new()).into_vec())
            }
            None => {
                self.unrecorded.insert(path.to_vec());
                None
            }
        }
    }
}

/// The leaves that read a value out of a text, fed one with a mark in it: what they read is held
/// to it up to its marks (`Marks::alike`), as no other leaf the log stands in for is.
const READS_ON_A_MARK: &[&str] = &["json_parse"];

/// The placeholders of values the log never holds, as a run being checked has them. Each mark the
/// log wrote (`‹secret:name v3 #a1b2c3d4›`, `‹token:name›`) stands in as
/// `‹<tag>|secret:name v3 #a1b2c3d4›`, with a tag
/// made for this check, and so does each secret and token the run gets again: text a caller sent
/// that only looks like a mark (which the log escaped, `secrets::write_marked`) is read back as
/// the text it was, and computed with like any other.
#[derive(Clone)]
struct Marks {
    /// `‹<tag>|`: what starts a placeholder.
    start: String,
}

/// A request as the server keyed it when it sent it (`holon_host::Keys`, `secrets::Named`): each
/// secret by its name, whatever value it had. A later part asked again with another value of a
/// secret than an earlier part sent (set while the run waited) is the request that part sent, as
/// the server answered it from its record (R113).
impl holon_host::Keys for Marks {
    fn key(&self, request: &Value) -> holon_core::Hash {
        holon_host::Whole.key(&secrets::texts_mapped(request, &|s| self.by_name(s)))
    }
}

impl Marks {
    /// What follows a placeholder's start for a value a run computed from a secret, up to its
    /// print (`secrets::DERIVED_MARK`, less the `‹`).
    const DERIVED: &'static str = "derived #";

    /// What follows a placeholder's start for a value under a key its flow never keeps
    /// (`never_keep::MARK`, less the `‹`): as a tainted value's, it has no fingerprint, so a step
    /// that only moves it is computed on it and one that compares it isn't (`Asserting::computes`).
    const NEVER_KEPT: &'static str = "never_keep:";

    /// How the mark of a value a run computed from a secret begins, as this check reads it.
    fn of_computed(&self) -> String {
        format!("{}{}", self.start, Marks::DERIVED)
    }

    fn new() -> Marks {
        let mut tag = [0u8; 16];
        getrandom::fill(&mut tag).expect("the OS random source");
        Marks { start: format!("‹{}|", hex_of(&tag)) }
    }

    /// The placeholder of a secret's (`kind` "secret") or a token's value.
    fn of(&self, kind: &str, name: &str) -> String {
        format!("{}{kind}:{name}›", self.start)
    }

    /// `s` with each secret's placeholder written by its name alone (`‹<tag>|secret:k›`, its
    /// version and print left out), if it holds one: a request as the server told it apart when
    /// it sent it (`secrets::Named`), where a secret stands as its name whatever its value.
    fn by_name(&self, s: &str) -> Option<String> {
        let start = format!("{}secret:", self.start);
        if !s.contains(start.as_str()) {
            return None;
        }
        let (mut out, mut rest) = (String::with_capacity(s.len()), s);
        while let Some(i) = rest.find(start.as_str()) {
            let after = &rest[i + start.len()..];
            let name_ends = after.find([' ', '›']).unwrap_or(after.len());
            let mark_ends = after.find('›').map_or(after.len(), |e| e + '›'.len_utf8());
            out.push_str(&rest[..i + start.len()]);
            out.push_str(&after[..name_ends]);
            out.push('›');
            rest = &after[mark_ends..];
        }
        out.push_str(rest);
        Some(out)
    }

    /// The secrets whose placeholder is in `v` (as [`Marks::read`] gives it), by name.
    fn secrets_in(&self, v: &Value) -> BTreeSet<String> {
        let start = format!("{}secret:", self.start);
        let found = std::cell::RefCell::new(BTreeSet::new());
        secrets::value_holds(v, &|s: &str| {
            for (i, _) in s.match_indices(start.as_str()) {
                let rest = &s[i + start.len()..];
                let name = &rest[..rest.find([' ', '›']).unwrap_or(rest.len())];
                found.borrow_mut().insert(name.to_string());
            }
            false
        });
        found.into_inner()
    }

    /// The tainted keys whose placeholder is in `v` (`‹taint:authorization›`: a value of the
    /// request's the host never keeps), by key.
    fn tainted_in(&self, v: &Value) -> BTreeSet<String> {
        self.rest_of("taint:", v)
    }

    /// The keys never kept whose placeholder is in `v` (`‹never_keep:cvc›`), by key.
    fn never_kept_in(&self, v: &Value) -> BTreeSet<String> {
        self.rest_of(Marks::NEVER_KEPT, v)
    }

    /// Whether every placeholder in `v` is of one of `kinds` (`secret:`, [`Marks::NEVER_KEPT`]):
    /// none a token's, a tainted value's, a respelled text's or a mark of what was computed from
    /// a secret. True for a value with none; asked of one that holds one ([`Marks::carried`]).
    fn only_of(&self, v: &Value, kinds: &[&str]) -> bool {
        let starts: Vec<String> = kinds.iter().map(|kind| format!("{}{kind}", self.start)).collect();
        !secrets::value_holds(v, &|s: &str| s.match_indices(self.start.as_str()).any(|(i, _)| !starts.iter().any(|start| s[i..].starts_with(start.as_str()))))
    }

    /// The tokens whose placeholder is in `v` (as [`Marks::read`] gives it): each as its mark
    /// reads, `answer access_token #a1b2c3d4`, so one token is told from another by its print.
    fn tokens_in(&self, v: &Value) -> BTreeSet<String> {
        self.rest_of("token:", v)
    }

    /// Each placeholder in `s`, whole (its start, what it stands for, its end), counted once a
    /// place it stands, into `counts`.
    fn count_in(&self, s: &str, counts: &mut BTreeMap<String, usize>) {
        for (i, _) in s.match_indices(self.start.as_str()) {
            let rest = &s[i..];
            *counts.entry(rest[..rest.find('›').map_or(rest.len(), |e| e + '›'.len_utf8())].to_string()).or_default() += 1;
        }
    }

    /// [`Marks::count_in`], each text of `v`, its record's field names included.
    fn count_in_value(&self, v: &Value, counts: &mut BTreeMap<String, usize>) {
        let found = std::cell::RefCell::new(BTreeMap::new());
        secrets::value_holds(v, &|s: &str| {
            self.count_in(s, &mut found.borrow_mut());
            false
        });
        for (p, n) in found.into_inner() {
            *counts.entry(p).or_default() += n;
        }
    }

    /// What follows `kind` in each placeholder of that kind in `v`, up to the placeholder's end.
    fn rest_of(&self, kind: &str, v: &Value) -> BTreeSet<String> {
        let start = format!("{}{kind}", self.start);
        let found = std::cell::RefCell::new(BTreeSet::new());
        secrets::value_holds(v, &|s: &str| {
            for (i, _) in s.match_indices(start.as_str()) {
                let rest = &s[i + start.len()..];
                found.borrow_mut().insert(rest[..rest.find('›').unwrap_or(rest.len())].to_string());
            }
            false
        });
        found.into_inner()
    }

    /// A value the log wrote (its entry `escaped` or not), as the run is run again with it.
    fn read(&self, v: &SValue, escaped: bool) -> Value {
        let mut v = v.clone();
        secrets::texts_mut(&mut v, &mut |s| {
            *s = secrets::read_marked(s, escaped)
                .into_iter()
                .map(|(t, mark)| if mark { format!("{}{}", self.start, &t['‹'.len_utf8()..]) } else { t })
                .collect()
        });
        v.into_core()
    }

    /// A value the run produced again, as the log would write it: its placeholders as marks, a
    /// look-alike escaped.
    fn write(&self, mut v: SValue) -> SValue {
        secrets::texts_mut(&mut v, &mut |s| {
            if !s.contains('‹') {
                return;
            }
            let mut pieces: Vec<(String, bool)> = Vec::new();
            let mut rest = s.as_str();
            while let Some(i) = rest.find(&self.start) {
                let after = &rest[i + self.start.len()..];
                let Some(end) = after.find('›') else { break };
                pieces.push((rest[..i].to_string(), false));
                pieces.push((format!("‹{}", &after[..end + '›'.len_utf8()]), true));
                rest = &after[end + '›'.len_utf8()..];
            }
            pieces.push((rest.to_string(), false));
            let pieces: Vec<(&str, bool)> = pieces.iter().map(|(t, m)| (t.as_str(), *m)).collect();
            *s = secrets::write_marked(&pieces).0;
        });
        v
    }

    /// Whether `v` carries a secret's placeholder anywhere, a record's keys included.
    fn carries_secret(&self, v: &Value) -> bool {
        // A credential a call answered to a request that held a secret (`secrets::answered_tokens`)
        // is refused a write as the secret is.
        // So is what the run computed from a secret.
        // And a text that held one spelled as no mark could stand for (`secrets::RESPELLED`).
        let secret = |t: &str| {
            t.contains(&format!("{}secret:", self.start))
                || t.contains(&format!("{}token:answer ", self.start))
                || t.contains(&format!("{}{}", self.start, Marks::DERIVED))
                || t.contains(&format!("{}{}", self.start, &secrets::RESPELLED['‹'.len_utf8()..]))
        };
        match v {
            Value::Text(t) => secret(t),
            Value::List(items) => items.iter().any(|v| self.carries_secret(v)),
            Value::Record(fields) => fields.iter().any(|(k, v)| secret(k) || self.carries_secret(v)),
            Value::Sum { payload, .. } | Value::Effect { payload, .. } => self.carries_secret(payload),
            Value::Bytes(b) => secrets::bytes_hold(b, &secret),
            Value::Number(_) | Value::Boolean(_) => false,
        }
    }

    /// Each placeholder in `t`, as what follows its start up to its end (`secret:name v3 #a1b2c3d4`),
    /// with where it starts and where what follows it does.
    fn each_in<'a>(&'a self, t: &'a str) -> impl Iterator<Item = (usize, usize, &'a str)> + 'a {
        t.match_indices(self.start.as_str()).filter_map(move |(at, _)| {
            let body = &t[at + self.start.len()..];
            let end = body.find('›')?;
            Some((at, at + self.start.len() + end + '›'.len_utf8(), &body[..end]))
        })
    }

    /// The fingerprint a placeholder's body ends with (`… #a1b2c3d4`), if it has one: what tells
    /// its value from another's, whatever its name or version.
    fn print_of(body: &str) -> Option<&str> {
        let (_, print) = body.rsplit_once(" #")?;
        (print.len() == 8 && print.bytes().all(|b| b.is_ascii_hexdigit())).then_some(print)
    }

    /// Whether every placeholder in the text `v` tells its value from another's: a secret's or a
    /// token's with its fingerprint. A tainted value's has none, so two of them read alike, nor
    /// has a value's its flow never keeps.
    fn told_apart(&self, v: &Value) -> bool {
        match v {
            Value::Text(t) => self.each_in(t).all(|(_, _, body)| Marks::print_of(body).is_some()),
            _ => false,
        }
    }

    /// Whether every placeholder anywhere in `v` tells its value from another's
    /// ([`Marks::told_apart`]): in a text, a list, a record's keys and values. Bytes that carry
    /// one don't say (a placeholder in bytes isn't read apart).
    fn all_told_apart(&self, v: &Value) -> bool {
        let text = |t: &str| self.each_in(t).all(|(_, _, body)| Marks::print_of(body).is_some());
        match v {
            Value::Text(t) => text(t),
            Value::List(items) => items.iter().all(|v| self.all_told_apart(v)),
            Value::Record(fields) => fields.iter().all(|(k, v)| text(k) && self.all_told_apart(v)),
            Value::Sum { payload, .. } | Value::Effect { payload, .. } => self.all_told_apart(payload),
            Value::Bytes(b) => !secrets::bytes_hold(b, &|t: &str| t.contains(&self.start)),
            Value::Number(_) | Value::Boolean(_) => true,
        }
    }

    /// The text `v` with each placeholder written as its fingerprint alone, so that one value
    /// under two names or two versions reads as one. For comparing, never for what is kept.
    fn by_print(&self, v: &Value) -> Value {
        let Value::Text(t) = v else { return v.clone() };
        let (mut out, mut from) = (String::with_capacity(t.len()), 0);
        for (at, end, body) in self.each_in(t) {
            if at < from {
                continue;
            }
            out.push_str(&t[from..at]);
            match Marks::print_of(body) {
                // A print of a value a run computed is of another kind than a secret's or a
                // token's (another key): the two never read as one value.
                Some(print) if body.starts_with(Marks::DERIVED) => out.push_str(&format!("{}{}{print}›", self.start, Marks::DERIVED)),
                Some(print) => out.push_str(&format!("{}#{print}›", self.start)),
                None => out.push_str(&t[at..end]),
            }
            from = end;
        }
        out.push_str(&t[from..]);
        Value::Text(out)
    }

    /// `v` with each placeholder of a value a run computed from a secret written without its
    /// print: such a mark is keyed by its run, so one value reads otherwise in the next run. For
    /// holding one run's record of a leaf to another's (`Taken`), never for what is kept.
    fn across_runs(&self, v: &Value) -> Value {
        let derived = format!("{}{}", self.start, Marks::DERIVED);
        let mut v = SValue::from_core(v);
        secrets::texts_mut(&mut v, &mut |t| {
            if !t.contains(&derived) {
                return;
            }
            let (mut out, mut from) = (String::with_capacity(t.len()), 0);
            for (at, end, body) in self.each_in(t) {
                if at < from || !body.starts_with(Marks::DERIVED) {
                    continue;
                }
                out.push_str(&t[from..at]);
                out.push_str(&derived);
                out.push('›');
                from = end;
            }
            out.push_str(&t[from..]);
            *t = out;
        });
        v.into_core()
    }

    /// Whether `a` and `b` are one value but for their placeholders: the same shape, every key,
    /// number, true or false and bytes the same, and each text the same around as many
    /// placeholders (which may stand for different values: what one placeholder is, the other
    /// may hold as another's mark).
    fn alike(&self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Text(x), Value::Text(y)) => self.around(x) == self.around(y),
            (Value::List(x), Value::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| self.alike(x, y)),
            (Value::Record(x), Value::Record(y)) => x.len() == y.len() && x.iter().zip(y).all(|((k, x), (l, y))| k == l && self.alike(x, y)),
            (Value::Sum { arm: i, payload: x }, Value::Sum { arm: j, payload: y }) => i == j && self.alike(x, y),
            _ => a == b,
        }
    }

    /// The text of `t` around its placeholders, a placeholder each a break.
    fn around<'t>(&self, t: &'t str) -> Vec<&'t str> {
        let mut out = Vec::new();
        let mut rest = t;
        while let Some(at) = rest.find(self.start.as_str()) {
            out.push(&rest[..at]);
            rest = match rest[at..].find('›') {
                Some(end) => &rest[at + end + '›'.len_utf8()..],
                None => "",
            };
        }
        out.push(rest);
        out
    }

    /// Whether a record's key anywhere in `v` carries a placeholder.
    fn in_a_key(&self, v: &Value) -> bool {
        match v {
            Value::Record(fields) => fields.iter().any(|(k, v)| k.contains(&self.start) || self.in_a_key(v)),
            Value::List(items) => items.iter().any(|v| self.in_a_key(v)),
            Value::Sum { payload, .. } | Value::Effect { payload, .. } => self.in_a_key(payload),
            Value::Text(_) | Value::Bytes(_) | Value::Number(_) | Value::Boolean(_) => false,
        }
    }

    /// Whether `v` carries a placeholder anywhere.
    fn carried(&self, v: &Value) -> bool {
        match v {
            Value::Text(t) => t.contains(&self.start),
            Value::List(items) => items.iter().any(|v| self.carried(v)),
            Value::Record(fields) => fields.values().any(|v| self.carried(v)),
            Value::Sum { payload, .. } | Value::Effect { payload, .. } => self.carried(payload),
            Value::Bytes(b) => secrets::bytes_hold(b, &|t: &str| t.contains(&self.start)),
            Value::Number(_) | Value::Boolean(_) => false,
        }
    }
}

/// The network, for a run being checked: there is none. A request the log has no answer for is
/// answered as a failed one, and the run then differs from the log.
struct Offline;

impl Performer for Offline {
    fn perform(&self, _: &Value, _: &Limits) -> Value {
        Value::Record(BTreeMap::from([
            ("status".to_string(), Value::Number(0.0)),
            ("error".to_string(), Value::Text("not in the log".into())),
        ]))
    }
}

/// The network, for a run being checked: each request the log says it sent, by the node that sent
/// it, answered as the log says; any other as [`Offline`] answers.
struct Answering {
    exchanges: Vec<(Vec<u32>, Value, Value)>,
    /// Which of them a node asked for.
    asked: Mutex<Vec<bool>>,
}

impl Answering {
    fn new(exchanges: Vec<(Vec<u32>, Value, Value)>) -> Answering {
        let asked = Mutex::new(vec![false; exchanges.len()]);
        Answering { exchanges, asked }
    }

    /// Whether a call it records went unasked: one the run, run again, doesn't make.
    fn unasked(&self) -> bool {
        self.asked.lock().unwrap().contains(&false)
    }
}

impl Performer for Answering {
    fn perform(&self, request: &Value, limits: &Limits) -> Value {
        Offline.perform(request, limits)
    }
    fn perform_at(&self, path: &[u32], request: &Value, limits: &Limits) -> Value {
        // The first not yet asked: a call recorded twice is answered once, and the other is one
        // the run doesn't make.
        let mut asked = self.asked.lock().unwrap();
        match self.exchanges.iter().enumerate().find(|(i, (p, r, _))| !asked[*i] && p == path && r == request) {
            Some((i, (_, _, answer))) => {
                asked[i] = true;
                answer.clone()
            }
            None => Offline.perform(request, limits),
        }
    }
}

/// The keys a sealed export opens under (§2.7): `keys.json` in the data folder (`--data`, else
/// the server's own), its root where `--root-key` says (else the OS key, as the server's). Read
/// only, and nothing written: a folder with no keys.json is said, never given one, and a rotation
/// a server on that folder is making is neither finished nor undone from here.
pub(crate) fn keys_for(data: Option<&str>, root_key: Option<&str>) -> Result<std::sync::Arc<crate::at_rest::Keyring>, String> {
    let keys = keys_json(data)?;
    crate::at_rest::Keyring::open_to_read(&keys, root_key).map(std::sync::Arc::new)
}

/// The keys an archive in a backup folder opens under, when `--data` doesn't say: the copy of
/// `keys.json` the folder keeps ([`crate::at_rest::BACKUP_KEYS`]), beside the archive or in the
/// folder above it (`<backup>/<slug>/holon-archive-…`); None when there is none.
pub(crate) fn keys_beside(export: &Path, root_key: Option<&str>) -> Option<Result<std::sync::Arc<crate::at_rest::Keyring>, String>> {
    let here = export.parent()?;
    let copy = [Some(here), here.parent()].into_iter().flatten().map(|d| d.join(crate::at_rest::BACKUP_KEYS)).find(|p| p.is_file())?;
    Some(crate::at_rest::Keyring::open_to_read(&copy, root_key).map(std::sync::Arc::new))
}

/// [`keys_for`], to change: `holon key rotate --root`, which holds the folder's lock first.
pub(crate) fn keys_to_change(data: Option<&str>, root_key: Option<&str>) -> Result<std::sync::Arc<crate::at_rest::Keyring>, String> {
    let keys = keys_json(data)?;
    crate::at_rest::Keyring::open(&keys, root_key, &[]).map(std::sync::Arc::new)
}

fn keys_json(data: Option<&str>) -> Result<PathBuf, String> {
    let data = match data {
        Some(d) => PathBuf::from(d),
        // Only verify comes here: every other caller names the folder.
        None => crate::migrate::data_folder(&crate::local::holon_home().ok_or("it is sealed under a server's keys, and with no home folder (USERPROFILE or HOME) and no HOLON_HOME there is no data folder to look in: pass --data with the data folder it came from (and --root-key where its root key is)")?),
    };
    let keys = data.join("keys.json");
    if !keys.exists() {
        return Err(format!("it is sealed under a server's keys, and {} isn't there: pass --data with the data folder it came from (and --root-key where its root key is)", keys.display()));
    }
    Ok(keys)
}

/// `holon verify <export.json> [--head <hex>] [--files DIR] [--data DIR] [--root-key SOURCE]`:
/// check an export, say what was found, and exit 0 only if it checks, every run in it run again
/// and every run's state checked; 3 if nothing in it fails, but some runs couldn't be run again,
/// some states couldn't be checked, or some runs were given up when the deployment was removed; 1
/// if anything doesn't check.
pub(crate) fn run(args: &[String]) -> i32 {
    let mut file = None;
    let mut head = None;
    let mut dir = None;
    let mut data = None;
    let mut root_key = None;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--head" => head = args.next().cloned(),
            "--files" => dir = args.next().cloned(),
            "--data" => data = args.next().cloned(),
            "--root-key" => root_key = args.next().cloned(),
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            _ if file.is_none() && !a.starts_with('-') => file = Some(a.clone()),
            _ => {
                eprintln!("holon verify: no option {a:?}\n\n{USAGE}");
                return 2;
            }
        }
    }
    let Some(file) = file else {
        eprintln!("{USAGE}");
        return 2;
    };
    let keys = || match data.as_deref() {
        Some(d) => keys_for(Some(d), root_key.as_deref()),
        None => keys_beside(Path::new(&file), root_key.as_deref()).unwrap_or_else(|| keys_for(None, root_key.as_deref())),
    };
    let export: Export = match read_export(Path::new(&file), keys) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("holon verify: can't read {file}: {e}");
            return 2;
        }
    };
    if export.export != FORMAT {
        eprintln!("holon verify: {file} is not a run export this Holon reads: it says it is {:?}, and this Holon reads {FORMAT:?}; check it with the Holon that exported it", export.export);
        return 2;
    }
    let files = match dir.as_deref().map(|d| folders::files_in(Path::new(d))) {
        None => BTreeMap::new(),
        Some(Ok(files)) => files,
        Some(Err(e)) => {
            eprintln!("holon verify: can't read the files given with --files: {e}");
            return 2;
        }
    };
    let report = check(&export, head.as_deref(), &files);
    print!("{}", describe(&report, head.as_deref()));
    match (report.ok(), report.complete()) {
        (false, _) => 1,
        (true, false) => 3,
        (true, true) => 0,
    }
}

const USAGE: &str = "usage: holon verify <export.json> [--head HEX] [--files DIR] [--data DIR] [--root-key SOURCE]

  Checks a deployment's exported runs (holon export), offline: that the chain of its runs'
  records is unbroken, that every version of the flow that ran (and each part of one) is what
  its fingerprint says, and that every run, run again from its record, does what its record
  says. Exits 0 when it all checks, 1 when anything doesn't, 3 when nothing fails but not
  everything was checked: some runs couldn't be run again, some runs' states couldn't be
  checked, or some runs were given up when the deployment was removed (it says which, and why),
  2 when it can't read the export.

  --head HEX               a head a witness holds: check it is in the export, so no run in the
                           export, from its oldest up to that head, was changed or removed (it
                           says nothing of older runs that were trimmed)
  --files DIR              where the files the runs read are, for those whose records keep only
                           their fingerprints: each is found by its fingerprint, wherever it is
                           under DIR
  --data DIR               for an export the server keeps sealed (a backup's archive, a removed
                           deployment's records): the data folder whose keys.json sealed it. If
                           not given: the copy of keys.json a backup folder keeps beside its
                           archives, else this machine's server's (HOLON_DATA, or data/ in
                           HOLON_HOME)
  --root-key SOURCE        where that keys.json's root key is: os, env:VAR or file:PATH (the
                           server's --root-key); if not given, the server's default: the OS key
                           store on Windows and macOS, ~/.holon/keys/<id>.key elsewhere. An export
                           holon export wrote is plain, and needs neither

examples:
  holon verify shop-runs.json
  holon verify shop-runs.json --head \"$(cat witness-head.txt)\"
  holon verify file-audit-runs.json --files /srv/inbox
  holon verify backup/shop/holon-archive-shop-runs-…json.gz --root-key file:/etc/holon/root.key";

/// What a report says, in a few lines.
pub(crate) fn describe(r: &Report, head: Option<&str>) -> String {
    // No text from the export reaches the report as it is (`shown`).
    let r = &r.shown();
    let head = head.map(shown);
    let head = head.as_deref();
    let short = |h: &str| h.get(..12).unwrap_or(h).to_string();
    let mut out = String::new();
    // One run, or several: `1 run, run 5`, `42 runs, runs 1 to 42`.
    let span = match (r.first, r.last) {
        (Some(a), Some(b)) if a == b => format!(", run {a}"),
        (Some(a), Some(b)) => format!(", runs {a} to {b}"),
        _ => String::new(),
    };
    out += &format!("{}: {} run{}{span}\n", r.deployment, r.runs, if r.runs == 1 { "" } else { "s" });

    let mut chain = if r.breaks.is_empty() {
        "chain: unbroken".to_string()
    } else {
        let (runs, more) = runs_named(&r.breaks);
        let whose = if more { "the record of each" } else { "its record" };
        format!("chain: BROKEN at {runs}: {whose} does not name the fingerprint of the one before it, so records were changed, removed or inserted outside Holon")
    };
    if r.trimmed && r.runs == 1 {
        chain += &format!(" (run {} alone: its record follows a record with the fingerprint {}, which the export does not hold)", r.first.unwrap_or(0), short(&r.after));
    } else if r.trimmed && r.given_up.iter().any(|g| Some(g.to.saturating_add(1)) == r.first) {
        chain += &format!(" (the export begins at run {}; the runs just before it were given up, as said below)", r.first.unwrap_or(0));
    } else if r.trimmed {
        chain += &format!(" (the export begins at run {}; older runs were trimmed)", r.first.unwrap_or(0));
    }
    out += &format!("  {chain}\n");
    // A label in the singular for one item (the owner's answer, "Yes, singular").
    if !r.bad_lines.is_empty() {
        out += &match named("line", &r.bad_lines) {
            (line, false) => format!("  {line} ISN'T A RUN: it cannot be read as a run's record, so it was changed into something else\n"),
            (lines, true) => format!("  {lines} AREN'T RUNS: they cannot be read as runs' records, so they were changed into something else\n"),
        };
    }
    for (seq, why) in &r.malformed {
        out += &format!("  run {seq} ISN'T A LINE THE SERVER WRITES: {why}\n");
    }
    // Runs, first to last: theirs, and whether they are one.
    let spans = |s: &[(u64, u64)]| {
        let runs: Vec<String> = s.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a} to {b}") }).collect();
        (runs.join(", "), matches!(s, [(a, b)] if a == b))
    };
    if !r.lost.is_empty() {
        let (runs, one) = spans(&r.lost);
        out += &match (one, r.lost.len()) {
            (true, _) => format!("  run {runs} is not in the export: the server could not write its record, and the record after it says so\n"),
            (false, 1) => format!("  runs {runs} are not in the export: the server could not write their records, and the record after them says so\n"),
            _ => format!("  runs {runs} are not in the export: the server could not write their records, and the record after each stretch says so\n"),
        };
    }
    if !r.gaps.is_empty() {
        let (runs, one) = spans(&r.gaps);
        out += &if one {
            format!("  run {runs} MISSING: no record says the server could not write it, so it was removed and the records after it chained again\n")
        } else {
            format!("  runs {runs} MISSING: no record says the server could not write them, so they were removed and the records after them chained again\n")
        };
    }
    // Runs given up removing the deployment, on an admin's word, as its sealed records say.
    for g in &r.given_up {
        let (runs, one) = spans(&[(g.from, g.to)]);
        let by = g.by.as_deref().map(|b| format!(" by {b}")).unwrap_or_default();
        let at = crate::engines::time_text(g.at_ms as i64 * 1_000);
        out += &if one {
            format!("  run {runs} GIVEN UP when the deployment was removed{by} at {at}: the server could not read its record, so Holon cannot check it\n")
        } else {
            format!("  runs {runs} GIVEN UP when the deployment was removed{by} at {at}: the server could not read their records, so Holon cannot check them\n")
        };
    }
    if !r.given_up_unmatched.is_empty() {
        let (runs, one) = spans(&r.given_up_unmatched);
        let (runs, these) = if one { (format!("run {runs}"), "this run is") } else { (format!("runs {runs}"), "these runs are") };
        out += &format!(
            "  {runs} SAID GIVEN UP: {these} not where runs are missing, and the server names as given up only runs it left out, so the export was changed\n"
        );
    }
    if r.given_up_unsealed {
        out += "  the export names runs as given up but is not sealed, and only the server's sealed records give runs up, so Holon takes none as given up: check the sealed file instead, with --data\n";
    }
    out += &if r.head_matches {
        format!("  head: {} is the fingerprint of the newest run's record, as the export says\n", short(&r.head))
    } else {
        "  head: DOESN'T MATCH the newest run: the export's head is not the fingerprint of that run's record, so the export was changed\n".to_string()
    };
    if r.events > 0 || !r.event_breaks.is_empty() || !r.bad_event_lines.is_empty() {
        out += &if r.event_breaks.is_empty() {
            format!("  events: {}, chain unbroken from the first event\n", r.events)
        } else {
            let (events, more) = named("event", &r.event_breaks);
            let whose = if more { "each" } else { "the event" };
            format!(
                "  events: {}, chain BROKEN at {events}: {whose} does not name the fingerprint of the one before it, so events were changed, removed or inserted outside Holon\n",
                r.events
            )
        };
        if !r.bad_event_lines.is_empty() {
            out += &match named("event line", &r.bad_event_lines) {
                (line, false) => format!("  {line} is not an event: a crash cut it short, or it was changed\n"),
                (lines, true) => format!("  {lines} are not events: a crash cut them short, or they were changed\n"),
            };
        }
        for (from, to) in &r.events_lost {
            let (which, them) = if from == to { (format!("event {from} is not"), "it") } else { (format!("events {from} to {to} are not"), "them") };
            out += &format!("  {which} in the export: the server could not write {them}, and the event after says so\n");
        }
        for (from, to) in &r.event_gaps {
            out += &if from == to {
                format!("  event {from} is MISSING: no event says the server could not write it, so it was removed outside Holon\n")
            } else {
                format!("  events {from} to {to} are MISSING: no event says the server could not write them, so they were removed outside Holon\n")
            };
        }
    }
    if !r.events_head_matches {
        out += "  events head: DOESN'T MATCH the newest event: the export's events head is not the fingerprint of that event, so the export was changed\n";
    }
    match (r.witnessed_event, head) {
        (Some(seq), Some(h)) if r.event_breaks.iter().any(|b| *b <= seq) => {
            out += &format!("  witnessed head {}: event {seq}, but the events' chain breaks before it, so events up to it were changed\n", short(h))
        }
        (Some(seq), Some(h)) => out += &format!("  witnessed head {}: event {seq}, so no event up to it was changed or removed\n", short(h)),
        _ => {}
    }
    // A witnessed head is the hash of one line, which chains back through every run before it, but
    // only the runs here can be checked against it: what it proves is named from the oldest of
    // them, and a log trimmed to its newest runs says nothing of the ones before.
    let from = r.first.unwrap_or(0);
    let older = if r.trimmed { " (older runs were trimmed, and the witnessed head says nothing of them)" } else { "" };
    match (&r.witnessed, head) {
        (Some(None), Some(_)) if r.witnessed_event.is_some() => {}
        (Some(Some(seq)), Some(h)) if r.breaks.iter().any(|b| b <= seq) => {
            out += &format!("  witnessed head {}: run {seq}, but the chain breaks before it, so runs from {from} to {seq} were changed{older}\n", short(h))
        }
        (Some(Some(seq)), Some(h)) if *seq == from => out += &format!("  witnessed head {}: run {seq}, so it wasn't changed or removed{older}\n", short(h)),
        (Some(Some(seq)), Some(h)) => out += &format!("  witnessed head {}: run {seq}, so no run from {from} to {seq} was changed or removed{older}\n", short(h)),
        (Some(None), Some(h)) => {
            out += &format!(
                "  witnessed head {}: NOT FOUND: a run up to the witnessed head was changed or removed, or that head is older than the oldest run in the export\n",
                short(h)
            )
        }
        _ => {}
    }
    // What no run again can make, which only the chain holds: a witnessed head holds them too.
    if head.is_none() && r.runs > 0 {
        let said: Vec<&str> = NOT_HELD.iter().map(|(_, said)| *said).collect();
        out += &format!(
            "  held by the chain alone, not by running each run again (a witnessed head holds them too: give one with --head): of each run, {}\n",
            said.join(", ")
        );
    }
    if !r.bad_units.is_empty() {
        let units = r.bad_units.iter().map(|u| short(u)).collect::<Vec<_>>().join(", ");
        out += &if r.bad_units.len() == 1 {
            format!("  units: {units} DOESN'T MATCH: the export keeps under this fingerprint a version of the flow that ran, or a part of one, that cannot be read or has another fingerprint\n")
        } else {
            format!("  units: {units} DON'T MATCH: the export keeps under each of these fingerprints a version of the flow that ran, or a part of one, that cannot be read or has another fingerprint\n")
        };
    }

    let matched = r.reruns.iter().filter(|(_, x)| *x == Rerun::Matched).count();
    let mut not: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    let mut nothing: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for (seq, x) in &r.reruns {
        match x {
            Rerun::Skipped(why) => not.entry(why).or_default().push(*seq),
            Rerun::NothingRan(why) => nothing.entry(why).or_default().push(*seq),
            _ => {}
        }
    }
    // A run that matched with a step taken from the log matched given that step: the line that
    // says it matched says so, and the lines after name each such step.
    let on_trust = r.reruns.iter().filter(|(seq, x)| *x == Rerun::Matched && r.given.contains_key(seq)).count();
    // The count is of the runs that matched, not of all run again.
    out += &if matched == 1 { "  1 run, run again, did what its record says".to_string() } else { format!("  {matched} runs, run again, did what their records say") };
    out += &match on_trust {
        0 => "\n".to_string(),
        _ if matched == 1 => ", using what the record kept for a step, not computed again (named below)\n".to_string(),
        n => format!(", {n} of them using what the record kept for a step, not computed again (named below)\n"),
    };
    if !r.given.is_empty() {
        let seqs: Vec<u64> = r.given.keys().copied().collect();
        let nodes: usize = r.given.values().map(Vec::len).sum();
        let (runs, more) = runs_named(&seqs);
        out += &format!(
            "  {runs} {} checked using what the record kept for {nodes} step{} fed a secret, a token or another value the record does not hold (not computed again):\n",
            if more { "were" } else { "was" },
            if nodes == 1 { "" } else { "s" }
        );
        // By leaf and what it was fed: how many nodes, in which runs.
        let mut steps: BTreeMap<(&str, String), (usize, Vec<u64>)> = BTreeMap::new();
        for (seq, stood) in &r.given {
            for s in stood {
                let step = steps.entry((s.leaf.as_str(), s.fed())).or_default();
                step.0 += 1;
                if step.1.last() != Some(seq) {
                    step.1.push(*seq);
                }
            }
        }
        for ((leaf, fed), (nodes, seqs)) in &steps {
            out += &format!("    {leaf} fed {fed}: {nodes} step{} in {}, taken as recorded\n", if *nodes == 1 { "" } else { "s" }, runs_named(seqs).0);
        }
    }
    if !r.called_out.is_empty() {
        out += &format!(
            "  {} called out: the answer each call got is taken as recorded, held by the chain alone (and a witnessed head)\n",
            runs_named(&r.called_out).0
        );
    }
    if !r.ids_given.is_empty() {
        let (runs, more) = runs_named(&r.ids_given);
        let (were, whose) = if more { ("were", "each run's") } else { ("was", "the run's") };
        out += &format!(
            "  {runs} {were} checked using {whose} id in its record, not made again from what started the run: that held a value found only as the run went, which the record does not hold (a resume token, a guarded value a call answered or a row held, or a text computed from a secret, a piece of one a host sent back among them)\n"
        );
    }
    for (why, seqs) in &not {
        out += &format!("  {}\n", failed_to_check(seqs, why));
    }
    // Each reason is said of one run: before several, "each of" (`failed_to_check_state` too).
    for (why, seqs) in &nothing {
        let (runs, more) = runs_named(seqs);
        out += &format!("  nothing to run again for {}{runs}: {why}\n", if more { "each of " } else { "" });
    }
    for (seq, x) in &r.reruns {
        if let Rerun::Differs(what) = x {
            out += &format!("  run {seq} DIFFERS: {what}\n");
        }
    }
    // "The version's approval": that of the version of the flow that ran, which shows where it
    // sends each secret (`sent_secrets`).
    if r.secret_requests > 0 && r.secrets_outside.is_empty() {
        out += &if r.secret_requests == 1 {
            "  secrets: 1 outbound request carried a secret, and went to a host the version's approval shows that secret going to\n".to_string()
        } else {
            format!("  secrets: {} outbound requests carried a secret, each to a host the version's approval shows that secret going to\n", r.secret_requests)
        };
    }
    for (seq, name, host) in &r.secrets_outside {
        out += &format!("  run {seq} SENT the secret {name:?} to {host}, where the version's approval does not show it going\n");
    }
    if r.token_requests > 0 && r.tokens_outside.is_empty() {
        out += &if r.token_requests == 1 {
            "  tokens: 1 outbound request carried what a call answered to a secret, and went to a host the version's approval shows what is answered to that secret going to\n".to_string()
        } else {
            format!(
                "  tokens: {} outbound requests carried what a call answered to a secret, each to a host the version's approval shows what is answered to that secret going to\n",
                r.token_requests
            )
        };
    }
    for (seq, name, host) in &r.tokens_outside {
        out += &format!("  run {seq} SENT a token ({name}) to {host}, where the version's approval does not show what is answered to its secret going\n");
    }
    if let Some(s) = &r.states {
        let mut how = Vec::new();
        match s.beside.len() {
            0 => {}
            1 => how.push("1 of them ran beside another run, and began from a state a run before or beside it left or began with".to_string()),
            n => how.push(format!("{n} of them ran beside another run, and began from a state a run before or beside them left or began with")),
        }
        if !s.restored.is_empty() {
            how.push(format!("{} of them began after a restore, from the state the restore put back", s.restored.len()));
        }
        let beside = if how.is_empty() { String::new() } else { format!(" ({})", how.join("; ")) };
        let fresh = if s.fresh.is_empty() { String::new() } else { format!("{} began from nothing, as a deployment's first run does; ", runs_named(&s.fresh).0) };
        let began = match s.began.len() {
            1 => "1 run began from the state the run before it left".to_string(),
            n => format!("{n} runs began from the state the run before them left"),
        };
        let left = match s.left.len() {
            1 => "1 left what its writes make of the state it began with".to_string(),
            n => format!("{n} left what their writes make of the state they began with"),
        };
        out += &format!("  state: {fresh}{began}{beside}, and {left}\n");
        for (why, seqs) in &s.unchecked {
            out += &format!("  {}\n", failed_to_check_state(seqs, why));
        }
        for (seq, how) in &s.breaks {
            out += &format!("  run {seq}'s state DOESN'T FOLLOW: {how}\n");
        }
    }
    out += match (r.ok(), r.complete()) {
        (false, _) => "FAILED\n",
        (true, false) => INCOMPLETE,
        (true, true) => "ok\n",
    };
    // What ok may mean of a run that called out, said where it can't be missed.
    if r.ok() && !r.called_out.is_empty() {
        out += &format!("  ({} called out: the answers the calls got are the record's say-so, held by the chain)\n", runs_named(&r.called_out).0);
    }
    out
}

// What the report says of what it couldn't check: the owner's words (relayed 2026-12-27: the
// shape "Yes, that shape", the closing line "Yes, that line", the state "Yes, same wording").
// Each reason says "it" or "its" of one run, wherever it is made; here the runs are put in.

/// The last line of a report where nothing fails and not all of it was checked (exit 3).
pub(crate) const INCOMPLETE: &str = "INCOMPLETE: nothing here fails, but some of it Holon failed to check (said above)\n";

/// What starts a line saying what wasn't checked.
pub(crate) const FAILED_TO_CHECK: &str = "Failed to check";

/// The runs `seqs`, as the subject of a sentence: `run 4`, `runs 3, 5 and 9`, `14 runs (3, 5,
/// 9, …)`; and whether there is more than one.
fn runs_named(seqs: &[u64]) -> (String, bool) {
    named("run", seqs)
}

/// Items of one kind (`noun`, a run, a line, an event), as runs are named ([`runs_named`]):
/// `line 3`, `lines 3 and 7`, `14 lines (3, 4, …)`; and whether there is more than one.
fn named<T: std::fmt::Display>(noun: &str, items: &[T]) -> (String, bool) {
    match items {
        [one] => (format!("{noun} {one}"), false),
        [first @ .., last] if items.len() <= 10 => (format!("{noun}s {} and {last}", list(first)), true),
        _ => (format!("{} {noun}s ({})", items.len(), list(items)), true),
    }
}

/// `why` (of one run: "it read …", "it was sent a request body …"), said of the runs `seqs`.
fn said_of(seqs: &[u64], why: &str) -> String {
    let (runs, more) = runs_named(seqs);
    match () {
        _ if more && why.starts_with("it was ") => format!("{runs} were {}", &why["it was ".len()..]),
        _ if why.starts_with("it ") => format!("{runs} {}", &why["it ".len()..]),
        _ if why.starts_with("its ") => format!("{runs}'s {}", &why["its ".len()..]),
        _ => format!("{runs}: {why}"),
    }
}

/// A run or runs not run again, and why: `Failed to check: run 4 read notes.txt, …`.
fn failed_to_check(seqs: &[u64], why: &str) -> String {
    format!("{FAILED_TO_CHECK}: {}", said_of(seqs, why))
}

/// A part of the state of a run or runs not checked, and why (`where it began: …`, `what it left:
/// …`): `Failed to check where run 12 began: …`. Each reason is written of one run, so several
/// runs are each of them: `Failed to check where each of runs 3 and 5 began: …`.
fn failed_to_check_state(seqs: &[u64], why: &str) -> String {
    let (runs, more) = runs_named(seqs);
    let each = if more { "each of " } else { "" };
    match (why.strip_prefix("where it began: "), why.strip_prefix("what it left: ")) {
        (Some(rest), _) => format!("{FAILED_TO_CHECK} where {each}{runs} began: {rest}"),
        (_, Some(rest)) => format!("{FAILED_TO_CHECK} what {each}{runs} left: {rest}"),
        _ => format!("{FAILED_TO_CHECK} the state of {runs}: {why}"),
    }
}

fn list<T: std::fmt::Display>(items: &[T]) -> String {
    let shown: Vec<String> = items.iter().take(10).map(T::to_string).collect();
    shown.join(", ") + if items.len() > 10 { ", …" } else { "" }
}

/// `holon export <slug> [--server PORT|URL] [--to FOLDER] [--as NAME] [--max-files-bytes N |
/// --without-files]`: fetch a deployment's runs from a server, as the editor's "export runs" does,
/// and write them where `holon verify` reads them. The server and sign-in come from the one this
/// user runs here (local.rs), or `--server` and `HOLON_TOKEN`.
pub(crate) fn export(args: &[String]) -> i32 {
    let mut slug = None;
    let mut server = None;
    let mut files: Option<String> = None;
    let (mut to, mut name, mut out) = (None, None, None);
    let mut run: Option<u64> = None;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = args.next().cloned(),
            "--to" => to = args.next().cloned(),
            "--as" => name = args.next().cloned(),
            "--run" => match args.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(n) => run = Some(n),
                None => {
                    eprintln!("holon export: --run takes a run's number (holon runs <slug> lists them)");
                    return 2;
                }
            },
            "--without-files" => files = Some("without_files=1".into()),
            "--max-files-bytes" => match args.next().and_then(|v| budget_of(v)) {
                Some(n) => files = Some(format!("max_files_bytes={n}")),
                None => {
                    eprintln!("holon export: --max-files-bytes takes a size: 1048576, 64K, 10M or 2G");
                    return 2;
                }
            },
            // The whole path at once, as rc.7 and rc.8 took it.
            "-o" | "--out" => out = args.next().cloned(),
            "--help" | "-h" => {
                println!("{EXPORT_USAGE}");
                return 0;
            }
            _ if slug.is_none() && !a.starts_with('-') => slug = Some(a.clone()),
            _ => {
                eprintln!("holon export: no option {a:?}\n\n{EXPORT_USAGE}");
                return 2;
            }
        }
    }
    let Some(slug) = slug else {
        eprintln!("{EXPORT_USAGE}");
        return 2;
    };
    // One run's file is named for it.
    let name = name.or_else(|| run.map(|n| format!("{slug}-run-{n}.json")));
    let out = match export_path(&slug, to.as_deref(), name.as_deref(), out.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("holon export: {e}");
            return 2;
        }
    };
    let target = match local::target(server.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("holon export: {e}");
            return 1;
        }
    };
    let server = target.server.as_str();
    let query: Vec<String> = files.into_iter().chain(run.map(|n| format!("run={n}"))).collect();
    let path = format!("/deployments/{slug}/export{}", if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) });
    let (code, response) = match local::request(&target, "GET", &path, None, Duration::from_secs(120)) {
        Ok(answered) => answered,
        Err(e) => {
            eprintln!("holon export: {e}");
            eprintln!("holon export: is holon serve running there? --server takes the port or address it printed");
            return 1;
        }
    };
    if code >= 400 {
        let body = response.into_string().unwrap_or_default();
        let why = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| body.trim().to_string());
        eprintln!("holon export: {server} answered {code}: {why}");
        if code == 401 {
            eprintln!("holon export: {}", local::sign_in_hint(server, target.from));
        }
        return 1;
    }
    // Read as every command reads a server's answer: whole, or said not to be.
    let body = match local::read_answer(response.into_reader(), local::MAX_ANSWER) {
        Ok(body) => body,
        Err(why) => {
            eprintln!("holon export: {server} answered {code}, and its answer couldn't be read: {why}");
            return 1;
        }
    };
    let export: Export = match serde_json::from_str(&body) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("holon export: {server} didn't answer with runs: {e}");
            return 1;
        }
    };
    // Its owner's only, as the log it is a copy of.
    let written = match out.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(dir) => std::fs::create_dir_all(dir).and_then(|()| holon_host::write_atomically(&out, body.as_bytes())),
        None => holon_host::write_atomically(&out, body.as_bytes()),
    };
    if let Err(e) = written {
        eprintln!("holon export: can't write {}: {e}", out.display());
        return 1;
    }
    let head = export.head.get(..12).unwrap_or(&export.head);
    // Where it is in full, so the hint below runs from any folder.
    let path = std::path::absolute(&out).unwrap_or(out).display().to_string();
    let arg = if path.contains(' ') { format!("\"{path}\"") } else { path.clone() };
    let events = match export.events.len() {
        0 => String::new(),
        1 => " and its 1 event".to_string(),
        n => format!(" and its {n} events"),
    };
    match run {
        Some(n) => println!("wrote {path}: run {n} of {slug:?}, its hash {head}"),
        None => println!("wrote {path}: {} runs of {slug:?}{events}, head {head}", export.lines.len()),
    }
    if let Some(l) = &export.files_left_out {
        let s = if l.files == 1 { "" } else { "s" };
        println!("left out the text of {} file{s} its runs read ({} bytes): holon verify --files <folder> checks those runs", l.files, l.bytes);
    }
    if export.files_not_kept > 0 {
        let n = export.files_not_kept;
        let s = if n == 1 { "" } else { "s" };
        println!("the server no longer keeps the text of {n} file{s} its runs read (swept after their folder's keep): holon verify --files <folder> checks those runs");
    }
    println!("check it anywhere: holon verify {arg}");
    0
}

/// A size as `--max-files-bytes` takes it: bytes, or with K, M or G (KiB, MiB, GiB), a B after it
/// optional.
pub(crate) fn budget_of(v: &str) -> Option<u64> {
    let v = v.trim().to_ascii_uppercase();
    let v = v.strip_suffix('B').unwrap_or(&v);
    let (digits, unit) = match v.char_indices().last()? {
        (i, 'K') => (&v[..i], 1u64 << 10),
        (i, 'M') => (&v[..i], 1 << 20),
        (i, 'G') => (&v[..i], 1 << 30),
        _ => (v, 1),
    };
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

/// Where `holon export` writes: `--to` (a folder, default here) and `--as` (a name, default
/// `<slug>-runs.json`, `.json` added when it has no extension), or `-o`, the whole path.
pub(crate) fn export_path(slug: &str, to: Option<&str>, name: Option<&str>, out: Option<&str>) -> Result<std::path::PathBuf, String> {
    use std::path::{Path, PathBuf};
    if let Some(out) = out {
        if to.is_some() || name.is_some() {
            return Err("-o is the whole path: give it, or --to and --as, not both".into());
        }
        return Ok(PathBuf::from(out));
    }
    let name = match name {
        Some(n) if n.contains(['/', '\\']) => return Err(format!("--as takes a file name ({n:?} is a path): the folder goes in --to")),
        Some(n) if n.trim().is_empty() => return Err("--as needs a file name".into()),
        Some(n) if Path::new(n).extension().is_none() => format!("{n}.json"),
        Some(n) => n.to_string(),
        None => format!("{slug}-runs.json"),
    };
    Ok(Path::new(to.unwrap_or("")).join(name))
}

const EXPORT_USAGE: &str = "usage: holon export <slug> [options]

  Writes a deployment's runs to a file for holon verify: its run log exactly as written, and
  every unit its runs ran. With them come the texts of the files they read that their log keeps
  only by hash (a big file, or part of one), and of the request bodies it keeps so (past 64 KiB);
  it says what it left out.

  --to FOLDER              the folder to write in (default this one; made if it isn't there)
  --as NAME                the file's name (default <slug>-runs.json, <slug>-run-N.json)
  --run N                  run N alone: its line as written, which names the hash of the one
                           before it, and the units and files it ran and read
  --max-files-bytes N      ship the files' texts up to N bytes in all (64K, 10M, 2G), the
                           oldest runs' first
  --without-files          ship none of them: holon verify checks those runs with --files
  --server PORT|URL        which holon server to ask (see below)

examples:
  holon export shop
  holon export shop --to backups --as shop-2026-11.json
  holon export shop --run 42
  holon export file-audit --max-files-bytes 10M

  From the holon serve you run on this machine, signed in as you; with several running,
  --server <port> picks one. A server elsewhere: --server <URL> (or HOLON_SERVER), signed in
  as you with holon login (and with none running here, the one you signed in to needs no
  --server), or as an agent or a service with its token in HOLON_TOKEN.";

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards: what the report couldn't check is said in the owner's shape (relayed 2026-12-27):
    /// `Failed to check: run 4 …` for one run, `runs 3, 5 and 9 …` for up to ten, `14 runs (3, 5,
    /// …)` for more, each reason's "it", "its" and "it was" said of them; a state's as `Failed to
    /// check where run 12 began: …` or `what run 12 left: …`, and of several runs `where each of
    /// runs 3 and 5 began: …`, as its reason is written of one run.
    /// Why: each reason is made where its check is, saying "it" of one run; only this puts the
    /// runs in, so a reason made anywhere reads as the others do.
    /// If it fails: `runs_named`, `said_of` or `failed_to_check_state` no longer give the shape.
    #[test]
    fn what_wasnt_checked_is_said_of_its_runs_in_one_shape() {
        let read = "it read notes.txt, whose text the export does not hold";
        assert_eq!(failed_to_check(&[4], read), "Failed to check: run 4 read notes.txt, whose text the export does not hold");
        assert_eq!(failed_to_check(&[3, 5, 9], read), "Failed to check: runs 3, 5 and 9 read notes.txt, whose text the export does not hold");
        let many: Vec<u64> = (1..=14).collect();
        assert_eq!(failed_to_check(&many, read), "Failed to check: 14 runs (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, …) read notes.txt, whose text the export does not hold");
        let recorded = "it was recorded by Holon 0.2.0 (record format 2); this Holon checks format 1; check the export with Holon 0.2.0";
        assert_eq!(failed_to_check(&[7], recorded), "Failed to check: run 7 was recorded by Holon 0.2.0 (record format 2); this Holon checks format 1; check the export with Holon 0.2.0");
        assert_eq!(failed_to_check(&[7, 8], recorded), "Failed to check: runs 7 and 8 were recorded by Holon 0.2.0 (record format 2); this Holon checks format 1; check the export with Holon 0.2.0");
        let sent = "it was sent a request body of 70000 bytes, of which the export holds only the fingerprint";
        assert_eq!(failed_to_check(&[3, 5], sent), "Failed to check: runs 3 and 5 were sent a request body of 70000 bytes, of which the export holds only the fingerprint");
        // Each skipped reason begins "it" and a verb in the past ("it read", "it made", "it used",
        // "it stored", "it answered", "it tried", "it crashed", "it went", "it began", "it was"),
        // which several runs take as they are; none "it is" or "it has". One that began "its"
        // would read "run 4's".
        assert_eq!(
            failed_to_check(&[3, 5], "it crashed, and the record keeps nothing done before the crash (the record's error: boom)"),
            "Failed to check: runs 3 and 5 crashed, and the record keeps nothing done before the crash (the record's error: boom)"
        );
        assert_eq!(failed_to_check(&[3, 5], "it computed a number from the secret api_key: x"), "Failed to check: runs 3 and 5 computed a number from the secret api_key: x");
        assert_eq!(failed_to_check(&[4], "its step `hash` computed a number"), "Failed to check: run 4's step `hash` computed a number");
        assert_eq!(failed_to_check_state(&[12], NONE_BEFORE), format!("Failed to check where run 12 began: {}", &NONE_BEFORE["where it began: ".len()..]));
        assert_eq!(failed_to_check_state(&[3, 5], LOST_AT_START), format!("Failed to check what each of runs 3 and 5 left: {}", &LOST_AT_START["what it left: ".len()..]));
        assert_eq!(failed_to_check_state(&[3, 5], NONE_BEFORE), format!("Failed to check where each of runs 3 and 5 began: {}", &NONE_BEFORE["where it began: ".len()..]));
    }

    /// Guards: the command line reference says what `holon verify --help` says a witnessed head
    /// proves, and what it doesn't.
    /// Why: the two were written apart; the reference said only that the head is in the export,
    /// and the usage was corrected without it (audit R49).
    #[test]
    fn the_references_head_proves_what_the_usage_says() {
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let usage = words(USAGE);
        let head = usage.split("--head HEX a head a witness holds: check it is in the export, ").nth(1).expect("the usage's --head");
        let proves = head[..head.find("--files").expect("--files after --head")].trim_end();
        let cli = words(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/manual/reference/cli.md")).unwrap());
        let said = format!("`--head` checks that a head a witness holds is in the export, {proves}.");
        assert!(cli.contains(&said), "docs/manual/reference/cli.md's holon verify should say: {said}");
    }

    /// Guards: what an entry says of its secrets holds together (`listed_secrets`). Its list is a
    /// kind and a commitment for a version it names; a mark of the version a run was given of a
    /// secret kept here reads the fingerprint its list has; two marks of one version read one
    /// fingerprint; and one value has one commitment in every run of an export.
    /// Why: a run computed on its marks (`Asserting::computes`) and a commitment a reader later
    /// checks a value against both rest on the marks and the list saying the same thing. An
    /// entry put together from parts of two runs, or a commitment changed in one line, would
    /// otherwise pass.
    /// If it fails: the row named says which of those a line can now break unseen, or which
    /// sound line is now said to differ (a reference's mark, a look-alike the run wrote itself).
    #[test]
    fn what_an_entry_says_of_its_secrets_holds_together() {
        let hex = |c: char| c.to_string().repeat(64);
        let kept = |kind: &str, commitment: &str| recorder::Committed { kind: kind.into(), commitment: commitment.into(), server: false };
        let entry = |seq: u64, shown: &str, c: recorder::Committed| LogEntry {
            seq,
            secrets: BTreeMap::from([("k".to_string(), shown.to_string())]),
            committed: BTreeMap::from([("k".to_string(), c)]),
            escaped: true,
            ..LogEntry::default()
        };
        let line = |texts: &[&str]| serde_json::json!({ "request": { "headers": texts, "nested": [{ "deep": texts }] } }).to_string();
        let computed = |hashes: &[&str]| LogEntry { derived: hashes.iter().map(|h| h.to_string()).collect(), ..entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))) };
        let same = "‹secret:k v2 #aaaaaaaa›";
        // (what the entry says, the texts its line holds, why it doesn't hold together)
        let rows: Vec<(&str, LogEntry, Vec<&str>, Option<&str>)> = vec![
            ("no mark at all", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec!["plain"], None),
            ("marks that read as the list does", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "Bearer ‹secret:k v2 #aaaaaaaa›"], None),
            ("a mark of the given version with another fingerprint", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹secret:k v2 #bbbbbbbb›"], Some("for version 2 of the secret \"k\" reads #bbbbbbbb")),
            ("an older version's mark, alone", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹secret:k v1 #cccccccc›"], None),
            ("an older version's marks, two fingerprints", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec!["‹secret:k v1 #cccccccc›", "‹secret:k v1 #dddddddd›"], Some("for version 1 of the secret \"k\" reads #")),
            ("a reference's mark, other than it was given: its value may change under a version", entry(1, "v2 #aaaaaaaa", kept("reference", &hex('1'))), vec!["‹secret:k v2 #bbbbbbbb›"], None),
            ("a reference's marks, two fingerprints in one line", entry(1, "v2 #aaaaaaaa", kept("reference", &hex('1'))), vec!["‹secret:k v2 #bbbbbbbb›", "‹secret:k v2 #cccccccc›"], Some("for version 2 of the secret \"k\" reads #")),
            ("a look-alike the run wrote itself, escaped", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹‹secret:k v2 #bbbbbbbb›"], None),
            ("another secret's mark", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹secret:other v2 #bbbbbbbb›"], None),
            ("a token's mark and a tainted value's", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹token:answer access_token #bbbbbbbb›", "‹taint:authorization›"], None),
            ("a value never kept's mark, its look-alike escaped", entry(1, "v2 #aaaaaaaa", kept("local", &hex('1'))), vec![same, "‹never_keep:cvc›", "‹‹never_keep:cvc›"], None),
            ("a kind that isn't one", entry(1, "v2 #aaaaaaaa", kept("here", &hex('1'))), vec![same], Some("is not written as the server writes one")),
            ("a commitment cut short", entry(1, "v2 #aaaaaaaa", kept("local", "abcd")), vec![same], Some("is not written as the server writes one")),
            ("a commitment that isn't hex", entry(1, "v2 #aaaaaaaa", kept("local", &hex('z'))), vec![same], Some("is not written as the server writes one")),
            ("a commitment to a version it doesn't list", entry(1, "the second", kept("local", &hex('1'))), vec![], Some("does not say which version of it the run was given")),
            // What it computed from a secret: each mark the start of a hash its entry lists.
            ("a computed value's mark, its hash listed", computed(&[&hex('3'), &hex('7')]), vec!["Basic ‹derived #77777777›", "‹derived #33333333›"], None),
            ("a computed value's mark with no hash listed", computed(&[&hex('3')]), vec!["‹derived #77777777›"], Some("is not the first 8 digits of any fingerprint")),
            ("a computed value's mark, nothing listed", computed(&[]), vec!["‹derived #77777777›"], Some("is not the first 8 digits of any fingerprint")),
            ("a computed value's mark cut short", computed(&[&hex('3')]), vec!["‹derived #3333›"], Some("is not the first 8 digits of any fingerprint")),
            ("a look-alike of one the run wrote itself, escaped", computed(&[]), vec!["‹‹derived #77777777›"], None),
            ("hashes listed out of order", computed(&[&hex('7'), &hex('3')]), vec![], Some("are not each 64 hex digits, once each and in order")),
            ("a hash listed twice", computed(&[&hex('3'), &hex('3')]), vec![], Some("are not each 64 hex digits, once each and in order")),
            ("a listed hash that isn't one", computed(&["abcd"]), vec![], Some("are not each 64 hex digits, once each and in order")),
        ];
        for (what, entry, texts, why) in rows {
            let said = listed_secrets(&entry, &line(&texts), &mut BTreeMap::new());
            match why {
                None => assert_eq!(said, None, "{what}"),
                Some(why) => assert!(said.as_deref().is_some_and(|s| s.contains(why)), "{what}: {said:?}"),
            }
        }
        // Across an export: one value, one commitment; another version, another value of a
        // reference under one version, and the server's secret of the same name each have their own.
        let mut seen = BTreeMap::new();
        let mut says = |e: LogEntry| listed_secrets(&e, &line(&[]), &mut seen);
        assert_eq!(says(entry(0, "v2 #aaaaaaaa", kept("local", &hex('1')))), None);
        assert_eq!(says(entry(1, "v2 #aaaaaaaa", kept("local", &hex('1')))), None, "the same again");
        assert_eq!(says(entry(2, "v3 #aaaaaaaa", kept("local", &hex('2')))), None, "another version");
        assert_eq!(says(entry(3, "v2 #bbbbbbbb", kept("reference", &hex('3')))), None, "another value");
        assert_eq!(says(entry(4, "v2 #aaaaaaaa", recorder::Committed { server: true, ..kept("local", &hex('4')) })), None, "the server's");
        let other = says(entry(5, "v2 #aaaaaaaa", kept("local", &hex('5'))));
        assert_eq!(other.as_deref(), Some("its record's commitment to version 2 of the secret \"k\" (fingerprint #aaaaaaaa) is not the one run 0's record gives for the same value"));
    }

    /// Guards: every leaf `verify` computes on a placeholder (`Asserting::computes`, by core's
    /// `taint::on_a_mark`) gives with the placeholder what it gives with the value: computed
    /// with a secret's value and its result written as the log writes it, it is what it gives
    /// computed with the log's marks. Every leaf of the catalog, inputs made from each port's
    /// type, each holding a secret in a text, a list and a record.
    /// Why: `verify` reports such a leaf as checked, and holds the log's record of it to what it
    /// computes. A leaf on the list that orders by a text, or writes it as JSON, would make a
    /// sound export differ, or pass a record that isn't the run's.
    /// If it fails: the leaf named isn't exact on a mark for those inputs: take it off core's
    /// list, or narrow `computes`.
    #[test]
    fn a_leaf_computed_on_a_mark_gives_what_it_gives_with_the_value() {
        use holon_core::taint::OnAMark;
        // Two secrets, the first with what JSON escapes; each written by the log with a
        // fingerprint, as a run's entry shows it.
        let (secret, other) = ("s3cr3t \"quoted\" \\ é value", "an0ther-secret-value");
        let mut resolved = secrets::Resolved::default();
        resolved.current = BTreeMap::from([("k".to_string(), zeroize::Zeroizing::new(secret.to_string())), ("o".to_string(), zeroize::Zeroizing::new(other.to_string()))]);
        resolved.shown = BTreeMap::from([("k".to_string(), "v1 #0a0b0c0d".to_string()), ("o".to_string(), "v2 #1a1b1c1d".to_string())]);
        let vault: secrets::Vault = std::sync::Arc::new(crate::sync::Mutex::new(resolved));
        let redactor = secrets::Redactor::of(&vault);
        let marks = Marks::new();
        // A value as the log writes it, read as `verify` reads it.
        let logged = |v: &Value| {
            let mut s = SValue::from_core(v);
            redactor.svalue(&mut s);
            marks.read(&s, false)
        };
        let text = |t: &str| Value::Text(t.to_string());
        let texts = [text(secret), text(&format!("Bearer {secret}")), text(other), text("plain text"), text(&format!("{secret}, then {other}")), text(&format!("Bearer {other}"))];
        let of = |ty: &holon_core::Type, pick: usize| -> Value {
            use holon_core::Type::*;
            let t = |i: usize| texts[(pick + i) % texts.len()].clone();
            match ty {
                Number => Value::Number((pick % 3) as f64),
                Boolean => Value::Boolean(pick.is_multiple_of(2)),
                Text => t(0),
                List(_) => Value::List(vec![t(0), t(1), text("b"), t(2), t(0)]),
                Record => Value::Record(BTreeMap::from([("id".to_string(), t(0)), ("z".to_string(), t(1)), ("a".to_string(), Value::List(vec![t(2)]))])),
                _ => match pick % 4 {
                    0 => t(0),
                    1 => Value::List(vec![t(0), t(1)]),
                    2 => Value::Record(BTreeMap::from([("id".to_string(), t(0)), ("n".to_string(), Value::Number(1.0))])),
                    _ => t(3),
                },
            }
        };
        let asserting = Asserting::from_timeline(&[], &marks, false, taint::SecretFed::default());
        let resolver = holon_core::MapResolver::new();
        let mut computed: BTreeMap<&str, usize> = BTreeMap::new();
        for name in holon_core::GENESIS.iter().copied().filter(|n| holon_core::taint::on_a_mark(n).is_some()) {
            let unit = holon_core::interface_of(name).unwrap_or_else(|| panic!("{name} has an interface"));
            for case in 0..48usize {
                let real: Vec<Option<Value>> = unit.inputs.iter().enumerate().map(|(i, p)| Some(of(&p.ty, case / (i + 1) + i * 5))).collect();
                let marked: Vec<Option<Value>> = real.iter().map(|v| v.as_ref().map(&logged)).collect();
                let refs: Vec<Option<&Value>> = marked.iter().map(Option::as_ref).collect();
                if !refs.iter().flatten().any(|v| marks.carried(v)) {
                    continue;
                }
                let Some(how) = asserting.computes(name, &refs) else { continue };
                *computed.entry(name).or_default() += 1;
                let with_the_value: Vec<Option<Value>> = holon_core::eval(&unit, &real, &resolver).iter().map(|o| o.as_ref().map(&logged)).collect();
                let with_the_mark: Vec<Option<Value>> = match how {
                    OnAMark::Moves => holon_core::eval(&unit, &marked, &resolver).into_vec(),
                    OnAMark::Compares => asserting.compared(name, &unit, &refs),
                };
                assert_eq!(with_the_mark, with_the_value, "{name}, case {case}: fed {marked:?}");
            }
        }
        // None is on the list and never tried: a leaf added to it is held here from then on.
        for name in holon_core::GENESIS.iter().copied().filter(|n| holon_core::taint::on_a_mark(n).is_some()) {
            assert!(computed.get(name).is_some_and(|&n| n > 0), "{name} is on core's list and no case computed it: {computed:?}");
        }
        // And the comparisons met both answers, a secret under another name among them.
        let same = [Some(logged(&text(&format!("Bearer {secret}")))), Some(logged(&text(&format!("Bearer {secret}"))))];
        let apart = [Some(logged(&text(secret))), Some(logged(&text(other)))];
        let unit = holon_core::interface_of("secure_equals").unwrap();
        let refs = |v: &[Option<Value>; 2]| -> Vec<Option<Value>> { v.to_vec() };
        let gave = |v: &[Option<Value>; 2]| asserting.compared("secure_equals", &unit, &refs(v).iter().map(Option::as_ref).collect::<Vec<_>>());
        assert_eq!((gave(&same), gave(&apart)), (vec![Some(Value::Boolean(true))], vec![Some(Value::Boolean(false))]));
        // A mark of a value found under a key, tainted or never kept, tells nothing apart: a
        // comparison of one isn't computed, moving one is. Each kind as `Marks::read` gives it
        // from what the log wrote.
        for logged in ["‹taint:authorization›", "‹never_keep:cvc›"] {
            let read = marks.read(&SValue::Text(logged.into()), false);
            assert!(marks.carried(&read), "{logged}");
            let mark = Some(read);
            assert_eq!(asserting.computes("secure_equals", &[mark.as_ref(), same[0].as_ref()]), None, "{logged}");
            assert_eq!(asserting.computes("concat", &[mark.as_ref(), same[0].as_ref()]), Some(OnAMark::Moves), "moving {logged} is");
        }
        let fed: BTreeSet<String> = marks.never_kept_in(&marks.read(&SValue::Text("cvc=‹never_keep:cvc›".into()), false));
        assert_eq!(fed, BTreeSet::from(["cvc".to_string()]), "a step fed one names its key");
    }

    /// Guards: what verify says a witnessed head proves names the runs it covers: from the oldest
    /// run in the export to the head's, and, when the log was trimmed to its newest runs, that it
    /// says nothing of the older ones; whether the chain holds there or breaks.
    /// Why: a witnessed head is the hash of one line, chained back through every run before it,
    /// but only the runs an export holds can be checked against it. "No run up to it was changed"
    /// read as every run since the deployment began, where a trimmed export (the newest 500 by
    /// default) can't say so of any run before its first (launch review B6).
    /// If it fails: verify says more than the export holds, and a reader takes a trimmed export
    /// as proof of runs it doesn't have (the message shows the line).
    #[test]
    fn what_a_witnessed_head_proves_is_named_from_the_oldest_run_here() {
        let head = "ab".repeat(32);
        // Trimmed, the oldest run here, the head's run, where the chain breaks.
        for (trimmed, first, seq, breaks) in [(false, 0, 2, vec![]), (true, 500, 742, vec![]), (true, 500, 742, vec![600]), (false, 0, 5, vec![3]), (true, 742, 742, vec![])] {
            let r = Report {
                deployment: "shop".into(),
                runs: (seq - first + 1) as usize,
                first: Some(first),
                last: Some(seq),
                trimmed,
                breaks: breaks.clone(),
                head_matches: true,
                events_head_matches: true,
                witnessed: Some(Some(seq)),
                ..Default::default()
            };
            let said = describe(&r, Some(&head));
            let line = said.lines().find(|l| l.contains("witnessed head")).unwrap_or_else(|| panic!("no witnessed line in:\n{said}"));
            let covered = if first == seq { format!("run {seq}, so it wasn't") } else { format!("runs from {first} to {seq} were") };
            let covered = if first == seq || !breaks.is_empty() { covered } else { format!("no run from {first} to {seq} was") };
            assert!(line.contains(&covered), "trimmed {trimmed}, runs {first} to {seq}, breaks {breaks:?}: {line}");
            assert_eq!(line.contains("older runs were trimmed, and the witnessed head says nothing of them"), trimmed, "{line}");
            assert!(!line.contains("up to it"), "{line}");
        }
    }

    /// Guards: a line of the report that names one item says it in the singular, its label too
    /// (`line 3 ISN'T A RUN`, `units: … DOESN'T MATCH`: the owner's answer, "Yes, singular"),
    /// and one naming several names them as a list, as runs are (`lines 3 and 7 AREN'T RUNS`,
    /// `runs 17 and 30`); a stretch of runs the server couldn't write, one or several.
    /// Why: a reason written for several reads wrong of one ("1 runs", "lines 3 AREN'T RUNS"), and
    /// "3, 7" reads as one number cut short.
    /// If it fails: `describe` no longer picks its words by one item or several, or `named` no
    /// longer names items as `runs_named` names runs (the message shows the report).
    #[test]
    fn one_item_is_said_in_the_singular_and_several_as_a_list() {
        let said = |r: Report| describe(&Report { deployment: "notes-api".into(), head_matches: true, events_head_matches: true, events: 9, ..r }, None);
        let (a, b) = ("3f9c2a7be01d".repeat(5), "8e2155aa01cc".repeat(5));
        let one = said(Report { runs: 1, first: Some(5), last: Some(5), bad_lines: vec![3], breaks: vec![17], bad_units: vec![a.clone()], event_breaks: vec![2], bad_event_lines: vec![3], lost: vec![(17, 17)], gaps: vec![(5, 5)], ..Default::default() });
        for line in [
            "notes-api: 1 run, run 5\n",
            "  chain: BROKEN at run 17: its record does not name the fingerprint of the one before it, so records were changed, removed or inserted outside Holon\n",
            "  line 3 ISN'T A RUN: it cannot be read as a run's record, so it was changed into something else\n",
            "  run 17 is not in the export: the server could not write its record, and the record after it says so\n",
            "  run 5 MISSING: no record says the server could not write it, so it was removed and the records after it chained again\n",
            "  events: 9, chain BROKEN at event 2: the event does not name the fingerprint of the one before it, so events were changed, removed or inserted outside Holon\n",
            "  event line 3 is not an event: a crash cut it short, or it was changed\n",
            "  units: 3f9c2a7be01d DOESN'T MATCH: the export keeps under this fingerprint a version of the flow that ran, or a part of one, that cannot be read or has another fingerprint\n",
        ] {
            assert!(one.contains(line), "{line}in:\n{one}");
        }
        let several = said(Report { runs: 42, first: Some(1), last: Some(42), bad_lines: vec![3, 7], breaks: vec![17, 30], bad_units: vec![a, b], event_breaks: vec![2, 5], bad_event_lines: vec![3, 4], lost: vec![(17, 19)], gaps: vec![(5, 7)], ..Default::default() });
        for line in [
            "notes-api: 42 runs, runs 1 to 42\n",
            "  chain: BROKEN at runs 17 and 30: the record of each does not name the fingerprint of the one before it, so records were changed, removed or inserted outside Holon\n",
            "  lines 3 and 7 AREN'T RUNS: they cannot be read as runs' records, so they were changed into something else\n",
            "  runs 17 to 19 are not in the export: the server could not write their records, and the record after them says so\n",
            "  runs 5 to 7 MISSING: no record says the server could not write them, so they were removed and the records after them chained again\n",
            "  events: 9, chain BROKEN at events 2 and 5: each does not name the fingerprint of the one before it, so events were changed, removed or inserted outside Holon\n",
            "  event lines 3 and 4 are not events: a crash cut them short, or they were changed\n",
            "  units: 3f9c2a7be01d, 8e2155aa01cc DON'T MATCH: the export keeps under each of these fingerprints a version of the flow that ran, or a part of one, that cannot be read or has another fingerprint\n",
        ] {
            assert!(several.contains(line), "{line}in:\n{several}");
        }
        let stretches = said(Report { runs: 30, first: Some(1), last: Some(30), lost: vec![(17, 17), (20, 22)], ..Default::default() });
        assert!(stretches.contains("  runs 17, 20 to 22 are not in the export: the server could not write their records, and the record after each stretch says so\n"), "{stretches}");
    }

    #[test]
    fn a_files_budget_is_bytes_or_k_m_g() {
        assert_eq!([budget_of("1048576"), budget_of("64K"), budget_of("10m"), budget_of("2GB"), budget_of("0")], [Some(1 << 20), Some(64 << 10), Some(10 << 20), Some(2 << 30), Some(0)]);
        assert_eq!([budget_of("lots"), budget_of("-1"), budget_of("K"), budget_of("99999999999G")], [None; 4]);
    }

    /// A record's unit nested deeper than the server runs is refused before it is run again, as
    /// the server refuses it before it runs: the bound `units::closure` holds, counted the same.
    #[test]
    fn a_unit_nested_past_the_servers_bound_is_not_run_again() {
        use crate::units::MAX_CLOSURE_DEPTH;
        let mut refs = std::collections::BTreeMap::new();
        let leaf = [7u8; 32];
        refs.insert(leaf, vec![]);
        // A chain of `levels` units over the leaf, the leaf counted: its root's hash (made up; the
        // bound reads only the references).
        let chain = |refs: &mut std::collections::BTreeMap<Hash, Vec<Hash>>, levels: usize| {
            let mut below = leaf;
            for k in 1..levels {
                let mut h = [0u8; 32];
                h[..8].copy_from_slice(&(levels as u64).to_le_bytes());
                h[8..16].copy_from_slice(&(k as u64).to_le_bytes());
                refs.insert(h, vec![below]);
                below = h;
            }
            to_hex(&below)
        };
        let at = chain(&mut refs, MAX_CLOSURE_DEPTH);
        let past = chain(&mut refs, MAX_CLOSURE_DEPTH + 1);
        assert_eq!(past_bounds(&at, &refs, &MapResolver::new()), None);
        assert_eq!(
            past_bounds(&past, &refs, &MapResolver::new()),
            Some(format!("its record says the run ran a version of the flow whose parts nest more than {MAX_CLOSURE_DEPTH} levels deep, deeper than the server runs"))
        );
        // A unit the export doesn't hold, or a name that isn't a hash, is left to the rerun to say.
        assert_eq!(past_bounds(&to_hex(&[9u8; 32]), &refs, &MapResolver::new()), None);
        assert_eq!(past_bounds("nope", &refs, &MapResolver::new()), None);
    }

    /// Nor is one whose closure holds a unit `validate` refuses, which the server doesn't run.
    #[test]
    fn a_unit_that_doesnt_validate_is_not_run_again() {
        use holon_core::{Edge, Port, Type, Unit, UnitBody, BOUNDARY};
        let mut resolver = MapResolver::new();
        let clock = resolver.insert(Unit { params: vec![], ..holon_core::interface_of("clock").unwrap() }).unwrap();
        let out = vec![Port { name: "out".into(), ty: Type::Number }];
        let bad = Unit { body: UnitBody::Composite { children: vec![clock], edges: vec![Edge { from_child: 0, from_port: 3, to_child: BOUNDARY, to_port: 0 }] }, params: vec![], inputs: vec![], outputs: out.clone() };
        let bad = resolver.insert(bad).unwrap();
        let good = Unit { body: UnitBody::Composite { children: vec![clock], edges: vec![Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 }] }, params: vec![], inputs: vec![], outputs: out };
        let good = resolver.insert(good).unwrap();
        let wrapper = resolver.insert(Unit { body: UnitBody::Composite { children: vec![bad], edges: vec![] }, params: vec![], inputs: vec![], outputs: vec![] }).unwrap();
        let refs = std::collections::BTreeMap::from([(clock, vec![]), (bad, vec![clock]), (good, vec![clock]), (wrapper, vec![bad])]);
        for root in [bad, wrapper] {
            let why = past_bounds(&to_hex(&root), &refs, &resolver).expect("refused");
            assert!(
                why.contains(&to_hex(&bad)) && why.contains("has no such output") && why.contains("and the server does not run such a version (part ") && why.ends_with(')'),
                "{why}"
            );
        }
        assert_eq!(past_bounds(&to_hex(&good), &refs, &resolver), None);
    }
}
