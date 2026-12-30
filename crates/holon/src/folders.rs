//! Named folders (`docs/L4s/named-folders-L4.md`): files a flow reads and writes on the host.
//!
//! - **Bound by an admin.** A folder is a name an admin binds to a real folder on this machine
//!   (`--folders`, owner-only; `/admin/folders`, `holon folder`), with the most it allows (read, or
//!   read and write) and what its reads keep in the log (the bytes, or a hash). A flow names
//!   `inbox`; it never sees a path. A binding is for the whole server, or for one deployment: a
//!   deployment's own binding of a name is the one it sees ([`Scoped`]), and no other deployment
//!   sees it. The server's own data can never be bound, nor a folder holding it.
//! - **Confined.** A file's name is a relative path inside the folder, checked before it reaches
//!   the operating system (no `..`, no drive or root, no `:`, no reserved Windows names), and the
//!   file it opens must still be inside the folder once links are followed.
//! - **Reads** are answered on the spot, as text, from the folder as the run found it, only for
//!   folders the deployment was granted, and each is kept (with its node's path), as a collection
//!   read is: the log shows it, replay answers from it, and a run is checked against it before it
//!   commits. A big file's text goes to the blob store (blobs.rs: by content, in chunks), and the
//!   log holds its hash; a folder may keep those texts for a while (`keep: bytes for 30d`), and
//!   a sweep removes the ones no kept run refers to ([`sweep`]).
//! - **Big files never enter a run whole.** A handle (`inbox.file(n)`) is a file's name, size and
//!   hash, without its bytes; a copy by handle streams them host to host when the run commits. A
//!   range (`lines`, `slice`) reads only its bytes, and the log keeps with them the hashes that
//!   prove them part of the file (ranges.rs), so the run is checkable from that range alone.
//! - **Writes** (a file's whole text, a copy, or a delete) are effects, applied when the run
//!   commits: written beside the file and renamed over it, so a reader never sees half of one. The
//!   log holds what was written by its hash and size, never its text: `holon verify` runs it again.
//!   A folder may cap its size: a write that would take it past its cap doesn't land.

use std::io::{Read as _, Seek as _, Write as _};
use crate::sync::RwLock;

use holon_host::{Limits, Performer};
use rouille::{Request, Response};

use crate::outbound::{self, Body, FileBody, Outbound};

use crate::http::{err, read_body};
use crate::paths::canonical;

use crate::*;

/// The most a folder allows a deployment.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum FolderAccess {
    Read,
    ReadWrite,
}

/// What a folder's reads keep in the run log: the bytes (a run is checkable anywhere, later), the
/// bytes for a while and then only their hash, or only their hash (what was read is provable; it
/// runs again when the file is supplied). Written `bytes`, `bytes for 30d` and `hash`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(try_from = "String", into = "String")]
pub(crate) enum Keep {
    #[default]
    Bytes,
    /// The bytes, for this many seconds after the run.
    BytesFor(u64),
    Hash,
}

impl Keep {
    /// Whether a read's bytes are kept at all (for a while, or for good).
    pub(crate) fn keeps_bytes(self) -> bool {
        self != Keep::Hash
    }

    /// How long after a run its reads' bytes are kept, in milliseconds: none for good.
    pub(crate) fn window_ms(self) -> Option<u64> {
        match self {
            Keep::Bytes => None,
            Keep::BytesFor(secs) => Some(secs.saturating_mul(1000)),
            Keep::Hash => Some(0),
        }
    }
}

impl TryFrom<String> for Keep {
    type Error = String;
    /// `bytes`, `hash`, or `bytes for <n><s|m|h|d>` (or just `<n><s|m|h|d>`).
    fn try_from(s: String) -> Result<Keep, String> {
        match s.trim() {
            "bytes" => Ok(Keep::Bytes),
            "hash" => Ok(Keep::Hash),
            other => {
                let span = other.strip_prefix("bytes for ").unwrap_or(other).trim();
                seconds_of(span)
                    .map(Keep::BytesFor)
                    .ok_or_else(|| format!("keep is bytes, hash, or bytes for a while (bytes for 30d; s, m, h or d), not {s:?}"))
            }
        }
    }
}

impl From<Keep> for String {
    fn from(k: Keep) -> String {
        match k {
            Keep::Bytes => "bytes".into(),
            Keep::Hash => "hash".into(),
            Keep::BytesFor(secs) => format!("bytes for {}", span_text(secs)),
        }
    }
}

/// A while, as `30d`, `12h`, `90m` or `45s`: in seconds (at least one, at most a hundred years).
pub(crate) fn seconds_of(span: &str) -> Option<u64> {
    let unit = match span.chars().last()? {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return None,
    };
    let n: u64 = span[..span.len() - 1].parse().ok()?;
    Some(n.checked_mul(unit)?).filter(|&s| s > 0 && s <= 100 * 365 * 86_400)
}

/// `text` with each place of `places` (an address or a path, and the words said in its stead) said
/// as those words: the place whole, and for an address its scheme and authority, and its
/// authority alone, as a connection's error names it. Longest first, so a place inside another
/// isn't said twice.
pub(crate) fn unplaced(text: &str, places: &[(String, String)]) -> String {
    let mut forms: Vec<(String, &str)> = Vec::new();
    for (place, instead) in places.iter().filter(|(p, _)| !p.is_empty()) {
        forms.push((place.clone(), instead));
        if let Some((scheme, rest)) = place.split_once("://") {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            if !host.is_empty() {
                forms.push((format!("{scheme}://{authority}"), instead));
                forms.push((host.to_string(), instead));
            }
        }
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.0.len()));
    forms.into_iter().fold(text.to_string(), |text, (form, instead)| text.replace(&form, instead))
}

/// A connection's listing (`/deployments/<slug>/feeds`, `/queues`) as a caller who may not bind is
/// shown it: without its address, and its error with each place of `places` said otherwise.
pub(crate) fn left_where(shown: &mut serde_json::Value, places: &[(String, String)]) {
    if let Some(o) = shown.as_object_mut() {
        o.remove("address");
        if let Some(error) = o.get("error").and_then(serde_json::Value::as_str).map(|e| unplaced(e, places)) {
            o.insert("error".into(), serde_json::json!(error));
        }
    }
}

/// A while in seconds, in the largest unit that says it exactly.
pub(crate) fn span_text(secs: u64) -> String {
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// A size in bytes as people read it: `512 bytes`, `64 KiB`, `9.8 MiB`.
pub(crate) fn size_text(bytes: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")];
    for (size, unit) in UNITS {
        if bytes >= size {
            let n = bytes as f64 / size as f64;
            return if n.fract() == 0.0 || n >= 100.0 { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") };
        }
    }
    format!("{bytes} bytes")
}

/// One bound folder.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Folder {
    /// The real folder, as bound (whole, links resolved).
    pub(crate) path: HostPath,
    pub(crate) access: FolderAccess,
    #[serde(default)]
    pub(crate) keep: Keep,
    /// The most bytes its files may hold in all, if it is capped: a write past it doesn't land.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cap: Option<u64>,
    /// Bound by several servers (a share): a commit's lock on it is also an OS lock on a file in
    /// it, so their runs exclude each other too (locks.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) shared: bool,
    /// Its runs hold it for their whole length (`run`), not only across their commits.
    #[serde(default, skip_serializing_if = "locks::Setting::is_commit")]
    pub(crate) lock: locks::Setting,
}

/// The largest file a run reads as text, without asking for more (`inline_file_bytes`).
#[cfg(test)]
pub(crate) const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// A read's text up to this size is in its log entry; a bigger one is in the content store, by hash.
pub(crate) const LOG_INLINE_BYTES: u64 = 4 * 1024;
/// The most files a listing looks at.
const MAX_WALK: usize = 100_000;
/// A read the host could not do (a file's, a database's, a collection's): the kind of what kept it
/// from it, one of core's `READ_KINDS`, which the read's failure names in fixed words, and why in
/// the host's own (a file's name, a table, the engine's or the system's words), which only the
/// run's record of the read keeps (S2 step 4). Every error a read can meet is one of these, by its
/// type: a reason the host adds later fails the read as these do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReadError {
    pub(crate) kind: &'static str,
    pub(crate) why: String,
}

impl ReadError {
    pub(crate) fn new(kind: &'static str, why: impl Into<String>) -> ReadError {
        ReadError { kind, why: why.into() }
    }

    /// Why, given in the host's words, as one of kind `kind`: for `map_err`.
    pub(crate) fn of(kind: &'static str) -> impl Fn(String) -> ReadError {
        move |why| ReadError { kind, why }
    }
}

/// Said where it goes on as text (a server's line, a copy, a serve): why, in the host's words.
impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// Where a read's error goes on as text (a copy, a serve, a test): why, in the host's words.
impl From<ReadError> for String {
    fn from(e: ReadError) -> String {
        e.why
    }
}
/// What the error of a run whose file write didn't land starts with (a folder past its cap, a
/// copy whose source changed; `firing::Unwritten`): such a run answers 500, not what it said it
/// did.
pub(crate) const WRITE_FAILED: &str = "not every write landed: ";
/// What the host's own temporary files start with: never a flow's.
const TMP_PREFIX: &str = ".holon-tmp-";

/// The folders bound on this server, and where they are kept.
pub(crate) struct Folders {
    /// The bindings file (owner-only), or none (in memory).
    file: Option<PathBuf>,
    /// The server's own files and folders: never bound, nor anything holding them.
    forbidden: Vec<HostPath>,
    bound: RwLock<Bound>,
    /// The texts of the files runs read, kept for their logs (blobs.rs).
    pub(crate) blobs: blobs::Blobs,
    /// The commit locks on its folders and databases, every deployment's runs in one table
    /// (locks.rs).
    pub(crate) locks: locks::Locks,
    /// The claims on rows, tables, files and folders, every deployment's runs in one table: a
    /// run that read one it may write holds it from its first outbound call until it commits
    /// (claims.rs).
    pub(crate) claims: claims::Claims,
    /// The databases bound on this server (databases.rs): the host's other resources a flow
    /// names, seen through a deployment's [`Scoped`] as its folders are.
    pub(crate) databases: databases::Databases,
    /// The mail resources bound on this server (mails.rs), and the mail on its way through them.
    pub(crate) mails: mails::Mails,
    /// The feeds bound on this server (feeds.rs), and what each connection to them is doing.
    pub(crate) feeds: feeds::Feeds,
    /// The queues bound on this server (queues.rs), the messages on their way to them, and what
    /// each listener is doing.
    pub(crate) queues: queues::Queues,
    /// The lines the flows write to their logs (logs.rs), kept beside their runs and not in them.
    pub(crate) logs: crate::logs::Logs,
}

/// Every binding: the server's, by name, and each deployment's own, by its slug then name. On
/// disk, the server's are the file's top level (as before there were any of a deployment's) and a
/// deployment's are under `@deployments`, which no folder name can be.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Bound {
    #[serde(rename = "@deployments", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) deployments: BTreeMap<String, BTreeMap<String, Folder>>,
    #[serde(flatten)]
    pub(crate) server: BTreeMap<String, Folder>,
}

impl std::fmt::Debug for Folders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Folders").field("bound", &self.bound.read().unwrap()).finish()
    }
}

/// Whether `name` is a folder's name: letters, digits, `-` and `_`, 1 to 64 (core's `ident`).
pub(crate) fn is_folder_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A path made whole and, where it exists, with its links resolved (paths.rs).
fn real(path: &Path) -> HostPath {
    HostPath::canonical(path).unwrap_or_else(|_| HostPath::new(path))
}

impl Folders {
    /// No folders, kept nowhere: the tests, and a server told `--folders :memory:`.
    pub(crate) fn memory() -> Folders {
        Folders {
            file: None,
            forbidden: Vec::new(),
            bound: RwLock::new(Bound::default()),
            blobs: blobs::Blobs::memory(),
            locks: locks::Locks::default(),
            claims: claims::Claims::default(),
            databases: databases::Databases::memory(),
            mails: mails::Mails::memory(),
            feeds: feeds::Feeds::memory(),
            queues: queues::Queues::memory(),
            logs: crate::logs::Logs::memory(),
        }
    }

    /// The same folders, beside the databases bound in `databases`.
    pub(crate) fn with_databases(self, databases: databases::Databases) -> Folders {
        Folders { databases, ..self }
    }

    /// The same folders, beside the mail resources bound in `mails`.
    pub(crate) fn with_mails(self, mails: mails::Mails) -> Folders {
        Folders { mails, ..self }
    }

    /// The same folders, beside the feeds bound in `feeds`.
    pub(crate) fn with_feeds(self, feeds: feeds::Feeds) -> Folders {
        Folders { feeds, ..self }
    }

    /// The same folders, beside the queues bound in `queues`.
    pub(crate) fn with_queues(self, queues: queues::Queues) -> Folders {
        Folders { queues, ..self }
    }

    /// The same folders, the lines their flows write kept as `logs` keeps them.
    pub(crate) fn with_logs(self, logs: crate::logs::Logs) -> Folders {
        Folders { logs, ..self }
    }

    /// The same folders, the texts their runs read kept in `blobs` (`<store>/blobs/`).
    pub(crate) fn with_blobs(self, blobs: blobs::Blobs) -> Folders {
        Folders { blobs, ..self }
    }

