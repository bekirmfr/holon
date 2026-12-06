//! Who uses this server, and how they get in: its principals, kept in `--accounts` (default
//! `.holon-accounts.json` beside the other state, owner-only).
//!
//! - **First run.** A server without accounts answers nothing but its setup: it prints a one-time
//!   setup code at startup (or takes `HOLON_SETUP_CODE`), and whoever enters it in the editor
//!   creates the first admin. Nobody else on the network can claim it first; a few wrong codes
//!   lock setting up from their address for a minute.
//! - **Principals** have a name, unique across kinds, and a kind, which says who it is and which
//!   roles it may hold (docs/L4s/access-and-approvals-L4.md §3, §5.1). What each one holds is in
//!   the access document beside this file (bindings.rs), which the book changes with it: a
//!   principal is made with a role bound to it on the host (`viewer`: reads; `editor`: also saves,
//!   deploys, runs; `admin`: also writes secrets and manages the server; `agent`: reads, proposes
//!   and calls; can.rs), and goes with what is bound to it. Once a person is set up, no change
//!   leaves the host without an enabled person holding admin:
//!   - a **person** (viewer, editor or admin) signs in with a password, kept as an argon2id hash,
//!     through an identity provider, or through the run file. Signing in gives a session token
//!     (`hs_…`, for 7 days); a few wrong passwords in a row lock that name for a minute, from
//!     their address, and many from anywhere lock it for a quarter of an hour, but where it
//!     signed in before (`NAME_MAX_WRONG`); signing out of a provider's sign-in keeps its ID token refused until it
//!     expires;
//!   - an **agent** (agent or viewer) and a **service** (viewer or editor) sign in with their own
//!     API tokens (`ht_…`), and have an owner, the person answerable for them.
//! - **Invites.** An admin adds a person by name and role and gets a one-time link (`hi_…`, for
//!   7 days): its holder sets their own password and is signed in. A reset is a new link.
//! - **API tokens** belong to an agent or a service: made by an admin or its owner, shown once,
//!   revoked any time. Disabling the principal stops its tokens.
//! - **Signing in through an identity provider** (oidc.rs), optional: an admin sets the issuer
//!   and client id; someone signing in is matched to the account with their email the first
//!   time, then by their subject there.
//!
//! Only hashes of tokens are kept, never the tokens; passwords only as argon2id hashes.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use crate::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use serde::{Deserialize, Serialize};

use crate::access::Role;
use crate::bindings::{self, Binding, Bindings, Document, Scope, Subject};
use crate::deploy::epoch_now;

const SESSION_SECONDS: u64 = 7 * 24 * 3600;
const INVITE_SECONDS: u64 = 7 * 24 * 3600;
/// The shortest password accepted.
pub(crate) const MIN_PASSWORD: usize = 10;
/// Wrong passwords in a row before a name is locked, and for how long.
const MAX_FAILURES: u32 = 5;
const LOCKED_FOR: Duration = Duration::from_secs(60);
/// What whoever asked for a change is told when the accounts file can't be written.
pub(crate) const UNWRITTEN: &str = "the accounts file couldn't be written";

/// A ceiling on a name's wrong passwords from every address together: past `NAME_MAX_WRONG` in
/// `NAME_WINDOW`, it is refused from each address it hasn't signed in from, until the window
/// ends. Guesses spread over many addresses (each under `MAX_FAILURES`) are capped, about two
/// thousand a day, and its owner isn't kept out where they signed in before (`NameTries::known`).
/// Setup codes have none: no address has set up the server before, so a ceiling would let anyone
/// on the network keep it from being set up, and the code (about 40 bits) at `MAX_FAILURES` a
/// minute from each address takes a million addresses months.
const NAME_MAX_WRONG: u32 = 20;
const NAME_WINDOW: Duration = Duration::from_secs(15 * 60);
/// How many addresses a name has signed in from are kept, the latest.
const KNOWN_KEPT: usize = 8;

/// What a principal is (docs/L4s/access-and-approvals-L4.md §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    #[default]
    Person,
    Agent,
    Service,
}

impl Kind {
    /// Whether it may hold `role` (the design's §5.1, can.rs): a person any but agent, a service
    /// viewer or editor, an agent viewer or agent.
    pub(crate) fn may_hold(self, role: Role) -> bool {
        crate::can::role(role).kinds.contains(&self)
    }

    /// As the API writes it: "agent".
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Agent => "agent",
            Kind::Service => "service",
        }
    }

    /// As a sentence says it: "an agent".
    pub(crate) fn said(self) -> &'static str {
        match self {
            Kind::Person => "a person",
            Kind::Agent => "an agent",
            Kind::Service => "a service",
        }
    }
}

/// Why `kind` may not hold `role`, if it may not.
pub(crate) fn held(kind: Kind, role: Role) -> Result<(), String> {
    if kind.may_hold(role) {
        return Ok(());
    }
    Err(match kind {
        Kind::Person => "a person is a viewer, an editor or an admin: an agent is a principal of its own",
        Kind::Service => "a service is a viewer or an editor",
        Kind::Agent => "an agent is an agent or a viewer",
    }
    .into())
}

/// Why `owner` may not own an agent or a service, if it may not: it must be a person here who can
/// sign in, or the OS user who runs the server while its run file is tied to no account (`local`,
/// local.rs; tied, the account owns what it makes), as `local:<user>`, which no principal can be
/// named: a person invited later under the OS user's name owns none of what it made.
fn may_own(book: &Book, owner: &str, local: Option<&str>) -> Result<(), String> {
    if local == Some(owner) {
        return Ok(());
    }
    match book.users.iter().find(|u| u.name == owner) {
        Some(p) if p.kind != Kind::Person => Err(format!("{owner} is {}: an owner is a person", p.kind.said())),
        Some(p) if p.disabled => Err(format!("{owner} is disabled: an owner is a person who can sign in")),
        Some(_) => Ok(()),
        None => Err(format!("there is no person {owner:?} here to own it")),
    }
}

/// Who answers for each agent and service, by name, each with how in words ("bob owns scout"): its
/// owner, and whoever else made a token of it. Two principals are one party when one answers for
/// the other, or someone answers for both (the audit's R18): an approval takes one step of each
/// party, and whoever started a run, or deployed its version where the host keeps them out, keeps
/// their party out with them. A way in made to a person (their link, their email) makes no party:
/// the takeover guard holds those (auth.rs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Parties(BTreeMap<String, Vec<(String, String)>>);

impl Parties {
    /// How `a` and `b`, two principals, are one party, in words, if they are: "bob owns scout", or
    /// for two whom one person answers for, "bob owns scout, and bob made pup's token \"x\"". None
    /// for the same principal, which isn't another party's.
    pub(crate) fn joined(&self, a: &str, b: &str) -> Option<String> {
        let of = |x: &str| self.0.get(x).map(Vec::as_slice).unwrap_or_default();
        if a == b {
            return None;
        }
        let answers = |x: &str, y: &str| of(x).iter().find(|(who, _)| who == y).map(|(_, how)| how.clone());
        answers(a, b).or_else(|| answers(b, a)).or_else(|| of(a).iter().find_map(|(who, how)| Some(format!("{how}, and {}", answers(b, who)?))))
    }

    /// Parties of the given answers, for the tests: each agent or service with who answers for it.
    #[cfg(test)]
    pub(crate) fn of(each: &[(&str, &[(&str, &str)])]) -> Parties {
        Parties(each.iter().map(|(name, who)| (name.to_string(), who.iter().map(|(w, how)| (w.to_string(), how.to_string())).collect())).collect())
    }
}

/// Whether `book` has no person: a server not set up yet.
fn no_person(book: &Book) -> bool {
    !book.users.iter().any(|u| u.kind == Kind::Person)
}

/// A person, an agent or a service.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct Principal {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: Kind,
    /// How it is shown, when not by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) display: Option<String>,
    /// A person's argon2id hash; absent until an invite is accepted, and for an agent or a service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// The email a person is first matched by when signing in through an identity provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) email: Option<String>,
    /// Who they are at the identity provider, once they have signed in through it: matched from
    /// then on, and their email no longer (`Accounts::through_provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider: Option<ProviderId>,
    /// The ways in to a person that someone else made, the latest of each sort: a link (an invite
    /// or a reset) and an email (`WayIn`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) ways_in: Vec<WayIn>,
    #[serde(default)]
    pub(crate) disabled: bool,
    pub(crate) created_at: u64,
    /// Which principal made here it is, counting from 1 (`Book::admit`): one removed and made
    /// again under its name is another, with a later one, whenever it was made.
    #[serde(default)]
    pub(crate) serial: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) created_by: Option<String>,
    /// An agent's or a service's: the person answerable for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<String>,
    /// What the editor keeps for them (its home tab's panes, whether the welcome shows on
    /// start): opaque here, so it follows them to any browser.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    prefs: serde_json::Value,
    /// When it was last seen: its last request let in, by a session, a token or a provider's
    /// sign-in (`Accounts::saw`). Kept to the minute; absent until it is first seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_seen: Option<u64>,
}

impl Principal {
    /// A new principal, made now by `by` (none: the first admin), with no password, email or owner.
    fn new(name: &str, kind: Kind, by: Option<&str>) -> Principal {
        Principal {
            name: name.into(),
            kind,
            display: None,
            password: None,
            email: None,
            provider: None,
            ways_in: Vec::new(),
            disabled: false,
            created_at: epoch_now(),
            serial: 0,
            created_by: by.map(String::from),
            owner: None,
            prefs: serde_json::Value::Null,
            last_seen: None,
        }
    }

    /// `by` made the way in `way` to them now, in place of the one of its sort before; none is kept
    /// when it is their own.
    fn made(&mut self, way: Way, by: &str) {
        let link = |w: Way| w != Way::Email;
        self.ways_in.retain(|w| link(w.way) != link(way));
        if by != self.name {
            self.ways_in.push(WayIn { way, by: by.into(), at: epoch_now() });
        }
    }
}

/// Who someone is at an identity provider: its issuer, and the subject it names them by, which
/// it never gives anyone else (an email can change hands, or be set by whoever manages people).
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct ProviderId {
    pub(crate) issuer: String,
    pub(crate) subject: String,
}

/// A way to sign in as a person that someone else made, who may hold it still: who used a link
/// can't be told, and a provider matches the email whoever set it chose. Whoever made one could act
/// as them, so doesn't approve giving them more (access_proposals.rs), and while giving what they
/// hold waits for people, no one makes one to them but through the run file (auth.rs).
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct WayIn {
    pub(crate) way: Way,
    pub(crate) by: String,
    pub(crate) at: u64,
}

/// The sorts of `WayIn`: a link a person's password is set from, an invite's or a reset's, and the
/// email a provider matches them by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Way {
    Invite,
    Reset,
    Email,
}

/// The most a person's preferences may take, as JSON.
pub(crate) const MAX_PREFS_BYTES: usize = 16 * 1024;

#[derive(Clone, Serialize, Deserialize)]
struct Invite {
    hash: String,
    name: String,
    expires_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    hash: String,
    user: String,
    expires_at: u64,
}

/// An agent's or a service's token, kept as its hash.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct ApiToken {
    pub(crate) id: String,
    /// The agent or service it signs in as.
    pub(crate) principal: String,
    /// What it is for ("CI on GitHub").
    pub(crate) label: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    hash: String,
    pub(crate) created_at: u64,
    pub(crate) created_by: String,
    /// When a request last came with it (`Accounts::saw`), kept as `Principal::last_seen` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_used: Option<u64>,
}

/// Signing in through an identity provider, as an admin set it.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct OidcSettings {
    pub(crate) issuer: String,
    pub(crate) client_id: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Book {
    /// Every principal, of every kind.
    #[serde(default)]
    users: Vec<Principal>,
    #[serde(default)]
    invites: Vec<Invite>,
    #[serde(default)]
    sessions: Vec<Session>,
    /// The agents' and services' API tokens. A file's `tokens`, from when a token had a role of
    /// its own, are not read.
    #[serde(default)]
    credentials: Vec<ApiToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oidc: Option<OidcSettings>,
    /// Provider sign-ins signed out of: an ID token is good until it expires, wherever it is
    /// shown, so each is kept refused until then (`end_provider_sign_in`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ended: Vec<Ended>,
    /// How many principals have been made here, the removed with the rest: the last one's
    /// `serial`.
    #[serde(default)]
    made: u64,
}

impl Book {
    /// `p`, the next principal made here, added: as added.
    fn admit(&mut self, mut p: Principal) -> Principal {
        self.made += 1;
        p.serial = self.made;
        self.users.push(p.clone());
        p
    }
}

/// A provider's ID token signed out of: the hash of what its signature signs (`signed_part`),
/// and when it expires (seconds since the epoch).
#[derive(Clone, Serialize, Deserialize)]
struct Ended {
    hash: String,
    until: u64,
}

/// Who a token is: a principal's name (or the OS user's, `local:<user>`) and its kind. What it
/// holds is in the access document (`holding`).
#[derive(Debug, PartialEq, Clone)]
pub(crate) struct Who {
    pub(crate) name: String,
    pub(crate) kind: Kind,
}

/// Why a role or a group `name` bound `times` isn't removed, if it is bound (the plan's D28): an
/// admin unbinds each first, and sees what goes.
fn still_bound(name: &str, times: usize) -> Result<(), String> {
    match times {
        0 => Ok(()),
        1 => Err(format!("{name} is bound once: unbind it first")),
        n => Err(format!("{name} is bound {n} times: unbind them first")),
    }
}

/// A version's words for binding `role` to `name` on the host.
fn bound(role: &str, name: &str) -> String {
    format!("bound {role} to {name} on this host")
}

/// Whether an admin is left who can sign in: an enabled person here holding admin on the host,
/// for good, bound to them or to a group of theirs. The run file's admin isn't one: it is there
/// only while its OS user runs the server; nor is a binding that expires.
fn an_admin(book: &Book, access: &Document) -> bool {
    let person = |name: &str| book.users.iter().any(|u| u.name == name && u.kind == Kind::Person && !u.disabled);
    access.bindings.iter().filter(|b| b.role == Role::Admin.name() && b.scope == Scope::Host && b.expires_at.is_none()).any(|b| match &b.who {
        Subject::Principal(n) => person(n),
        Subject::Group(g) => access.group(g).is_some_and(|g| g.members.iter().any(|m| person(m))),
    })
}

/// A name's sign-ins: wrong passwords since its last lock, when it was locked, and how many are
/// being checked now (each counts as wrong until it is known not to be).
#[derive(Default)]
struct Tries {
    wrong: u32,
    locked: Option<Instant>,
    checking: u32,
    /// When it was last tried.
    last: Option<Instant>,
}

/// A name's wrong passwords from every address together, in the window that began `since`, and
/// how many are being checked now (each counts as wrong until it is known not to be); and the
/// addresses it signed in from, which its ceiling (`NAME_MAX_WRONG`) doesn't keep out. Kept in
/// memory: after a restart, its owner's address is known again once they sign in.
#[derive(Default)]
struct NameTries {
    wrong: u32,
    checking: u32,
    since: Option<Instant>,
    known: Vec<String>,
}

/// When each principal was last seen and each token last used, as requests come in (`saw`): known
/// at once in memory, and written into the book with the next change to it, or once one of the
/// principal's is a minute newer than what was last written for them (`SEEN_KEPT_EVERY`), so a
/// busy client writes the accounts file once a minute, not once a request.
#[derive(Default)]
struct Seen {
    principals: HashMap<String, u64>,
    tokens: HashMap<String, u64>,
    /// When each principal's were last written.
    kept: HashMap<String, u64>,
}

/// At most how often (seconds) a principal's being seen is written to the accounts file.
const SEEN_KEPT_EVERY: u64 = 60;

/// Where a password change's tries are counted from, in place of a client's address: by name,
/// apart from signing in.
const CHANGING: &str = "(changing the password)";

/// What setup codes are counted as tried for, in place of a name: no name can be it.
const SETTING_UP: &str = "(setting up)";

