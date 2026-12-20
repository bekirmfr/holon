//! A deployment's collections (holon-host's `collection`): what a run reads, and what it writes.
//!
//! - **Where they live.** A collection's root hash is a cell of the deployment's state under a
//!   reserved key, `#collection:<name>` (core refuses state keys starting with `#`, so no flow can
//!   touch one). The trie's nodes and items are in the content store. So a collection is
//!   persisted, snapshotted with each session, part of a run's id (the state root), and in the
//!   log's state before, exactly like the rest of the state, at the cost of one small cell.
//! - **Reads** are answered on the spot from the collection as the run found it, only for
//!   collections the deployment was granted, and each read is kept (with its node's path): the log
//!   shows it, replay answers from it, and a run is checked against it before it commits.
//! - **Writes** (puts and deletes) are effects, applied to the live collection when the run
//!   commits, all of a run's together (`Writes`); a value carrying an effect or a secret is
//!   refused, as for a state write.

use holon_host::collection;

use crate::*;

/// The reserved state key holding collection `name`'s root.
pub(crate) fn cell_key(name: &str) -> String {
    format!("#collection:{name}")
}

/// The roots of the collections in `state`, by name.
pub(crate) fn roots(state: &State) -> BTreeMap<String, Hash> {
    state
        .iter()
        .filter_map(|(k, v)| {
            let name = k.strip_prefix("#collection:")?;
            let Value::Text(hex) = v else { return None };
            Some((name.to_string(), parse_hash(hex)?))
        })
        .collect()
}

/// The collections one run reads: their roots as it found them, the store, and which it may read.
pub(crate) struct Readable {
    pub(crate) store: SharedStore,
    pub(crate) roots: BTreeMap<String, Hash>,
    pub(crate) granted: BTreeSet<String>,
}

impl std::fmt::Debug for Readable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Readable").field("roots", &self.roots).field("granted", &self.granted).finish()
    }
}

/// One read a run made, by the node that made it, and what it got.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Read {
    pub(crate) path: Vec<u32>,
    pub(crate) request: Value,
    pub(crate) answer: Option<Value>,
    /// For a file read (folders.rs): its hash and size, and where its text is kept.
    pub(crate) file: Option<folders::Seen>,
    /// Where the host couldn't do it, why: the read failed (S2 step 4), and gave no answer.
    pub(crate) failed: Option<folders::ReadError>,
}

impl Read {
    /// What it came to: its answer, or the kind of what kept it from it.
    pub(crate) fn as_read(&self) -> Result<Option<Value>, &'static str> {
        match &self.failed {
            Some(f) => Err(f.kind),
            None => Ok(self.answer.clone()),
        }
    }

    /// Whether it is asked again as its run commits, to see it still comes to the same
    /// ([`as_read`](Self::as_read)): one that gave a value, and one that failed by what the data or
    /// the disk said (a query the database failed, a file that isn't text, the disk or the store
    /// failing). One that failed by what the run or the server decided (a grant, a binding, a
    /// name, a limit, the run's own count of reads) is decided again by them, not by the data:
    /// asked again it would fail again, or, under a limit the run had spent, answer what the run
    /// never saw. (Before S2 step 4 every failed read ran its run again, four times over.)
    pub(crate) fn rechecked(&self) -> bool {
        self.failed.as_ref().is_none_or(|f| matches!(f.kind, "query" | "not_text" | "io"))
    }

    /// Whether, asked again, it comes to what it came to: `now`, its answer now or the error it
    /// meets now, compared by kind. One not [`rechecked`](Self::rechecked) holds.
    pub(crate) fn same_now(&self, now: Result<Option<Value>, folders::ReadError>) -> bool {
        !self.rechecked() || now.map_err(|e| e.kind) == self.as_read()
    }
}

fn text<'v>(r: &'v BTreeMap<String, Value>, k: &str) -> Option<&'v str> {
    match r.get(k) {
        Some(Value::Text(t)) => Some(t),
        _ => None,
    }
}

impl Readable {
    /// The answer to `request` (`{collection, get}` or `{collection, list}`): absent for a missing
    /// item or a malformed request; an empty record for a listing of a collection that has no
    /// items yet. `Err`: a read it could not do (a collection not granted, a store that can't be
    /// read), which fails the read (S2 step 4).
    pub(crate) fn answer(&self, request: &Value) -> Result<Option<Value>, folders::ReadError> {
        let Value::Record(r) = request else { return Ok(None) };
        let Some(name) = text(r, "collection") else { return Ok(None) };
        if !self.granted.contains(name) {
            return Err(folders::ReadError::new("not_granted", format!("the collection {name:?} isn't granted to this deployment")));
        }
        if let Some(key) = text(r, "get") {
            let Some(root) = self.roots.get(name) else { return Ok(None) };
            return collection::get(&self.store, root, key).map_err(|e| folders::ReadError::new("io", format!("the collection {name:?} can't be read: {e:?}")));
        }
        let Some(Value::Record(list)) = r.get("list") else { return Ok(None) };
        let Some(root) = self.roots.get(name) else { return Ok(Some(Value::Record(BTreeMap::new()))) };
        let limit = match list.get("limit") {
            Some(Value::Number(n)) => *n as usize,
            _ => return Ok(None),
        };
        collection::list(&self.store, root, text(list, "prefix").unwrap_or(""), text(list, "after"), limit)
            .map(|items| Some(Value::Record(items.into_iter().collect())))
            .map_err(|e| folders::ReadError::new("io", format!("the collection {name:?} can't be listed: {e:?}")))
    }
}