    /// The folders bound in `file` (none yet if it doesn't exist), refusing ever to bind one of
    /// `forbidden` or anything holding it.
    pub(crate) fn open(file: &str, forbidden: &[PathBuf]) -> Result<Folders, crate::at_rest::Unread> {
        let forbidden: Vec<HostPath> = forbidden.iter().map(|p| real(p)).collect();
        if file == ":memory:" {
            return Ok(Folders { forbidden, ..Folders::memory() });
        }
        let path = PathBuf::from(file);
        // Sealed under the server's keys (at_rest.rs): addresses, paths, references to secrets.
        let bound = match crate::at_rest::read_sealed(&path, crate::at_rest::role::FOLDERS)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{file} isn't a folders file: {e}"))?,
            None => Bound::default(),
        };
        Ok(Folders { file: Some(path), forbidden, ..Folders::memory() }.with_bound(bound))
    }

    fn with_bound(self, bound: Bound) -> Folders {
        Folders { bound: RwLock::new(bound), ..self }
    }

    /// Every folder bound: the server's, and each deployment's.
    pub(crate) fn all(&self) -> Bound {
        self.bound.read().unwrap().clone()
    }

    /// Where each folder, database, mail, feed and queue deployment `slug` may use (its own and the
    /// server's) is, with the binding said in its stead: for `unplaced`, so what every viewer of a
    /// flow reads names a binding, never where it is, which goes to whoever may bind (web console
    /// L4, Q4).
    pub(crate) fn whereabouts(&self, slug: &str) -> Vec<(String, String)> {
        fn of<B: Clone>(server: &BTreeMap<String, B>, deployments: &BTreeMap<String, BTreeMap<String, B>>, slug: &str) -> Vec<(String, B)> {
            server.iter().chain(deployments.get(slug).into_iter().flatten()).map(|(n, b)| (n.clone(), b.clone())).collect()
        }
        let mut places = Vec::new();
        let bound = self.all();
        for (name, f) in of(&bound.server, &bound.deployments, slug) {
            places.push((f.path.to_string(), format!("the folder {name}")));
        }
        let bound = self.databases.all();
        for (name, d) in of(&bound.server, &bound.deployments, slug) {
            places.extend(d.address.into_iter().chain(d.path.map(|p| p.to_string())).map(|at| (at, format!("the database {name}"))));
        }
        let bound = self.mails.all();
        for (name, m) in of(&bound.server, &bound.deployments, slug) {
            let at = [Some(m.address), m.mailbox.map(|b| b.address), m.oauth.map(|o| o.address)];
            places.extend(at.into_iter().flatten().map(|at| (at, format!("the mail {name}"))));
        }
        let bound = self.feeds.all();
        places.extend(of(&bound.server, &bound.deployments, slug).into_iter().map(|(name, b)| (b.address, format!("the feed {name}"))));
        let bound = self.queues.all();
        places.extend(of(&bound.server, &bound.deployments, slug).into_iter().map(|(name, b)| (b.address, format!("the queue {name}"))));
        places
    }

    /// The folder deployment `deployment` sees as `name`: its own binding, else the server's.
    pub(crate) fn resolve(&self, deployment: &str, name: &str) -> Option<Folder> {
        let bound = self.bound.read().unwrap();
        bound.deployments.get(deployment).and_then(|d| d.get(name)).or_else(|| bound.server.get(name)).cloned()
    }

    /// Bind `name` to the folder at `path` (which must exist), capped at `cap` bytes if given, for
    /// the whole server or for one deployment (`for_deployment`, its slug), replacing any binding of
    /// it there before.
    #[cfg(test)]
    pub(crate) fn bind(&self, name: &str, path: &str, access: FolderAccess, keep: Keep, cap: Option<u64>, for_deployment: Option<&str>) -> Result<Folder, String> {
        self.bind_as(name, path, access, keep, cap, false, locks::Setting::Commit, for_deployment)
    }

    /// As [`bind`](Self::bind), saying whether other servers bind it too (`shared`), and how long
    /// its runs hold it (`lock`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind_as(
        &self,
        name: &str,
        path: &str,
        access: FolderAccess,
        keep: Keep,
        cap: Option<u64>,
        shared: bool,
        lock: locks::Setting,
        for_deployment: Option<&str>,
    ) -> Result<Folder, String> {
        if !is_folder_name(name) {
            return Err(format!("{name:?} isn't a folder name: letters, digits, - and _, up to 64"));
        }
        if let Some(slug) = for_deployment.filter(|s| !is_folder_name(s)) {
            return Err(format!("{slug:?} isn't a deployment's name"));
        }
        let Some(given) = HostPath::whole(path) else {
            return Err(format!("{path:?} isn't a whole path: give it as this server's machine sees it ({})", crate::paths::EXAMPLE));
        };
        if !given.is_dir() {
            return Err(format!("{path:?} isn't a folder on this server's machine"));
        }
        let at = real(&given);
        if let Some(own) = self.forbidden.iter().find(|f| f.starts_with(&at) || at.starts_with(f)) {
            return Err(format!("{} can't be bound: it is, or holds, this server's own data ({})", at.display(), own.display()));
        }
        if cap == Some(0) {
            return Err("a folder's cap is a size above nothing (10M, say)".into());
        }
        let folder = Folder { path: at, access, keep, cap, shared, lock };
        let mut bound = self.bound.write().unwrap();
        let mut next = bound.clone();
        match for_deployment {
            Some(slug) => next.deployments.entry(slug.to_string()).or_default().insert(name.to_string(), folder.clone()),
            None => next.server.insert(name.to_string(), folder.clone()),
        };
        self.save(&next)?;
        *bound = next;
        Ok(folder)
    }

    /// Unbind `name`, the server's or one deployment's: whether it was bound. Its files stay where
    /// they are.
    pub(crate) fn unbind(&self, name: &str, for_deployment: Option<&str>) -> Result<bool, String> {
        let mut bound = self.bound.write().unwrap();
        let mut next = bound.clone();
        let removed = match for_deployment {
            Some(slug) => {
                let removed = next.deployments.get_mut(slug).and_then(|d| d.remove(name)).is_some();
                if next.deployments.get(slug).is_some_and(BTreeMap::is_empty) {
                    next.deployments.remove(slug);
                }
                removed
            }
            None => next.server.remove(name).is_some(),
        };
        if !removed {
            return Ok(false);
        }
        self.save(&next)?;
        *bound = next;
        Ok(true)
    }

    fn save(&self, bound: &Bound) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(bound).map_err(|e| e.to_string())?;
        crate::at_rest::write_table(file, crate::at_rest::role::FOLDERS, &bytes).map_err(|e| format!("the folders weren't saved: {e}"))
    }
}

/// The folders one deployment sees, by name: those bound for it, else the server's. What its runs
/// read, write and copy through, and what its deploy is checked against.
#[derive(Debug)]
pub(crate) struct Scoped {
    pub(crate) all: Arc<Folders>,
    /// Its slug.
    pub(crate) deployment: String,
    /// The folders whose new files start its runs (arrivals.rs), as its watcher last said.
    watched: Mutex<BTreeSet<String>>,
    /// The files its own runs wrote or copied into those, by folder and name, as they landed (size,
    /// modified): one doesn't start a run, unless it changes again.
    landed: Mutex<BTreeMap<(String, String), Signature>>,
    /// The files its own runs deleted from those, by folder and name: one doesn't start a run.
    removed: Mutex<BTreeSet<(String, String)>>,
}

/// A file as a watcher sees it without reading it: its size and when it was modified (ms).
pub(crate) type Signature = (u64, u64);

impl Scoped {
    pub(crate) fn new(all: Arc<Folders>, deployment: &str) -> Scoped {
        Scoped {
            all,
            deployment: deployment.to_string(),
            watched: Mutex::new(BTreeSet::new()),
            landed: Mutex::new(BTreeMap::new()),
            removed: Mutex::new(BTreeSet::new()),
        }
    }

    /// Every file of folder `name` a flow may name, by its signature: the folder isn't read.
    pub(crate) fn signatures(&self, name: &str) -> Result<BTreeMap<String, Signature>, String> {
        let folder = self.folder(name)?;
        let mut names = Vec::new();
        walk(&folder.path, name, "", &mut names)?;
        let mut files = BTreeMap::new();
        for n in names {
            // One gone between the walk and now is simply not there.
            if let Ok(meta) = std::fs::metadata(folder.path.join(&n)) {
                files.insert(n, (meta.len(), modified(&meta)));
            }
        }
        Ok(files)
    }

    /// The folders its watcher looks at: what its runs write there is noted as its own.
    pub(crate) fn watch(&self, folders: &BTreeSet<String>) {
        let mut watched = self.watched.lock().unwrap();
        if *watched != *folders {
            watched.clone_from(folders);
            self.landed.lock().unwrap().retain(|(name, _), _| folders.contains(name));
            self.removed.lock().unwrap().retain(|(name, _)| folders.contains(name));
        }
    }

    /// The files of folder `name` its own runs deleted that are gone from `now` (forgotten); one
    /// not gone yet is kept for a later look.
    pub(crate) fn took_own_deletes(&self, name: &str, now: &BTreeMap<String, Signature>) -> BTreeSet<String> {
        let mut removed = self.removed.lock().unwrap();
        let gone: BTreeSet<String> = removed.iter().filter(|(f, n)| f == name && !now.contains_key(n)).map(|(_, n)| n.clone()).collect();
        removed.retain(|(f, n)| f != name || !gone.contains(n));
        gone
    }

    /// Whether file `file` of folder `name`, now `signature`, is as one of this deployment's runs
    /// left it; forgotten either way.
    pub(crate) fn took_own(&self, name: &str, file: &str, signature: Signature) -> bool {
        self.landed.lock().unwrap().remove(&(name.to_string(), file.to_string())) == Some(signature)
    }

    fn note_landed(&self, name: &str, file: &str, path: &Path) {
        if !self.watched.lock().unwrap().contains(name) {
            return;
        }
        if let Ok(meta) = std::fs::metadata(path) {
            self.landed.lock().unwrap().insert((name.to_string(), file.to_string()), (meta.len(), modified(&meta)));
        }
    }

    /// No folders at all: a deployment read from disk until the server's are opened.
    pub(crate) fn memory() -> Scoped {
        Scoped::new(Arc::new(Folders::memory()), "")
    }

    pub(crate) fn get(&self, name: &str) -> Option<Folder> {
        self.all.resolve(&self.deployment, name)
    }

    /// The folder bound to `name`, or why there is none.
    fn folder(&self, name: &str) -> Result<Folder, String> {
        self.get(name).ok_or_else(|| unbound(name, &self.deployment))
    }

    /// File `file` of folder `name`, opened, and its metadata: none if there is no such file.
    pub(crate) fn open_file(&self, name: &str, file: &str) -> Result<Option<(std::fs::File, std::fs::Metadata)>, ReadError> {
        let folder = self.folder(name).map_err(ReadError::of("not_bound"))?;
        let Some(placed) = existing(&folder.path, file)? else { return Ok(None) };
        // A folder is no file (Windows won't open one as a file at all).
        if placed.path.is_dir() {
            return Ok(None);
        }
        // Opened with no link followed (a link put in its place since it was checked is refused),
        // and what it is read from the file opened.
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let f = match options.open(&placed.path) {
            Ok(f) => f,
            Err(e) if holon_host::no_file_at(&placed.path, &e) => return Ok(None),
            Err(e) => return Err(ReadError::new("io", format!("{name}/{file} can't be read: {e}"))),
        };
        let meta = f.metadata().map_err(|e| ReadError::new("io", format!("{name}/{file}: {e}")))?;
        if !meta.is_file() {
            return Ok(None);
        }
        Ok(Some((f, meta)))
    }

    /// The bytes of file `file` in folder `name`: none if there is no such file; refused past `max`.
    pub(crate) fn read(&self, name: &str, file: &str, max: u64) -> Result<Option<Vec<u8>>, ReadError> {
        let Some((f, meta)) = self.open_file(name, file)? else { return Ok(None) };
        if meta.len() > max {
            return Err(ReadError::new("too_large", format!("{name}/{file} is {} bytes: more than the {max} a run reads; read a handle, lines or a slice of it", meta.len())));
        }
        let mut bytes = Vec::new();
        f.take(max + 1).read_to_end(&mut bytes).map_err(|e| ReadError::new("io", format!("{name}/{file} can't be read: {e}")))?;
        Ok(Some(bytes))
    }

    /// A handle to file `file` of folder `name`, of any size: `{folder, name, size, hash,
    /// modified}`, its bytes hashed and nothing kept. None if there is no such file.
    pub(crate) fn handle(&self, name: &str, file: &str) -> Result<Option<Value>, ReadError> {
        let Some((mut f, meta)) = self.open_file(name, file)? else { return Ok(None) };
        let mut hasher = blake3::Hasher::new();
        let size = std::io::copy(&mut f, &mut hasher).map_err(|e| ReadError::new("io", format!("{name}/{file} can't be read: {e}")))?;
        Ok(Some(Value::Record(BTreeMap::from([
            ("folder".to_string(), Value::Text(name.to_string())),
            ("name".to_string(), Value::Text(file.to_string())),
            ("size".to_string(), Value::Number(size as f64)),
            ("hash".to_string(), Value::Text(hasher.finalize().to_hex().to_string())),
            ("modified".to_string(), Value::Number(modified(&meta) as f64)),
        ]))))
    }

    /// Part of file `file` of folder `name` (`span`), up to `max` bytes: none if there is no such
    /// file. With `prove`, the whole file is hashed and the range comes with what proves it part of
    /// the file (ranges.rs); without, only the range is read.
    pub(crate) fn range(&self, name: &str, file: &str, span: Span, max: u64, prove: bool) -> Result<Option<RangeRead>, ReadError> {
        let Some((mut f, meta)) = self.open_file(name, file)? else { return Ok(None) };
        let size = meta.len();
        let e = |e: std::io::Error| ReadError::new("io", format!("{name}/{file} can't be read: {e}"));
        let (start, end) = match span {
            Span::Lines { from, limit } => ranges::line_span(&mut f, size, from, limit).map_err(e)?,
            Span::Slice { offset, length } => ranges::slice_span(size, offset, length),
        };
        if end - start > max {
            return Err(ReadError::new("too_large", format!("{name}/{file}: the {} bytes asked for are more than the {max} a run reads", end - start)));
        }
        if !prove {
            let mut bytes = vec![0u8; (end - start) as usize];
            f.seek(std::io::SeekFrom::Start(start)).and_then(|_| f.read_exact(&mut bytes)).map_err(e)?;
            return Ok(Some(RangeRead { start, end, size, bytes, hash: String::new(), before: Vec::new(), after: Vec::new(), proof: Vec::new() }));
        }
        let (a, b) = ranges::widened(start, end, size);
        let (hash, mut kept, proof) = ranges::prove(&mut f, size, a, b).map_err(e)?;
        let after = kept.split_off((end - a) as usize);
        let bytes = kept.split_off((start - a) as usize);
        Ok(Some(RangeRead { start, end, size, bytes, hash: hash.to_hex().to_string(), before: kept, after, proof }))
    }

    /// Up to `limit` files of folder `name` in name order, by name (a path inside it, `/` between
    /// folders): those starting with `prefix`, after `after`. Each is `{size, hash, modified}`.
    pub(crate) fn list(&self, name: &str, prefix: &str, after: Option<&str>, limit: usize) -> Result<BTreeMap<String, Value>, ReadError> {
        let folder = self.folder(name).map_err(ReadError::of("not_bound"))?;
        let mut names = Vec::new();
        walk(&folder.path, name, "", &mut names)?;
        names.retain(|n| n.starts_with(prefix) && after.is_none_or(|a| n.as_str() > a));
        names.sort();
        names.truncate(limit);
        let mut files = BTreeMap::new();
        for n in names {
            let path = folder.path.join(&n);
            let meta = std::fs::metadata(&path).map_err(|e| ReadError::new("io", format!("{name}/{n}: {e}")))?;
            let item = BTreeMap::from([
                ("size".to_string(), Value::Number(meta.len() as f64)),
                ("hash".to_string(), Value::Text(hash_of(&path).map_err(|e| ReadError::new("io", format!("{name}/{n}: {e}")))?)),
                ("modified".to_string(), Value::Number(modified(&meta) as f64)),
            ]);
            files.insert(n, Value::Record(item));
        }
        Ok(files)
    }

    /// Write `text` as file `file` of folder `name`, whole: beside it first, then renamed over it.
    #[cfg(test)]
    pub(crate) fn write(&self, name: &str, file: &str, text: &str) -> Result<(), String> {
        self.write_as(name, file, text, false)
    }

    /// As [`write`](Self::write), but only where no file has the name: never a replace.
    #[cfg(test)]
    pub(crate) fn create(&self, name: &str, file: &str, text: &str) -> Result<(), String> {
        self.write_as(name, file, text, true)
    }

    #[cfg(test)]
    fn write_as(&self, name: &str, file: &str, text: &str, create: bool) -> Result<(), String> {
        self.ready_write(name, file, text.as_bytes(), create)?.land(self)
    }

    /// A write of `text` as file `file` of folder `name`, made ready: its bytes beside the file.
    fn ready_write(&self, name: &str, file: &str, data: &[u8], create: bool) -> Result<Ready, String> {
        let folder = self.writable(name)?;
        let placed = for_writing(&folder.path, file)?;
        let why = |e: String| format!("{name}/{file} not written: {e}");
        let beside = fill_beside(&placed.path, create, |f| f.write_all(data).map_err(|e| e.to_string())).map_err(why)?;
        Ok(Ready { name: name.into(), file: file.into(), beside, size: data.len() as u64, create, verb: "written", placed })
    }

    /// Copy file `from_file` of folder `from` as file `file` of folder `name`, streamed beside it
    /// and renamed over it: refused if its bytes no longer hash to `hash` (the handle the run read).
    #[cfg(test)]
    pub(crate) fn copy(&self, name: &str, file: &str, from: &str, from_file: &str, hash: &str) -> Result<(), String> {
        self.copy_as(name, file, from, from_file, hash, false)
    }

    /// As [`copy`](Self::copy), but only where no file has the name: never a replace.
    #[cfg(test)]
    pub(crate) fn create_copy(&self, name: &str, file: &str, from: &str, from_file: &str, hash: &str) -> Result<(), String> {
        self.copy_as(name, file, from, from_file, hash, true)
    }

    #[cfg(test)]
    fn copy_as(&self, name: &str, file: &str, from: &str, from_file: &str, hash: &str, create: bool) -> Result<(), String> {
        self.ready_copy(name, file, from, from_file, hash, create)?.land(self)
    }