/// The tries of each way in that takes a secret (`counted`).
#[derive(Default)]
struct Failures {
    /// By what was tried (a name, or `SETTING_UP`), as `tried` keeps it, and where from (the
    /// client's address, or `CHANGING`).
    tries: HashMap<(String, String), Tries>,
    /// By name, as `tried` keeps it, from every address together: signing in's ceiling.
    names: HashMap<String, NameTries>,
    /// How many are checked, or wait to be, from each address: at most `CHECKS_FROM_ONE`.
    from: HashMap<String, u32>,
}

/// How many names' tries are kept before the old ones are forgotten.
const TRIES_KEPT: usize = 4096;

/// The key a try of `what` (a name, or `SETTING_UP`) from `from` is counted under: a digest of
/// what was tried, so a name of any length a request carries (up to its body's cap) is kept in the
/// same few bytes. Kept by the raw name, a minute of sign-ins under megabyte names would hold
/// gigabytes.
fn tried(what: &str, from: &str) -> (String, String) {
    (hash_of(what), from.to_string())
}

/// Forget the tries no longer locking, checking or recent (a minute), once there are more than
/// `TRIES_KEPT`: sign-ins under ever new names can't grow the map for good.
fn forget_old_tries(failures: &mut Failures) {
    if failures.tries.len() > TRIES_KEPT {
        failures.tries.retain(|_, t| t.checking > 0 || t.locked.is_some_and(|at| at.elapsed() < LOCKED_FOR) || t.last.is_some_and(|at| at.elapsed() < LOCKED_FOR));
    }
    // A name signed in somewhere is kept: only names with accounts are, so they are few.
    if failures.names.len() > TRIES_KEPT {
        failures.names.retain(|_, n| n.checking > 0 || !n.known.is_empty() || n.since.is_some_and(|at| at.elapsed() < NAME_WINDOW));
    }
}

pub(crate) struct Accounts {
    path: Option<PathBuf>,
    /// The book as it is kept: replaced whole once a change of it is saved (`change`), and held
    /// only to read it or to replace it, never while the file is written, so a sign-in's write
    /// doesn't hold up every request that reads who signed in.
    book: Mutex<Book>,
    /// Held by whoever changes the book or the access document, from reading what they change to
    /// keeping it (its file written, and synced): one change at a time, each made on what the one
    /// before kept.
    writer: Mutex<()>,
    /// What each principal holds (bindings.rs): changed only under `writer`, with the book.
    access: Bindings,
    /// The one-time code that creates the first admin, while there is none.
    setup_code: Mutex<Option<String>>,
    /// Each name's sign-ins from each address (`sign_in_from`), and the setup codes tried from
    /// each (`setup_from`): `MAX_FAILURES` wrong lock it there for `LOCKED_FOR`, so the setup code
    /// (about 40 bits) can't be guessed at speed while the server waits for its first admin, and
    /// no one elsewhere can keep its admin from entering it.
    failures: Mutex<Failures>,
    /// The identity provider, discovered from `book.oidc` (oidc.rs).
    oidc: RwLock<Option<crate::oidc::Oidc>>,
    /// The local token's hash and who it is (local.rs): made when the server starts, good as that
    /// OS user's admin until it stops, never stored.
    local: Mutex<Option<(String, String)>>,
    /// The access changes waiting for people, beside the access document (access_proposals.rs).
    proposals: crate::access_proposals::Proposals,
    /// When each principal was last seen and each token last used (`saw`).
    seen: Mutex<Seen>,
    /// How many times the book or the access document was written while the server runs: read
    /// with what an access change would make (`trial`), and asked again as it is made
    /// (`unchanged_since`).
    written: AtomicU64,
    /// A test's hold on each save, to read the book while one is under way.
    #[cfg(test)]
    save_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

/// A new secret token: `prefix` and 32 random bytes, in hex.
fn new_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the OS random source");
    format!("{prefix}{}", crate::sealing::to_hex(&bytes))
}

fn hash_of(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

/// What a provider's ID token is signed out of by: its header and claims, which its signature
/// signs, not the token as spelled. An ECDSA signature (r, s) has another, (r, n − s), as good,
/// which anyone holding the token can write: ended by its spelling, a sign-out ended one of the
/// two and the other was let in until the token expired (R111). A token whose signature isn't
/// taken signs nobody in, and signs nobody out (auth.rs checks it first).
fn signed_part(token: &str) -> &str {
    token.rsplit_once('.').map_or(token, |(signed, _)| signed)
}

/// Constant time, as tokens are compared everywhere (access.rs).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Why `name` isn't a name here, if it isn't: a principal's, a role's or a group's.
pub(crate) fn valid_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b));
    if !ok || name == "admin-token" {
        return Err("a name is letters, digits and . _ - @, at most 64".into());
    }
    Ok(())
}

fn check_password(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(format!("a password needs at least {MIN_PASSWORD} characters"));
    }
    Ok(())
}

/// How many passwords are hashed or checked at once, at most: each takes argon2's memory (19 MiB
/// by default) and a core for tens of milliseconds, so sign-ins sent by the thousand at once
/// would take the machine's memory. The rest wait their turn, up to `CHECK_WAIT`, then are told
/// the server is busy. The wait is long: the cap is what bounds the memory, and a sign-in that
/// waits its turn is better than one turned away on a busy machine (two seconds turned away
/// sign-ins on a loaded two-core CI runner, where a check in a debug build takes longer).
/// At most `CHECKS_WAITING` wait, from everywhere, and any more are told the server is busy at
/// once: sign-ins under ever new names, each waiting its turn, would otherwise hold every request
/// the server answers at once (main.rs, `MAX_IN_FLIGHT`), and it would answer nothing else. One
/// address has at most `CHECKS_FROM_ONE` checked or waiting at once (`counted`), so it can't fill
/// the line either.
const CHECKS_AT_ONCE: usize = 4;
const CHECKS_WAITING: usize = 64;
const CHECKS_FROM_ONE: u32 = 8;
const CHECK_WAIT: Duration = Duration::from_secs(30);
const _: () = assert!(CHECKS_AT_ONCE + CHECKS_WAITING <= crate::MAX_IN_FLIGHT / 4, "sign-ins hold no more than a quarter of the requests answered at once");

thread_local! {
    /// How many of the accounts' locks this thread holds (`hold`). A password is never hashed or
    /// checked while it holds one (`checking` says so in every test that runs one): a check takes
    /// a while, longer when the server is busy, and every request needs these locks to say who it is.
    static HELD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// The accounts' writes counted when what an access change makes was read, while it is made
    /// on this thread (`Accounts::unchanged_since`): its write is refused if another was made since.
    static SINCE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Why a write made under `unchanged_since` is refused: another was made since what it makes was
/// read.
const MEANWHILE: &str = "the accounts were changed meanwhile";

/// What `Accounts::trial` read: the access document as it is and as it would be after, and, as
/// they were then, how many principals had been made and how many writes.
pub(crate) struct Trial {
    pub(crate) before: Arc<Document>,
    pub(crate) after: Document,
    pub(crate) made: u64,
    pub(crate) written: u64,
}

/// One of the accounts' locks, held: counted in `HELD` while it is.
struct Held<'a, T>(std::sync::MutexGuard<'a, T>);

fn hold<T>(lock: &Mutex<T>) -> Held<'_, T> {
    let guard = lock.lock().unwrap();
    HELD.with(|h| h.set(h.get() + 1));
    Held(guard)
}

impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        HELD.with(|h| h.set(h.get() - 1));
    }
}

impl<T> std::ops::Deref for Held<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::DerefMut for Held<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// Slots for work done a few at once: at most `most` run and `waiting` wait for one, each up to
/// `wait`.
struct Slots {
    taken: Mutex<Taken>,
    freed: crate::sync::Condvar,
    most: usize,
    waiting: usize,
    wait: Duration,
}

/// How many slots are taken, and how many wait for one.
#[derive(Debug, PartialEq)]
struct Taken {
    running: usize,
    waiting: usize,
}

impl Slots {
    const fn new(most: usize, waiting: usize, wait: Duration) -> Slots {
        Slots { taken: Mutex::new(Taken { running: 0, waiting: 0 }), freed: crate::sync::Condvar::new(), most, waiting, wait }
    }

    /// Run `f` once a slot is free, or say the server is busy: at once while `waiting` wait
    /// already, else once it has waited `wait`.
    fn run<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        struct Slot<'a>(&'a Slots);
        impl Drop for Slot<'_> {
            fn drop(&mut self) {
                self.0.taken.lock().unwrap().running -= 1;
                self.0.freed.notify_one();
            }
        }
        let deadline = Instant::now() + self.wait;
        let mut taken = self.taken.lock().unwrap();
        if taken.running >= self.most {
            if taken.waiting >= self.waiting {
                return Err(BUSY.into());
            }
            taken.waiting += 1;
            while taken.running >= self.most {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    taken.waiting -= 1;
                    return Err(BUSY.into());
                }
                taken = self.freed.wait_timeout(taken, left).unwrap().0;
            }
            taken.waiting -= 1;
        }
        taken.running += 1;
        drop(taken);
        let _slot = Slot(self);
        f()
    }
}

#[cfg(test)]
thread_local! {
    /// How many passwords this thread has had hashed or checked (`checking`): what a test counts to
    /// see a request refused before any is.
    static CHECKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Run `f` (a password hashed or checked) once one of `CHECKS_AT_ONCE` slots is free, on one of
/// as many threads kept for it (`on_a_checker`).
fn checking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    debug_assert_eq!(HELD.with(std::cell::Cell::get), 0, "a password hashed or checked holding an accounts lock: every request would wait on it");
    #[cfg(test)]
    CHECKED.with(|c| c.set(c.get() + 1));
    static CHECKS: Slots = Slots::new(CHECKS_AT_ONCE, CHECKS_WAITING, CHECK_WAIT);
    CHECKS.run(|| on_a_checker(f))
}

/// A job for a checker thread.
type Check = Box<dyn FnOnce() + Send>;

/// Run `f` on one of `CHECKS_AT_ONCE` threads kept for checking passwords, and wait for it. Each
/// check takes argon2's 19 MiB, and the allocator keeps what a thread freed for that thread
/// (glibc's arenas): run on each request's own thread, a flood of sign-ins left the server
/// holding about 900 MB after (measured, 200 at once on 4 cores); on threads of its own, only
/// theirs hold it. A slot is had first (`checking`), so a checker is always free.
fn on_a_checker<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    static QUEUE: OnceLock<Mutex<std::sync::mpsc::Sender<Check>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Check>();
        let receive = std::sync::Arc::new(Mutex::new(receive));
        for i in 0..CHECKS_AT_ONCE {
            let receive = std::sync::Arc::clone(&receive);
            let spawned = std::thread::Builder::new().name(format!("holon-password-{i}")).spawn(move || {
                loop {
                    let job = receive.lock().unwrap().recv();
                    match job {
                        Ok(job) => job(),
                        Err(_) => return,
                    }
                }
            });
            if let Err(e) = spawned {
                eprintln!("holon: a password checker couldn't start: {e}");
            }
        }
        Mutex::new(send)
    });
    let (done, result) = std::sync::mpsc::channel();
    queue.lock().unwrap().send(Box::new(move || {
        let _ = done.send(f());
    })).map_err(|_| "the server's password checkers stopped".to_string())?;
    result.recv().map_err(|_| "a password check didn't finish".to_string())?
}

/// Why a password wasn't checked: every slot was taken (`checking`).
const BUSY: &str = "the server is busy checking other sign-ins: try again in a moment";

/// `password` hashed, unhurried: what `hash_password` does in a slot, and the stand-in is made
/// with (once, never refused).
fn hash_raw(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| e.to_string())?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    Argon2::default().hash_password(password.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
}

fn hash_password(password: &str) -> Result<String, String> {
    let password = zeroize::Zeroizing::new(password.to_string());
    checking(move || hash_raw(&password))
}

/// Whether `password` is the one `hash` was made from; an error when no slot came free in time.
fn password_matches(password: &str, hash: &str) -> Result<bool, String> {
    let (password, hash) = (zeroize::Zeroizing::new(password.to_string()), hash.to_string());
    checking(move || Ok(PasswordHash::new(&hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())))
}

/// A hash no password is checked against to sign in, made as an account's is: checking against
/// it takes as long as checking against theirs.
fn stand_in_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_raw("no account has this password").unwrap_or_default())
}

/// A setup code a person can type: 8 letters and digits that can't be misread, as `XXXX-XXXX`.
fn new_setup_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the OS random source");
    let code: String = bytes.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect();
    format!("{}-{}", &code[..4], &code[4..])
}

/// A setup code as it is compared: trimmed, and in capitals, the way a person may not type it.
fn setup_form(code: &str) -> String {
    code.trim().to_uppercase()
}

/// The setup code: `HOLON_SETUP_CODE`'s value (`given`) when there is one, else a new one.
fn setup_code_from(given: Option<String>) -> String {
    given.map(|c| setup_form(&c)).filter(|c| !c.is_empty()).unwrap_or_else(new_setup_code)
}