/// A run's collection writes (puts and deletes), each applied in its order to its collection's
/// batch (holon-host's `collection::Batch`), worked out in memory and stored together as the run
/// commits: only the final tries' changed nodes, and the items they hold. The roots are those
/// applying them one by one gives. It holds the items by reference, from the run's `performed`.
#[derive(Default)]
pub(crate) struct Writes<'v> {
    batches: BTreeMap<String, collection::Batch<'v>>,
}

impl<'v> Writes<'v> {
    /// Apply a performed `CollectionWrite(name)` (a put's `{key, value}`, or a delete's key) to the
    /// collection `name`, whose root `state` holds (as the run found it). Refuses (and reports) a
    /// value that isn't storable data, the collection then as it was.
    pub(crate) fn apply(&mut self, state: &State, store: &SharedStore, name: &str, payload: &'v Value) -> Result<(), String> {
        let batch = match self.batches.entry(name.to_string()) {
            std::collections::btree_map::Entry::Occupied(b) => b.into_mut(),
            std::collections::btree_map::Entry::Vacant(at) => {
                let root = match state.get(&cell_key(name)) {
                    Some(Value::Text(hex)) => Some(parse_hash(hex).ok_or("its root isn't a hash")?),
                    _ => None,
                };
                at.insert(collection::Batch::new(root))
            }
        };
        match payload {
            Value::Record(item) => {
                let (Some(Value::Text(key)), Some(value)) = (item.get("key"), item.get("value")) else {
                    return Err("a put needs a key and a value".into());
                };
                if !is_storable(value) {
                    return Err(format!("refused to store an effect request under {key:?}"));
                }
                batch.put(store, key, value)
            }
            Value::Text(key) => batch.delete(store, key),
            _ => return Err("not a put or a delete".into()),
        }
        .map_err(|e| format!("{e:?}"))
    }

    /// Store each collection's changed nodes and set its root in `state`: what couldn't be, by
    /// collection.
    pub(crate) fn store(self, state: &mut State, store: &mut SharedStore) -> Vec<(String, String)> {
        let mut failed = Vec::new();
        for (name, batch) in self.batches {
            let stored = batch.stored(store).map_err(|e| format!("{e:?}")).and_then(|root| state.insert(cell_key(&name), Value::Text(to_hex(&root))).map_err(|e| format!("{e:?}")));
            if let Err(e) = stored {
                failed.push((name, e));
            }
        }
        failed
    }
}

/// One write applied and stored on its own (a test's).
#[cfg(test)]
pub(crate) fn apply(state: &mut State, store: &mut SharedStore, name: &str, payload: &Value) -> Result<(), String> {
    let mut writes = Writes::default();
    writes.apply(state, store, name, payload)?;
    writes.store(state, store).into_iter().next().map_or(Ok(()), |(_, e)| Err(e))
}

/// `GET /deployments/<slug>/collections/<name>`: a collection's items, for the editor's Flow state
/// pane. `?key=` gets one item; otherwise a page in key order (`prefix`, `after`, `limit`: 50 by
/// default, at most 1000) with `next`, the key to continue after when there may be more. `?root=`
/// reads the collection as it was at that root (as a logged run found it), and is accepted only
/// when it is the live root or one this deployment's log shows: a view of its own history, not a
/// way to read anything stored. Values are redacted like the rest of the control plane.
pub(crate) fn handle_get_collection(state: &AppState, slug: &str, name: &str, request: &Request) -> Response {
    let cell = cell_key(name);
    let asked = request.get_param("root");
    let (root, redactor, check) = {
        let table = state.deployments.lock().unwrap();
        let Some(dep) = table.get(slug) else { return err(404, format!("no deployment {slug:?}")) };
        let live = dep.state.as_ref().and_then(|s| match s.state.lock().unwrap().get(&cell) {
            Some(Value::Text(hex)) => parse_hash(hex),
            _ => None,
        });
        // A root that isn't the live one is looked for in the log, with the table let go.
        let (root, check) = match &asked {
            None => match live {
                Some(r) => (r, None),
                None => return err(404, format!("{slug:?} has no collection {name:?} yet")),
            },
            Some(hex) => {
                let Some(r) = parse_hash(hex) else { return err(400, "root is not a 64-char hex hash") };
                (r, (live != Some(r)).then(|| (Arc::clone(&dep.log), hex.clone())))
            }
        };
        (root, Redactor::of(&dep.secrets), check)
    };
    if let Some((log, hex)) = check {
        match log.shows(&cell, &hex) {
            Ok(true) => {}
            Ok(false) => return err(404, format!("{name:?} was never at that root in {slug:?}'s log")),
            // Never "never there": what it can't read may hold it.
            Err(_) => return err(500, crate::recorder::runs_unread(slug)),
        }
    }
    let item = |(k, v): (String, Value)| serde_json::json!([k, SValue::from_core(&v)]);
    let mut reply = if let Some(key) = request.get_param("key") {
        match collection::get(&state.store, &root, &key) {
            Ok(v) => serde_json::json!({ "root": to_hex(&root), "items": v.map(|v| item((key, v))).into_iter().collect::<Vec<_>>() }),
            Err(e) => return err(500, format!("{e:?}")),
        }
    } else {
        let limit = request.get_param("limit").and_then(|l| l.parse().ok()).unwrap_or(50usize).clamp(1, 1000);
        let prefix = request.get_param("prefix").unwrap_or_default();
        let after = request.get_param("after");
        match collection::list(&state.store, &root, &prefix, after.as_deref(), limit) {
            Ok(items) => {
                let next = (items.len() == limit).then(|| items.last().map(|(k, _)| k.clone())).flatten();
                serde_json::json!({ "root": to_hex(&root), "items": items.into_iter().map(item).collect::<Vec<_>>(), "next": next })
            }
            Err(e) => return err(500, format!("{e:?}")),
        }
    };
    redactor.json(&mut reply);
    Response::json(&reply)
}