    /// A copy of file `from_file` of folder `from` as file `file` of folder `name`, made ready: its
    /// bytes streamed beside the file, refused if they no longer hash to `hash`.
    fn ready_copy(&self, name: &str, file: &str, from: &str, from_file: &str, hash: &str, create: bool) -> Result<Ready, String> {
        let folder = self.writable(name)?;
        let Some((mut src, meta)) = self.open_file(from, from_file)? else {
            return Err(format!("{from}/{from_file} isn't there any more: not copied to {name}/{file}"));
        };
        let placed = for_writing(&folder.path, file)?;
        let beside = fill_beside(&placed.path, create, |f| {
            let mut hasher = blake3::Hasher::new();
            let mut block = vec![0u8; 64 * 1024];
            loop {
                let n = src.read(&mut block).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&block[..n]);
                f.write_all(&block[..n]).map_err(|e| e.to_string())?;
            }
            if hasher.finalize().to_hex().as_str() != hash {
                return Err(format!("{from}/{from_file} changed since the run read it"));
            }
            Ok(())
        })
        .map_err(|e| format!("{name}/{file} not copied: {e}"))?;
        Ok(Ready { name: name.into(), file: file.into(), beside, size: meta.len(), create, verb: "copied", placed })
    }

    /// Delete file `file` of folder `name`; nothing to do if there is none.
    pub(crate) fn delete(&self, name: &str, file: &str) -> Result<(), String> {
        let folder = self.writable(name)?;
        match existing(&folder.path, file)? {
            Some(Placed { path, .. }) if path.is_file() => {
                // Noted first, so a watcher that finds it gone knows it was its own.
                if self.watched.lock().unwrap().contains(name) {
                    self.removed.lock().unwrap().insert((name.to_string(), file.to_string()));
                }
                std::fs::remove_file(&path).map_err(|e| format!("{name}/{file} not deleted: {e}"))
            }
            _ => Ok(()),
        }
    }

    /// Why a deployment asking for `manifest` can't run here, if it can't: a folder it needs that
    /// isn't bound, or is bound read-only when it writes. A folder it can run without
    /// (`optional`) may be missing.
    pub(crate) fn refuses(&self, manifest: &Manifest) -> Option<String> {
        if let Some(why) = self.all.databases.refuses(&self.deployment, manifest) {
            return Some(why);
        }
        if let Some(why) = self.all.mails.refuses(&self.deployment, manifest) {
            return Some(why);
        }
        if let Some(why) = self.all.feeds.refuses(&self.deployment, manifest) {
            return Some(why);
        }
        if let Some(why) = self.all.queues.refuses(&self.deployment, manifest) {
            return Some(why);
        }
        for item in &manifest.capabilities {
            if manifest.requirements.optional.contains(item) {
                continue;
            }
            let (name, writes) = match (item.strip_prefix("FileRead(\""), item.strip_prefix("FileWrite(\"")) {
                (Some(rest), _) => (rest.strip_suffix("\")")?, false),
                (_, Some(rest)) => (rest.strip_suffix("\")")?, true),
                _ => continue,
            };
            match self.get(name) {
                None => return Some(unbound(name, &self.deployment)),
                Some(f) if writes && f.access != FolderAccess::ReadWrite => {
                    return Some(format!("the folder {name:?} is bound read-only on this server, and this flow writes it"));
                }
                Some(_) => {}
            }
        }
        None
    }

    /// The commit locks a run's commit takes on its folders' files: shared on each file it read,
    /// exclusive on each it writes, and on their folders by intent; shared on a folder it listed
    /// (a file created there would change the listing). By real path, so two names for one folder
    /// are one lock. A folder several servers bind (`shared`) has its lock file in it, so the
    /// others wait too.
    pub(crate) fn commit_locks(&self, reads: &[collections::Read], performed: &[(Capability, Value)]) -> Vec<locks::Wanted> {
        use locks::Mode::*;
        let mut wanted = Vec::new();
        for read in reads {
            let Value::Record(q) = &read.request else { continue };
            let Some(folder) = text(q, "folder") else { continue };
            let file = ["read", "handle"].iter().find_map(|k| text(q, k)).or_else(|| {
                ["lines", "slice"].iter().find_map(|k| match q.get(*k) {
                    Some(Value::Record(span)) => text(span, "name"),
                    _ => None,
                })
            });
            match file {
                Some(file) => wanted.extend(self.file_locks(folder, file, IntentShared, Shared)),
                None => wanted.extend(self.lock_of(folder, Shared)),
            }
        }
        for (cap, payload) in performed {
            let Capability::FileWrite(folder) = cap else { continue };
            let file = match payload {
                Value::Text(name) => Some(name.as_str()),
                Value::Record(file) => text(file, "name"),
                _ => None,
            };
            match file {
                Some(file) => wanted.extend(self.file_locks(folder, file, IntentExclusive, Exclusive)),
                None => wanted.extend(self.lock_of(folder, Exclusive)),
            }
        }
        wanted
    }

    /// The claim a read of a folder this deployment may write takes: its file (read whole, by
    /// handle or by range), or the whole folder (a listing). None for any other read, or a folder
    /// it can't write or that isn't bound.
    pub(crate) fn claim_of_read(&self, request: &Value, written: &BTreeSet<String>) -> Option<claims::ClaimKey> {
        let Value::Record(q) = request else { return None };
        let folder = text(q, "folder").filter(|f| written.contains(*f))?;
        let file = ["read", "handle"].iter().find_map(|k| text(q, k)).or_else(|| {
            ["lines", "slice"].iter().find_map(|k| match q.get(*k) {
                Some(Value::Record(span)) => text(span, "name"),
                _ => None,
            })
        });
        match file {
            Some(file) => self.file_claim(folder, file),
            None => self.folder_claim(folder),
        }
    }

    /// The claims the files a run writes, copies or deletes take: none waits for its own.
    pub(crate) fn claims_of_writes(&self, performed: &[(Capability, Value)]) -> Vec<claims::ClaimKey> {
        let mut keys = Vec::new();
        for (cap, payload) in performed {
            let Capability::FileWrite(folder) = cap else { continue };
            let file = match payload {
                Value::Text(name) => Some(name.as_str()),
                Value::Record(file) => text(file, "name"),
                _ => None,
            };
            keys.extend(match file {
                Some(file) => self.file_claim(folder, file),
                None => self.folder_claim(folder),
            });
        }
        keys
    }

    /// Every folder it may read or write, whole.
    pub(crate) fn whole_claims(&self, read: &BTreeSet<String>, written: &BTreeSet<String>) -> Vec<claims::ClaimKey> {
        read.union(written).filter_map(|name| self.folder_claim(name)).collect()
    }

    /// The claim on the folder this deployment sees as `name`, by its real path, in lower case.
    fn folder_claim(&self, name: &str) -> Option<claims::ClaimKey> {
        let folder = self.get(name)?;
        Some(claims::ClaimKey::Folder { at: folder.path.display().to_string().to_lowercase(), name: name.to_string() })
    }

    /// The claim on file `file` of the folder this deployment sees as `name`, by its path in lower
    /// case (as its commit lock is: `file_locks`).
    fn file_claim(&self, name: &str, file: &str) -> Option<claims::ClaimKey> {
        let folder = self.get(name)?;
        let at = folder.path.join(file.replace('/', std::path::MAIN_SEPARATOR_STR));
        Some(claims::ClaimKey::File { at: at.display().to_string().to_lowercase(), name: name.to_string(), file: file.to_string() })
    }

    /// The locks a run takes for its whole length when it is run holding its deployment's state
    /// (the last try): on every folder it may read (shared) or write (exclusive), whole, since
    /// which files it touches isn't known before it runs; so no run of another deployment
    /// changes them under it either.
    pub(crate) fn run_locks(&self, read: &BTreeSet<String>, written: &BTreeSet<String>) -> Vec<locks::Wanted> {
        let read = read.iter().map(|n| (n, locks::Mode::Shared));
        let written = written.iter().map(|n| (n, locks::Mode::Exclusive));
        read.chain(written).filter_map(|(name, mode)| self.lock_of(name, mode)).collect()
    }

    /// The run locks (§7.3) a run of this deployment takes before it starts: on each folder it may
    /// read (shared) or write (exclusive) that an admin set to `run`, by its real path, and across
    /// servers by an OS lock on a file in it when it is bound `shared`.
    pub(crate) fn whole_run_locks(&self, read: &BTreeSet<String>, written: &BTreeSet<String>) -> Vec<locks::Wanted> {
        let read = read.iter().filter(|n| !written.contains(*n)).map(|n| (n, locks::Mode::Shared));
        let written = written.iter().map(|n| (n, locks::Mode::Exclusive));
        read.chain(written)
            .filter_map(|(name, mode)| {
                let folder = self.get(name).filter(|f| f.lock == locks::Setting::Run)?;
                Some(locks::Wanted {
                    address: format!("run:folder:{}", folder.path.display()),
                    label: format!("the folder {name:?}"),
                    mode,
                    file: folder.shared.then(|| folder.path.join(locks::RUN_LOCK_FILE).into()),
                })
            })
            .collect()
    }

    /// The lock on the folder this deployment sees as `name`, by its real path; none if it isn't
    /// bound.
    fn lock_of(&self, name: &str, mode: locks::Mode) -> Option<locks::Wanted> {
        let folder = self.get(name)?;
        Some(locks::Wanted {
            address: format!("folder:{}", folder.path.display()),
            label: format!("the folder {name:?}"),
            mode,
            file: folder.shared.then(|| folder.path.join(locks::LOCK_FILE).into()),
        })
    }

    /// The locks on file `file` of folder `name`: the folder's by `intent`, and the file's as
    /// `mode`, by its name in the folder and, when that is a link, by the file it leads to too,
    /// so one reached by two names is one lock. Lowercased, as Windows and macOS compare names:
    /// on a system that doesn't, two names that differ only in case share a lock, which only ever
    /// makes a commit wait.
    fn file_locks(&self, name: &str, file: &str, intent: locks::Mode, mode: locks::Mode) -> Vec<locks::Wanted> {
        let Some(folder) = self.lock_of(name, intent) else { return Vec::new() };
        let Some(bound) = self.get(name) else { return Vec::new() };
        let entry = bound.path.join(file.replace('/', std::path::MAIN_SEPARATOR_STR));
        let label = format!("the file {file:?} of the folder {name:?}");
        let at = |path: &Path| locks::Wanted { address: format!("file:{}", path.display()).to_lowercase(), label: label.clone(), mode, file: None };
        let mut wanted = vec![folder, at(&entry)];
        if let Ok(target) = canonical(&entry).map(|t| at(&t))
            && target.address != wanted[1].address
        {
            wanted.push(target);
        }
        wanted
    }

    fn writable(&self, name: &str) -> Result<Folder, String> {
        let folder = self.folder(name)?;
        if folder.access != FolderAccess::ReadWrite {
            return Err(format!("the folder {name:?} is bound read-only on this server"));
        }
        Ok(folder)
    }
}

/// Part of a file a run reads: lines, or bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Span {
    /// `limit` lines from line `from` (from the end when negative).
    Lines { from: i64, limit: u64 },
    /// `length` bytes from `offset` (from the end when negative).
    Slice { offset: i64, length: u64 },
}

/// Part of a file, as read: where it is, its bytes, and (when proved) the file's hash, the bytes
/// around it to whole chunks, and the hashes of the rest of the file (ranges.rs).
#[derive(Clone, Debug)]
pub(crate) struct RangeRead {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) size: u64,
    pub(crate) bytes: Vec<u8>,
    pub(crate) hash: String,
    pub(crate) before: Vec<u8>,
    pub(crate) after: Vec<u8>,
    pub(crate) proof: Vec<[u8; 32]>,
}

/// When a file was last changed, in milliseconds since 1970.
pub(crate) fn modified(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64)
}

/// The BLAKE3 of the file at `path` (hex), read through.
fn hash_of(path: &Path) -> std::io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

/// A file's bytes, written beside where it goes and synced: what [`Ready::land`] puts in place.
/// Removed when dropped, if it wasn't (a run that commits nothing, a write that fails).
#[derive(Debug)]
struct Beside(PathBuf);

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Write a file that goes at `path` beside it: `fill` writes it, then it is synced. With
/// `create`, refused already if a file has that name (it is asked again as it lands). A failed
/// fill leaves nothing behind.
fn fill_beside(path: &Path, create: bool, fill: impl FnOnce(&mut std::fs::File) -> Result<(), String>) -> Result<Beside, String> {
    if create && std::fs::symlink_metadata(path).is_ok() {
        return Err(EXISTS.to_string());
    }
    let dir = path.parent().ok_or("no folder")?;
    let beside = Beside(dir.join(format!("{TMP_PREFIX}{}-{}", std::process::id(), rand::random::<u64>())));
    let mut f = std::fs::File::create_new(&beside.0).map_err(|e| e.to_string())?;
    fill(&mut f)?;
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(beside)
}

/// Put the file written `beside` at `path`: renamed over it; with `create`, linked to `path`
/// instead, which fails if a file has that name by then (whoever put it there), so nothing is
/// replaced. Its folder synced after, so the run that wrote it isn't said done with the file
/// back as it was after a power loss.
fn put(beside: Beside, path: &Path, create: bool) -> Result<(), String> {
    if !create {
        std::fs::rename(&beside.0, path).map_err(|e| e.to_string())?;
    } else {
        std::fs::hard_link(&beside.0, path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => EXISTS.to_string(),
            _ => format!("{e} (a create-only write links the file into place)"),
        })?;
    }
    holon_host::sync_dir_of(path).map_err(|e| format!("its folder couldn't be synced, so a power loss may take it back: {e}"))
}

/// A write or a copy made ready before its run commits: its bytes are beside the file, so what
/// is left for the commit, under its locks, is the folder's cap and a rename (or a link).
#[derive(Debug)]
pub(crate) struct Ready {
    name: String,
    file: String,
    beside: Beside,
    size: u64,
    create: bool,
    /// What the error says it wasn't: written, or copied.
    verb: &'static str,
    /// Where it lands: last, so the folder it holds open outlives what is beside the file.
    placed: Placed,
}

impl Ready {
    /// Put it in place, within the folder's cap as it now is.
    fn land(self, folders: &Scoped) -> Result<(), String> {
        let Ready { name, file, beside, size, create, verb, placed } = self;
        let path = &placed.path;
        let why = |e: String| format!("{name}/{file} not {verb}: {e}");
        let folder = folders.writable(&name)?;
        fits(&name, &folder, path, size).map_err(why)?;
        put(beside, path, create).map_err(why)?;
        folders.note_landed(&name, &file, path);
        Ok(())
    }
}

/// Why a create-only write didn't land.
const EXISTS: &str = "a file has that name already (create-only: it isn't replaced)";

/// Whether folder `name` has room for `size` bytes as the file at `path` (replacing what is there),
/// if it is capped: refused past its cap, saying how full it is.
fn fits(name: &str, folder: &Folder, path: &Path, size: u64) -> Result<(), String> {
    let Some(cap) = folder.cap else { return Ok(()) };
    let held = usage(name, &folder.path)?;
    let replaced = std::fs::symlink_metadata(path).ok().filter(std::fs::Metadata::is_file).map_or(0, |m| m.len());
    let after = held.saturating_sub(replaced).saturating_add(size);
    if after > cap {
        return Err(format!(
            "the folder {name:?} is capped at {}: it holds {}, and this would make it {}",
            size_text(cap),
            size_text(held),
            size_text(after)
        ));
    }
    Ok(())
}