impl Accounts {
    /// The accounts at `path` (none yet if it doesn't exist), and the access document beside them.
    pub(crate) fn open(path: &str) -> Result<Accounts, crate::at_rest::Unread> {
        // Sealed under the server's keys (at_rest.rs): who may sign in, their sessions and invites.
        let book: Book = match crate::at_rest::read_sealed(Path::new(path), crate::at_rest::role::ACCOUNTS).map_err(|e| e.about("the accounts file"))? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("the accounts file {path:?}: {e}"))?,
            None => Book::default(),
        };
        let at = bindings::beside(Path::new(path));
        let access = Bindings::open(at.clone())?;
        // Principals from before the access document: the roles the accounts file had aren't read
        // (the plan's D13), and the OS user binds them again.
        if access.document().version == 0 && !book.users.is_empty() {
            let names: Vec<&str> = book.users.iter().map(|p| p.name.as_str()).collect();
            let hold = if names.len() == 1 { "holds" } else { "hold" };
            let file = at.file_name().unwrap_or_default().to_string_lossy();
            eprintln!("holon: {} {hold} no role: {file} is new. The OS user gives each one: holon people set NAME --role ROLE", names.join(", "));
        }
        let proposals = crate::access_proposals::Proposals::open(crate::access_proposals::beside(&at))?;
        Ok(Accounts::with(Some(PathBuf::from(path)), book, access, proposals))
    }

    /// Read the identity provider the accounts name, if they name one: a request to it, so a
    /// start makes it only once nothing can refuse the start any more (`open` sends nothing).
    pub(crate) fn find_provider(&self) {
        if let Some(settings) = self.oidc_settings() {
            match crate::oidc::Oidc::discover(&settings.issuer, &settings.client_id) {
                Ok(oidc) => *self.oidc.write().unwrap() = Some(oidc),
                Err(e) => eprintln!("holon: signing in through {} is off until it can be read: {e}", settings.issuer),
            }
        }
    }

    /// Accounts kept in memory only (the tests).
    #[cfg(test)]
    pub(crate) fn memory() -> Accounts {
        Accounts::with(None, Book::default(), Bindings::memory(), crate::access_proposals::Proposals::memory())
    }

    fn with(path: Option<PathBuf>, book: Book, access: Bindings, proposals: crate::access_proposals::Proposals) -> Accounts {
        let code = no_person(&book).then(|| setup_code_from(std::env::var("HOLON_SETUP_CODE").ok()));
        Accounts {
            path,
            book: Mutex::new(book),
            writer: Mutex::new(()),
            access,
            setup_code: Mutex::new(code),
            failures: Mutex::new(Failures::default()),
            oidc: RwLock::new(None),
            local: Mutex::new(None),
            proposals,
            seen: Mutex::new(Seen::default()),
            written: AtomicU64::new(0),
            #[cfg(test)]
            save_gate: Mutex::new(None),
        }
    }

    /// The access changes waiting for people.
    pub(crate) fn proposals(&self) -> &crate::access_proposals::Proposals {
        &self.proposals
    }

    /// What `f` would make of the access document, made on a copy of the accounts held in memory
    /// only, so that it is checked as it would be (`change_access`): the document as it is, and as
    /// it would be after. Refused as `f` is; nothing here changes.
    pub(crate) fn trial(&self, f: impl FnOnce(&Accounts) -> Result<(), String>) -> Result<Trial, String> {
        let (book, before, written) = {
            // Between changes: `written` counts a change before it is kept, so read beside one
            // under way it would name a book the change hasn't replaced yet.
            let _between = hold(&self.writer);
            let book = hold(&self.book);
            (book.clone(), self.access.document(), self.written.load(Ordering::SeqCst))
        };
        let made = book.made;
        let scratch = Accounts::with(None, book, Bindings::scratch(Document::clone(&before)), crate::access_proposals::Proposals::memory());
        f(&scratch)?;
        let after = Document::clone(&scratch.access.document());
        Ok(Trial { before, after, made, written })
    }

    /// `f`, whose write of the accounts (the first, of `change` or `change_access`) is made only
    /// if none was made since `written` (`trial`'s): None, with nothing written, if one was. An
    /// access change is so made exactly as it was read (access_proposals.rs `approve`).
    pub(crate) fn unchanged_since<T>(&self, written: u64, f: impl FnOnce() -> Result<T, String>) -> Option<Result<T, String>> {
        SINCE.with(|s| s.set(Some(written)));
        let out = f();
        SINCE.with(|s| s.set(None));
        match out {
            Err(e) if e == MEANWHILE => None,
            out => Some(out),
        }
    }

    /// Asked under `writer` before a write: refused if it is the first made under
    /// `unchanged_since` and another was made since. Counts the write, made or refused after: one
    /// counted and not made only has an access change read again.
    fn writing(&self) -> Result<(), String> {
        if SINCE.with(|s| s.take()).is_some_and(|since| since != self.written.load(Ordering::SeqCst)) {
            return Err(MEANWHILE.into());
        }
        self.written.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn save(&self, book: &Book) -> Result<(), String> {
        #[cfg(test)]
        if let Some(gate) = hold(&self.save_gate).as_ref() {
            let _ = gate.recv_timeout(Duration::from_secs(10));
        }
        let Some(path) = &self.path else { return Ok(()) };
        // Whoever asked is told it wasn't kept, and the admin where and why (stderr): a sign-in's
        // caller among them, who isn't anyone yet (audit R71).
        let written = serde_json::to_vec_pretty(book)
            .map_err(|e| format!("it can't be made: {e}"))
            .and_then(|text| crate::at_rest::write_table(Path::new(path), crate::at_rest::role::ACCOUNTS, &text).map_err(|e| format!("{path:?}: {e}")));
        written.map_err(|why| crate::failing::Failed::new(UNWRITTEN, why).said())
    }

    /// Change the book, and keep it; expired sessions and invites go at the same time. Made on a
    /// copy, which replaces the book once its file is written: a change that can't be kept is
    /// refused with nothing changed, so a token revoked isn't revoked only until a restart. The
    /// book is held only to copy and to replace it, not while the file is written and synced.
    fn change<T>(&self, f: impl FnOnce(&mut Book) -> Result<T, String>) -> Result<T, String> {
        let _writing = hold(&self.writer);
        self.writing()?;
        let mut next = hold(&self.book).clone();
        let now = epoch_now();
        next.sessions.retain(|s| s.expires_at > now);
        next.invites.retain(|i| i.expires_at > now);
        let out = f(&mut next)?;
        self.stamp(&mut next);
        self.save(&next)?;
        *hold(&self.book) = next;
        Ok(out)
    }

    /// The book's principals and tokens given when each was last seen or used, from `seen`, where
    /// that is newer than what it says.
    fn stamp(&self, book: &mut Book) {
        let seen = hold(&self.seen);
        for u in &mut book.users {
            u.last_seen = u.last_seen.max(seen.principals.get(&u.name).copied());
        }
        for t in &mut book.credentials {
            t.last_used = t.last_used.max(seen.tokens.get(&t.id).copied());
        }
    }

    /// `name` was seen at `now`, with its API token `token` (by its id) if with one: known at
    /// once, and written into the book when what was last written for them is a minute old
    /// (`SEEN_KEPT_EVERY`). Never called under the book's lock: writing takes it.
    fn saw(&self, name: &str, token: Option<&str>, now: u64) {
        let due = {
            let mut seen = hold(&self.seen);
            seen.principals.insert(name.to_string(), now);
            if let Some(id) = token {
                seen.tokens.insert(id.to_string(), now);
            }
            let due = seen.kept.get(name).is_none_or(|at| now >= at + SEEN_KEPT_EVERY);
            if due {
                seen.kept.insert(name.to_string(), now);
            }
            due
        };
        if due && let Err(e) = self.change(|_| Ok(())) {
            eprintln!("holon: when {name} was last seen isn't kept: {e}");
        }
    }

    /// Change the book and the access document together, and keep both, as `change` does; the
    /// document's new version, when it changed, is by `by` and says `what` and `why`. Refused, with
    /// nothing changed, when the document isn't one the server keeps (`Document::check`: a binding
    /// naming a principal not here, or a role its kind may not hold…), or when no admin would be
    /// left once there is one (the plan's D15).
    fn change_access<T>(&self, by: &str, what: &str, why: Option<&str>, f: impl FnOnce(&mut Book, &mut Document) -> Result<T, String>) -> Result<T, String> {
        let _writing = hold(&self.writer);
        self.writing()?;
        let book = hold(&self.book).clone();
        let now = epoch_now();
        let before = self.access.document();
        let (mut next, mut access) = (book.clone(), Document::clone(&before));
        next.sessions.retain(|s| s.expires_at > now);
        next.invites.retain(|i| i.expires_at > now);
        let out = f(&mut next, &mut access)?;
        self.stamp(&mut next);
        access.check(|name| next.users.iter().find(|u| u.name == name).map(|u| u.kind))?;
        if an_admin(&book, &before) && !an_admin(&next, &access) {
            return Err("that would leave no admin: make someone else an admin first".into());
        }
        let mut access = (access != *before).then(|| access.after(&before, by, what, why, now));
        // A principal is made before what is bound to it is kept, and goes after: a server
        // stopped between the two writes leaves a principal holding nothing, never a binding that
        // a new principal of the same name would hold.
        let removed = book.users.iter().any(|u| !next.users.iter().any(|n| n.name == u.name));
        if let Some(a) = access.take_if(|_| removed) {
            self.access.keep(a)?;
        }
        self.save(&next)?;
        *hold(&self.book) = next;
        if let Some(a) = access {
            self.access.keep(a)?;
        }
        Ok(out)
    }

    /// The setup code, while the first admin hasn't been created.
    pub(crate) fn setup_code(&self) -> Option<String> {
        hold(&self.setup_code).clone()
    }

    /// Whether the first admin is still to be set up: there is no person yet, whatever agents or
    /// services the run file's admin has made.
    pub(crate) fn needs_setup(&self) -> bool {
        no_person(&hold(&self.book))
    }

    fn start_session(book: &mut Book, user: &str) -> String {
        let token = new_token("hs_");
        book.sessions.push(Session { hash: hash_of(&token), user: user.into(), expires_at: epoch_now() + SESSION_SECONDS });
        token
    }

    /// The first admin, with the setup code, from nowhere in particular: a test's.
    #[cfg(test)]
    pub(crate) fn setup(&self, code: &str, name: &str, password: &str) -> Result<(String, Principal), String> {
        self.setup_from(code, name, password, "")
    }

    /// The first admin, with the setup code (in any case), sent from `from`; signed in. Wrong codes
    /// lock setting up for that address, as wrong passwords lock a name (`counted`).
    pub(crate) fn setup_from(&self, code: &str, name: &str, password: &str, from: &str) -> Result<(String, Principal), String> {
        let expected = self.setup_code().ok_or("this server is set up already")?;
        if !self.counted((SETTING_UP.into(), from.into()), "setup codes", || Ok(same(&setup_form(code), &expected)))? {
            return Err("that isn't the setup code (it is printed when the server starts)".into());
        }
        valid_name(name)?;
        check_password(password)?;
        let hash = hash_password(password)?;
        let os = self.local_name();
        let what = format!("set up the server: {}; this machine's run file signs in as {name}", bound("admin", name));
        let out = self.change_access(name, &what, None, |book, access| {
            if !no_person(book) {
                return Err("this server is set up already".to_string());
            }
            if book.users.iter().any(|u| u.name == name) {
                return Err(format!("there is a principal {name:?} already: pick another name"));
            }
            let account = book.admit(Principal { password: Some(hash), ..Principal::new(name, Kind::Person, None) });
            access.set_host_role(name, "admin", name, epoch_now());
            // The run file is the account set up here (D45): whoever entered the code saw what the
            // server printed to the OS user who runs it. What the OS user owned before (holon mcp's
            // agent) is the account's.
            access.local = Some(name.to_string());
            for p in book.users.iter_mut().filter(|p| os.is_some() && p.owner == os) {
                p.owner = Some(name.to_string());
            }
            Ok((Self::start_session(book, name), account))
        })?;
        *hold(&self.setup_code) = None;
        Ok(out)
    }

    /// Sign `name` in with `password`, from nowhere in particular: a test's.
    #[cfg(test)]
    pub(crate) fn sign_in(&self, name: &str, password: &str) -> Result<(String, Principal), String> {
        self.sign_in_from(name, password, "")
    }

    /// Sign `name` in with `password`, sent from `from` (the client's address): a session token,
    /// or why not (never saying which was wrong). Wrong passwords lock the name for that address
    /// only, so someone elsewhere who knows the name can't keep its owner out. Behind a proxy the
    /// server trusts, the address is the client's it forwarded for (`Access::client`); behind one
    /// it doesn't, every address is the proxy's, and the lock is the name's.
    pub(crate) fn sign_in_from(&self, name: &str, password: &str, from: &str) -> Result<(String, Principal), String> {
        let account = hold(&self.book).users.iter().find(|u| u.name == name).cloned();
        let hash = account.as_ref().filter(|a| !a.disabled).and_then(|a| a.password.as_deref());
        // A name with no account (or no password yet, or disabled) is refused as slowly as a wrong
        // password, so how long a refusal takes doesn't say which names are accounts.
        let right = self.counted((name.to_string(), from.to_string()), "passwords", || Ok(password_matches(password, hash.unwrap_or(stand_in_hash()))? && hash.is_some()))?;
        if !right {
            return Err("that name and password don't match an account here".to_string());
        }
        let account = account.unwrap();
        let token = self.change(|book| Ok(Self::start_session(book, &account.name)))?;
        Ok((token, account))
    }

    /// A secret (`wrong` says which: passwords, setup codes) checked for `key` (what was tried,
    /// and where from), counted: refused while the key is locked, or while as many are being
    /// checked for it as may still go wrong (so tries sent at once can't try more than MAX_FAILURES
    /// before the lock), or while `CHECKS_FROM_ONE` are being checked from where it came, under any
    /// name (so one address can't take the line every sign-in waits in). A wrong one counts, and
    /// the MAX_FAILURES-th locks the key for LOCKED_FOR; a right one clears it. Signing in has a
    /// ceiling per name too, from every address together (`NAME_MAX_WRONG`). `check` says whether
    /// it was right, or that it couldn't be checked (the server busy), which counts as neither.
    fn counted(&self, (what, from): (String, String), wrong: &str, check: impl FnOnce() -> Result<bool, String>) -> Result<bool, String> {
        let setting_up = what == SETTING_UP;
        // A password change is counted by name already (`CHANGING`), and setup codes have none.
        let ceiling = !setting_up && from != CHANGING;
        let key = tried(&what, &from);
        {
            let mut failures = hold(&self.failures);
            forget_old_tries(&mut failures);
            if failures.from.get(&key.1).is_some_and(|n| *n >= CHECKS_FROM_ONE) {
                return Err("the server is busy checking others sent from your address: try again in a moment".into());
            }
            let tries = failures.tries.entry(key.clone()).or_default();
            tries.last = Some(Instant::now());
            if tries.locked.is_some_and(|at| at.elapsed() < LOCKED_FOR) {
                return Err(format!("too many wrong {wrong}: wait a minute, then try again"));
            }
            if tries.wrong + tries.checking >= MAX_FAILURES {
                return Err("too many tries at once: wait a moment, then try again".into());
            }
            if ceiling {
                let name = failures.names.entry(key.0.clone()).or_default();
                if name.since.is_none_or(|at| at.elapsed() >= NAME_WINDOW) {
                    (name.wrong, name.since) = (0, Some(Instant::now()));
                }
                if name.wrong + name.checking >= NAME_MAX_WRONG && !name.known.contains(&key.1) {
                    return Err(format!("too many wrong {wrong} for this name, from many places: sign in from where you did before, or wait a quarter of an hour"));
                }
                name.checking += 1;
            }
            let tries = failures.tries.entry(key.clone()).or_default();
            tries.checking += 1;
            *failures.from.entry(key.1.clone()).or_default() += 1;
        }
        let right = check();
        let mut failures = hold(&self.failures);
        if let Some(n) = failures.from.get_mut(&key.1) {
            *n -= 1;
            if *n == 0 {
                failures.from.remove(&key.1);
            }
        }
        if let Some(name) = failures.names.get_mut(&key.0).filter(|_| ceiling) {
            name.checking -= 1;
            match right {
                Ok(false) => name.wrong += 1,
                Ok(true) if !name.known.contains(&key.1) => {
                    name.known.push(key.1.clone());
                    if name.known.len() > KNOWN_KEPT {
                        name.known.remove(0);
                    }
                }
                _ => {}
            }
        }
        let tries = failures.tries.entry(key.clone()).or_default();
        tries.checking -= 1;
        let right = right?;
        if !right {
            tries.wrong += 1;
            if tries.wrong >= MAX_FAILURES {
                (tries.wrong, tries.locked) = (0, Some(Instant::now()));
                if setting_up {
                    eprintln!("holon: {MAX_FAILURES} wrong setup codes in a row from {}: setting up is refused there for a minute", key.1);
                }
            }
        } else if tries.checking == 0 {
            failures.tries.remove(&key);
        } else {
            (tries.wrong, tries.locked) = (0, None);
        }
        Ok(right)
    }

    /// When the session `token` ends (seconds since 1970), while it lasts.
    pub(crate) fn session_ends(&self, token: &str) -> Option<u64> {
        let (hash, now) = (hash_of(token), epoch_now());
        hold(&self.book).sessions.iter().find(|s| same(&s.hash, &hash) && s.expires_at > now).map(|s| s.expires_at)
    }

    pub(crate) fn sign_out(&self, token: &str) -> Result<bool, String> {
        let hash = hash_of(token);
        if !hold(&self.book).sessions.iter().any(|s| same(&s.hash, &hash)) {
            return Ok(false);
        }
        self.change(|book| {
            let before = book.sessions.len();
            book.sessions.retain(|s| s.hash != hash);
            Ok(book.sessions.len() < before)
        })
    }

    /// Sign out of a provider's sign-in: its ID token `token`, good until `until` (its expiry,
    /// with the clocks' leeway), is refused from now until then, however it is spelled
    /// (`signed_part`). Those past theirs are forgotten.
    pub(crate) fn end_provider_sign_in(&self, token: &str, until: u64) -> Result<(), String> {
        let (hash, now) = (hash_of(signed_part(token)), epoch_now());
        self.change(|book| {
            book.ended.retain(|e| e.until > now && e.hash != hash);
            book.ended.push(Ended { hash, until });
            Ok(())
        })
    }

    /// Whether the provider's ID token `token` was signed out of, however it is spelled.
    pub(crate) fn provider_sign_in_ended(&self, token: &str) -> bool {
        let hash = hash_of(signed_part(token));
        hold(&self.book).ended.iter().any(|e| same(&e.hash, &hash))
    }

    /// A new local token for OS user `user`, replacing any before it: an admin's, for this run of
    /// the server only (local.rs).
    pub(crate) fn new_local(&self, user: &str) -> String {
        let token = new_token("hl_");
        *hold(&self.local) = Some((hash_of(&token), format!("local:{user}")));
        token
    }

    /// Who the local token is, if `token` is it: a person, the OS user, an admin (the gate gives
    /// it admin on the host: `Held::admin`).
    pub(crate) fn local(&self, token: &str) -> Option<Who> {
        let local = hold(&self.local);
        let (hash, name) = local.as_ref().filter(|_| token.starts_with("hl_"))?;
        same(hash, &hash_of(token)).then(|| Who { name: name.clone(), kind: Kind::Person })
    }

    /// Who the local token is (`local:bma`, the OS user), once there is one.
    fn local_name(&self) -> Option<String> {
        hold(&self.local).as_ref().map(|(_, name)| name.clone())
    }

    /// Who a bearer token is: a session's person, or an API token's agent or service; neither
    /// when disabled, nor an agent or a service while its owner is (it acts for them: whoever was
    /// stopped doesn't go on through what they own). Enabling them lets its tokens in again. Who
    /// it is is seen now, and the API token used (`saw`).
    pub(crate) fn who(&self, token: &str) -> Option<Who> {
        let hash = hash_of(token);
        let now = epoch_now();
        let (who, id) = {
            let book = hold(&self.book);
            let (name, id) = if token.starts_with("hs_") {
                (&book.sessions.iter().find(|s| same(&s.hash, &hash) && s.expires_at > now)?.user, None)
            } else if token.starts_with("ht_") {
                let t = book.credentials.iter().find(|t| same(&t.hash, &hash))?;
                (&t.principal, Some(t.id.clone()))
            } else {
                return None;
            };
            let p = book.users.iter().find(|p| p.name == *name && !p.disabled)?;
            if p.owner.as_deref().is_some_and(|o| book.users.iter().any(|u| u.name == o && u.disabled)) {
                return None;
            }
            (Who { name: p.name.clone(), kind: p.kind }, id)
        };
        self.saw(&who.name, id.as_deref(), now);
        Some(who)
    }

    /// The person `issuer`'s `subject` is: the one who signed in as it before, or else the one
    /// whose `email` (as the provider verified it) it is, who hasn't signed in through `issuer` as
    /// anyone yet, and does as this subject from now on; seen now. Err with the person `email`
    /// matched who signs in as someone else there, if they did.
    pub(crate) fn through_provider(&self, issuer: &str, subject: &str, email: Option<&str>) -> Result<Who, Option<String>> {
        fn at<'a>(p: &'a Principal, issuer: &str) -> Option<&'a str> {
            p.provider.as_ref().filter(|id| id.issuer == issuer).map(|id| id.subject.as_str())
        }
        let found = |p: &Principal| Who { name: p.name.clone(), kind: p.kind };
        // Seen once the book's lock is let go: writing it takes the lock (`saw`).
        let seen = |who: Who| {
            self.saw(&who.name, None, epoch_now());
            who
        };
        let known = {
            let book = hold(&self.book);
            let people = || book.users.iter().filter(|p| p.kind == Kind::Person);
            if let Some(p) = people().find(|p| at(p, issuer) == Some(subject)) {
                Some(if p.disabled { Err(None) } else { Ok(found(p)) })
            } else {
                let Some(p) = email.and_then(|e| people().find(|p| !p.disabled && p.email.as_deref() == Some(e))) else { return Err(None) };
                at(p, issuer).is_some().then(|| Err(Some(p.name.clone())))
            }
        };
        if let Some(known) = known {
            return known.map(seen);
        }
        let id = ProviderId { issuer: issuer.into(), subject: subject.into() };
        self.change(|book| {
            let p = book.users.iter_mut().find(|p| p.kind == Kind::Person && !p.disabled && p.email.as_deref() == email && at(p, issuer).is_none()).ok_or_else(String::new)?;
            p.provider = Some(id);
            Ok(found(p))
        })
        .map(seen)
        .map_err(|_| None)
    }

    /// Who besides `name` could sign in or act as them, each with how in words ("bob made eve's
    /// reset link"): for a person, whoever made the link their password was last set from and
    /// whoever set the email a provider matches them by (`WayIn`); for an agent or a service, its
    /// owner, whoever could act as its owner (who makes its tokens), and whoever else made a token
    /// of it.
    pub(crate) fn acting_as(&self, name: &str) -> Vec<(String, String)> {
        let book = hold(&self.book);
        let Some(p) = book.users.iter().find(|u| u.name == name) else { return Vec::new() };
        let ways_in = |p: &Principal| -> Vec<(String, String)> {
            let name = &p.name;
            p.ways_in
                .iter()
                .map(|w| {
                    let how = match w.way {
                        Way::Invite => format!("made {name}'s invite link"),
                        Way::Reset => format!("made {name}'s reset link"),
                        Way::Email => format!("set {name}'s email"),
                    };
                    (w.by.clone(), format!("{} {how}", w.by))
                })
                .collect()
        };
        let mut who = ways_in(p);
        if let Some(owner) = &p.owner {
            who.push((owner.clone(), format!("{owner} owns {name}")));
            let theirs = book.users.iter().find(|u| &u.name == owner).into_iter().flat_map(ways_in);
            who.extend(theirs.map(|(by, how)| (by, format!("{how}, and {owner} owns {name}"))));
        }
        for t in book.credentials.iter().filter(|t| t.principal == name && t.created_by != name && Some(&t.created_by) != p.owner.as_ref()) {
            who.push((t.created_by.clone(), format!("{} made {name}'s token {:?}", t.created_by, t.label)));
        }
        who
    }

    /// What `name` holds now (bindings.rs): nothing, if nothing is bound to it or all of it has
    /// expired.
    pub(crate) fn holding(&self, name: &str) -> Arc<[bindings::Held]> {
        self.access.held(name, epoch_now())
    }

    /// The widest built-in role bound to `name` on the host: what the editor shows it as.
    pub(crate) fn host_role(&self, name: &str) -> Option<Role> {
        bindings::host_role(&self.holding(name), self.principal(name)?.kind)
    }

    /// What is bound to `name`, itself (the tests: the routes answer what `reaching` says).
    #[cfg(test)]
    pub(crate) fn bindings_of(&self, name: &str) -> Vec<Binding> {
        self.access.document().of(name).cloned().collect()
    }

    /// What holds for `name`: what is bound to it, and to its groups, with the group's name.
    pub(crate) fn reaching(&self, name: &str) -> Vec<(Binding, Option<String>)> {
        self.access.document().reaching(name).map(|(b, g)| (b.clone(), g.map(String::from))).collect()
    }

    /// Keep `tags` as those `slug` is deployed with now, for a binding on a tag to cover it: none
    /// once it isn't deployed.
    pub(crate) fn set_tags(&self, slug: &str, tags: &[String]) {
        self.access.set_tags(slug, tags);
    }

    /// The flows deployed with `tag` now, by slug.
    pub(crate) fn tagged(&self, tag: &str) -> std::collections::BTreeSet<String> {
        self.access.tagged(tag)
    }

    /// The access document's newest version.
    pub(crate) fn access_document(&self) -> Arc<Document> {
        self.access.document()
    }

    /// Each version of the access document, newest first, without its bindings.
    pub(crate) fn access_versions(&self) -> Result<Vec<bindings::Summary>, String> {
        self.access.versions()
    }

    /// Version `n` of the access document, whole.
    pub(crate) fn access_version(&self, n: u64) -> Result<Option<Document>, String> {
        self.access.version(n)
    }

    /// Bind `role` to `who` at `scope`, until `expires_at` if given (seconds), by `by`, saying
    /// why: the binding. Refused when there is no such role, principal or group, or a principal's
    /// kind may not hold `role`.
    pub(crate) fn bind(&self, who: Subject, role: &str, scope: Scope, expires_at: Option<u64>, by: &str, why: Option<&str>) -> Result<Binding, String> {
        let what = bindings::bound_words(&who, role, &scope, expires_at);
        self.change_access(by, &what, why, |_, access| {
            let id = access.bind(who, role, scope, expires_at, by, epoch_now());
            Ok(access.bindings.iter().find(|b| b.id == id).cloned().expect("just bound"))
        })
    }

    /// Unbind the binding `id`, by `by`, saying why: what it bound. Refused when it would leave
    /// no admin (D15).
    pub(crate) fn unbind(&self, id: u64, by: &str, why: Option<&str>) -> Result<Binding, String> {
        let Some(b) = self.access.document().bindings.iter().find(|b| b.id == id).cloned() else { return Err(format!("no binding {id}")) };
        self.change_access(by, &bindings::unbound_words(&b), why, |_, access| access.unbind(id).ok_or(format!("no binding {id}")))
    }

    /// Define the role `role.name`, or change it, by `by`, saying why: whether it was there
    /// before. A role still bound changes for every binding of it; refused when one is to a
    /// principal whose kind it no longer allows.
    #[cfg(test)]
    pub(crate) fn define_role(&self, role: bindings::RoleText, by: &str, why: Option<&str>) -> Result<bool, String> {
        self.define_role_as_read(role, None, by, why)
    }

    /// `define_role`, made only while the role is as its author read it (`read`: as they read it,
    /// none when there was none; None: they didn't say). One changed since is refused
    /// (`bindings::CHANGED_SINCE`): made from their copy, it would put back what was changed.
    pub(crate) fn define_role_as_read(&self, role: bindings::RoleText, read: Option<Option<bindings::RoleText>>, by: &str, why: Option<&str>) -> Result<bool, String> {
        let there = self.access.document().roles.iter().any(|r| r.name == role.name);
        let what = format!("{} the role {}: {}, held by {}", if there { "changed" } else { "defined" }, role.name, role.allows.join(", "), role.kinds.iter().map(|k| k.said()).collect::<Vec<_>>().join(" or "));
        self.change_access(by, &what, why, |_, access| {
            bindings::as_read(&format!("the role {}", role.name), access.roles.iter().find(|r| r.name == role.name), read.as_ref())?;
            match access.roles.iter_mut().find(|r| r.name == role.name) {
                Some(r) => *r = role,
                None => access.roles.push(role),
            }
            Ok(there)
        })
    }

    /// Remove the role `name`, by `by`, saying why. Refused while it is bound (D28), and for a
    /// built-in role.
    pub(crate) fn remove_role(&self, name: &str, by: &str, why: Option<&str>) -> Result<(), String> {
        if crate::can::builtin(name).is_some() {
            return Err(format!("{name} is a built-in role: it stays"));
        }
        self.change_access(by, &format!("removed the role {name}"), why, |_, access| {
            let at = access.roles.iter().position(|r| r.name == name).ok_or(format!("no role {name:?}"))?;
            still_bound(name, access.bound(Some(name), None))?;
            access.roles.remove(at);
            Ok(())
        })
    }

    /// Make the group `group.name` with its members, or change it, by `by`, saying why: whether
    /// it was there before.
    #[cfg(test)]
    pub(crate) fn set_group(&self, group: bindings::Group, by: &str, why: Option<&str>) -> Result<bool, String> {
        self.set_group_as_read(group, None, by, why)
    }

    /// `set_group`, made only while the group is as its author read it (`define_role_as_read`).
    pub(crate) fn set_group_as_read(&self, group: bindings::Group, read: Option<Option<bindings::Group>>, by: &str, why: Option<&str>) -> Result<bool, String> {
        let there = self.access.document().group(&group.name).is_some();
        let members = if group.members.is_empty() { "no one".to_string() } else { group.members.join(", ") };
        let what = format!("{} the group {}: {members}", if there { "changed" } else { "made" }, group.name);
        self.change_access(by, &what, why, |_, access| {
            bindings::as_read(&format!("the group {}", group.name), access.group(&group.name), read.as_ref())?;
            match access.groups.iter_mut().find(|g| g.name == group.name) {
                Some(g) => *g = group,
                None => access.groups.push(group),
            }
            Ok(there)
        })
    }

    /// The OS user who runs the server (`local:<user>`), while its run file is tied to no account:
    /// who may own an agent or a service by that name (`may_own`).
    fn untied_user(&self) -> Option<String> {
        self.local_name().filter(|_| self.tied().is_none())
    }

    /// The account this machine's run file signs in as (D45): the access document's `local`, while
    /// it is a person here who isn't disabled.
    pub(crate) fn tied(&self) -> Option<String> {
        let name = self.access.document().local.clone()?;
        hold(&self.book).users.iter().any(|u| u.name == name && u.kind == Kind::Person && !u.disabled).then_some(name)
    }

    /// Tie this machine's run file to `account`, a person here who isn't disabled, by `by`, saying
    /// why: a handover, as a new version. Whether it changed.
    pub(crate) fn set_local(&self, account: &str, by: &str, why: Option<&str>) -> Result<bool, String> {
        let changed = self.access.document().local.as_deref() != Some(account);
        self.change_access(by, &format!("tied this machine's run file to {account}"), why, |book, access| {
            match book.users.iter().find(|u| u.name == account) {
                None => return Err(format!("there is no person {account:?} here")),
                Some(p) if p.kind != Kind::Person => return Err(format!("{account} is {}: the run file signs in as a person", p.kind.said())),
                Some(p) if p.disabled => return Err(format!("{account} is disabled: the run file signs in as someone who can")),
                Some(_) => {}
            }
            access.local = Some(account.to_string());
            Ok(changed)
        })
    }

    /// Set how this host decides approvals (§8.4), by `by`, saying why: whether they changed.
    pub(crate) fn set_approvals(&self, settings: bindings::ApprovalSettings, by: &str, why: Option<&str>) -> Result<bool, String> {
        let changed = self.access.document().approvals != settings;
        let what = format!("set the approvals: {}", settings.said());
        self.change_access(by, &what, why, |_, access| {
            access.approvals = settings;
            Ok(changed)
        })
    }

    /// Remove the group `name`, by `by`, saying why. Refused while a binding is to it (D28).
    pub(crate) fn remove_group(&self, name: &str, by: &str, why: Option<&str>) -> Result<(), String> {
        self.change_access(by, &format!("removed the group {name}"), why, |_, access| {
            let at = access.groups.iter().position(|g| g.name == name).ok_or(format!("no group {name:?}"))?;
            still_bound(name, access.bound(None, Some(name)))?;
            access.groups.remove(at);
            Ok(())
        })
    }

    pub(crate) fn principal(&self, name: &str) -> Option<Principal> {
        hold(&self.book).users.iter().find(|u| u.name == name).cloned()
    }

    /// Who answers for each agent and service here (`Parties`): its owner, and whoever else made a
    /// token of it while the token is there.
    pub(crate) fn parties(&self) -> Parties {
        let book = hold(&self.book);
        let mut each: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for p in book.users.iter().filter(|p| p.kind != Kind::Person) {
            let answers = each.entry(p.name.clone()).or_default();
            answers.extend(p.owner.as_ref().map(|owner| (owner.clone(), format!("{owner} owns {}", p.name))));
        }
        for t in book.credentials.iter().filter(|t| t.created_by != t.principal) {
            if let Some(answers) = each.get_mut(&t.principal).filter(|a| !a.iter().any(|(who, _)| *who == t.created_by)) {
                answers.push((t.created_by.clone(), format!("{} made {}'s token {:?}", t.created_by, t.principal, t.label)));
            }
        }
        Parties(each)
    }

    /// The agents and services `name` owns, by name: whoever acts as `name` makes their tokens,
    /// and so acts as them too. An owner is a person and an agent or a service owns nothing, so
    /// this is all that acting as `name` reaches.
    pub(crate) fn owned(&self, name: &str) -> Vec<String> {
        hold(&self.book).users.iter().filter(|u| u.owner.as_deref() == Some(name)).map(|u| u.name.clone()).collect()
    }

    /// Set a new password, knowing the current one. Every other session of theirs ends (one opened
    /// with the old password by someone who had it); `kept`, the session asking, stays. The current
    /// one is checked outside the book's lock, as a sign-in's is: a check takes a while, longer
    /// when the server is busy, and every request needs that lock to say who it is. And counted, by
    /// name: MAX_FAILURES wrong lock changing it for a while, so a session someone else holds can't
    /// be used to guess it.
    pub(crate) fn change_password(&self, name: &str, current: &str, new: &str, kept: Option<&str>) -> Result<(), String> {
        check_password(new)?;
        let old = hold(&self.book).users.iter().find(|u| u.name == name).ok_or("no such account")?.password.clone();
        let right = self.counted((name.to_string(), CHANGING.to_string()), "passwords", || old.as_deref().map_or(Ok(false), |h| password_matches(current, h)))?;
        if !right {
            return Err("that isn't the current password".to_string());
        }
        let hash = hash_password(new)?;
        self.change(|book| {
            let account = book.users.iter_mut().find(|u| u.name == name).ok_or("no such account")?;
            // Changed while the current one was checked (a reset, another change): what was
            // checked isn't it any more.
            if account.password != old {
                return Err("the password changed meanwhile: try again".to_string());
            }
            account.password = Some(hash);
            let kept = kept.map(hash_of);
            book.sessions.retain(|s| s.user != name || kept.as_ref().is_some_and(|k| same(&s.hash, k)));
            Ok(())
        })
    }

    /// What the editor keeps for `name` (null until it keeps something).
    pub(crate) fn prefs(&self, name: &str) -> serde_json::Value {
        hold(&self.book).users.iter().find(|u| u.name == name).map(|u| u.prefs.clone()).unwrap_or_default()
    }

    pub(crate) fn set_prefs(&self, name: &str, prefs: serde_json::Value) -> Result<(), String> {
        if serde_json::to_vec(&prefs).map_or(true, |b| b.len() > MAX_PREFS_BYTES) {
            return Err(format!("preferences are kept up to {} KiB", MAX_PREFS_BYTES / 1024));
        }
        self.change(|book| {
            book.users.iter_mut().find(|u| u.name == name).ok_or("only an account has preferences")?.prefs = prefs;
            Ok(())
        })
    }

    // ── what an admin does ─────────────────────────────────────────────────────────────────

    /// Every principal, each with when it was last seen as known now.
    pub(crate) fn principals(&self) -> Vec<Principal> {
        let mut users = hold(&self.book).users.clone();
        let seen = hold(&self.seen);
        for u in &mut users {
            u.last_seen = u.last_seen.max(seen.principals.get(&u.name).copied());
        }
        users
    }

    /// Whether an invite or reset link for `name` is waiting.
    pub(crate) fn invited(&self, name: &str) -> bool {
        let now = epoch_now();
        hold(&self.book).invites.iter().any(|i| i.name == name && i.expires_at > now)
    }

    /// Add the person `name`, with `role` bound to them on the host: a one-time link token for
    /// them to set their password.
    pub(crate) fn invite(&self, name: &str, role: &str, email: Option<String>, by: &str) -> Result<String, String> {
        valid_name(name)?;
        self.change_access(by, &format!("invited {name}: {}", bound(role, name)), None, |book, access| {
            if book.users.iter().any(|u| u.name == name) {
                return Err(format!("there is a principal {name:?} already"));
            }
            let email = email.map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty());
            let mut p = Principal { email, ..Principal::new(name, Kind::Person, Some(by)) };
            p.made(Way::Invite, by);
            if p.email.is_some() {
                p.made(Way::Email, by);
            }
            book.admit(p);
            access.set_host_role(name, role, by, epoch_now());
            let token = new_token("hi_");
            book.invites.push(Invite { hash: hash_of(&token), name: name.into(), expires_at: epoch_now() + INVITE_SECONDS });
            Ok(token)
        })
    }

    /// Add the agent or service `name`, with `role` bound to it on the host, owned by `owner`, a
    /// person (a person is invited instead). Its tokens are made after.
    pub(crate) fn add(&self, name: &str, kind: Kind, role: &str, owner: &str, by: &str) -> Result<Principal, String> {
        valid_name(name)?;
        if kind == Kind::Person {
            return Err("a person is invited, to set their own password".into());
        }
        let local = self.untied_user();
        self.change_access(by, &format!("added {name}, {}: {}", kind.said(), bound(role, name)), None, |book, access| {
            if book.users.iter().any(|u| u.name == name) {
                return Err(format!("there is a principal {name:?} already"));
            }
            may_own(book, owner, local.as_deref())?;
            let p = book.admit(Principal { owner: Some(owner.into()), ..Principal::new(name, kind, Some(by)) });
            access.set_host_role(name, role, by, epoch_now());
            Ok(p)
        })
    }

    /// A new link for the person `name` to set a new password, made by `by`; their sessions end,
    /// and their old password no longer signs in (a reset is often because someone else has it).
    pub(crate) fn reset(&self, name: &str, by: &str) -> Result<String, String> {
        self.change(|book| {
            let p = book.users.iter_mut().find(|u| u.name == name).ok_or(format!("no principal {name:?}"))?;
            if p.kind != Kind::Person {
                return Err(format!("{name} is {}: it signs in with its tokens, not a password", p.kind.said()));
            }
            p.password = None;
            p.made(Way::Reset, by);
            book.invites.retain(|i| i.name != name);
            book.sessions.retain(|s| s.user != name);
            let token = new_token("hi_");
            book.invites.push(Invite { hash: hash_of(&token), name: name.into(), expires_at: epoch_now() + INVITE_SECONDS });
            Ok(token)
        })
    }

    /// Who an invite link is for, while it is good.
    pub(crate) fn invite_for(&self, token: &str) -> Option<String> {
        let hash = hash_of(token);
        let now = epoch_now();
        hold(&self.book).invites.iter().find(|i| same(&i.hash, &hash) && i.expires_at > now).map(|i| i.name.clone())
    }

    /// The link's holder sets their password, and is signed in; the link is used up. The link is
    /// checked before the password is hashed, so links made up take no hashing: only someone
    /// holding a good one is let wait for it.
    pub(crate) fn accept(&self, token: &str, password: &str) -> Result<(String, Principal), String> {
        const GONE: &str = "this link is used, expired or wrong: ask for a new one";
        check_password(password)?;
        self.invite_for(token).ok_or(GONE)?;
        let hash = hash_password(password)?;
        let invite = hash_of(token);
        self.change(|book| {
            let now = epoch_now();
            let at = book.invites.iter().position(|i| same(&i.hash, &invite) && i.expires_at > now).ok_or(GONE)?;
            let name = book.invites.remove(at).name;
            let account = book.users.iter_mut().find(|u| u.name == name).ok_or("its account is gone")?;
            account.password = Some(hash);
            let account = account.clone();
            // A new password: any session opened before it ends.
            book.sessions.retain(|s| s.user != name);
            Ok((Self::start_session(book, &name), account))
        })
    }

    /// Bind `role` to `name` on the host, in place of what was bound to it there, by `by`, saying
    /// why.
    pub(crate) fn set_role(&self, name: &str, role: &str, by: &str, why: Option<&str>) -> Result<(), String> {
        self.change_access(by, &bound(role, name), why, |book, access| {
            if !book.users.iter().any(|u| u.name == name) {
                return Err(format!("no principal {name:?}"));
            }
            access.set_host_role(name, role, by, epoch_now());
            Ok(())
        })
    }

    /// Give the agent or service `name` another owner, a person.
    pub(crate) fn set_owner(&self, name: &str, owner: &str) -> Result<(), String> {
        let local = self.untied_user();
        self.change(|book| {
            may_own(book, owner, local.as_deref())?;
            let p = book.users.iter_mut().find(|u| u.name == name).ok_or(format!("no principal {name:?}"))?;
            if p.kind == Kind::Person {
                return Err(format!("{name} is a person: only an agent or a service has an owner"));
            }
            p.owner = Some(owner.into());
            Ok(())
        })
    }

    /// How `name` is shown; `None` (or blank) shows it by its name.
    pub(crate) fn set_display(&self, name: &str, display: Option<String>) -> Result<(), String> {
        let display = display.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
        if display.as_ref().is_some_and(|d| d.chars().count() > 64) {
            return Err("a display name is at most 64 characters".into());
        }
        self.change(|book| {
            book.users.iter_mut().find(|u| u.name == name).ok_or(format!("no principal {name:?}"))?.display = display;
            Ok(())
        })
    }

    /// Disable `name` (their sessions end, and what they own's tokens are refused: `who`) or
    /// enable them again.
    pub(crate) fn set_disabled(&self, name: &str, disabled: bool) -> Result<(), String> {
        // What is bound stays as it is: no new version, so none is made by anyone.
        self.change_access("", "", None, |book, _| {
            book.users.iter_mut().find(|u| u.name == name).ok_or(format!("no principal {name:?}"))?.disabled = disabled;
            if disabled {
                book.sessions.retain(|s| s.user != name);
            }
            Ok(())
        })
    }

    /// A person's email, matched when they first sign in through a provider, set by `by`. Another
    /// one is matched anew: who they were there no longer signs in as them.
    pub(crate) fn set_email(&self, name: &str, email: Option<String>, by: &str) -> Result<(), String> {
        let email = email.map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty());
        self.change(|book| {
            let p = book.users.iter_mut().find(|u| u.name == name).ok_or(format!("no principal {name:?}"))?;
            if p.kind != Kind::Person && email.is_some() {
                return Err(format!("{name} is {}: only a person signs in with an email", p.kind.said()));
            }
            if p.email != email {
                p.provider = None;
                match email {
                    Some(_) => p.made(Way::Email, by),
                    None => p.ways_in.retain(|w| w.way != Way::Email),
                }
            }
            p.email = email;
            Ok(())
        })
    }

    /// Remove `name`, with its sessions, invites and tokens and what is bound to it; not a person
    /// who owns an agent or a service, until it has another owner.
    pub(crate) fn remove(&self, name: &str, by: &str) -> Result<(), String> {
        self.change_access(by, &format!("removed {name}, and what was bound to {name}"), None, |book, access| {
            let owns: Vec<&str> = book.users.iter().filter(|p| p.owner.as_deref() == Some(name)).map(|p| p.name.as_str()).collect();
            if !owns.is_empty() {
                return Err(format!("{name} owns {}: give {} another owner first", owns.join(", "), if owns.len() == 1 { "it" } else { "them" }));
            }
            let before = book.users.len();
            book.users.retain(|u| u.name != name);
            if book.users.len() == before {
                return Err(format!("no principal {name:?}"));
            }
            book.sessions.retain(|s| s.user != name);
            book.invites.retain(|i| i.name != name);
            book.credentials.retain(|t| t.principal != name);
            access.forget(name);
            Ok(())
        })
    }

    /// The tokens of `principal`, without their hashes, each with when it was last used as known now.
    pub(crate) fn tokens(&self, principal: &str) -> Vec<ApiToken> {
        let tokens: Vec<ApiToken> = hold(&self.book).credentials.iter().filter(|t| t.principal == principal).map(|t| ApiToken { hash: String::new(), ..t.clone() }).collect();
        let seen = hold(&self.seen);
        tokens.into_iter().map(|t| ApiToken { last_used: t.last_used.max(seen.tokens.get(&t.id).copied()), ..t }).collect()
    }

    /// A new API token for the agent or service `principal`: shown once, here.
    pub(crate) fn create_token(&self, principal: &str, label: &str, by: &str) -> Result<(String, ApiToken), String> {
        let label = label.trim();
        if label.is_empty() || label.len() > 64 {
            return Err("a token needs a label (what it is for), at most 64 characters".into());
        }
        self.change(|book| {
            let p = book.users.iter().find(|u| u.name == principal).ok_or(format!("no principal {principal:?}"))?;
            if p.kind == Kind::Person {
                return Err(format!("{principal} is a person, who signs in with a password or a provider: a token is an agent's or a service's"));
            }
            let token = new_token("ht_");
            let mut id = [0u8; 6];
            getrandom::fill(&mut id).map_err(|e| e.to_string())?;
            let entry = ApiToken { id: crate::sealing::to_hex(&id), principal: principal.into(), label: label.into(), hash: hash_of(&token), created_at: epoch_now(), created_by: by.into(), last_used: None };
            book.credentials.push(entry.clone());
            Ok((token, ApiToken { hash: String::new(), ..entry }))
        })
    }

    /// Revoke `principal`'s token `id`.
    pub(crate) fn revoke_token(&self, principal: &str, id: &str) -> Result<(), String> {
        self.change(|book| {
            let before = book.credentials.len();
            book.credentials.retain(|t| !(t.id == id && t.principal == principal));
            if book.credentials.len() == before {
                return Err(format!("no token {id:?}"));
            }
            Ok(())
        })
    }

    pub(crate) fn oidc_settings(&self) -> Option<OidcSettings> {
        hold(&self.book).oidc.clone()
    }

    /// Sign in through `settings`' provider from now on (read first: refused if it can't be), or
    /// stop (None).
    pub(crate) fn set_oidc(&self, settings: Option<OidcSettings>) -> Result<(), String> {
        let found = match &settings {
            Some(s) => Some(crate::oidc::Oidc::discover(&s.issuer, &s.client_id)?),
            None => None,
        };
        self.change(|book| {
            book.oidc = settings;
            Ok(())
        })?;
        *self.oidc.write().unwrap() = found;
        Ok(())
    }

    /// The identity provider, when signing in through one is set.
    pub(crate) fn oidc(&self) -> std::sync::RwLockReadGuard<'_, Option<crate::oidc::Oidc>> {
        self.oidc.read().unwrap()
    }

    /// Use `oidc` as the provider (the tests: no discovery).
    #[cfg(test)]
    pub(crate) fn use_oidc(&self, oidc: crate::oidc::Oidc) {
        *self.oidc.write().unwrap() = Some(oidc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &str = "correct horse battery";

    fn set_up() -> (Accounts, String) {
        let a = Accounts::memory();
        let code = a.setup_code().unwrap();
        let (token, _) = a.setup(&code, "ada", PW).unwrap();
        (a, token)
    }

    #[test]
    fn the_first_admin_needs_the_setup_code_and_then_there_is_none() {
        let a = Accounts::memory();
        assert!(a.needs_setup());
        let code = a.setup_code().unwrap();
        assert!(a.setup("WRNG-CODE", "ada", PW).is_err());
        assert!(a.setup(&code, "ada", "short").unwrap_err().contains("at least"));
        let (token, account) = a.setup(&code.to_lowercase(), "ada", PW).unwrap();
        assert_eq!(a.host_role(&account.name), Some(Role::Admin));
        assert_eq!(a.who(&token), Some(Who { name: "ada".into(), kind: Kind::Person }));
        assert!(!a.needs_setup());
        assert_eq!(a.setup_code(), None);
        assert!(a.setup(&code, "eve", PW).is_err(), "only once");
    }

    /// An agent the run file's admin makes before anyone sets the server up (`holon mcp` makes
    /// the OS user's) leaves it to be set up: by a person, under a name of their own.
    #[test]
    fn an_agent_made_first_leaves_the_server_to_be_set_up() {
        let a = Accounts::memory();
        a.new_local("bma");
        a.add("bma-agent", Kind::Agent, "agent", "local:bma", "local:bma").unwrap();
        assert!(a.needs_setup());
        let code = a.setup_code().unwrap();
        assert!(a.setup(&code, "bma-agent", PW).unwrap_err().contains("there is a principal"));
        a.setup(&code, "bma", PW).unwrap();
        assert!(!a.needs_setup());
        assert_eq!(a.principal("bma-agent").and_then(|p| p.owner).as_deref(), Some("bma"), "owned by the person the OS user set up as");
    }

    /// Wrong passwords from one address lock the name for that address only: its owner signs in
    /// from another. Tries under ever new names are forgotten once old, and each is kept in the
    /// same few bytes, whatever the length of the name tried (the audit's R29): a megabyte name,
    /// signing in or changing its password, is counted under a digest.
    #[test]
    fn wrong_passwords_lock_a_name_for_their_address_only_and_old_tries_are_forgotten() {
        let (a, _) = set_up();
        for _ in 0..MAX_FAILURES {
            assert!(a.sign_in_from("ada", "wrong password!", "203.0.113.9").is_err());
        }
        assert!(a.sign_in_from("ada", PW, "203.0.113.9").unwrap_err().contains("too many"), "locked for the address that tried");
        assert!(a.sign_in_from("ada", PW, "198.51.100.4").is_ok(), "its owner, elsewhere, signs in");
        let long = "n".repeat(1 << 20);
        assert!(a.sign_in_from(&long, "wrong password!", "203.0.113.9").is_err());
        assert!(a.change_password(&long, "wrong password!", "a new password here", None).is_err());
        let mut held = a.failures.lock().unwrap();
        let kept: Vec<usize> = held.tries.keys().map(|(what, _)| what.len()).collect();
        assert!(kept.len() >= 2 && kept.iter().all(|&n| n == 64), "each try kept under a digest: {kept:?}");
        assert!(held.names.keys().all(|what| what.len() == 64), "each name's ceiling under a digest too");
        let old = Instant::now() - LOCKED_FOR - Duration::from_secs(1);
        let long_ago = Instant::now() - NAME_WINDOW - Duration::from_secs(1);
        for i in 0..=TRIES_KEPT {
            held.tries.insert(tried(&format!("name-{i}"), "203.0.113.9"), Tries { wrong: 1, last: Some(old), ..Tries::default() });
            held.names.insert(tried(&format!("name-{i}"), "").0, NameTries { wrong: 1, since: Some(long_ago), ..NameTries::default() });
        }
        held.tries.insert(tried("fresh", "203.0.113.9"), Tries { wrong: 1, last: Some(Instant::now()), ..Tries::default() });
        held.names.insert(tried("fresh", "").0, NameTries { wrong: 1, since: Some(Instant::now()), ..NameTries::default() });
        forget_old_tries(&mut held);
        assert!(held.tries.contains_key(&tried("fresh", "203.0.113.9")), "a recent try is kept");
        assert!(held.tries.contains_key(&tried("ada", "203.0.113.9")), "and a lock");
        assert!(held.tries.len() < 10, "the old ones forgotten: {}", held.tries.len());
        assert!(held.names.contains_key(&tried("fresh", "").0) && held.names.contains_key(&tried("ada", "").0), "a name tried in its window, and one signed in, are kept");
        assert!(held.names.len() < 10, "the old names forgotten: {}", held.names.len());
    }

    /// No more than `CHECKS_AT_ONCE` passwords are checked at once; one more waits its turn, and
    /// past `CHECK_WAIT` is told the server is busy, not that it is wrong. While `CHECKS_WAITING`
    /// wait, one more is told at once: sign-ins hold no more of the requests the server answers
    /// at once than a quarter.
    #[test]
    fn passwords_are_checked_a_few_at_once_and_the_rest_wait_or_are_told_busy() {
        use std::sync::Arc;
        // Slots of their own, so other tests' passwords aren't held up: two run, one waits. Two
        // checks hold both until they are let go.
        let taken = |slots: &Slots, running, waiting| assert!(crate::tests::soon(|| *slots.taken.lock().unwrap() == (Taken { running, waiting })), "{running} running, {waiting} waiting");
        let hold = |slots: &Arc<Slots>| {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let wait = Arc::new(Mutex::new(wait));
            let held: Vec<_> = (0..2)
                .map(|_| {
                    let (slots, wait) = (Arc::clone(slots), Arc::clone(&wait));
                    std::thread::spawn(move || slots.run(|| Ok(wait.lock().unwrap().recv().ok())))
                })
                .collect();
            taken(slots, 2, 0);
            (release, held)
        };
        let let_go = |release: std::sync::mpsc::Sender<()>, held: Vec<std::thread::JoinHandle<Result<Option<()>, String>>>| {
            for _ in &held {
                release.send(()).unwrap();
            }
            for h in held {
                h.join().unwrap().unwrap();
            }
        };
        let slots = Arc::new(Slots::new(2, 1, Duration::from_millis(300)));
        let (release, held) = hold(&slots);
        let started = Instant::now();
        assert_eq!(slots.run(|| Ok(())).unwrap_err(), BUSY);
        assert!(started.elapsed() >= Duration::from_millis(250), "it waited its turn first");
        let_go(release, held);
        taken(&slots, 0, 0);
        // One waits: one more is told at once. Here the line waits an hour, so "at once" is
        // "while the one in line still waits", whatever the machine's load.
        let slots = Arc::new(Slots::new(2, 1, Duration::from_secs(3600)));
        let (release, held) = hold(&slots);
        let waiter = {
            let slots = Arc::clone(&slots);
            std::thread::spawn(move || slots.run(|| Ok(7)))
        };
        taken(&slots, 2, 1);
        let one_more = {
            let slots = Arc::clone(&slots);
            std::thread::spawn(move || slots.run(|| Ok(())))
        };
        assert!(crate::tests::soon(|| one_more.is_finished()), "the line is full: told at once, not after its wait");
        assert_eq!(one_more.join().unwrap().unwrap_err(), BUSY);
        assert!(!waiter.is_finished(), "while the one in line waits");
        // A slot freed while one waits: it goes on.
        release.send(()).unwrap();
        assert_eq!(waiter.join().unwrap(), Ok(7), "given the slot freed");
        release.send(()).unwrap();
        for h in held {
            h.join().unwrap().unwrap();
        }
        taken(&slots, 0, 0);
        // The server's own.
        assert_eq!((CHECKS_AT_ONCE, CHECKS_WAITING, CHECKS_FROM_ONE, CHECK_WAIT), (4, 64, 8, Duration::from_secs(30)));
    }

    /// One address has at most `CHECKS_FROM_ONE` checked or waiting at once, under any names: one
    /// more from it is told the server is busy, at once, and another address isn't held up.
    #[test]
    fn one_address_has_a_few_checked_at_once_under_any_names() {
        let (a, _) = set_up();
        let here = "203.0.113.9";
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        std::thread::scope(|s| {
            let held: Vec<_> = (0..CHECKS_FROM_ONE)
                .map(|i| {
                    let (a, wait) = (&a, &wait);
                    s.spawn(move || a.counted((format!("name-{i}"), here.into()), "passwords", || Ok(wait.lock().unwrap().recv().is_err())))
                })
                .collect();
            while a.failures.lock().unwrap().from.get(here) != Some(&CHECKS_FROM_ONE) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let said = a.counted(("another".into(), here.into()), "passwords", || Ok(true)).unwrap_err();
            assert!(said.contains("busy"), "{said}");
            assert_eq!(a.counted(("another".into(), "198.51.100.4".into()), "passwords", || Ok(true)), Ok(true), "another address isn't held up");
            for _ in 0..CHECKS_FROM_ONE {
                release.send(()).unwrap();
            }
            for h in held {
                assert_eq!(h.join().unwrap(), Ok(false));
            }
        });
        assert!(a.failures.lock().unwrap().from.is_empty(), "none counted once checked");
        assert_eq!(a.counted(("another".into(), here.into()), "passwords", || Ok(true)), Ok(true));
    }

    /// What a cheap check refuses has no password hashed or checked for it: a made-up or used
    /// invite link, a wrong setup code, a name locked. Only someone holding something good (or
    /// trying a name, which is counted) waits in the line every sign-in waits in.
    #[test]
    fn what_a_cheap_check_refuses_waits_for_no_password_check() {
        let refused = |what: &str, ask: &dyn Fn() -> Result<(), String>| {
            let before = CHECKED.with(std::cell::Cell::get);
            assert!(ask().is_err(), "{what}: refused");
            assert_eq!(CHECKED.with(std::cell::Cell::get), before, "{what}: a password hashed or checked first");
        };
        let new = Accounts::memory();
        refused("a wrong setup code", &|| new.setup("WRONG-CODE", "ada", PW).map(drop));
        let (a, _) = set_up();
        let link = a.invite("bob", "editor", None, "ada").unwrap();
        refused("a made-up invite link", &|| a.accept("made-up", PW).map(drop));
        a.accept(&link, PW).unwrap();
        refused("a used invite link", &|| a.accept(&link, PW).map(drop));
        for _ in 0..MAX_FAILURES {
            assert!(a.sign_in("ada", "wrong password!").is_err());
        }
        refused("a name locked", &|| a.sign_in("ada", PW).map(drop));
    }

    /// Wrong setup codes lock setting up for a while from where they came, as wrong passwords lock
    /// a name there: the code can't be guessed at speed while the server waits for its first
    /// admin, and no one elsewhere keeps its admin from entering it. It is entered in any case,
    /// whatever case `HOLON_SETUP_CODE` gave it in.
    #[test]
    fn wrong_setup_codes_lock_setting_up_for_a_while_where_they_came_from() {
        let here = "203.0.113.9";
        let a = Accounts::memory();
        let code = a.setup_code().unwrap();
        for _ in 0..MAX_FAILURES {
            assert!(a.setup_from("WRNG-CODE", "ada", PW, here).unwrap_err().contains("isn't the setup code"));
        }
        assert!(a.setup_from(&code, "ada", PW, here).unwrap_err().contains("too many wrong setup codes"), "locked, even with the right one");
        assert!(a.needs_setup());
        // A minute on, the right code sets it up.
        a.failures.lock().unwrap().tries.get_mut(&tried(SETTING_UP, here)).unwrap().locked = Some(Instant::now() - LOCKED_FOR - Duration::from_secs(1));
        let (_, account) = a.setup_from(&code, "ada", PW, here).unwrap();
        assert_eq!(a.host_role(&account.name), Some(Role::Admin));
        // A wrong code then right one counts afresh: one wrong code isn't a lock.
        let b = Accounts::memory();
        let code = b.setup_code().unwrap();
        assert!(b.setup("WRNG-CODE", "ada", PW).is_err());
        assert!(b.setup(&code, "ada", PW).is_ok());
    }

    /// A setup code is the same however it is given (`HOLON_SETUP_CODE`) and however it is typed:
    /// in any case, with spaces around. An empty one is no code: a new one is made.
    #[test]
    fn a_setup_code_matches_in_any_case_and_spacing() {
        let forms = ["abcd-2345", "ABCD-2345", "AbCd-2345", " abcd-2345\n"];
        for given in forms {
            for typed in forms {
                let a = Accounts::memory();
                *a.setup_code.lock().unwrap() = Some(setup_code_from(Some(given.into())));
                assert!(a.setup(typed, "ada", PW).is_ok(), "given {given:?}, typed {typed:?}");
            }
        }
        for empty in [None, Some(String::new()), Some("  ".into())] {
            assert_eq!(setup_code_from(empty).len(), "XXXX-XXXX".len());
        }
    }

    #[test]
    fn signing_in_and_out_and_wrong_passwords_lock_a_name() {
        let (a, first) = set_up();
        let (token, _) = a.sign_in("ada", PW).unwrap();
        assert_ne!(token, first);
        assert_eq!(a.sign_out(&token), Ok(true));
        assert_eq!(a.sign_out(&token), Ok(false), "ended already");
        assert_eq!(a.who(&token), None);
        assert_eq!(a.who(&first).map(|w| w.name), Some("ada".into()), "other sessions stay");
        for _ in 0..MAX_FAILURES {
            assert!(a.sign_in("ada", "wrong password!").unwrap_err().contains("don't match"));
        }
        assert!(a.sign_in("ada", PW).unwrap_err().contains("too many"), "locked, even with the right one");
        assert!(a.sign_in("nobody", PW).unwrap_err().contains("don't match"), "an unknown name says the same");
    }

    /// A name with no account is refused by the same work as a wrong password: the stand-in hash
    /// is argon2 with an account's parameters.
    #[test]
    fn an_unknown_name_is_checked_like_a_wrong_password() {
        let (stand_in, real) = (PasswordHash::new(stand_in_hash()).unwrap(), hash_password(PW).unwrap());
        let real = PasswordHash::new(&real).unwrap();
        assert_eq!((stand_in.algorithm, stand_in.version, &stand_in.params), (real.algorithm, real.version, &real.params));
        let (a, _) = set_up();
        assert!(a.sign_in("nobody", "no account has this password").unwrap_err().contains("don't match"));
    }

    /// Wrong passwords sent at once are counted before they are checked: no more than
    /// MAX_FAILURES of them are tried before the name locks.
    #[test]
    fn wrong_passwords_sent_at_once_lock_a_name_as_soon() {
        let (a, _) = set_up();
        let start = std::sync::Barrier::new(16);
        let tried = std::thread::scope(|s| {
            let runs: Vec<_> = (0..16)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        a.sign_in("ada", "wrong password!").unwrap_err()
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).filter(|e| e.contains("don't match")).count()
        });
        assert_eq!(tried, MAX_FAILURES as usize, "each refused one waited on five being checked");
        assert!(a.sign_in("ada", PW).unwrap_err().contains("too many"), "and then it is locked");
    }

    #[test]
    fn an_invite_link_lets_its_holder_set_a_password_once() {
        let (a, _) = set_up();
        let link = a.invite("bob", "editor", None, "ada").unwrap();
        assert!(a.sign_in("bob", PW).is_err(), "no password until the link is used");
        assert_eq!(a.invite_for(&link).as_deref(), Some("bob"));
        let (token, account) = a.accept(&link, PW).unwrap();
        assert_eq!((a.host_role(&account.name), a.who(&token).unwrap().name.as_str()), (Some(Role::Editor), "bob"));
        assert!(a.accept(&link, PW).is_err(), "used up");
        assert!(a.sign_in("bob", PW).is_ok());
        // A reset: a new link, their sessions end, and the old password no longer signs in.
        let (other, _) = a.sign_in("bob", PW).unwrap();
        let again = a.reset("bob", "ada").unwrap();
        assert_eq!((a.who(&token), a.who(&other)), (None, None));
        assert!(a.sign_in("bob", PW).is_err(), "the old password is gone with the reset");
        a.accept(&again, "another good password").unwrap();
        assert!(a.sign_in("bob", "another good password").is_ok());
    }

    #[test]
    fn a_new_password_ends_every_other_session() {
        let (a, first) = set_up();
        let (stolen, _) = a.sign_in("ada", PW).unwrap();
        assert!(a.change_password("ada", "wrong password!", "a new good password", Some(&first)).is_err());
        a.change_password("ada", PW, "a new good password", Some(&first)).unwrap();
        assert_eq!(a.who(&stolen), None, "a session opened with the old password ends");
        assert_eq!(a.who(&first).map(|w| w.name), Some("ada".into()), "the one asking stays");
        assert!(a.sign_in("ada", PW).is_err());
        assert!(a.sign_in("ada", "a new good password").is_ok());
    }

    /// `guess` (right or wrong) is counted: MAX_FAILURES wrong are each told so, and then the
    /// right one is refused too.
    fn is_counted(what: &str, guess: impl Fn(bool) -> Result<(), String>) {
        for _ in 0..MAX_FAILURES {
            let refused = guess(false).unwrap_err();
            assert!(!refused.contains("too many"), "{what}: refused before {MAX_FAILURES} wrong: {refused}");
        }
        assert!(guess(true).unwrap_err().contains("too many"), "{what}: after {MAX_FAILURES} wrong, the right one is refused too");
    }

    /// Each way in that takes a secret counts its wrong guesses, and those from a client's address
    /// lock it for that address only: whoever it is for gets in from another.
    #[test]
    fn every_way_in_that_takes_a_secret_counts_its_wrong_guesses() {
        let (here, elsewhere) = ("203.0.113.9", "198.51.100.4");
        let new = Accounts::memory();
        let code = new.setup_code().unwrap();
        is_counted("the setup code", |right| new.setup_from(if right { &code } else { "WRONG-CODE" }, "ada", PW, here).map(drop));
        new.setup_from(&code, "ada", PW, elsewhere).expect("the setup code, from elsewhere");
        let (a, first) = set_up();
        is_counted("signing in", |right| a.sign_in_from("ada", if right { PW } else { "wrong password!" }, here).map(drop));
        a.sign_in_from("ada", PW, elsewhere).expect("signing in, from elsewhere");
        is_counted("the current password, to change it", |right| a.change_password("ada", if right { PW } else { "wrong password!" }, "a new good password", Some(&first)));
    }

    /// However a way in's guesses are spread, they have a ceiling. Signing in: NAME_MAX_WRONG wrong
    /// passwords for a name, each address under MAX_FAILURES, refuse it from a new address, the
    /// right password too, sent at once or one by one; where it signed in before, it still signs
    /// in, and another name isn't touched. A password change is counted by name wherever it comes
    /// from; a setup code is counted by address only (`NAME_MAX_WRONG` says why).
    #[test]
    fn a_ways_in_guesses_have_a_ceiling_however_they_are_spread() {
        let at = |n: u32| format!("198.51.100.{n}");
        let spread = |guess: &dyn Fn(&str) -> String| {
            // MAX_FAILURES - 1 from each address: none of them locks.
            (0..NAME_MAX_WRONG).map(|n| guess(&at(n / (MAX_FAILURES - 1)))).collect::<Vec<_>>()
        };
        let (a, _) = set_up();
        a.invite("bob", "editor", None, "ada").map(|link| a.accept(&link, PW).unwrap()).unwrap();
        a.sign_in_from("ada", PW, "203.0.113.9").expect("ada signs in from their usual address");
        let refused = spread(&|from| a.sign_in_from("ada", "wrong password!", from).unwrap_err());
        assert!(refused.iter().all(|e| e.contains("don't match")), "each told so: {refused:?}");
        let new = "192.0.2.77";
        let past = a.sign_in_from("ada", PW, new).unwrap_err();
        assert!(past.contains("too many wrong passwords for this name"), "the right one, from a new address: {past}");
        assert!(a.sign_in_from("ada", "wrong password!", at(0).as_str()).unwrap_err().contains("for this name"), "from one that guessed");
        assert!(a.sign_in_from("ada", PW, "203.0.113.9").is_ok(), "from where ada signed in before");
        assert!(a.sign_in_from("bob", PW, new).is_ok(), "another name isn't touched");
        // Once the window is over, a new address signs in again.
        a.failures.lock().unwrap().names.get_mut(&tried("ada", "").0).unwrap().since = Some(Instant::now() - NAME_WINDOW);
        assert!(a.sign_in_from("ada", PW, new).is_ok(), "the window over");
        // Sent at once from as many addresses: no more than NAME_MAX_WRONG are checked.
        let (b, _) = set_up();
        let start = std::sync::Barrier::new(2 * NAME_MAX_WRONG as usize);
        let checked = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2 * NAME_MAX_WRONG)
                .map(|n| {
                    let (b, start) = (&b, &start);
                    s.spawn(move || {
                        start.wait();
                        b.sign_in_from("ada", "wrong password!", &format!("192.0.2.{n}")).unwrap_err()
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).filter(|e| e.contains("don't match")).count()
        });
        assert!(checked <= NAME_MAX_WRONG as usize, "{checked} checked at once");
        // A password change: by name, wherever it comes from.
        let (c, first) = set_up();
        is_counted("the current password, to change it", |right| c.change_password("ada", if right { PW } else { "wrong password!" }, "a new good password", Some(&first)));
        // A setup code: by address only.
        let d = Accounts::memory();
        let code = d.setup_code().unwrap();
        let refused = spread(&|from| d.setup_from("WRONG-CODE", "ada", PW, from).unwrap_err());
        assert!(refused.iter().all(|e| !e.contains("too many")), "{refused:?}");
        d.setup_from(&code, "ada", PW, "192.0.2.77").expect("the setup code, from a new address");
    }

    /// The tripwire every test that hashes or checks a password runs: none does it holding one of
    /// the accounts' locks.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "holding an accounts lock")]
    fn a_password_checked_holding_an_accounts_lock_trips() {
        let a = Accounts::memory();
        let _book = hold(&a.book);
        let _ = password_matches(PW, stand_in_hash());
    }

    /// No change leaves the host without an enabled person holding admin on it, once one is set
    /// up (the plan's D15): not binding the last one another role, disabling or removing them.
    /// The run file's admin doesn't count: it goes when the server stops.
    #[test]
    fn no_change_leaves_no_admin() {
        let (a, _) = set_up();
        a.new_local("bma");
        assert!(a.set_role("ada", "viewer", "local:bma", None).unwrap_err().contains("that would leave no admin: make someone else an admin first"));
        assert!(a.set_disabled("ada", true).unwrap_err().contains("no admin"));
        assert!(a.remove("ada", "local:bma").unwrap_err().contains("no admin"));
        assert_eq!((a.host_role("ada"), a.access.document().version), (Some(Role::Admin), 1), "each refused, nothing changed");
        a.invite("bob", "admin", None, "ada").unwrap();
        // bob is another admin (enabled, even before using his link); a disabled one doesn't count.
        a.set_disabled("bob", true).unwrap();
        assert!(a.remove("ada", "ada").is_err());
        assert!(a.set_role("ada", "editor", "ada", None).is_err());
        a.set_disabled("bob", false).unwrap();
        a.set_role("ada", "editor", "bob", None).unwrap();
        a.remove("ada", "bob").unwrap();
        assert_eq!(a.principals().iter().map(|u| u.name.as_str()).collect::<Vec<_>>(), ["bob"]);
    }

    /// Each change to what is bound is a version of the access document, by whoever made it,
    /// saying what it changed; a change that binds nothing anew makes none. A principal removed
    /// goes with what is bound to it: made again, it holds only what is bound to it then.
    #[test]
    fn each_change_to_what_is_bound_is_a_version_and_a_removed_principal_holds_nothing() {
        let last = |a: &Accounts| {
            let d = a.access.document();
            (d.version, d.by.clone(), d.what.clone())
        };
        let started = epoch_now();
        let (a, _) = set_up();
        assert_eq!(last(&a), (1, "ada".into(), "set up the server: bound admin to ada on this host; this machine's run file signs in as ada".into()));
        a.invite("bob", "editor", None, "ada").unwrap();
        assert_eq!(last(&a), (2, "ada".into(), "invited bob: bound editor to bob on this host".into()));
        a.add("claude", Kind::Agent, "agent", "ada", "ada").unwrap();
        assert_eq!(last(&a), (3, "ada".into(), "added claude, an agent: bound agent to claude on this host".into()));
        a.set_role("bob", "viewer", "ada", None).unwrap();
        assert_eq!(last(&a), (4, "ada".into(), "bound viewer to bob on this host".into()));
        assert!(a.access.document().at >= started);
        a.set_role("bob", "viewer", "ada", None).unwrap();
        a.set_disabled("bob", true).unwrap();
        a.set_email("bob", Some("bob@example.com".into()), "ada").unwrap();
        assert_eq!(last(&a).0, 4, "nothing bound anew: no version");
        a.remove("bob", "ada").unwrap();
        assert_eq!(last(&a), (5, "ada".into(), "removed bob, and what was bound to bob".into()));
        assert!(a.holding("bob").is_empty() && a.bindings_of("bob").is_empty());
        a.invite("bob", "editor", None, "ada").unwrap();
        assert_eq!(a.holding("bob").iter().map(|h| h.role.builtin).collect::<Vec<_>>(), [Some(Role::Editor)], "only what is bound to the new bob");
    }

    #[test]
    fn disabling_ends_sessions_and_api_tokens_are_shown_once() {
        let (a, _) = set_up();
        let link = a.invite("cy", "viewer", None, "ada").unwrap();
        let (token, _) = a.accept(&link, PW).unwrap();
        a.set_disabled("cy", true).unwrap();
        assert_eq!(a.who(&token), None);
        assert!(a.sign_in("cy", PW).is_err());

        a.add("ci", Kind::Service, "editor", "ada", "ada").unwrap();
        let (secret, listed) = a.create_token("ci", "CI on GitHub", "ada").unwrap();
        assert!(secret.starts_with("ht_"));
        assert_eq!(a.who(&secret), Some(Who { name: "ci".into(), kind: Kind::Service }), "the service, by its name");
        assert_eq!(a.host_role("ci"), Some(Role::Editor));
        assert!(a.tokens("ci").iter().all(|t| t.hash.is_empty()), "never listed with its hash");
        assert!(a.revoke_token("ada", &listed.id).is_err(), "only by the token's principal");
        a.revoke_token("ci", &listed.id).unwrap();
        assert_eq!(a.who(&secret), None);
        // Disabling a service stops its tokens; enabling it lets them in again.
        let (secret, _) = a.create_token("ci", "CI on GitHub", "ada").unwrap();
        a.set_disabled("ci", true).unwrap();
        assert_eq!(a.who(&secret), None);
        a.set_disabled("ci", false).unwrap();
        assert_eq!(a.who(&secret).map(|w| w.name), Some("ci".into()));
        // Removing it removes them.
        a.remove("ci", "ada").unwrap();
        assert_eq!((a.who(&secret), a.tokens("ci").len()), (None, 0));
    }

    /// Each kind holds only its roles; a name is one principal's, whatever its kind; only a person
    /// has a password, an email and a session.
    #[test]
    fn each_kind_holds_only_its_roles() {
        let (a, _) = set_up();
        assert!(a.invite("bot", "agent", None, "ada").unwrap_err().contains("a person is a viewer"));
        assert!(a.add("ci", Kind::Service, "admin", "ada", "ada").unwrap_err().contains("a service is a viewer or an editor"));
        assert!(a.add("claude", Kind::Agent, "editor", "ada", "ada").unwrap_err().contains("an agent is an agent or a viewer"));
        assert!(a.add("bob", Kind::Person, "editor", "ada", "ada").unwrap_err().contains("invited"));
        let claude = a.add("claude", Kind::Agent, "agent", "ada", "ada").unwrap();
        assert_eq!((claude.kind, a.host_role("claude"), claude.owner.as_deref(), claude.created_by.as_deref()), (Kind::Agent, Some(Role::Agent), Some("ada"), Some("ada")));
        a.set_role("claude", "viewer", "ada", None).unwrap();
        assert!(a.set_role("claude", "admin", "ada", None).unwrap_err().contains("an agent is"));
        assert!(a.set_role("ada", "agent", "ada", None).unwrap_err().contains("a person is"));
        assert!(a.invite("claude", "viewer", None, "ada").unwrap_err().contains("already"), "names are unique across kinds");
        assert!(a.add("ada", Kind::Service, "viewer", "ada", "ada").unwrap_err().contains("already"));
        assert!(a.reset("claude", "ada").unwrap_err().contains("not a password"));
        assert!(a.set_email("claude", Some("c@example.com".into()), "ada").unwrap_err().contains("only a person"));
        assert!(a.sign_in("claude", PW).is_err());
        assert!(a.create_token("ada", "mine", "ada").unwrap_err().contains("a token is an agent's or a service's"));
        assert_eq!(a.local(&a.new_local("bma")).map(|w| w.kind), Some(Kind::Person), "the OS user is a person");
    }

    /// An agent's or a service's owner is a person here who can sign in (or the OS user, while the
    /// run file is tied to no account: below); a person who owns one stays until it has another
    /// owner.
    #[test]
    fn an_owner_is_a_person() {
        let (a, _) = set_up();
        a.add("claude", Kind::Agent, "agent", "ada", "ada").unwrap();
        assert!(a.add("ci", Kind::Service, "editor", "claude", "ada").unwrap_err().contains("an owner is a person"));
        assert!(a.add("ci", Kind::Service, "editor", "nobody", "ada").unwrap_err().contains("no person"));
        a.invite("bob", "editor", None, "ada").unwrap();
        a.set_disabled("bob", true).unwrap();
        assert!(a.add("ci", Kind::Service, "editor", "bob", "ada").unwrap_err().contains("disabled"));
        a.set_disabled("bob", false).unwrap();
        a.add("ci", Kind::Service, "editor", "bob", "ada").unwrap();
        assert!(a.set_owner("bob", "ada").unwrap_err().contains("only an agent or a service"));
        assert!(a.remove("bob", "ada").unwrap_err().contains("bob owns ci: give it another owner first"));
        a.set_owner("ci", "ada").unwrap();
        a.remove("bob", "ada").unwrap();
    }

    /// A token speaks for someone only while everyone it acts for may: a person's session while
    /// they aren't disabled, an agent's or a service's token while neither it nor its owner is.
    /// Each row disables one of them, and enabling it lets the token in again; what wasn't
    /// disabled stays as it was (the agent isn't disabled by its owner).
    #[test]
    fn a_token_speaks_only_while_whoever_it_acts_for_may() {
        for kind in [Kind::Agent, Kind::Service] {
            let role = if kind == Kind::Agent { "agent" } else { "editor" };
            for stopped in ["eve", "bot"] {
                let (a, _) = set_up();
                let link = a.invite("eve", "editor", None, "ada").unwrap();
                let (session, _) = a.accept(&link, PW).unwrap();
                a.add("bot", kind, role, "eve", "ada").unwrap();
                let (token, _) = a.create_token("bot", "the bot", "eve").unwrap();
                let speaks = |a: &Accounts, session: &str| (a.who(session).map(|w| w.name), a.who(&token).map(|w| w.name));
                assert_eq!(speaks(&a, &session), (Some("eve".into()), Some("bot".into())), "{kind:?}: both, before");
                a.set_disabled(stopped, true).unwrap();
                let eve = (stopped != "eve").then(|| "eve".to_string());
                assert_eq!(speaks(&a, &session), (eve, None), "{kind:?}, {stopped} disabled: the bot's token is refused");
                assert_eq!(a.principal("bot").map(|p| p.disabled), Some(stopped == "bot"), "{kind:?}: only {stopped} is disabled");
                a.set_disabled(stopped, false).unwrap();
                let session = if stopped == "eve" { a.sign_in("eve", PW).unwrap().0 } else { session };
                assert_eq!(speaks(&a, &session), (Some("eve".into()), Some("bot".into())), "{kind:?}, {stopped} enabled: the same token again");
            }
        }
    }

    /// This machine's run file is the account that set the server up (the plan's D45): tied in the
    /// version setup makes, with what the OS user owned before; moved by an admin to a person here
    /// who isn't disabled, as a version; tied to none while that account is disabled, and cleared
    /// when it is removed, so a new principal of its name isn't the run file. Untied, the OS user
    /// owns what it makes as `local:bma`, a name no principal can have, so a person invited as
    /// `bma` owns none of it; tied, it can't: it is the account.
    #[test]
    fn the_run_file_is_the_account_that_set_the_server_up() {
        let a = Accounts::memory();
        assert!(a.add("bma-agent", Kind::Agent, "agent", "local:bma", "local:bma").is_err(), "not before the server runs as bma");
        a.new_local("bma");
        a.add("bma-agent", Kind::Agent, "agent", "local:bma", "local:bma").unwrap();
        assert_eq!(a.tied(), None, "before setup");
        a.setup(&a.setup_code().unwrap(), "ada", PW).unwrap();
        let d = a.access.document();
        assert_eq!((d.version, d.by.as_str(), d.local.as_deref()), (2, "ada", Some("ada")));
        assert_eq!(a.tied().as_deref(), Some("ada"));
        assert_eq!(a.principal("bma-agent").unwrap().owner.as_deref(), Some("ada"), "what the OS user owned is the account's");
        assert!(a.add("ci", Kind::Service, "editor", "local:bma", "ada").unwrap_err().contains("no person \"local:bma\""), "tied, the OS user is ada");
        a.invite("bob", "editor", None, "ada").unwrap();
        a.invite("eve", "viewer", None, "ada").unwrap();
        a.add("claude", Kind::Agent, "agent", "ada", "ada").unwrap();
        a.set_disabled("eve", true).unwrap();
        for (to, refused) in [("nobody", "there is no person \"nobody\" here"), ("claude", "claude is an agent: the run file signs in as a person"), ("eve", "eve is disabled")] {
            let said = a.set_local(to, "ada", None).unwrap_err();
            assert!(said.contains(refused), "{to}: {said}");
        }
        let before = a.access.document().version;
        assert!(a.set_local("bob", "ada", Some("bob runs this machine now")).unwrap());
        let d = a.access.document();
        assert_eq!(
            (d.version, d.by.as_str(), d.what.as_str(), d.why.as_deref(), d.local.as_deref()),
            (before + 1, "ada", "tied this machine's run file to bob", Some("bob runs this machine now"), Some("bob"))
        );
        assert!(!a.set_local("bob", "ada", None).unwrap(), "tied to bob already");
        assert_eq!(a.access.document().version, before + 1, "no change, no version");
        a.set_disabled("bob", true).unwrap();
        assert_eq!(a.tied(), None, "bob disabled");
        a.set_disabled("bob", false).unwrap();
        assert_eq!(a.tied().as_deref(), Some("bob"), "and enabled again");
        a.remove("bob", "ada").unwrap();
        assert_eq!((a.tied(), a.access.document().local.clone()), (None, None), "bob removed");
        a.invite("bob", "editor", None, "ada").unwrap();
        assert_eq!(a.tied(), None, "a new bob isn't the run file");
        a.add("ci", Kind::Service, "editor", "local:bma", "local:bma").unwrap();
        // A person named as the OS user is owns none of what it made untied.
        assert!(valid_name("local:bma").is_err(), "no principal is named as the OS user owns");
        a.invite("bma", "viewer", None, "ada").unwrap();
        assert_eq!(a.principal("ci").unwrap().owner.as_deref(), Some("local:bma"));
        assert!(a.principals().iter().all(|p| p.owner.as_deref() != Some("bma")), "bma owns nothing");
    }

    /// A provider's subject is the person its verified email matched the first time it signed in
    /// there, and no one else's: another issuer matches by email anew, a disabled person is no
    /// one, and an email set again is matched anew.
    #[test]
    fn a_provider_sign_in_is_the_subject_its_email_first_matched() {
        let (a, _) = set_up();
        a.accept(&a.invite("cy", "viewer", Some("cy@example.com".into()), "ada").unwrap(), PW).unwrap();
        let who = |issuer: &str, subject: &str, email: Option<&str>| a.through_provider(issuer, subject, email).map(|w| w.name);
        let at = |issuer: &str, subject: &str| Some(ProviderId { issuer: issuer.into(), subject: subject.into() });
        assert_eq!(who("https://a", "s1", Some("eve@example.com")), Err(None));
        assert_eq!(who("https://a", "s1", None), Err(None));
        assert_eq!(who("https://a", "s1", Some("cy@example.com")), Ok("cy".into()));
        assert_eq!(a.principal("cy").unwrap().provider, at("https://a", "s1"));
        assert_eq!(who("https://a", "s1", Some("other@example.com")), Ok("cy".into()), "by its subject");
        assert_eq!(who("https://a", "s2", Some("cy@example.com")), Err(Some("cy".into())), "cy's email, another subject");
        assert_eq!(who("https://b", "s9", Some("cy@example.com")), Ok("cy".into()), "another issuer, matched anew");
        assert_eq!(who("https://b", "s9", None), Ok("cy".into()));
        a.set_disabled("cy", true).unwrap();
        assert_eq!(who("https://b", "s9", None), Err(None), "disabled");
        a.set_disabled("cy", false).unwrap();
        a.set_email("cy", Some("cy@example.com".into()), "ada").unwrap();
        assert_eq!(a.principal("cy").unwrap().provider, at("https://b", "s9"), "the same email");
        a.set_email("cy", Some("cy@example.org".into()), "ada").unwrap();
        assert_eq!(a.principal("cy").unwrap().provider, None, "another email");
        assert_eq!(who("https://b", "s9", None), Err(None));
        assert_eq!(who("https://b", "s3", Some("cy@example.org")), Ok("cy".into()));
    }

    /// Who could act as someone else (`acting_as`): for a person, whoever made the link their
    /// password was last set from, an invite's or a reset's, and whoever set their email, the
    /// latest of each sort and none of their own; a password they set themselves or a provider's
    /// sign-in changes neither, as who held the link can't be told. For an agent or a service, its
    /// owner, whoever could act as its owner (who makes its tokens), and whoever else made a token
    /// of it, while the token is there.
    #[test]
    fn who_could_act_as_someone_else_is_whoever_made_their_way_in() {
        let (a, _) = set_up();
        let acting = |name: &str| a.acting_as(name).into_iter().map(|(who, how)| format!("{who}: {how}")).collect::<Vec<_>>();
        let link = a.invite("cy", "viewer", Some("cy@example.com".into()), "ada").unwrap();
        assert_eq!(acting("cy"), ["ada: ada made cy's invite link", "ada: ada set cy's email"]);
        a.accept(&link, PW).unwrap();
        a.change_password("cy", PW, "a new good password", None).unwrap();
        a.through_provider("https://a", "s1", Some("cy@example.com")).unwrap();
        assert_eq!(acting("cy").len(), 2, "who used the link, or the email, can't be told");
        a.reset("cy", "bob").unwrap();
        assert_eq!(acting("cy"), ["ada: ada set cy's email", "bob: bob made cy's reset link"], "a reset in place of the invite");
        a.set_email("cy", Some("CY@example.com ".into()), "dee").unwrap();
        assert_eq!(acting("cy").len(), 2, "the same email: no one sets it anew");
        a.set_email("cy", Some("cy@example.org".into()), "dee").unwrap();
        assert_eq!(acting("cy"), ["bob: bob made cy's reset link", "dee: dee set cy's email"]);
        a.set_email("cy", None, "dee").unwrap();
        a.reset("cy", "cy").unwrap();
        assert!(acting("cy").is_empty(), "no email, and a link of cy's own");
        assert!(acting("ada").is_empty(), "who set the server up set their own password");

        a.invite("bob", "viewer", None, "ada").unwrap();
        a.add("bot", Kind::Agent, "agent", "bob", "ada").unwrap();
        let owner = ["bob: bob owns bot", "ada: ada made bob's invite link, and bob owns bot"];
        assert_eq!(acting("bot"), owner, "and whoever could act as bob, who makes its tokens");
        a.create_token("bot", "bob's", "bob").unwrap();
        let (_, theirs) = a.create_token("bot", "ada's", "ada").unwrap();
        assert_eq!(acting("bot"), [owner[0], owner[1], "ada: ada made bot's token \"ada's\""]);
        a.revoke_token("bot", &theirs.id).unwrap();
        assert_eq!(acting("bot"), owner);
    }

    /// An agent or a service is one party with whoever answers for it (`parties`, the audit's
    /// R18): its owner, and whoever else made a token of it while the token is there; two it has
    /// one owner of are one party. A way in to a person (their link, their email) makes none.
    #[test]
    fn an_agent_and_whoever_answers_for_it_are_one_party() {
        let (a, _) = set_up();
        a.invite("bob", "viewer", None, "ada").unwrap();
        a.invite("cy", "viewer", None, "ada").unwrap();
        a.add("bot", Kind::Agent, "agent", "bob", "ada").unwrap();
        a.add("pup", Kind::Service, "viewer", "bob", "ada").unwrap();
        let p = a.parties();
        assert_eq!((p.joined("bot", "bob").as_deref(), p.joined("bob", "bot").as_deref()), (Some("bob owns bot"), Some("bob owns bot")));
        assert_eq!(p.joined("bot", "pup").as_deref(), Some("bob owns bot, and bob owns pup"));
        assert_eq!(p.joined("bot", "bot"), None, "the same principal");
        assert_eq!(p.joined("bob", "ada"), None, "ada invited bob: a way in, no party");
        assert_eq!(p.joined("bot", "cy"), None);
        let (_, theirs) = a.create_token("bot", "cy's", "cy").unwrap();
        assert_eq!(a.parties().joined("cy", "bot").as_deref(), Some("cy made bot's token \"cy's\""));
        assert_eq!(a.parties().joined("cy", "bob").as_deref(), None, "two people are two parties, whatever they both answer for");
        a.revoke_token("bot", &theirs.id).unwrap();
        assert_eq!(a.parties().joined("cy", "bot"), None, "while the token is there");
    }

    #[test]
    fn each_account_keeps_its_own_preferences() {
        let (a, _) = set_up();
        assert_eq!(a.prefs("ada"), serde_json::Value::Null);
        a.set_prefs("ada", serde_json::json!({ "welcome": false })).unwrap();
        assert_eq!(a.prefs("ada")["welcome"], false);
        let big = "x".repeat(MAX_PREFS_BYTES);
        assert!(a.set_prefs("ada", serde_json::json!({ "note": big })).is_err());
        assert!(a.set_prefs("token:ci", serde_json::json!({})).is_err());
    }

    /// A directory of its own for a test's files.
    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("holon-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn kept_as_hashes_and_read_back() {
        let dir = dir("kept");
        let path = dir.join("accounts.json").to_str().unwrap().to_string();
        let a = Accounts::open(&path).unwrap();
        let (token, _) = a.setup(&a.setup_code().unwrap(), "ada", PW).unwrap();
        a.invite("bob", "editor", None, "ada").unwrap();
        // Provider sign-ins signed out of: one good for an hour yet, one past its expiry.
        let (ended, gone) = ("eyJ.ended.sig", "eyJ.gone.sig");
        a.end_provider_sign_in(gone, epoch_now() - 1).unwrap();
        a.end_provider_sign_in(ended, epoch_now() + 3600).unwrap();
        let file = crate::at_rest::opened(&path, crate::at_rest::role::ACCOUNTS);
        assert!(!file.contains(&token) && !file.contains(PW) && !file.contains(ended), "only hashes are kept");
        let again = Accounts::open(&path).unwrap();
        assert!(!again.needs_setup());
        assert_eq!(again.who(&token).map(|w| w.name), Some("ada".into()));
        assert_eq!((again.provider_sign_in_ended(ended), again.provider_sign_in_ended(gone)), (true, false), "the one past its expiry forgotten");
        assert_eq!((again.host_role("ada"), again.host_role("bob")), (Some(Role::Admin), Some(Role::Editor)), "what is bound, from access.json beside");
        assert!(dir.join("access.json").exists() && dir.join("access.versions.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Guards:** a change of the book is made on a copy, which is put in place once its file is
    /// written (`change`, `change_access`): one that can't be kept changes nothing, in memory
    /// either; and the book isn't held while the file is written, so who signed in is read while
    /// a change is being kept.
    /// **Why:** changed in place before it was saved, a token revoked where the file couldn't be
    /// written answered an error, was refused until a restart, and came back after it; and every
    /// request that reads a session waited out each sign-in's write and sync (the audit's R29).
    #[test]
    fn a_change_that_cant_be_kept_changes_nothing_and_reading_doesnt_wait_for_a_write() {
        let dir = dir("unkept");
        let path = dir.join("accounts.json").to_str().unwrap().to_string();
        let a = Accounts::open(&path).unwrap();
        let (session, _) = a.setup(&a.setup_code().unwrap(), "ada", PW).unwrap();
        a.add("ci", Kind::Service, "editor", "ada", "ada").unwrap();
        let (secret, made) = a.create_token("ci", "a script", "ada").unwrap();
        let name = |token: &str| a.who(token).map(|w| w.name);
        assert_eq!((name(&session), name(&secret)), (Some("ada".into()), Some("ci".into())));
        let display = |a: &Accounts| a.principals().into_iter().find(|p| p.name == "ada").unwrap().display;

        // Its folder gone, nothing can be kept, and nothing changes.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(a.revoke_token("ci", &made.id).is_err());
        assert_eq!(name(&secret), Some("ci".into()), "a revoke not kept isn't made");
        assert!(a.set_display("ada", Some("Ada".into())).is_err());
        assert_eq!(display(&a), None);
        assert!(a.invite("bob", "viewer", None, "ada").is_err());
        assert!(a.principal("bob").is_none(), "nor an invite, through the access document");
        assert!(a.sign_in("ada", PW).is_err(), "nor a session");

        // Kept again, the revoke is made, and read back so.
        std::fs::create_dir_all(&dir).unwrap();
        a.revoke_token("ci", &made.id).unwrap();
        assert_eq!(name(&secret), None);
        assert_eq!(Accounts::open(&path).unwrap().who(&secret).map(|w| w.name), None, "kept revoked");

        // A change being kept (its save held here) holds up the next change, not a read.
        let (release, gate) = std::sync::mpsc::channel();
        *hold(&a.save_gate) = Some(gate);
        std::thread::scope(|s| {
            let a = &a;
            let changing = s.spawn(move || a.set_display("ada", Some("Ada".into())));
            assert!(crate::tests::soon(|| a.writer.try_lock().is_none()), "the change began");
            let (read, got) = std::sync::mpsc::channel();
            let (name, session) = (&name, &session);
            s.spawn(move || read.send(name(session)).unwrap());
            assert_eq!(got.recv_timeout(crate::tests::EVENTUALLY), Ok(Some("ada".into())), "read while a change is kept");
            assert_eq!(display(a), None, "the change not in place until it is kept");
            // What an access change would make is read between changes: after this one, with
            // the count of writes that names it, never the book before it beside the count after.
            let (tried, trial) = std::sync::mpsc::channel();
            s.spawn(move || tried.send(a.trial(|_| Ok(())).map(|t| t.written)).unwrap());
            // not a bound: nothing is to come in it (the trial waits for the change under way)
            assert!(trial.recv_timeout(Duration::from_millis(300)).is_err(), "a trial waits for the change under way");
            release.send(()).unwrap();
            changing.join().unwrap().unwrap();
            assert_eq!(trial.recv_timeout(crate::tests::EVENTUALLY), Ok(Ok(a.written.load(Ordering::SeqCst))));
        });
        *hold(&a.save_gate) = None;
        assert_eq!(display(&a), Some("Ada".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When each principal was last seen and each token last used: known at once, and written to
    /// the accounts file at most once a minute a principal, or with the next change to it
    /// (web-console-L4.md §9.2, §13).
    #[test]
    fn last_seen_and_last_used_are_kept_at_most_once_a_minute() {
        let dir = dir("seen");
        let path = dir.join("accounts.json").to_str().unwrap().to_string();
        let a = Accounts::open(&path).unwrap();
        let (session, _) = a.setup(&a.setup_code().unwrap(), "ada", PW).unwrap();
        a.add("ci", Kind::Service, "editor", "ada", "ada").unwrap();
        let (secret, made) = a.create_token("ci", "a script", "ada").unwrap();
        let (_, unused) = a.create_token("ci", "never used", "ada").unwrap();
        let seen = |a: &Accounts, name: &str| a.principals().into_iter().find(|p| p.name == name).unwrap().last_seen;
        let kept = |name: &str| seen(&Accounts::open(&path).unwrap(), name);
        let used = |a: &Accounts, id: &str| a.tokens("ci").into_iter().find(|t| t.id == id).unwrap().last_used;
        assert_eq!((seen(&a, "ada"), seen(&a, "ci"), used(&a, &made.id)), (None, None, None), "nobody seen yet");

        // ada's session: seen, and written at once, the first time.
        a.who(&session).unwrap();
        let first = seen(&a, "ada").expect("seen");
        assert_eq!(kept("ada"), Some(first));
        // Seen again within the minute: known, not written.
        a.saw("ada", None, first + 30);
        assert_eq!((seen(&a, "ada"), kept("ada")), (Some(first + 30), Some(first)));
        // A minute after it was last written: written.
        a.saw("ada", None, first + 61);
        assert_eq!(kept("ada"), Some(first + 61));
        // Seen within the minute again, then any change to the book keeps it with it.
        a.saw("ada", None, first + 90);
        assert_eq!(kept("ada"), Some(first + 61));
        a.set_display("ada", Some("Ada".into())).unwrap();
        assert_eq!(kept("ada"), Some(first + 90));

        // ci's token: the service seen, the token used; the other token never.
        a.who(&secret).unwrap();
        let at = seen(&a, "ci").expect("seen");
        assert_eq!((used(&a, &made.id), used(&a, &unused.id)), (Some(at), None));
        let again = Accounts::open(&path).unwrap();
        assert_eq!((seen(&again, "ci"), used(&again, &made.id), used(&again, &unused.id)), (Some(at), Some(at), None), "kept in the file");
        let file = crate::at_rest::opened(&path, crate::at_rest::role::ACCOUNTS);
        assert!(!file.contains(&secret) && !file.contains(&session), "only hashes are kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file from before the access document keeps its principals, holding no role: the roles it
    /// has aren't read (the plan's D13), nor its API tokens, which had a role of their own. The
    /// OS user binds them again.
    #[test]
    fn a_file_from_before_the_access_document_keeps_its_principals_holding_nothing() {
        let dir = dir("before");
        let path = dir.join(".holon-accounts.json").to_str().unwrap().to_string();
        let old = serde_json::json!({
            "users": [
                { "name": "ada", "role": "admin", "created_at": 1 },
                { "name": "bob", "role": "editor", "created_at": 1 }
            ],
            "tokens": [{ "id": "a1b2c3", "label": "ci", "role": "editor", "hash": "00", "created_at": 1, "created_by": "ada" }]
        });
        crate::at_rest::write_table(Path::new(&path), crate::at_rest::role::ACCOUNTS, old.to_string().as_bytes()).unwrap();
        let a = Accounts::open(&path).unwrap();
        assert_eq!(a.principals().iter().map(|p| (p.name.as_str(), p.kind)).collect::<Vec<_>>(), [("ada", Kind::Person), ("bob", Kind::Person)]);
        assert!(a.holding("ada").is_empty() && a.holding("bob").is_empty(), "the file's roles aren't read");
        assert!(!a.needs_setup());
        a.new_local("bma");
        a.set_role("ada", "admin", "local:bma", None).unwrap();
        assert_eq!(Accounts::open(&path).unwrap().host_role("ada"), Some(Role::Admin));
        assert!(dir.join(".holon-access.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