/// The bytes of every file under `dir`, folder `folder`'s, links not followed. One of its folders
/// that can't be read is named as the flow names it (`named`).
pub(crate) fn usage(folder: &str, dir: &Path) -> Result<u64, String> {
    let mut total = 0u64;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let under = d.strip_prefix(dir).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        let entries = std::fs::read_dir(&d).map_err(|e| format!("{} can't be read: {e}", named(folder, &under)))?;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            // The server's own files (a write beside its name, the lock file) aren't the folder's.
            if entry.file_name().to_string_lossy().starts_with(TMP_PREFIX) {
                continue;
            }
            if meta.is_dir() {
                dirs.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

/// Why a deployment can't use the folder `name`: it isn't bound for it, nor for the server.
fn unbound(name: &str, deployment: &str) -> String {
    format!("the folder {name:?} isn't bound on this server: an admin binds it (holon folder add {name} <path>, or with --for {deployment} for this deployment only)")
}

/// Why `name` can't name a file in a folder, if it can't: a relative path, `/` between folders,
/// with nothing that leaves the folder or that Windows reads as something else.
pub(crate) fn bad_file_name(name: &str) -> Option<String> {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
        "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let why = if name.is_empty() {
        "it is empty"
    } else if name.len() > 1024 {
        "it is longer than 1024 bytes"
    } else if name.contains('\\') {
        "it has a \\ (folders are separated by /)"
    } else if name.contains(':') {
        "it has a :"
    } else if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
        "it has a character no file name may have"
    } else if name.starts_with('/') {
        "it starts at the root (a name is inside the folder)"
    } else if name.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        "it has an empty, . or .. part"
    } else if name.split('/').any(|s| s.ends_with('.') || s.ends_with(' ')) {
        "a part of it ends in a dot or a space"
    } else if name.split('/').any(|s| RESERVED.contains(&s.split('.').next().unwrap_or("").to_ascii_uppercase().as_str())) {
        "a part of it is a name Windows reserves (CON, NUL, COM1, …)"
    } else if name.split('/').any(|s| s.starts_with(TMP_PREFIX)) {
        "it is one of the server's temporary files"
    } else {
        return None;
    };
    Some(format!("{name:?} can't name a file: {why}"))
}

/// A file's place in a folder, checked: the path to act on, and (on Linux) the folder holding it,
/// opened as it was walked to, so what is done goes through that folder as opened. A path the
/// check passed can't be made, by a link swapped in on the way afterwards, to lead elsewhere:
/// `path` is `/proc/self/fd/<that folder>/<file>`, which the kernel resolves to the opened folder,
/// not by walking the names again. Kept as long as the path is used.
#[derive(Debug)]
pub(crate) struct Placed {
    pub(crate) path: PathBuf,
    _dir: Option<std::fs::File>,
}

/// Why a link on the way to `name` is refused (on Linux, where no link is followed).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn link_refused(name: &str) -> String {
    format!("{name:?} leads outside its folder: a link on its way isn't followed")
}

/// The folder `name` is in, under `root`, walked to a part at a time with no link followed
/// (`openat` with `O_NOFOLLOW`), each missing one made (`mkdirat`) only if `make`: the folder
/// opened, and the file's own name. None when a folder on the way isn't there (and isn't made).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn walk_beneath(root: &Path, name: &str, make: bool) -> Result<Option<(std::fs::File, String)>, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::OpenOptionsExt;
    let mut dir = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC).open(root).map_err(|e| format!("{name}: {e}"))?;
    let parts: Vec<&str> = name.split('/').collect();
    let (last, folders) = parts.split_last().ok_or("no file name")?;
    let open_at = |dir: &std::fs::File, c: &std::ffi::CString| unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    for part in folders {
        let c = std::ffi::CString::new(*part).map_err(|_| format!("{name:?} can't name a file: it has a NUL"))?;
        let mut fd = open_at(&dir, &c);
        if fd < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
            if !make {
                return Ok(None);
            }
            if unsafe { libc::mkdirat(dir.as_raw_fd(), c.as_ptr(), 0o777) } < 0 {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::EEXIST) {
                    return Err(format!("{name}: {e}"));
                }
            }
            fd = open_at(&dir, &c);
        }
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            // A link opened with O_NOFOLLOW and O_DIRECTORY says ELOOP or ENOTDIR: told apart from
            // a file by what the entry is.
            let is_link = || std::fs::symlink_metadata(format!("/proc/self/fd/{}/{part}", dir.as_raw_fd())).is_ok_and(|m| m.file_type().is_symlink());
            return Err(match e.raw_os_error() {
                Some(libc::ELOOP) => link_refused(name),
                Some(libc::ENOTDIR) if is_link() => link_refused(name),
                Some(libc::ENOTDIR) => format!("{name:?}: {part:?} on its way is a file, not a folder"),
                _ => format!("{name}: {e}"),
            });
        }
        // SAFETY: `fd` was just opened here, and is owned by nothing else.
        dir = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(Some((dir, last.to_string())))
}

/// `name` in the folder `dir` opened: the path the kernel resolves through the open folder.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn through(dir: std::fs::File, last: &str) -> Placed {
    use std::os::fd::AsRawFd;
    Placed { path: PathBuf::from(format!("/proc/self/fd/{}/{last}", dir.as_raw_fd())), _dir: Some(dir) }
}

/// Whether paths through an open folder work here (`/proc` mounted): where they don't, a folder
/// is checked by its names (the fallback below), as on other systems.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn pinned_paths() -> bool {
    static PROC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PROC.get_or_init(|| Path::new("/proc/self/fd").is_dir())
}

/// The file `name` names in `root`, if there is one: refused if a link on its way (or it) leads
/// out of `root` (on Linux, if there is a link on its way at all).
fn existing(root: &Path, name: &str) -> Result<Option<Placed>, ReadError> {
    // A name no file can have (a `:`, a `<`, `CON`) names no file there, as a route's path may
    // (`/Talk:Page`); one that would lead out of the folder fails the read, as a write's does.
    if let Some(why) = bad_file_name(name) {
        let leads_out = name.starts_with('/') || name.contains('\\') || name.split('/').any(|s| s.is_empty() || s == "." || s == "..");
        return if leads_out { Err(ReadError::new("bad_name", why)) } else { Ok(None) };
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if pinned_paths() {
        // Walked to with no link followed: one on the way, or a file where a folder is, is the
        // name's fault; anything else the system's.
        let walked = walk_beneath(root, name, false).map_err(|why| {
            let named_wrong = why.contains("leads outside") || why.contains("can't name a file") || why.contains("is a file, not a folder");
            ReadError::new(if named_wrong { "bad_name" } else { "io" }, why)
        })?;
        let Some((dir, last)) = walked else { return Ok(None) };
        let placed = through(dir, &last);
        return match std::fs::symlink_metadata(&placed.path) {
            Err(_) => Ok(None),
            Ok(m) if m.file_type().is_symlink() => Err(ReadError::new("bad_name", link_refused(name))),
            Ok(_) => Ok(Some(placed)),
        };
    }
    let joined = root.join(name);
    if std::fs::symlink_metadata(&joined).is_err() {
        return Ok(None);
    }
    let at = canonical(&joined).map_err(|e| ReadError::new("io", format!("{name}: {e}")))?;
    if !at.starts_with(root) {
        return Err(ReadError::new("bad_name", format!("{name:?} leads outside its folder")));
    }
    Ok(Some(Placed { path: at, _dir: None }))
}

/// Where to write file `name` in `root`: its folders made, each only once the one above it is
/// checked, and nothing on the way leading out (on Linux, no link on the way at all).
fn for_writing(root: &Path, name: &str) -> Result<Placed, String> {
    if let Some(why) = bad_file_name(name) {
        return Err(why);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if pinned_paths() {
        let (dir, last) = walk_beneath(root, name, true)?.ok_or("no folder")?;
        let placed = through(dir, &last);
        if std::fs::symlink_metadata(&placed.path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(link_refused(name));
        }
        return Ok(placed);
    }
    // Elsewhere: a part at a time, each folder checked to be inside before one is made in it.
    let parts: Vec<&str> = name.split('/').collect();
    let (last, folders) = parts.split_last().ok_or("no file name")?;
    let mut dir = root.to_path_buf();
    for part in folders {
        let next = dir.join(part);
        if std::fs::symlink_metadata(&next).is_err() {
            std::fs::create_dir(&next).or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) }).map_err(|e| format!("{name}: {e}"))?;
        }
        dir = canonical(&next).map_err(|e| format!("{name}: {e}"))?;
        if !dir.starts_with(root) {
            return Err(format!("{name:?} leads outside its folder"));
        }
    }
    let path = dir.join(last);
    if let Ok(at) = canonical(&path)
        && !at.starts_with(root)
    {
        return Err(format!("{name:?} leads outside its folder"));
    }
    Ok(Placed { path, _dir: None })
}

/// A folder of a bound one, `folder`, as the flow names it: `under` it, or itself. Where it is on
/// the server goes only to whoever may bind it (R51), not into a run's record (audit R72).
fn named(folder: &str, under: &str) -> String {
    match under {
        "" => format!("the folder {folder:?}"),
        _ => format!("{folder}/{under}"),
    }
}

/// The files under `dir`, by the BLAKE3 of their bytes (hex): what `holon verify --files` answers
/// a run's file reads from (a whole file, or part of one), when its log kept only their hash.
pub(crate) fn files_in(dir: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut names = Vec::new();
    walk(dir, &dir.display().to_string(), "", &mut names)?;
    let mut files = BTreeMap::new();
    for name in names {
        let path = dir.join(&name);
        if let Ok(hash) = hash_of(&path) {
            files.insert(hash, path);
        }
    }
    Ok(files)
}

/// Every file under `dir` (as `/`-separated names after `under`) a flow may name. Links are never
/// followed, so a listing never leaves the folder. One of its folders that can't be read is named
/// as the flow names it, `folder` and what is under it (`named`).
fn walk(dir: &Path, folder: &str, under: &str, names: &mut Vec<String>) -> Result<(), ReadError> {
    let entries = std::fs::read_dir(dir).map_err(|e| ReadError::new("io", format!("{} can't be listed: {e}", named(folder, under))))?;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let Some(base) = entry.file_name().to_str().map(str::to_string) else { continue };
        let name = if under.is_empty() { base } else { format!("{under}/{base}") };
        if kind.is_dir() {
            walk(&entry.path(), folder, &name, names)?;
        } else if kind.is_file() && bad_file_name(&name).is_none() {
            names.push(name);
            if names.len() > MAX_WALK {
                return Err(ReadError::new("too_many", format!("the folder has more than {MAX_WALK} files: list a part of it (prefix)")));
            }
        }
    }
    Ok(())
}

/// A binding as the admin panel and `holon folder list` show it: `deployment` is the slug it is
/// bound for, or null for the whole server. Its path only for `sees_where`: whoever may bind (web
/// console L4, Q4).
fn shown(name: &str, deployment: Option<&str>, f: &Folder, sees_where: bool) -> serde_json::Value {
    let mut shown = serde_json::json!({ "name": name, "deployment": deployment, "access": f.access, "keep": f.keep, "cap": f.cap, "shared": f.shared, "lock": f.lock });
    if sees_where {
        shown["path"] = serde_json::json!(f.path.display().to_string());
    }
    shown
}

/// What a binding is called in the activity log: its name, and the deployment it is for.
fn labelled(name: &str, deployment: Option<&str>) -> String {
    deployment.map_or_else(|| name.to_string(), |d| format!("{name} (for {d})"))
}

/// `/admin/folders` (list, bind), `/admin/folders/<name>` (unbind; `?deployment=<slug>` for a
/// deployment's own), and the admin page's browse and pick (pick.rs), or None for any other path.
/// The gate (can.rs) let the caller this far; `sees_where` says whether they may bind, and so see
/// each folder's path. What they do goes in the activity log.
pub(crate) fn route(state: &AppState, request: &Request, by: &str, sees_where: bool) -> Option<Response> {
    let url = request.url();
    let method = request.method();
    if url == "/admin/folders" {
        return Some(match method {
            "GET" => {
                let all = state.folders.all();
                let server = all.server.iter().map(|(n, f)| shown(n, None, f, sees_where));
                let own = all.deployments.iter().flat_map(|(d, folders)| folders.iter().map(move |(n, f)| shown(n, Some(d), f, sees_where)));
                Response::json(&server.chain(own).collect::<Vec<_>>())
            }
            "POST" => {
                #[derive(Deserialize)]
                struct Bind {
                    name: String,
                    path: String,
                    #[serde(default = "read_write")]
                    access: FolderAccess,
                    #[serde(default)]
                    keep: Keep,
                    /// Its cap: bytes, or a size (`10M`); none: uncapped.
                    #[serde(default)]
                    cap: Option<serde_json::Value>,
                    /// The deployment it is bound for; none: the whole server.
                    #[serde(default)]
                    deployment: Option<String>,
                    /// Other servers bind it too.
                    #[serde(default)]
                    shared: bool,
                    /// Its runs hold it for their whole length.
                    #[serde(default)]
                    lock: locks::Setting,
                }
                fn read_write() -> FolderAccess {
                    FolderAccess::ReadWrite
                }
                let bind = read_body(request)
                    .and_then(|b| serde_json::from_slice::<Bind>(&b).map_err(|e| err(400, format!("invalid body: {e}"))))
                    .map(|b| Bind { deployment: b.deployment.filter(|d| !d.trim().is_empty()), ..b });
                let bound = bind.and_then(|b| {
                    let cap = match &b.cap {
                        None | Some(serde_json::Value::Null) => None,
                        Some(serde_json::Value::Number(n)) => Some(n.as_u64().ok_or_else(|| err(400, "a cap is a whole number of bytes, or a size (10M)"))?),
                        Some(serde_json::Value::String(s)) if s.trim().is_empty() => None,
                        Some(serde_json::Value::String(s)) => Some(verify::budget_of(s).ok_or_else(|| err(400, format!("a cap is a size (1048576, 64K, 10M or 2G), not {s:?}")))?),
                        Some(_) => return Err(err(400, "a cap is a whole number of bytes, or a size (10M)")),
                    };
                    let folder = state.folders.bind_as(&b.name, &b.path, b.access, b.keep, cap, b.shared, b.lock, b.deployment.as_deref()).map_err(|e| err(400, e))?;
                    Ok((b, folder))
                });
                match bound {
                    Ok((b, folder)) => {
                        state.activity.record("bound the folder", &labelled(&b.name, b.deployment.as_deref()), Some(by));
                        if let Some(slug) = &b.deployment {
                            let detail = crate::events::Detail { name: Some(b.name.clone()), ..Default::default() };
                            crate::events::note(&state.deployments, slug, "binding", format!("bound the folder {}", b.name), Some(by), detail);
                        }
                        Response::json(&shown(&b.name, b.deployment.as_deref(), &folder, sees_where))
                    }
                    Err(e) => e,
                }
            }
            _ => Response::empty_404(),
        });
    }
    if url == "/admin/folders/sweep" && method == "POST" {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        return Some(match sweep(&state.folders, &state.deployments, now, SWEEP_SPARES_MS) {
            Ok(s) => {
                if s.texts > 0 || s.chunks > 0 {
                    state.activity.record("swept file texts", &format!("{} texts, {} freed", s.texts, size_text(s.bytes)), Some(by));
                }
                let held = state.folders.blobs.held();
                Response::json(&serde_json::json!({ "texts": s.texts, "chunks": s.chunks, "bytes": s.bytes, "kept": { "texts": held.texts, "chunks": held.chunks, "bytes": held.bytes } }))
            }
            Err(e) => err(500, e),
        });
    }
    if let Some(answer) = crate::pick::route(request) {
        return Some(answer);
    }
    let name = url.strip_prefix("/admin/folders/")?;
    let deployment = request.get_param("deployment").filter(|d| !d.is_empty());
    if method != "DELETE" {
        return Some(Response::empty_404());
    }
    Some(match state.folders.unbind(name, deployment.as_deref()) {
        Ok(true) => {
            state.activity.record("unbound the folder", &labelled(name, deployment.as_deref()), Some(by));
            if let Some(slug) = &deployment {
                let detail = crate::events::Detail { name: Some(name.to_string()), ..Default::default() };
                crate::events::note(&state.deployments, slug, "binding", format!("unbound the folder {name}"), Some(by), detail);
            }
            Response::empty_204()
        }
        Ok(false) => err(404, format!("no folder {name:?} is bound{}", deployment.map_or(String::new(), |d| format!(" for {d}")))),
        Err(e) => err(500, e),
    })
}

/// `holon folder add NAME PATH [--read-only] [--keep hash|30d] [--cap SIZE] [--shared] [--lock run] | list | remove NAME |
/// sweep`: bind, show and unbind the folders of the server this user runs here (or `--server`),
/// and sweep the texts their runs read that no kept run refers to, as an admin.
pub(crate) fn cli(args: &[String]) -> i32 {
    let mut server = None;
    let mut for_deployment: Option<String> = None;
    let (mut read_only, mut keep, mut cap, mut shared, mut lock) = (false, Keep::Bytes, None, false, locks::Setting::Commit);
    let mut words = Vec::new();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = args.next().cloned(),
            "--for" => for_deployment = args.next().cloned(),
            "--read-only" => read_only = true,
            "--shared" => shared = true,
            "--lock" => match args.next().map(String::as_str) {
                Some("run") => lock = locks::Setting::Run,
                Some("commit") => lock = locks::Setting::Commit,
                _ => {
                    eprintln!("holon folder: --lock takes run (its runs hold it for their whole length) or commit");
                    return 2;
                }
            },
            "--keep" => match args.next().map(|k| Keep::try_from(k.clone())) {
                Some(Ok(k)) => keep = k,
                _ => {
                    eprintln!("holon folder: --keep takes bytes, hash, or how long to keep the bytes (30d, 12h; s, m, h or d)");
                    return 2;
                }
            },
            "--cap" => match args.next().and_then(|v| verify::budget_of(v)) {
                Some(n) if n > 0 => cap = Some(n),
                _ => {
                    eprintln!("holon folder: --cap takes a size: 1048576, 64K, 10M or 2G");
                    return 2;
                }
            },
            "--help" | "-h" => {
                println!("{FOLDER_USAGE}");
                return 0;
            }
            _ if !a.starts_with('-') => words.push(a.as_str()),
            _ => {
                eprintln!("holon folder: no option {a:?}\n\n{FOLDER_USAGE}");
                return 2;
            }
        }
    }
    let (method, path, body) = match words.as_slice() {
        ["list"] => ("GET", "/admin/folders".to_string(), None),
        ["add", name, path] => {
            // The path as the server's machine sees it: this one, for the server this user runs.
            let path = std::path::absolute(path).map_or_else(|_| path.to_string(), |p| p.display().to_string());
            let access = if read_only { FolderAccess::Read } else { FolderAccess::ReadWrite };
            let body = serde_json::json!({ "name": name, "path": path, "access": access, "keep": keep, "cap": cap, "shared": shared, "lock": lock, "deployment": for_deployment });
            ("POST", "/admin/folders".to_string(), Some(body))
        }
        ["sweep"] => ("POST", "/admin/folders/sweep".to_string(), Some(serde_json::json!({}))),
        ["remove", name] => {
            let only = for_deployment.as_ref().map_or(String::new(), |d| format!("?deployment={d}"));
            ("DELETE", format!("/admin/folders/{name}{only}"), None)
        }
        _ => {
            eprintln!("{FOLDER_USAGE}");
            return 2;
        }
    };
    let (server, answer) = match local::admin_call("holon folder", server.as_deref(), method, &path, body.as_ref()) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let answer = match crate::wire::answer(answer.as_bytes()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("holon folder: {server} answered, but {e}");
            return 1;
        }
    };
    let line = |f: &serde_json::Value| {
        let access = if f["access"] == "read" { "read only" } else { "read and write" };
        let keep = match f["keep"].as_str() {
            Some("hash") => ", reads kept by hash".to_string(),
            Some(k) if k.starts_with("bytes for ") => format!(", reads kept {}, then by hash", &k["bytes for ".len()..]),
            _ => String::new(),
        };
        let cap = f["cap"].as_u64().map_or(String::new(), |c| format!(", capped at {}", size_text(c)));
        let only = f["deployment"].as_str().map_or(String::new(), |d| format!(", for {d} only"));
        let lock = if f["lock"] == "run" { ", held for whole runs" } else { "" };
        format!("{}  {}  ({access}{keep}{cap}{lock}{only})", f["name"].as_str().unwrap_or(""), f["path"].as_str().unwrap_or(""))
    };
    match words[0] {
        "list" => {
            let all: Vec<serde_json::Value> = answer.as_array().cloned().unwrap_or_default();
            if all.is_empty() {
                println!("no folders are bound on {server}: holon folder add NAME PATH binds one");
            }
            for f in &all {
                println!("{}", line(f));
            }
        }
        "add" => println!("bound {}", line(&answer)),
        "sweep" => {
            let s = answer;
            let n = |v: &serde_json::Value| v.as_u64().unwrap_or(0);
            println!(
                "swept {} file texts no kept run refers to ({} freed); it keeps {} ({})",
                n(&s["texts"]),
                size_text(n(&s["bytes"])),
                n(&s["kept"]["texts"]),
                size_text(n(&s["kept"]["bytes"]))
            );
        }
        _ => println!(
            "unbound {}{}: its files stay where they are",
            words[1],
            for_deployment.as_ref().map_or(String::new(), |d| format!(" (for {d})"))
        ),
    }
    0
}

const FOLDER_USAGE: &str = "usage: holon folder add NAME PATH [--read-only] [--keep bytes|hash|30d] [--cap SIZE] [--shared]
                                  [--lock run|commit] [--for SLUG]
       holon folder list
       holon folder remove NAME [--for SLUG]
       holon folder sweep
       (each with [--server PORT|URL])

  Binds a name a flow uses (folder inbox) to a real folder on the server's machine. A flow
  reads and writes files only in the folders it names, and only by name: never by a path.
  Admins.

  add NAME PATH            bind NAME to the folder at PATH
    --read-only            flows may read it, not write it
    --keep WHAT            what the run log keeps of each file a run reads: bytes, its text
                           (the default); hash, only its hash (holon verify --files then
                           supplies the files); or a time (30d, 12h; s, m, h or d), its text for
                           that long, then only its hash
    --cap SIZE             refuse a write that would take the folder's files past SIZE in all
                           (64K, 10M, 2G)
    --shared               other servers bind it too (a network share): a run's commit also
                           locks .holon-tmp-commit.lock in it, so their runs never write over
                           each other's
    --lock WHEN            when a run holds it: commit, only while it commits (the default);
                           or run, from before it starts until it commits, fails or waits,
                           shared if it only reads, alone if it may write, across every
                           deployment bound to it (and every server, with --shared). One that
                           waits past its claim_wait is turned away (503). For files a program
                           expects one writer for
    --for SLUG             bind it for that deployment only: it sees the folder as NAME,
                           whatever the server's NAME is, and no other deployment sees it
  list                     the names bound, and where each is
  remove NAME              unbind it (--for SLUG: that deployment's). The files stay where they
                           are; deployments that use it stop until it is bound again
  sweep                    remove now the texts runs read that no kept run refers to (the
                           server does it on its own too: holon policy --sweep-every)
  --server PORT|URL        which holon server to ask (see below)

examples:
  holon folder add inbox /srv/inbox
  holon folder add reports /srv/reports --read-only --keep 30d
  holon folder add drop /mnt/share/drop --shared --lock run --cap 2G
  holon folder remove inbox

  From the holon serve you run on this machine, signed in as you; with several running,
  --server <port> picks one. A server elsewhere: --server <URL> (or HOLON_SERVER), signed in
  as you with holon login (and with none running here, the one you signed in to needs no
  --server), or as an agent or a service with its token in HOLON_TOKEN.";

/// What a run's read of a file kept: its hash and size, and where its text is if not in the log.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Seen {
    /// BLAKE3 of the file's bytes (hex): what `holon verify --files` matches a file by.
    pub(crate) hash: String,
    pub(crate) size: u64,
    /// Whether the text read (the file's, or a range's) is in the log entry itself.
    pub(crate) inline: bool,
    /// What names the text in the blob store (the BLAKE3 of the text, hex), when kept there.
    pub(crate) blob: Option<String>,
    /// For part of a file (lines, a slice): where it is, and what proves it part of the file.
    pub(crate) range: Option<Ranged>,
}

/// Part of a file a run read, as its log keeps it: where it is; its text when the entry holds it
/// (else by `blob`, or not at all for a folder that keeps hashes); and, when the folder keeps
/// bytes, the bytes around it to whole chunks and the hashes of the rest of the file (ranges.rs).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ranged {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) text: Option<String>,
    pub(crate) before: Vec<u8>,
    pub(crate) after: Vec<u8>,
    pub(crate) proof: Vec<[u8; 32]>,
}

/// What a range read answers: a slice's text, or the lines of it.
pub(crate) fn range_answer(lines: bool, text: &str) -> Value {
    if lines { Value::List(ranges::lines_of(text).into_iter().map(Value::Text).collect()) } else { Value::Text(text.to_string()) }
}

/// The folders one run reads: which it may, and how much it has read so far.
pub(crate) struct Readable {
    pub(crate) folders: Arc<Scoped>,
    pub(crate) granted: BTreeSet<String>,
    /// What the run may read (its deployment's file limits).
    pub(crate) limits: crate::permissions::FileLimits,
    pub(crate) read_bytes: u64,
    /// The files it has read, or taken a handle to, so far.
    pub(crate) files: u64,
}

impl std::fmt::Debug for Readable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Readable").field("granted", &self.granted).field("read_bytes", &self.read_bytes).field("files", &self.files).finish()
    }
}

/// The performer of a deployment's runs: its outbound rules (outbound.rs), with a file as a
/// request's body (`http_upload`) read from a folder the deployment reads, as the run's handle
/// names it.
pub(crate) struct Sender<'a> {
    pub(crate) outbound: &'a Outbound,
    pub(crate) folders: Option<Arc<Scoped>>,
    /// The folders it reads, by name.
    pub(crate) granted: BTreeSet<String>,
    /// The route's caller, for a streamed call's answer (`http_stream`), when the run answers one.
    pub(crate) forward: Option<&'a outbound::Forwarder>,
    /// The deployment's channels, for a piped call's answer, and the ones it may send on.
    pub(crate) channels: Option<Arc<channels::Channels>>,
    pub(crate) sends: BTreeSet<String>,
    /// The run's side of its calls to other flows' actions (calls.rs).
    pub(crate) calls: Option<&'a calls::Caller<'a>>,
    /// For a run given a secret: where each may be sent, by its value.
    pub(crate) secret_sends: Option<SecretSends<'a>>,
}

/// Where a run's secrets may be sent: each to the hosts its flow's approval shows it going to
/// (core's `sent_itself`: the secret's own destinations of `sent_secrets`, at one walk a secret). A request holding a secret's value, as it is, bound for another host
/// isn't sent: the graph shows where a secret goes, but not a value it can't follow, such as one
/// a call answered back (an API echoing a header) and the flow passed on. Nor is one holding the
/// server's (the deployment has none of its own) bound for a host the admin didn't say it may go
/// to: a cap set, or narrowed, after the flow was deployed holds from its next request.
pub(crate) struct SecretSends<'a> {
    pub(crate) vault: &'a secrets::Vault,
    pub(crate) sent: BTreeMap<String, BTreeSet<String>>,
}

impl SecretSends<'_> {
    /// Why `request` isn't sent, when it holds a secret's value bound for a host the secret isn't
    /// shown going to: `{status: 0, error: "blocked_secret", message}`, naming the secret, never
    /// its value.
    pub(crate) fn refuses(&self, request: &Value) -> Option<Value> {
        let Value::Record(r) = request else { return None };
        let host = match r.get("url") {
            Some(Value::Text(url)) => outbound::authority_of(url)?,
            _ => return None,
        };
        let held = secrets::secrets_in(request, self.vault);
        let server = self.vault.lock().unwrap().server.clone();
        for name in &held {
            if let Some(Some(cap)) = server.get(name)
                && !cap.contains(&host)
            {
                let may = holon_author::describe::describe_sent_to(cap).own.unwrap_or_else(|| "nowhere".to_string());
                return Some(outbound::failure("blocked_secret", format!("the server's secret {name:?} isn't sent to {host}: an admin said it may go only to {may}")));
            }
        }
        let name = held.into_iter().find(|name| !self.sent.get(name).is_some_and(|hosts| hosts.contains(&host)))?;
        let shown = self.sent.get(&name).and_then(|to| holon_author::describe::describe_sent_to(to).own).unwrap_or_else(|| "nowhere".to_string());
        Some(outbound::failure("blocked_secret", format!("the secret {name:?} isn't sent to {host}: this flow's approval shows it going to {shown}")))
    }
}

/// A file a request sends, as the run's handle names it.
struct Sent<'a> {
    folders: &'a Scoped,
    folder: &'a str,
    name: &'a str,
    size: u64,
    hash: &'a str,
}

impl FileBody for Sent<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn hash(&self) -> &str {
        self.hash
    }

    /// The file, checked whole against the handle before a byte of it is sent (and again as it
    /// is: outbound.rs).
    fn open(&self) -> Result<Box<dyn std::io::Read + Send + '_>, Value> {
        let (folder, name) = (self.folder, self.name);
        let unreadable = |e: std::io::Error| outbound::failure("file", format!("{folder}/{name} can't be read: {e}"));
        let changed = || outbound::failure("changed", format!("{folder}/{name} changed since the run read it"));
        let Some((mut f, meta)) = self.folders.open_file(folder, name).map_err(|e| outbound::failure("file", e))? else {
            return Err(outbound::failure("changed", format!("{folder}/{name} isn't there any more")));
        };
        if meta.len() != self.size {
            return Err(changed());
        }
        let mut hasher = blake3::Hasher::new();
        std::io::copy(&mut f, &mut hasher).map_err(unreadable)?;
        if hasher.finalize().to_hex().as_str() != self.hash {
            return Err(changed());
        }
        f.seek(std::io::SeekFrom::Start(0)).map_err(unreadable)?;
        Ok(Box::new(f))
    }
}

impl Performer for Sender<'_> {
    fn perform_at(&self, path: &[u32], request: &Value, limits: &Limits) -> Value {
        if calls::is_call(request) {
            return match self.calls {
                Some(caller) => caller.call(path, request),
                None => calls::failure("failed", "this run can't call other flows"),
            };
        }
        self.perform(request, limits)
    }

    fn perform(&self, request: &Value, limits: &Limits) -> Value {
        // A call to another flow's action isn't an HTTP request: the server runs it in-process.
        if calls::is_call(request) {
            return calls::failure("failed", "a call is made by a node that says where it is");
        }
        if let Some(refused) = self.secret_sends.as_ref().and_then(|s| s.refuses(request)) {
            return refused;
        }
        let Value::Record(r) = request else { return self.outbound.perform(request, limits) };
        if r.get("stream") == Some(&Value::Boolean(true)) {
            return self.outbound.perform_forwarding(request, limits, self.forward.and_then(|f| f.take()));
        }
        // Piped: its answer goes to the channel's subscribers as it is read.
        if let Some(Value::Text(name)) = r.get("pipe") {
            if !self.sends.contains(name) {
                return outbound::failure("blocked_channel", format!("this deployment may not send on the channel {name:?}"));
            }
            let Some(channels) = &self.channels else { return self.outbound.perform(request, limits) };
            let pipe = channels::Pipe::new(channels, name);
            return self.outbound.perform_forwarding(request, limits, Some(&pipe));
        }
        let Some(Value::Record(file)) = r.get("file") else { return self.outbound.perform(request, limits) };
        let (Some(Value::Text(method)), Some(Value::Text(url)), Some(Value::Record(headers))) = (r.get("method"), r.get("url"), r.get("headers")) else {
            return outbound::failure("bad_request", "a request needs method, url and headers");
        };
        let (Some(folder), Some(name), Some(hash), Some(Value::Number(size))) = (text(file, "folder"), text(file, "name"), text(file, "hash"), file.get("size")) else {
            return outbound::failure("bad_request", "a file sent names its folder, its name, its size and its hash");
        };
        // A handle is only a record: one can be made up, so the folder must be one it reads.
        if !self.granted.contains(folder) {
            return outbound::failure("blocked_file", format!("this deployment doesn't read the folder {folder:?}"));
        }
        let Some(folders) = &self.folders else { return outbound::failure("blocked_file", "no folders on this server") };
        let sent = Sent { folders, folder, name, size: *size as u64, hash };
        self.outbound.send(method, url, headers, Body::File(&sent), limits, None)
    }
}

fn text<'v>(r: &'v BTreeMap<String, Value>, k: &str) -> Option<&'v str> {
    match r.get(k) {
        Some(Value::Text(t)) => Some(t),
        _ => None,
    }
}

/// Whether a read of a granted folder (`{folder, …}`, [`Readable::answer`]) counts as a file its
/// run reads, toward `max_files_per_run`: a handle, a range of a file named with whole numbers, or
/// a read. `holon verify` counts a run's so, from its record, as the server's write limits count
/// them (`past_write_limits`).
pub(crate) fn reads_a_file(r: &BTreeMap<String, Value>) -> bool {
    let whole = |q: &BTreeMap<String, Value>, k: &str| matches!(q.get(k), Some(Value::Number(n)) if n.fract() == 0.0);
    if text(r, "handle").is_some() {
        return true;
    }
    match (r.get("lines"), r.get("slice")) {
        (Some(Value::Record(q)), _) => text(q, "name").is_some() && whole(q, "from") && whole(q, "limit"),
        (_, Some(Value::Record(q))) => text(q, "name").is_some() && whole(q, "offset") && whole(q, "length"),
        _ => text(r, "read").is_some(),
    }
}

impl Readable {
    /// What its deployment lets a run read.
    pub(crate) fn new(folders: Arc<Scoped>, permit: &Permit) -> Readable {
        Readable { folders, granted: permit.folders_read(), limits: permit.files.clone(), read_bytes: 0, files: 0 }
    }

    /// One more file read: refused past `max_files_per_run`.
    fn one_more_file(&mut self) -> Result<(), ReadError> {
        self.files += 1;
        if self.files > self.limits.max_files_per_run {
            return Err(ReadError::new("too_many", format!("a run reads at most {} files (max_files_per_run)", self.limits.max_files_per_run)));
        }
        Ok(())
    }

    /// The most the next read may take, and the limit that says so: a file's text is at most
    /// `inline_file_bytes`, and a run's reads `max_file_read_bytes` in all.
    fn read_limit(&self) -> (u64, &'static str) {
        let left = self.limits.max_file_read_bytes.saturating_sub(self.read_bytes);
        if left < self.limits.inline_file_bytes { (left, "max_file_read_bytes") } else { (self.limits.inline_file_bytes, "inline_file_bytes") }
    }

    /// The answer to `request` (`{folder, read}`, and `bytes: true` for its bytes, `{folder, list}`,
    /// `{folder, handle}`, `{folder, lines}` or `{folder, slice}`), and for a read, what it saw: an
    /// error is a read it could not do, which fails the read (a folder not granted or not bound, a
    /// name that leaves it, a file too big or, read as text, not text; S2 step 4). With `keep`, a
    /// big file is put in the blob store, and a range is proved part of its file; without (checking
    /// a run before it commits), only what it answers is read.
    pub(crate) fn answer(&mut self, request: &Value, keep: bool) -> Result<(Option<Value>, Option<Seen>), ReadError> {
        let Value::Record(r) = request else { return Ok((None, None)) };
        let Some(name) = text(r, "folder") else { return Ok((None, None)) };
        if !self.granted.contains(name) {
            return Err(ReadError::new("not_granted", format!("the folder {name:?} isn't granted to this deployment")));
        }
        if reads_a_file(r) {
            self.one_more_file()?;
        }
        if let Some(file) = text(r, "handle") {
            return Ok((self.folders.handle(name, file)?, None));
        }
        let ranged = match (r.get("lines"), r.get("slice")) {
            (Some(Value::Record(q)), _) => Some((q, true)),
            (_, Some(Value::Record(q))) => Some((q, false)),
            _ => None,
        };
        if let Some((q, lines)) = ranged {
            let whole = |k: &str| match q.get(k) {
                Some(Value::Number(n)) if n.fract() == 0.0 => Some(*n as i64),
                _ => None,
            };
            let (Some(file), Some(a), Some(b)) = (text(q, "name"), whole(if lines { "from" } else { "offset" }), whole(if lines { "limit" } else { "length" })) else {
                return Ok((None, None));
            };
            let span = if lines { Span::Lines { from: a, limit: b.max(0) as u64 } } else { Span::Slice { offset: a, length: b.max(0) as u64 } };
            let (max, limit) = self.read_limit();
            let Some(read) = self.folders.range(name, file, span, max, keep).map_err(|e| past(e, limit))? else { return Ok((None, None)) };
            self.read_bytes += read.bytes.len() as u64;
            let (start, end) = (read.start, read.end);
            let text = String::from_utf8(read.bytes).map_err(|_| ReadError::new("not_text", format!("{name}/{file} bytes {start}..{end} aren't text (UTF-8): read a handle of it")))?;
            let answer = range_answer(lines, &text);
            if !keep {
                return Ok((Some(answer), None));
            }
            let kept = self.folders.get(name).map_or(Keep::Bytes, |f| f.keep).keeps_bytes();
            let inline = kept && text.len() as u64 <= LOG_INLINE_BYTES;
            let blob = if kept && !inline {
                Some(self.folders.all.blobs.put(text.as_bytes()).map_err(|e| ReadError::new("not_kept", format!("{name}/{file} can't be kept: {e}")))?)
            } else {
                None
            };
            let proved = kept;
            let range = Ranged {
                start,
                end,
                text: inline.then_some(text),
                before: if proved { read.before } else { Vec::new() },
                after: if proved { read.after } else { Vec::new() },
                proof: if proved { read.proof } else { Vec::new() },
            };
            return Ok((Some(answer), Some(Seen { hash: read.hash, size: read.size, inline, blob, range: Some(range) })));
        }
        if let Some(file) = text(r, "read") {
            let (max, limit) = self.read_limit();
            let Some(bytes) = self.folders.read(name, file, max).map_err(|e| past(e, limit))? else { return Ok((None, None)) };
            self.read_bytes += bytes.len() as u64;
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let size = bytes.len() as u64;
            // Read as bytes (`file_read_bytes`), a file answers them whatever they are.
            let as_bytes = reads_bytes(r);
            if !as_bytes && std::str::from_utf8(&bytes).is_err() {
                return Err(ReadError::new("not_text", format!("{name}/{file} isn't text (UTF-8)")));
            }
            let kept = self.folders.get(name).map_or(Keep::Bytes, |f| f.keep).keeps_bytes();
            let inline = kept && size <= LOG_INLINE_BYTES;
            let blob = if keep && kept && !inline {
                Some(self.folders.all.blobs.put(&bytes).map_err(|e| ReadError::new("not_kept", format!("{name}/{file} can't be kept: {e}")))?)
            } else {
                None
            };
            let value = if as_bytes { Value::Bytes(bytes) } else { Value::Text(String::from_utf8(bytes).expect("checked")) };
            return Ok((Some(value), Some(Seen { hash, size, inline, blob, range: None })));
        }
        let Some(Value::Record(list)) = r.get("list") else { return Ok((None, None)) };
        let limit = match list.get("limit") {
            Some(Value::Number(n)) => *n as usize,
            _ => return Ok((None, None)),
        };
        let files = self.folders.list(name, text(list, "prefix").unwrap_or(""), text(list, "after"), limit)?;
        Ok((Some(Value::Record(files)), None))
    }
}

/// Whether a read asks for its file's bytes (`file_read_bytes`: `bytes: true`), not its text.
pub(crate) fn reads_bytes(request: &BTreeMap<String, Value>) -> bool {
    request.get("bytes") == Some(&Value::Boolean(true))
}

/// A read refused for its size, saying which limit refused it.
fn past(e: ReadError, limit: &str) -> ReadError {
    match e.kind {
        "too_large" => ReadError { why: format!("{} ({limit})", e.why), ..e },
        _ => e,
    }
}

/// Why a run's file writes are past its limits, if they are: what it writes and copies (a copy
/// is its handle's size), and how many files it touches, the `read` it read included.
pub(crate) fn past_write_limits(performed: &[(Capability, Value)], read: u64, limits: &crate::permissions::FileLimits) -> Option<firing::Past> {
    let past = |limit: &'static str, max: u64, why: String| firing::Past { limit, max: Some(max), queue: None, why, own: false, after: 0, said: WRITE_FAILED, older: None };
    let (mut bytes, mut files) = (0u64, read);
    for (cap, payload) in performed {
        if !matches!(cap, Capability::FileWrite(_)) {
            continue;
        }
        files += 1;
        let Value::Record(r) = payload else { continue };
        bytes = bytes.saturating_add(match (r.get("text"), r.get("from")) {
            (Some(Value::Text(t)), _) => t.len() as u64,
            (Some(Value::Bytes(b)), _) => b.len() as u64,
            (_, Some(Value::Record(h))) => match h.get("size") {
                Some(Value::Number(n)) if *n >= 0.0 => *n as u64,
                _ => 0,
            },
            _ => 0,
        });
    }
    if bytes > limits.max_file_write_bytes {
        return Some(past("max_file_write_bytes", limits.max_file_write_bytes, format!("it writes {bytes} bytes to files, more than the {} a run may (max_file_write_bytes)", limits.max_file_write_bytes)));
    }
    if files > limits.max_files_per_run {
        return Some(past("max_files_per_run", limits.max_files_per_run, format!("it touches {files} files, more than the {} a run may (max_files_per_run)", limits.max_files_per_run)));
    }
    None
}

/// The text a log entry's `blob` names: from the blob store, or, for a log from before it, the
/// content store (where a read's text was kept by its value hash). None if it is no longer kept.
pub(crate) fn kept_text(folders: &Folders, store: &SharedStore, blob: &str) -> Result<Option<String>, String> {
    if let Some(bytes) = folders.blobs.get(blob)? {
        return String::from_utf8(bytes).map(Some).map_err(|_| format!("the kept text {blob} isn't text"));
    }
    let Some(hash) = parse_hash(blob) else { return Ok(None) };
    match store.0.lock().unwrap().get_value(&hash) {
        Ok(Some(Value::Text(text))) => Ok(Some(text)),
        Ok(_) => Ok(None),
        Err(e) => Err(format!("store error: {e:?}")),
    }
}

/// How new a text a sweep spares, whoever refers to it: a run that has just kept one logs it when
/// it finishes.
pub(crate) const SWEEP_SPARES_MS: u64 = 5 * 60 * 1000;

/// Remove from the blob store every text (and the chunks only it used) that no run a deployment's
/// log keeps refers to within its folder's window (`keep: bytes for 30d`; a folder now kept by
/// hash keeps none; one no longer bound keeps them all), except those kept in the last
/// `spare_ms`. A run whose text is swept stays provable by its hash; `holon verify` then runs it
/// again only with the file given.
///
/// What it costs (docs/L4s/resilience-audit-L4.md, R5): nothing, when the store holds nothing a
/// sweep could remove (no folder keeps texts, or none kept them long enough ago); otherwise each
/// log is read with its lock and the table's let go, so no run waits for it, and only the lines
/// that name a kept text are parsed.
pub(crate) fn sweep(folders: &Folders, deployments: &Mutex<BTreeMap<String, Deployment>>, now_ms: u64, spare_ms: u64) -> Result<blobs::Swept, String> {
    let before_ms = now_ms.saturating_sub(spare_ms);
    if !folders.blobs.any_put_before(before_ms) {
        return Ok(blobs::Swept::default());
    }
    let cells: Vec<(String, Arc<crate::recorder::LogCell>)> = {
        let table = deployments.lock().unwrap();
        // One held has a log nothing here reads: the texts it names can't be told.
        crate::persist::none_held(&table)?;
        table.iter().map(|(slug, d)| (slug.clone(), Arc::clone(&d.log))).collect()
    };
    let mut live = BTreeSet::new();
    for (slug, log) in &cells {
        // A line naming a kept text holds its key, as written: one that doesn't names none.
        // Lines it couldn't read would name no text: none is removed this time (release audit R92).
        let lines = log.lines_holding(BLOB_KEY).map_err(|e| format!("{slug:?}'s run log can't be read for the file texts it names: {e}"))?;
        for entry in lines.iter().filter_map(|l| crate::wire::read_json::<LogEntry>(l.as_bytes()).ok()) {
            // A request body kept by hash (`LogEntry::body`): for as long as its run is kept.
            live.extend(entry.body.as_ref().and_then(|b| b.blob.clone()));
            for read in &entry.reads {
                let Some(blob) = read.file.as_ref().and_then(|f| f.blob.as_ref()) else { continue };
                let folder = match &read.request {
                    SValue::Record(pairs) => pairs.iter().find(|(k, _)| k == "folder").and_then(|(_, v)| match v {
                        SValue::Text(t) => Some(t.as_str()),
                        _ => None,
                    }),
                    _ => None,
                };
                let window = folder.and_then(|n| folders.resolve(slug, n)).and_then(|f| f.keep.window_ms());
                if window.is_none_or(|w| entry.at_ms.saturating_add(w) > now_ms) {
                    live.insert(blob.clone());
                }
            }
        }
    }
    folders.blobs.sweep(&live, before_ms)
}

/// The key a logged file read names its kept text by (`LoggedFile::blob`), as a log's line has it.
const BLOB_KEY: &str = "\"blob\":";

/// How many files a restore's dry run names, and the most of a file's text it shows.
const FILES_SINCE: usize = 50;
const FILE_DIFF_TEXT: u64 = 64 * 1024;

/// One file write, copy or delete a run performed, as the log keeps it: what it left (its hash,
/// none for a delete) and its size.
struct Written {
    kind: &'static str,
    hash: Option<String>,
    size: Option<u64>,
}

/// The folder and file a logged `FileWrite(folder)` names, and what it left.
fn written(p: &PerformedEntry) -> Option<(String, String, Written)> {
    let folder = p.capability.strip_prefix("FileWrite(\"")?.strip_suffix("\")")?.to_string();
    let field = |r: &BTreeMap<String, Value>, k: &str| match r.get(k) {
        Some(Value::Text(t)) => Some(t.clone()),
        _ => None,
    };
    match p.payload.clone().into_core() {
        Value::Text(file) => Some((folder, file, Written { kind: "delete", hash: None, size: None })),
        Value::Record(r) => {
            let file = field(&r, "name")?;
            if let Some(Value::Record(from)) = r.get("from") {
                return Some((folder, file, Written { kind: "copy", hash: field(from, "hash"), size: None }));
            }
            let size = match r.get("size") {
                Some(Value::Number(n)) => Some(*n as u64),
                _ => None,
            };
            Some((folder, file, Written { kind: "write", hash: field(&r, "hash"), size }))
        }
        _ => None,
    }
}

/// The files the runs `since` a point wrote, copied over or deleted, for a restore's dry run: a
/// restore never puts them back. Each once, however many times: how many, by which runs, what the
/// last left; how it was at the point (what the last write before it, in `before`, left); and how
/// it is on disk now, `outside` when that isn't what the last write left (an edit no run made,
/// or a file a run's write never reached). Their text, when it can be had and is small: the
/// disk's, or a kept read of the same content (by its hash: the entry's text, or the blob store's).
pub(crate) fn files_since(folders: &Scoped, before: &[LogEntry], since: &[LogEntry]) -> serde_json::Value {
    let landed = |entries: &[LogEntry]| -> Vec<(u64, String, String, Written)> {
        entries
            .iter()
            .filter(|e| e.error.is_none())
            .flat_map(|e| e.performed.iter().filter_map(|p| written(p).map(|(folder, file, w)| (e.seq, folder, file, w))))
            .collect()
    };
    let mut files: BTreeMap<(String, String), (Vec<u64>, Written)> = BTreeMap::new();
    for (seq, folder, file, w) in landed(since) {
        let entry = files.entry((folder, file)).or_insert_with(|| (Vec::new(), Written { kind: "", hash: None, size: None }));
        entry.0.push(seq);
        entry.1 = w;
    }
    let mut at_point: BTreeMap<(String, String), (u64, Written)> = BTreeMap::new();
    for (seq, folder, file, w) in landed(before) {
        if files.contains_key(&(folder.clone(), file.clone())) {
            at_point.insert((folder, file), (seq, w));
        }
    }
    // A kept read's text, by the hash of its content: any run's, whole files only.
    let read_text = |hash: &str| -> Option<String> {
        before.iter().chain(since).flat_map(|e| &e.reads).find_map(|r| {
            let f = r.file.as_ref().filter(|f| f.hash == hash && f.range.is_none() && f.size <= FILE_DIFF_TEXT)?;
            match &r.answer {
                Some(SValue::Text(t)) => Some(t.clone()),
                _ => f.blob.as_ref().and_then(|b| folders.all.blobs.get(b).ok().flatten()).and_then(|bytes| String::from_utf8(bytes).ok()),
            }
        })
    };
    let more = files.len() > FILES_SINCE;
    let listed: Vec<serde_json::Value> = files
        .into_iter()
        .take(FILES_SINCE)
        .map(|((folder, file), (runs, last))| {
            let disk = folders.handle(&folder, &file);
            let (disk_hash, disk_size) = match &disk {
                Ok(Some(Value::Record(h))) => (
                    match h.get("hash") {
                        Some(Value::Text(t)) => Some(t.clone()),
                        _ => None,
                    },
                    match h.get("size") {
                        Some(Value::Number(n)) => Some(*n as u64),
                        _ => None,
                    },
                ),
                _ => (None, None),
            };
            let unreadable = disk.as_ref().err().map(|e| e.why.clone());
            let outside = unreadable.is_none() && disk_hash != last.hash;
            let then = at_point.get(&(folder.clone(), file.clone()));
            let text = |hash: &Option<String>| -> Option<String> {
                let hash = hash.as_deref()?;
                if disk_hash.as_deref() == Some(hash)
                    && disk_size.is_some_and(|s| s <= FILE_DIFF_TEXT)
                    && let Ok(Some(bytes)) = folders.read(&folder, &file, FILE_DIFF_TEXT)
                {
                    return String::from_utf8(bytes).ok();
                }
                read_text(hash)
            };
            serde_json::json!({
                "folder": folder,
                "name": file,
                "writes": runs.len(),
                "runs": runs.iter().rev().take(10).rev().collect::<Vec<_>>(),
                "last": { "kind": last.kind, "hash": last.hash, "size": last.size, "run": runs.last() },
                "at_point": then.map(|(seq, w)| serde_json::json!({ "kind": w.kind, "hash": w.hash, "size": w.size, "run": seq })),
                "disk": unreadable.is_none().then(|| disk_hash.as_ref().map(|h| serde_json::json!({ "hash": h, "size": disk_size }))).flatten(),
                "unreadable": unreadable,
                "outside": outside,
                "then_text": then.and_then(|(_, w)| text(&w.hash)),
                "now_text": text(&disk_hash),
            })
        })
        .collect();
    serde_json::json!({ "files": listed, "more": more })
}

/// The folder a copy's handle names, for a performed `FileWrite` that is a copy (`{name, from}`):
/// a folder the deployment must be granted to read.
pub(crate) fn copied_from(payload: &Value) -> Option<&str> {
    let Value::Record(copy) = payload else { return None };
    let Some(Value::Record(from)) = copy.get("from") else { return None };
    text(from, "folder")
}

/// A run's file writes, copies and deletes (each performed `FileWrite(name)`), made ready before
/// it commits, in its order: what [`Staged::land`] puts in place under the commit's locks.
#[derive(Debug)]
pub(crate) struct Staged {
    folders: Option<Arc<Scoped>>,
    steps: Vec<Step>,
}

#[derive(Debug)]
enum Step {
    Land(Ready),
    Delete { name: String, file: String },
    /// One that can't land, and why (a bad name, a copy whose source changed).
    Failed(String),
}

/// Make ready a run's file writes: a write's `{name, text}` and a copy's `{name, from}` (a handle)
/// are written beside their files; a delete's name waits for the commit.
pub(crate) fn stage(folders: Option<&Arc<Scoped>>, performed: &[(Capability, Value)]) -> Staged {
    let steps = performed
        .iter()
        .filter_map(|(cap, payload)| match cap {
            Capability::FileWrite(name) => Some(match folders {
                Some(f) => step_of(f, name, payload).unwrap_or_else(Step::Failed),
                None => Step::Failed("no folders on this server".into()),
            }),
            _ => None,
        })
        .collect();
    Staged { folders: folders.cloned(), steps }
}

fn step_of(folders: &Scoped, name: &str, payload: &Value) -> Result<Step, String> {
    match payload {
        Value::Record(file) if file.contains_key("from") => {
            let (Some(Value::Text(file)), Some(Value::Record(from))) = (file.get("name"), file.get("from")) else {
                return Err("a copy needs a name and a handle".into());
            };
            let (Some(folder), Some(source), Some(hash)) = (text(from, "folder"), text(from, "name"), text(from, "hash")) else {
                return Err("a copy's handle names a folder, a file and its hash".into());
            };
            folders.ready_copy(name, file, folder, source, hash, creates(payload)).map(Step::Land)
        }
        Value::Record(file) => {
            let (Some(Value::Text(file)), Some(data)) = (file.get("name"), file.get("text").and_then(written_bytes_of)) else {
                return Err("a write needs a name, and a text or bytes".into());
            };
            folders.ready_write(name, file, data, creates(payload)).map(Step::Land)
        }
        Value::Text(file) => Ok(Step::Delete { name: name.into(), file: file.clone() }),
        _ => Err("not a write or a delete".into()),
    }
}

impl Staged {
    /// Put each in place, in the run's order: what didn't land, and why (the others still do).
    pub(crate) fn land(self) -> Vec<String> {
        let mut failed = Vec::new();
        for step in self.steps {
            let done = match (step, self.folders.as_deref()) {
                (Step::Failed(e), _) => Err(e),
                (_, None) => Err("no folders on this server".into()),
                (Step::Land(ready), Some(f)) => ready.land(f),
                (Step::Delete { name, file }, Some(f)) => f.delete(&name, &file),
            };
            if let Err(e) = done {
                failed.push(e);
            }
        }
        failed
    }
}

/// What a write puts in its file: a text's UTF-8, or bytes as they are.
fn written_bytes_of(v: &Value) -> Option<&[u8]> {
    match v {
        Value::Text(t) => Some(t.as_bytes()),
        Value::Bytes(b) => Some(b),
        _ => None,
    }
}

/// Whether a write's or a copy's payload is create-only (`file_create`, `file_create_copy`).
fn creates(payload: &Value) -> bool {
    matches!(payload, Value::Record(r) if r.get("create") == Some(&Value::Boolean(true)))
}

/// What the log keeps of a performed effect: a file write as `{name, size, hash}`, never its text
/// or bytes; everything else as it is.
pub(crate) fn loggable(cap: &Capability, payload: &Value) -> Value {
    match cap {
        Capability::FileWrite(_) => by_hash(payload),
        Capability::MailSend(_) => mails::loggable(payload),
        _ => payload.clone(),
    }
}

/// A file write's `{name, text}` (a text or bytes) as `{name, size, hash}` (and `create`, for a
/// create-only one); anything else as it is.
fn by_hash(payload: &Value) -> Value {
    if let Value::Record(file) = payload
        && let (Some(name), Some(data)) = (file.get("name"), file.get("text").and_then(written_bytes_of))
    {
        let mut kept = BTreeMap::from([
            ("name".to_string(), name.clone()),
            ("size".to_string(), Value::Number(data.len() as f64)),
            ("hash".to_string(), Value::Text(blake3::hash(data).to_hex().to_string())),
        ]);
        if creates(payload) {
            kept.insert("create".to_string(), Value::Boolean(true));
        }
        return Value::Record(kept);
    }
    payload.clone()
}

/// A run's output as the log keeps it: each file write it carries (an effect, as settled) by its
/// hash, as [`loggable`] keeps the write performed.
pub(crate) fn loggable_output(v: &Value) -> Value {
    match v {
        Value::Effect { sink, payload } if sink.starts_with("file_write:") || sink.starts_with("file_create:") => {
            Value::Effect { sink: sink.clone(), payload: Box::new(by_hash(payload)) }
        }
        Value::Effect { sink, payload } if sink.starts_with("mail_send:") => Value::Effect { sink: sink.clone(), payload: Box::new(mails::loggable(payload)) },
        Value::Record(r) => Value::Record(r.iter().map(|(k, v)| (k.clone(), loggable_output(v))).collect()),
        Value::List(l) => Value::List(l.iter().map(loggable_output).collect()),
        Value::Sum { arm, payload } => Value::Sum { arm: *arm, payload: Box::new(loggable_output(payload)) },
        v => v.clone(),
    }
}

/// The texts of the files a run wrote that are past the inline size: the log keeps them by hash
/// only, so nothing else in the entry may carry them.
pub(crate) fn written_texts(performed: &[(Capability, Value)]) -> Vec<&str> {
    performed
        .iter()
        .filter_map(|(c, p)| match (c, p) {
            (Capability::FileWrite(_), Value::Record(f)) => match f.get("text") {
                Some(Value::Text(t)) if t.len() as u64 > LOG_INLINE_BYTES => Some(t.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The bytes of the files a run wrote that are past the inline size, as [`written_texts`] gives
/// the texts.
pub(crate) fn written_bytes(performed: &[(Capability, Value)]) -> Vec<&[u8]> {
    performed
        .iter()
        .filter_map(|(c, p)| match (c, p) {
            (Capability::FileWrite(_), Value::Record(f)) => match f.get("text") {
                Some(Value::Bytes(b)) if b.len() as u64 > LOG_INLINE_BYTES => Some(b.as_slice()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every error a read of the host's can meet (a file's, a database's, a collection's) is a
    /// `ReadError` whose kind is written as one of core's `READ_KINDS`, read off the source: each
    /// place one is made names its kind by a literal, and no listed kind is made nowhere. What
    /// the read's failure says is the leaf's fixed words and that kind, never the host's words
    /// (a path, a table, a value), and a kind not listed is said as `other` (S2 step 4).
    #[test]
    fn every_read_error_is_a_listed_kind_said_in_fixed_words() {
        let sources = [("folders.rs", include_str!("folders.rs")), ("databases.rs", include_str!("databases.rs")), ("collections.rs", include_str!("collections.rs"))];
        let listed: Vec<&str> = holon_core::READ_KINDS.iter().map(|(k, _)| *k).collect();
        let mut made: BTreeSet<&str> = BTreeSet::new();
        for (file, src) in sources {
            // The test's own text names the forms; it is read below its module line.
            let src = src.split("\nmod tests {").next().unwrap_or(src);
            for form in ["ReadError::new(", "ReadError::of("] {
                for (at, _) in src.match_indices(form) {
                    let rest = &src[at + form.len()..];
                    // The kind is the first argument, up to its comma (or the call's end).
                    let end = rest.find([',', ')']).unwrap_or(rest.len());
                    let arg = &rest[..end];
                    let kinds: Vec<&str> = arg.split('"').skip(1).step_by(2).collect();
                    assert!(!kinds.is_empty(), "{file}: a read error whose kind isn't written as a literal: {form}{arg}");
                    for k in kinds {
                        assert!(listed.contains(&k), "{file}: read error kind {k:?} isn't one of core's READ_KINDS");
                        made.insert(k);
                    }
                }
            }
            // Nothing else makes one with a kind of its own: the struct is written out only in
            // `new` and `of`, and where `past` keeps the kind it was given (`..e`).
            for (at, _) in src.match_indices("ReadError {") {
                // Its declaration, its impls and a function's return type aren't one made.
                if ["struct ", "impl ", "for ", "-> "].iter().any(|p| src[..at].ends_with(p)) {
                    continue;
                }
                // Its line: a literal is written on one.
                let body = &src[at..at + src[at..].find('\n').unwrap_or(src.len() - at)];
                assert!(body.contains("kind, why") || body.contains("..e") || body.contains("pub(crate) kind"), "{file}: a ReadError made by hand: {body}");
            }
        }
        for k in &listed {
            assert!(made.contains(k), "READ_KINDS lists {k:?}, which no read error is made with");
        }
        for leaf in holon_core::READS {
            let (_, words) = holon_core::can_fail(leaf).expect("a read can fail");
            for k in listed.iter().copied().chain(["C:\\secret\\path", "no such table: payroll"]) {
                let Some(Value::Record(failure)) = holon_core::read_failure(leaf, k) else { panic!("{leaf}: a read's failure is a record") };
                let said = if listed.contains(&k) { k } else { "other" };
                assert_eq!(failure.get("message"), Some(&Value::Text(format!("{words} ({said})"))), "{leaf} {k}");
                assert_eq!(failure.get("name"), Some(&Value::Text("Error".into())), "{leaf} {k}");
                assert_eq!(failure.len(), 2, "{leaf} {k}: a failure holds its name and message, nothing else");
            }
        }
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("holon-folders-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        real(&dir).into()
    }

    #[test]
    fn a_name_stays_inside_its_folder() {
        for ok in ["a.csv", "2026/10/a.csv", "x y.txt", "über.md", ".env"] {
            assert_eq!(bad_file_name(ok), None, "{ok}");
        }
        for bad in [
            "", "/etc/passwd", "../x", "a/../../x", "a//b", "./a", "C:x", "a\\b", "con", "NUL.txt", "a/COM1.log", "a.", "b ",
            "x?", ".holon-tmp-1",
        ] {
            assert!(bad_file_name(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn a_bound_folder_reads_writes_lists_and_deletes_and_nothing_leaves_it() {
        let data = temp("data");
        let all = Arc::new(Folders::open(":memory:", std::slice::from_ref(&data)).unwrap());
        let folders = Scoped::new(Arc::clone(&all), "app");
        let inbox = temp("inbox");
        assert!(all.bind("inbox", "relative/path", FolderAccess::Read, Keep::Bytes, None, None).unwrap_err().contains("isn't a whole path"));
        assert!(all.bind("inbox", data.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap_err().contains("own data"));
        assert!(all.bind("all", data.parent().unwrap().to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap_err().contains("holds"));
        all.bind("inbox", inbox.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap();
        let out = temp("out");
        all.bind("out", out.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Hash, None, None).unwrap();

        std::fs::create_dir_all(inbox.join("2026")).unwrap();
        std::fs::write(inbox.join("2026/a.csv"), "x,1\ny,2\n").unwrap();
        std::fs::write(inbox.join("b.txt"), "b").unwrap();
        assert_eq!(folders.read("inbox", "2026/a.csv", MAX_FILE_BYTES).unwrap().unwrap(), b"x,1\ny,2\n");
        assert_eq!(folders.read("inbox", "none.csv", MAX_FILE_BYTES).unwrap(), None);
        assert!(folders.read("inbox", "2026/a.csv", 3).unwrap_err().why.contains("more than the 3"));
        assert!(folders.read("inbox", "../out/x", MAX_FILE_BYTES).is_err());
        assert!(folders.read("nope", "a", MAX_FILE_BYTES).unwrap_err().why.contains("isn't bound"));
        let listed = folders.list("inbox", "", None, 10).unwrap();
        assert_eq!(listed.keys().collect::<Vec<_>>(), ["2026/a.csv", "b.txt"]);
        assert_eq!(folders.list("inbox", "2026/", None, 10).unwrap().len(), 1);
        assert_eq!(folders.list("inbox", "", Some("2026/a.csv"), 10).unwrap().keys().collect::<Vec<_>>(), ["b.txt"]);

        assert!(folders.write("inbox", "c.txt", "no").unwrap_err().contains("read-only"));
        folders.write("out", "r/report.md", "# total 3").unwrap();
        assert_eq!(std::fs::read_to_string(out.join("r/report.md")).unwrap(), "# total 3");
        folders.write("out", "r/report.md", "# total 4").unwrap();
        assert_eq!(std::fs::read_to_string(out.join("r/report.md")).unwrap(), "# total 4", "replaced whole");
        assert_eq!(folders.list("out", "", None, 10).unwrap().len(), 1, "no temporary file left");
        folders.delete("out", "r/report.md").unwrap();
        folders.delete("out", "r/report.md").unwrap();
        assert!(!out.join("r/report.md").exists());

        // A copy by handle: whole, and only while the file still has the handle's hash.
        let Some(Value::Record(h)) = folders.handle("inbox", "2026/a.csv").unwrap() else { panic!() };
        let Some(Value::Text(hash)) = h.get("hash") else { panic!() };
        assert_eq!((h["size"].clone(), hash.as_str()), (Value::Number(8.0), blake3::hash(b"x,1\ny,2\n").to_hex().as_str()));
        assert_eq!(folders.handle("inbox", "none.csv").unwrap(), None);
        folders.copy("out", "copy.csv", "inbox", "2026/a.csv", hash).unwrap();
        assert_eq!(std::fs::read(out.join("copy.csv")).unwrap(), b"x,1\ny,2\n");
        std::fs::write(inbox.join("2026/a.csv"), "x,1\ny,3\n").unwrap();
        assert!(folders.copy("out", "late.csv", "inbox", "2026/a.csv", hash).unwrap_err().contains("changed since"));
        assert!(!out.join("late.csv").exists() && folders.list("out", "", None, 10).unwrap().len() == 1, "nothing left of it");
        let tail = folders.range("inbox", "2026/a.csv", Span::Lines { from: -1, limit: 1 }, MAX_FILE_BYTES, true).unwrap().unwrap();
        assert_eq!((tail.bytes.as_slice(), tail.start, tail.end), (&b"y,3\n"[..], 4, 8));
        assert!(folders.range("inbox", "2026/a.csv", Span::Slice { offset: 0, length: 8 }, 3, true).unwrap_err().why.contains("more than the 3"));
        folders.delete("out", "copy.csv").unwrap();

        let write = Value::Record(BTreeMap::from([("name".into(), Value::Text("a.md".into())), ("text".into(), Value::Text("hi".into()))]));
        let logged = loggable(&Capability::FileWrite("out".into()), &write);
        let Value::Record(l) = logged else { panic!() };
        assert_eq!((l.get("text"), l["size"].clone()), (None, Value::Number(2.0)), "the log keeps no text");
        for d in [data, inbox, out] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn a_deployment_sees_its_own_binding_of_a_name_and_no_one_else_does() {
        let (shared, own) = (temp("shared"), temp("own"));
        let file = std::env::temp_dir().join(format!("holon-folders-{}-{}.json", std::process::id(), rand::random::<u32>()));
        let all = Arc::new(Folders::open(file.to_str().unwrap(), &[]).unwrap());
        all.bind("inbox", shared.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap();
        all.bind("inbox", own.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Hash, None, Some("billing")).unwrap();
        assert!(all.bind("inbox", own.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, Some("../x")).is_err(), "a slug is a name");
        let (billing, other) = (Scoped::new(Arc::clone(&all), "billing"), Scoped::new(Arc::clone(&all), "other"));
        assert_eq!(billing.get("inbox").unwrap().path, HostPath::new(&own));
        assert_eq!(other.get("inbox").unwrap().path, HostPath::new(&shared), "the server's, for everyone else");
        billing.write("inbox", "a.txt", "mine").unwrap();
        assert!(other.write("inbox", "a.txt", "no").unwrap_err().contains("read-only"));
        assert_eq!(other.read("inbox", "a.txt", MAX_FILE_BYTES).unwrap(), None, "nor does it see billing's files");

        // Kept as the file was before (the server's at the top), a deployment's beside them.
        let on_disk: serde_json::Value = serde_json::from_str(&crate::at_rest::opened(&file, crate::at_rest::role::FOLDERS)).unwrap();
        assert!(on_disk["inbox"]["path"].is_string() && on_disk["@deployments"]["billing"]["inbox"]["path"].is_string(), "{on_disk}");
        let again = Folders::open(file.to_str().unwrap(), &[]).unwrap();
        assert_eq!(again.all(), all.all());

        assert!(all.unbind("inbox", Some("billing")).unwrap());
        assert!(!all.unbind("inbox", Some("billing")).unwrap());
        assert_eq!(billing.get("inbox").unwrap().path, HostPath::new(&shared), "unbound: the server's again");
        assert!(all.all().deployments.is_empty());
        let only_billing = Arc::new(Folders::memory());
        only_billing.bind("logs", own.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, Some("billing")).unwrap();
        assert!(Scoped::new(only_billing, "other").read("logs", "a.txt", 10).unwrap_err().why.contains("--for other"));
        for d in [shared, own] {
            let _ = std::fs::remove_dir_all(d);
        }
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn commits_lock_the_files_they_touch_and_a_listing_its_folder() {
        let dir = temp("commit-locks");
        let folders = Scoped::memory();
        for name in ["inbox", "alias"] {
            folders.all.bind(name, dir.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, None, None).unwrap();
        }
        let asked = |folder: &str, key: &str, file: &str| collections::Read {
            path: vec![],
            request: Value::Record(BTreeMap::from([("folder".to_string(), Value::Text(folder.into())), (key.to_string(), Value::Text(file.into()))])),
            answer: None,
            file: None,
            failed: None,
        };
        let write = |folder: &str, file: &str| {
            let payload = Value::Record(BTreeMap::from([("name".to_string(), Value::Text(file.into())), ("text".to_string(), Value::Text("x".into()))]));
            (Capability::FileWrite(folder.into()), payload)
        };
        let take = |reads: &[collections::Read], performed: &[(Capability, Value)]| {
            // not a bound: the locks' own deadline, under test (what is free is taken at once, what is held is refused at it)
            folders.all.locks.take(folders.commit_locks(reads, performed), std::time::Instant::now() + Duration::from_millis(30))
        };
        let read_b = take(&[asked("inbox", "read", "b.txt")], &[]).unwrap();
        let write_a = take(&[], &[write("alias", "a.txt")]).expect("a write of a.txt doesn't wait for a read of b.txt");
        assert!(take(&[], &[write("alias", "B.TXT")]).unwrap_err().contains("\"B.TXT\""), "one file by two folder names, in any case");
        assert!(take(&[asked("inbox", "list", "")], &[]).unwrap_err().contains("the folder \"inbox\""), "a listing waits for a writer in its folder");
        drop(write_a);
        assert!(take(&[asked("inbox", "list", "")], &[]).is_ok(), "and shares it with readers");
        drop(read_b);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_link_out_of_the_folder_is_never_followed() {
        let inbox = temp("links");
        let outside = temp("outside");
        std::fs::write(outside.join("secret.txt"), "s").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, inbox.join("out")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, inbox.join("out")).is_ok();
        if linked {
            let folders = Scoped::memory();
            folders.all.bind("inbox", inbox.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, None, None).unwrap();
            assert!(folders.read("inbox", "out/secret.txt", MAX_FILE_BYTES).unwrap_err().why.contains("outside"));
            assert!(folders.write("inbox", "out/x.txt", "x").unwrap_err().contains("outside"));
            assert!(folders.list("inbox", "", None, 10).unwrap().is_empty(), "a listing doesn't follow the link");
        }
        let _ = std::fs::remove_dir_all(inbox);
        let _ = std::fs::remove_dir_all(outside);
    }

    /// A write through a link out of its folder makes nothing outside on its way (its folders
    /// are made only once the one above is checked); and on Linux a link inside a folder isn't
    /// followed, even to inside it.
    #[cfg(unix)]
    #[test]
    fn a_write_through_a_link_makes_nothing_outside_and_links_arent_followed() {
        let inbox = temp("links-made");
        let outside = temp("outside-made");
        std::os::unix::fs::symlink(&outside, inbox.join("out")).unwrap();
        let folders = Scoped::memory();
        folders.all.bind("inbox", inbox.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, None, None).unwrap();
        assert!(folders.write("inbox", "out/new/deeper/x.txt", "x").unwrap_err().contains("outside"));
        assert!(!outside.join("new").exists(), "no folder made outside on the way");
        // A link to a folder inside it, and one to a file inside it.
        std::fs::create_dir_all(inbox.join("real")).unwrap();
        std::fs::write(inbox.join("real/a.txt"), "a").unwrap();
        std::os::unix::fs::symlink(inbox.join("real"), inbox.join("alias")).unwrap();
        std::os::unix::fs::symlink(inbox.join("real/a.txt"), inbox.join("a-link.txt")).unwrap();
        assert_eq!(folders.read("inbox", "real/a.txt", MAX_FILE_BYTES).unwrap().as_deref(), Some(&b"a"[..]), "the file itself reads");
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            assert!(folders.read("inbox", "alias/a.txt", MAX_FILE_BYTES).unwrap_err().why.contains("link"), "a link on the way, though inside");
            assert!(folders.read("inbox", "a-link.txt", MAX_FILE_BYTES).unwrap_err().why.contains("link"), "a link as the file, though inside");
            assert!(folders.write("inbox", "a-link.txt", "b").unwrap_err().contains("link"), "nor written through");
            assert_eq!(std::fs::read_to_string(inbox.join("real/a.txt")).unwrap(), "a");
        }
        let _ = std::fs::remove_dir_all(inbox);
        let _ = std::fs::remove_dir_all(outside);
    }

    /// On Linux a write checked and made ready lands in the folder it was checked in, even if a
    /// folder on its way is swapped for a link out of it before it lands: it goes through that
    /// folder as opened, not by its names again.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_folder_swapped_for_a_link_after_the_check_leads_nowhere() {
        let inbox = temp("swapped");
        let outside = temp("outside-swapped");
        std::fs::create_dir_all(inbox.join("sub")).unwrap();
        let folders = Scoped::memory();
        folders.all.bind("inbox", inbox.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, None, None).unwrap();
        let ready = folders.ready_write("inbox", "sub/x.txt", b"mine", false).unwrap();
        // Between the check and the landing, someone with a hand in the folder moves sub away
        // and puts a link to outside in its place.
        std::fs::rename(inbox.join("sub"), inbox.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, inbox.join("sub")).unwrap();
        ready.land(&folders).unwrap();
        assert!(!outside.join("x.txt").exists(), "nothing written outside");
        assert_eq!(std::fs::read_to_string(inbox.join("moved/x.txt")).unwrap(), "mine", "landed in the folder it was checked in");
        // A read the same way: checked, then the folder swapped, then opened.
        std::fs::write(outside.join("secret.txt"), "s").unwrap();
        std::fs::write(inbox.join("moved/secret.txt"), "own").unwrap();
        let placed = existing(&inbox, "moved/secret.txt").unwrap().unwrap();
        std::fs::rename(inbox.join("moved"), inbox.join("moved-again")).unwrap();
        std::os::unix::fs::symlink(&outside, inbox.join("moved")).unwrap();
        assert_eq!(std::fs::read_to_string(&placed.path).unwrap(), "own", "read in the folder it was checked in");
        let _ = std::fs::remove_dir_all(inbox);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn keep_is_bytes_hash_or_bytes_for_a_while() {
        let keep = |s: &str| Keep::try_from(s.to_string());
        assert_eq!(keep("bytes"), Ok(Keep::Bytes));
        assert_eq!(keep("hash"), Ok(Keep::Hash));
        assert_eq!(keep("bytes for 30d"), Ok(Keep::BytesFor(30 * 86_400)));
        assert_eq!(keep("12h"), Ok(Keep::BytesFor(12 * 3600)), "the short form --keep takes");
        for bad in ["bytes for", "bytes for 0d", "30", "30w", "bytes for -1d", "forever"] {
            assert!(keep(bad).is_err(), "{bad}");
        }
        for k in [Keep::Bytes, Keep::Hash, Keep::BytesFor(86_400 * 7), Keep::BytesFor(5400), Keep::BytesFor(45)] {
            let text = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<Keep>(&text).unwrap(), k, "{text}");
        }
        assert_eq!(String::from(Keep::BytesFor(5400)), "bytes for 90m");
        assert_eq!((Keep::Bytes.window_ms(), Keep::Hash.window_ms(), Keep::BytesFor(2).window_ms()), (None, Some(0), Some(2000)));
        assert_eq!((size_text(512), size_text(64 * 1024), size_text(10 << 20), size_text(1536 << 10)), ("512 bytes".into(), "64 KiB".into(), "10 MiB".into(), "1.5 MiB".into()));
        // A folders file from before windows and caps reads as it did.
        let old: Folder = serde_json::from_str(r#"{"path": "/srv/x", "access": "read", "keep": "bytes"}"#).unwrap();
        assert_eq!((old.keep, old.cap), (Keep::Bytes, None));
    }

    #[test]
    fn a_capped_folder_takes_a_write_or_a_copy_only_while_it_fits() {
        let (logs, archive) = (temp("cap-logs"), temp("cap-archive"));
        std::fs::write(logs.join("app.log"), "x".repeat(600)).unwrap();
        let folders = Scoped::memory();
        folders.all.bind("logs", logs.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap();
        folders.all.bind("archive", archive.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, Some(1000), None).unwrap();
        let hash = blake3::hash("x".repeat(600).as_bytes()).to_hex().to_string();
        folders.copy("archive", "a.log", "logs", "app.log", &hash).unwrap();
        let full = folders.copy("archive", "b.log", "logs", "app.log", &hash).unwrap_err();
        assert!(full.contains("capped at 1000 bytes") && full.contains("it holds 600 bytes"), "{full}");
        assert!(!archive.join("b.log").exists());
        folders.write("archive", "a.log", &"y".repeat(1000)).unwrap();
        assert!(folders.write("archive", "a.log", &"y".repeat(1001)).unwrap_err().contains("capped"), "replacing a file counts only the new one");
        folders.write("archive", "notes/n.txt", "").unwrap();
        assert!(folders.write("archive", "notes/m.txt", "z").unwrap_err().contains("capped"), "files in folders under it count too");
        for d in [logs, archive] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn a_create_only_write_or_copy_never_replaces_a_file() {
        let (logs, out) = (temp("create-logs"), temp("create-out"));
        std::fs::write(logs.join("app.log"), "abc").unwrap();
        let folders = Scoped::memory();
        folders.all.bind("logs", logs.to_str().unwrap(), FolderAccess::Read, Keep::Bytes, None, None).unwrap();
        folders.all.bind("out", out.to_str().unwrap(), FolderAccess::ReadWrite, Keep::Bytes, None, None).unwrap();
        folders.create("out", "2026/a.json", "first").unwrap();
        let again = folders.create("out", "2026/a.json", "second").unwrap_err();
        assert!(again.contains("out/2026/a.json not written") && again.contains("create-only"), "{again}");
        assert_eq!(std::fs::read_to_string(out.join("2026/a.json")).unwrap(), "first", "the first stays");
        let hash = blake3::hash(b"abc").to_hex().to_string();
        folders.create_copy("out", "app.log", "logs", "app.log", &hash).unwrap();
        assert!(folders.create_copy("out", "app.log", "logs", "app.log", &hash).unwrap_err().contains("create-only"));
        folders.write("out", "app.log", "replaced").unwrap();
        assert_eq!(std::fs::read_to_string(out.join("app.log")).unwrap(), "replaced", "a plain write still replaces");
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert!(left.iter().all(|n| !n.starts_with(TMP_PREFIX)), "nothing left beside them: {left:?}");
        for d in [logs, out] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
