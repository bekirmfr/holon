//! Deployments: deploy, list, state, history, delete, `/trigger`, run / pause / stop and sessions,
//! the flow log and the canvas a deployment came from.

use crate::*;
use crate::access::Caller;
use crate::can::{can, Action, Resource};

/// Whether a unit's derived capabilities include either state axis — the gate for whether a
/// deployment gets its own `state` slot at all. Takes the iterator `Capabilities::iter()`
/// already gives, rather than the `Capabilities` type itself, so this needs no new import.
pub(crate) fn derives_state(mut caps: impl Iterator<Item = Capability>) -> bool {
    caps.any(|c| {
        // A folder's or a database's reads are checked, and its writes committed, as a collection's are.
        matches!(
            c,
            Capability::StateRead(_)
                | Capability::StateWrite(_)
                | Capability::CollectionRead(_)
                | Capability::CollectionWrite(_)
                | Capability::FileRead(_)
                | Capability::FileWrite(_)
                | Capability::DbRead(_)
                | Capability::DbWrite(_)
        )
    })
}

/// What a deployment shows as its triggers: a server's port, its clocks (`every 2s`), its file,
/// mail, feed and queue handlers (`on file inbox`, `on mail remit`, `on feed prices`, `on queue
/// payouts`) and its actions (`action reset`), or plain
/// `Ingress` for a unit that takes requests some other way, plus `Clock` for a flow on an
/// interval (`clock` is false for a server, whose clocks are its own). Deploy and reload both
/// derive it here.
/// Why a version with routes (or a websocket) is refused when neither its deployment nor its flow
/// gives a port: one its text compiled from always gives one (a flow line's `deployment: { port }`).
pub(crate) const NO_PORT: &str = "its routes have no port: its flow line gives them one, deployment: { port: 8080 }";

/// Which of `holding` (each deployment and its port, by its name) other than `slug` holds `port`:
/// a port is one deployment's, a held one's too. The one check of it, asked on every way a
/// deployment takes a port, under the lock that change holds: a first deploy, a version (one that
/// takes routes on among them), a restore, all in [`deploy`]; and a start, which answers on it once
/// (`listeners::sync_listeners`).
pub(crate) fn port_holder<'a>(holding: impl IntoIterator<Item = (&'a str, Option<u16>)>, slug: &str, port: Option<u16>) -> Option<&'a str> {
    let port = port?;
    holding.into_iter().find(|(other, held)| *other != slug && *held == Some(port)).map(|(other, _)| other)
}

/// Why `port` isn't `slug`'s to take: `other` holds it.
pub(crate) fn port_taken(port: u16, other: &str) -> String {
    format!("port {port} is already served by deployment {other:?}")
}

/// Why `port` can't be opened, the cause in plain words, then what to do (the owner's sentence):
/// the system's own words only for a cause it can't name.
pub(crate) fn port_cant_open(port: u16, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("port {port} is in use by another program on this machine: choose another port, or stop that program"),
        std::io::ErrorKind::PermissionDenied => format!("this server isn't allowed to open port {port} (the system keeps it): choose another port"),
        _ => format!("port {port} can't be opened ({e}): choose another port"),
    }
}

/// The port a deploy or a settings change takes, tried where this server listens (`--data-host`,
/// as `dataplane::start_listener` binds): `None` where there is nothing to try (no port, one its
/// listener is on already, or a server that doesn't listen: the tests'), else the socket, which
/// the listener is then started on (`AppState::bound`), or why it can't be opened. A port that
/// can't be used is refused, whoever holds it: another deployment (`port_holder`), or another
/// program.
fn port_tried(state: &AppState, slug: &str, port: Option<u16>) -> Result<Option<(u16, std::net::TcpListener)>, String> {
    let (Some(listeners), Some(port)) = (&state.listeners, port) else { return Ok(None) };
    if listeners.lock().unwrap().get(slug).is_some_and(|(on, _)| *on == port) {
        return Ok(None);
    }
    std::net::TcpListener::bind((state.data_limits.host, port)).map(|s| Some((port, s))).map_err(|e| port_cant_open(port, &e))
}

/// Why `slug`, loaded with routes, answers on none: its record keeps no port (one written by a
/// Holon from before a deployment kept its port). Its `listen_error`, whole: the flow, the plain
/// cause, then what to do; every place that shows a deployment shows it as it is.
pub(crate) fn no_port_kept(slug: &str) -> String {
    format!("{slug} was deployed by an older Holon, which kept no port for it, so its routes answer nothing: give it one with holon settings {slug} --port N, or in its Settings, or deploy it again to take its flow's default")
}

/// Why `slug` answers on no port though it has one (`why`: another deployment holds it, or the
/// system refused it), and what to do. Its `listen_error`, whole, as every place shows it: no
/// place adds a cause of its own.
pub(crate) fn not_listening(slug: &str, why: &str) -> String {
    format!("{why}: give {slug} another port with holon settings {slug} --port N, or in its Settings, or free that one")
}

/// Why a port can't be given: 0 is none.
pub(crate) const PORT_ZERO: &str = "port 0 is no port: give one from 1 to 65535";

/// Why `slug` can't be given a port: its version has no routes to answer on it.
fn no_routes(slug: &str) -> String {
    format!("{slug:?} has no routes: it answers on no port")
}

/// The port a version `server` answers on, deployed over a deployment holding `kept`: the
/// deployment's, never its unit's (`Deployment::port`); a first deploy, or the first version with
/// routes, takes its flow's default (its block's `port`).
pub(crate) fn port_for(kept: Option<u16>, server: &Server) -> Option<u16> {
    kept.or_else(|| crate::floors::block(Some(server)).and_then(|d| d.port()).and_then(|p| u16::try_from(p).ok()).filter(|&p| p >= 1))
}

pub(crate) fn trigger_labels(s: &Server) -> Vec<String> {
    let mut triggers = Vec::new();
    triggers.extend(s.port.map(|port| format!("Http :{port}")));
    triggers.extend(s.clocks.iter().map(|c| c.label.clone()));
    triggers.extend(s.files.iter().map(|f| f.label.clone()));
    triggers.extend(s.mails.iter().map(|m| m.label.clone()));
    triggers.extend(s.feeds.iter().map(|f| f.label.clone()));
    triggers.extend(s.queues.iter().map(|q| q.label.clone()));
    triggers.extend(s.websockets.iter().flat_map(|w| w.blocks().map(|b| b.label.clone())));
    triggers.extend(s.actions.iter().map(|a| a.label.clone()));
    triggers
}

/// What a deploy of a unit nothing would start says.
pub(crate) const STARTS_NOTHING: &str =
    "nothing would start a run: it has no route, websocket, clock, file, mail, feed or queue handler or action (an action runs by hand: `export const run = action((input) => { … })`)";

pub(crate) fn is_valid_slug(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The longest a new deployment's slug may be: it names its files (`<slug>.jsonl`,
/// `<slug>.events.jsonl`, its state head, its backups' folder), and a path has a limit.
pub(crate) const MAX_SLUG: usize = 64;

/// Why a deployment can't be made under `slug`, which none in `deployed` has yet: nothing, or
/// what to answer. A slug names files, and on Windows and on macOS as it comes two names that
/// differ only by case are one file: `pay` and `Pay` shared a log and a state head, so after a
/// restart one read the other's state, and removing one removed the other's log. On Windows a
/// device's name (`nul`, `con`, `com1`) is no file at all. One already deployed is never refused
/// here: its next version deploys under the name it has.
pub(crate) fn new_slug_refusal<'a>(deployed: impl Iterator<Item = &'a String>, slug: &str) -> Option<(u16, String)> {
    const DEVICES: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6",
        "lpt7", "lpt8", "lpt9",
    ];
    let mut alike = None;
    for other in deployed {
        if other == slug {
            return None;
        }
        if other.eq_ignore_ascii_case(slug) {
            alike = Some(other);
        }
    }
    if let Some(other) = alike {
        return Some((409, format!("deployment {other:?} is there already, and {slug:?} differs from it only by case: their files would be the same ones where a file's name doesn't tell case apart")));
    }
    if slug.len() > MAX_SLUG {
        return Some((400, format!("a slug is at most {MAX_SLUG} characters: it names the deployment's files")));
    }
    if DEVICES.iter().any(|d| d.eq_ignore_ascii_case(slug)) {
        return Some((400, format!("{slug:?} is a device's name on Windows, where no file can have it: a slug names the deployment's files")));
    }
    None
}

/// What the slug's deployment holds now, if it is deployed: what a deploy is worked out against,
/// read before the lock that puts the version in, and asked again under it ([`Previous::still`]).
#[derive(Default)]
struct Previous {
    grant: Option<Grant>,
    /// How many versions it has: a deploy or a restore adds one.
    versions: usize,
    /// Whether a person let an agent's versions deploy without them, and turned proposing off.
    agents_deploy_at_once: bool,
    agents_propose_off: bool,
    unit: Option<Hash>,
    browsers: Vec<String>,
    /// The keys its server taints.
    taint: Vec<String>,
    /// The keys its server never keeps.
    never_keep: Vec<String>,
    /// Its server's handlers, by label: each one's unit.
    handlers: BTreeMap<String, Hash>,
    /// And each one's log level, as its code says it.
    logs: BTreeMap<String, holon_core::LogLevel>,
    /// Its port, the deployment's (`Deployment::port`), kept by every version.
    port: Option<u16>,
    /// The port its routes answer on now: none while its version has none.
    served: Option<u16>,
    /// What was asked for it beyond its graph (`Deployment::asked`): what a deploy that doesn't
    /// say it keeps.
    asked: Requirements,
    /// The saved flows its version places.
    uses: Option<Vec<HolonUse>>,
}

fn previous_of(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Previous {
    match deployments.lock().unwrap().get(slug) {
        Some(d) => Previous {
            grant: Some(d.grant.clone()),
            versions: d.versions.len(),
            agents_deploy_at_once: d.agents_deploy_at_once,
            agents_propose_off: d.agents_propose_off,
            unit: Some(d.unit),
            browsers: d.browsers.clone(),
            taint: d.server.as_ref().map(|s| s.taint.clone()).unwrap_or_default(),
            never_keep: d.server.as_ref().map(|s| s.never_keep.clone()).unwrap_or_default(),
            handlers: d.server.iter().flat_map(|s| s.handlers()).map(|(label, _, h)| (label, h)).collect(),
            logs: d.server.iter().flat_map(|s| s.handlers()).map(|(label, log, _)| (label, log)).collect(),
            port: d.port,
            served: d.server.as_ref().and_then(|s| s.port),
            asked: d.asked.clone(),
            uses: d.uses.clone(),
        },
        None => Previous::default(),
    }
}

impl Previous {
    /// Whether `now`, the slug's deployment under the lock that puts a version in, is still the one
    /// this was read from: its grant (a revoke, a limit lowered), its versions and its settings as
    /// they were. A deploy worked out from a copy a person changed meanwhile would undo the change
    /// with the grant it builds (R25): it is worked out again instead.
    fn still(&self, now: Option<&Deployment>) -> bool {
        match now {
            None => self.unit.is_none(),
            Some(d) => {
                self.unit == Some(d.unit)
                    && self.versions == d.versions.len()
                    && self.grant.as_ref() == Some(&d.grant)
                    && (self.agents_deploy_at_once, self.agents_propose_off) == (d.agents_deploy_at_once, d.agents_propose_off)
                    && (&self.asked, &self.browsers) == (&d.asked, &d.browsers)
                    && self.port == d.port
            }
        }
    }

    /// What a deploy of `body` asks beyond its unit, the web pages it answers and the saved flows
    /// it places: `body`'s where it says them, else as the deployment has them (a first deploy:
    /// none). The deployment's values, so a deploy that doesn't say them (the terminal's,
    /// `holon deploy`'s, an agent's, a restore) never takes back what someone set
    /// (docs/L4s/one-deploy-plan.md, D2).
    fn asked_by(&self, body: &DeployRequestBody) -> (Requirements, Vec<String>, Option<Vec<HolonUse>>) {
        (
            body.requirements.clone().unwrap_or_else(|| self.asked.clone()),
            body.browsers.clone().unwrap_or_else(|| self.browsers.clone()),
            body.uses.clone().or_else(|| self.uses.clone()),
        )
    }
}

/// Where a deploy's `asked` came from, for what it says of one that doesn't fit the version: the
/// deploy's own, or the deployment's settings, kept.
fn whose(body: &DeployRequestBody) -> &'static str {
    if body.requirements.is_some() { "" } else { " (as this deployment's settings say)" }
}

/// A held deploy's two ends: it says it is there, then waits to be let go.
#[cfg(test)]
pub(crate) type Hold = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

/// A test's holds, each on a step for a slug ([`hold_here`]): `"deploy"`, a deploy between working
/// out what it needs and putting it in (tests/meanwhile.rs); `"forget"`, a forget of its keys
/// between asking whether it is deployed and forgetting them; `"remove"`, a removal between taking
/// it out of the table and deleting its files (tests/slug_meanwhile.rs); `"head"`, a state head's
/// write, between syncing its values and writing its file (claims.rs; the slug is the file's name).
#[cfg(test)]
pub(crate) static HELD: std::sync::LazyLock<Mutex<BTreeMap<(&'static str, String), Hold>>> = std::sync::LazyLock::new(Default::default);

/// Step `at` of `slug`, held if a test holds it ([`HELD`]): it says it is there, then waits to be
/// let go (ten seconds at most).
#[cfg(test)]
pub(crate) fn hold_here(at: &'static str, slug: &str) {
    let held = HELD.lock().unwrap().remove(&(at, slug.to_string()));
    if let Some((there, go)) = held {
        let _ = there.send(());
        let _ = go.recv_timeout(std::time::Duration::from_secs(10));
    }
}

/// The origins `browsers` answers pages from that the slug's deployment doesn't yet, as items a
/// person approves for an agent (`Browser("https://app.example")`): a page from there, in its
/// visitor's browser, then reads what the flow answers.
fn browsers_added(browsers: &[String], previous: &[String]) -> Vec<String> {
    browsers.iter().filter(|o| !previous.iter().any(|p| p == "*" || p == *o)).map(|o| format!("Browser({o:?})")).collect()
}

/// The keys the slug's deployment taints that `taint`, a version's, doesn't, as items a person
/// approves for an agent (`Untaint("number")`): its runs' values under them are recorded from then
/// on, which an agent that reads the log would see. One it never keeps now is kept out more
/// strictly, which asks nothing.
fn untainted(taint: &[String], never_keep: &[String], previous: &[String]) -> Vec<String> {
    previous.iter().filter(|k| !taint.contains(k) && !never_keep.contains(k)).map(|k| format!("Untaint({k:?})")).collect()
}

/// The keys the slug's deployment never keeps that `never_keep`, a version's, doesn't, as items a
/// person approves for an agent (`KeepAgain("cvc")`): its runs' values under them may be kept and
/// recorded from then on (tainted only, a short one is recorded as it is), which an agent that
/// reads the log would see.
fn kept_again(never_keep: &[String], previous: &[String]) -> Vec<String> {
    previous.iter().filter(|k| !never_keep.contains(k)).map(|k| format!("KeepAgain({k:?})")).collect()
}

/// What deploying `unit` needs a person to approve (what policy and the previous grant don't
/// cover), and what it deploys without: an agent's new code never inherits the secrets a person
/// let the old code read, because a secret goes only to code a person has looked at (redaction
/// catches a secret's literal value only, so code that encodes it first would hand the agent the
/// value). When an agent changes the code, a secret it can run without is withheld from the grant,
/// offered back to a person, and one it needs waits for a person's approval. Nor does an unrecorded
/// handler whose code it changed stay unrecorded: a person let that code's runs out of the log, not
/// what an agent put in its place, so it is withheld too, and its runs logged until a person grants
/// it back (an agent's later versions keep it withheld). Nor does it send out of the flow, through
/// code it changed, what a person let the old code send ([`resent`]): what policy doesn't grant
/// without asking waits for a person. `proposes`: whoever deploys doesn't approve what a deploy
/// needs (can.rs), as an agent doesn't.
#[allow(clippy::too_many_arguments)]
fn approval_needed(
    policy: &Policy,
    manifest: &Manifest,
    previous: &Previous,
    server: Option<&Server>,
    slug: &str,
    unit: Hash,
    resolver: &impl holon_core::Resolver,
    proposes: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut needed = policy.needs_approval(manifest, previous.grant.as_ref());
    let mut withheld = BTreeSet::new();
    if proposes && previous.unit != Some(unit) {
        let items = manifest.items();
        if let Some(server) = server {
            needed.extend(resent(server, previous, slug, &items, resolver).into_iter().filter(|item| !policy.is_auto(item)));
        }
        for item in items.iter().filter(|item| item.starts_with("SecretRead(")).cloned() {
            if manifest.is_optional(&item) {
                needed.remove(&item);
                withheld.insert(item);
            } else {
                needed.insert(item);
            }
        }
        let (granted, revoked) = previous.grant.as_ref().map(|g| (&g.items, &g.revoked)).unzip();
        for (label, _, h) in server.iter().flat_map(|s| s.handlers()) {
            let item = format!("Unrecorded({label:?})");
            let changed = previous.handlers.get(&label) != Some(&h);
            let held = |set: Option<&BTreeSet<String>>| set.is_some_and(|s| s.contains(&item));
            if items.contains(&item) && (changed && held(granted) || held(revoked)) {
                needed.remove(&item);
                withheld.insert(item);
            }
        }
    }
    (needed, withheld)
}

/// What a version sends out of the flow through code an agent changed (the launch review's H9): a
/// person let the old code send there, not what an agent put in its place, as a secret goes only
/// to code a person has looked at. The handlers whose code changed, and those fed by one, through
/// what one writes and the other reads (a key, a collection, a table, a folder), by starting one
/// of its own actions, by a message on a queue it handles, or a file in a folder it watches: each
/// item through which one sends out of the flow (a host, a mail, a channel, a queue, another flow,
/// a process, a folder or a table others read), and, for a route or a websocket among them that
/// reads what the host binds (a database's tables, a folder's files), the item it answers its
/// callers through. What a route answers from the flow's own state is the flow's: an agent bound
/// to it reads that state anyway. Of `items`, the version's; all that send or answer when a
/// handler doesn't resolve.
fn resent(server: &Server, previous: &Previous, slug: &str, items: &BTreeSet<String>, resolver: &impl holon_core::Resolver) -> BTreeSet<String> {
    const SENDS: [&str; 10] = ["NetworkEgress", "HttpRequest(", "RunsAction(", "FileWrite(", "ChannelSend(", "MailSend(", "QueueSend(", "FileServe(", "Spawn", "DbWrite("];
    const BOUND: [&str; 2] = ["DbRead(", "FileRead("];
    const FEEDS: [(&str, &str); 5] = [("StateWrite", "StateRead"), ("CollectionWrite", "CollectionRead"), ("DbWrite", "DbRead"), ("FileWrite", "FileRead"), ("FileWrite", "FileServe")];
    // What core names a key it can't tell (holon_core's SATURATED_STATE_KEY): any key.
    const ANY: &str = "<unknown>";
    let own = format!("RunsAction(\"{slug}/");
    let sends = |item: &str| SENDS.iter().any(|s| item.starts_with(s)) && !item.starts_with(&own);
    let arg = |item: &str, kind: &str| -> Option<String> { item.strip_prefix(kind)?.strip_prefix("(\"")?.strip_suffix("\")").map(String::from) };
    let feeds = |write: &str, read: &str| FEEDS.iter().any(|(w, r)| matches!((arg(write, w), arg(read, r)), (Some(a), Some(b)) if a == b || a == ANY || b == ANY));
    // What starts the handler `label` from another one's code.
    let starts = |label: &str, item: &str| {
        server.actions.iter().any(|a| a.label == label && item == format!("RunsAction({:?})", format!("{slug}/{}", a.name)))
            || server.queues.iter().any(|q| q.label == label && item == format!("QueueSend({:?})", q.queue))
            || server.files.iter().any(|f| f.label == label && item == format!("FileWrite({:?})", f.trigger.folder))
    };
    let answers = |label: &str| {
        let route = server.routes.iter().any(|r| format!("{} {}", r.method, r.path) == label).then(|| "NetworkIngress".to_string());
        route.or_else(|| server.websockets.iter().find(|w| w.blocks().any(|b| b.label == label)).map(|w| format!("WebSocket({:?})", w.path)))
    };
    // Each handler: its label, what its code may touch, and whether it is changed or fed.
    let mut handlers: Vec<(String, BTreeSet<String>, bool)> = vec![];
    for (label, _, h) in server.handlers() {
        let Some(code) = resolver.resolve(&h) else {
            return items.iter().filter(|i| sends(i) || *i == "NetworkIngress" || i.starts_with("WebSocket(")).cloned().collect();
        };
        let caps = holon_core::capabilities(code, resolver).iter().map(|c| holon_core::consent_name(&c)).collect();
        let changed = previous.handlers.get(&label) != Some(&h);
        handlers.push((label, caps, changed));
    }
    loop {
        let fed: Vec<usize> = (0..handlers.len())
            .filter(|&b| {
                let (label, reads, affected) = &handlers[b];
                !affected && handlers.iter().filter(|h| h.2).flat_map(|h| &h.1).any(|w| starts(label, w) || reads.iter().any(|r| feeds(w, r)))
            })
            .collect();
        if fed.is_empty() {
            break;
        }
        for b in fed {
            handlers[b].2 = true;
        }
    }
    let mut resent = BTreeSet::new();
    for (label, caps, _) in handlers.iter().filter(|h| h.2) {
        resent.extend(caps.iter().filter(|c| sends(c)).cloned());
        if caps.iter().any(|c| BOUND.iter().any(|k| c.starts_with(k))) {
            resent.extend(answers(label));
        }
    }
    resent.retain(|i| items.contains(i));
    resent
}

/// `POST /deploy` — register `slug → unit`. The triggers are **derived**, not asserted: the
/// unit is a server declaration whose handlers (routes, clocks, file handlers, actions) are what
/// start its runs (`read_server`). A unit that isn't one, or has no handler, is refused —
/// nothing would start a run (`STARTS_NOTHING`). A repeat slug is a redeploy, not an error (the
/// L4's Fork 2): the unit and its triggers are replaced, but the slug's **state is kept** (see
/// the insert below).
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_post_deploy(
    state: &AppState,
    request: &Request,
    // Who deployed it (access.rs), kept with the deployment.
    by: Option<&str>,
    // Who deploys it: whether they approve what it needs or propose it is `can`'s to say.
    who: &Caller,
) -> Response {
    let bytes = match read_flow_body(request) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let body: DeployRequestBody = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return err(400, format!("not a valid deploy request JSON: {e}")),
    };
    if let Some(refusal) = refused_before_compiling(state, &body, who, true) {
        return refusal;
    }
    let body = match compiled(&state.store, body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    deploy(state, body, by, who, Kind::Deploy)
}

/// What a deploy (`deploying`) or its preview is refused for without its text compiled: a slug
/// that isn't one, a flow the caller may not propose to, an agent that approves, a unit that isn't
/// a hash, and for a deploy what it says it uses and the browsers it names. Said before the
/// compile, which takes seconds to minutes and of which the server runs [`COMPILES_AT_ONCE`]: a
/// caller who may do nothing on a flow can't hold the compiles that every deploy and preview
/// waits for, nor put units in the store (review of #161). `deploy` says them again, for a restore.
fn refused_before_compiling(state: &AppState, body: &DeployRequestBody, who: &Caller, deploying: bool) -> Option<Response> {
    if !is_valid_slug(&body.slug) {
        return Some(err(400, "slug must be non-empty ASCII alphanumeric, '-', or '_' only"));
    }
    // One held as the server started takes no version, nor a preview of one: nothing is compiled
    // or put in the store for it (a unit put would change what its hold found missing).
    if let Some(refused) = state.deployments.lock().unwrap().get(&body.slug).and_then(|dep| dep.held_refusal(&body.slug, "deploy over")) {
        return Some(refused);
    }
    if tags_now(&state.deployments, &body.slug).is_some()
        && let Err(refusal) = can(who, Action::FlowPropose, &Resource::Flow(&body.slug))
    {
        return Some(refusal.response());
    }
    if !body.unit.is_empty() && parse_hash(&body.unit).is_none() {
        return Some(err(400, "unit is not a 64-char hex hash"));
    }
    if !deploying {
        return None;
    }
    if let Some((code, why)) = new_slug_refusal(state.deployments.lock().unwrap().keys(), &body.slug) {
        return Some(err(code, why));
    }
    if who.kind == Some(crate::accounts::Kind::Agent) && !body.acknowledge.is_empty() {
        return Some(err(403, "an agent doesn't approve what a flow may do: deploy without \"acknowledge\"; what needs approval waits for a person, as a proposal"));
    }
    if let Err(e) = crate::flows::check_uses(body.uses.as_deref()) {
        return Some(err(400, e));
    }
    if let Some(bad) = body.browsers.iter().flatten().find(|o| !crate::listeners::is_origin_or_any(o)) {
        return Some(err(400, format!("browsers: {bad:?} isn't an origin (https://example.com) or *")));
    }
    None
}

/// How many texts the server compiles at once: a deploy or a preview past them is answered 503
/// rather than queued, so requests can't pile compiles up on the control plane (audit F2). The
/// count is the process's: under `cargo test` every test's server shares it, and the tests deploy
/// texts in parallel, so it is set past what they run at once there.
const COMPILES_AT_ONCE: usize = if cfg!(test) { 1024 } else { 2 };
static COMPILING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `text` compiled as every client compiles it (holon-author's `agent::plan`, which counts its
/// nesting before it reads it and reads it on a deep stack), at most [`COMPILES_AT_ONCE`] at once; a
/// compile that panics is a refusal, never the server's end. What it answers of a text that doesn't
/// compile is the compiler's words.
pub(crate) fn compile_text(text: &str) -> Result<holon_author::agent::Plan, Response> {
    use std::sync::atomic::Ordering;
    if COMPILING.fetch_add(1, Ordering::AcqRel) >= COMPILES_AT_ONCE {
        COMPILING.fetch_sub(1, Ordering::AcqRel);
        return Err(err(503, "the server is compiling other flows: try again in a moment").with_additional_header("Retry-After", "2"));
    }
    let plan = std::panic::catch_unwind(|| holon_author::agent::plan(text));
    COMPILING.fetch_sub(1, Ordering::AcqRel);
    match plan {
        Ok(Ok(plan)) => Ok(plan),
        Ok(Err(e)) => Err(err(400, format!("the text doesn't compile:\n{e}"))),
        Err(_) => Err(err(500, "the compiler stopped on this text: it isn't deployed")),
    }
}

/// A deploy sent as its text (docs/L4s/text-deploy-plan.md): compiled here, by the compiler every
/// client compiles with (holon-author), its units put in the store and its unit filled in. One
/// that sends a unit too sends the unit a person reviewed: it must be the text's. The text's
/// `browsers` line is the sites the deploy answers, as a person reads it there. A layout it sends
/// is of the text's unit, and one a server keeps. A body without a text is a unit staged by
/// `/unit`, as it is, and keeps no layout. The deploy and its preview both come through here.
pub(crate) fn compiled(store: &SharedStore, mut body: DeployRequestBody) -> Result<DeployRequestBody, Response> {
    let Some(text) = &body.text else {
        if body.layout.is_some() {
            return Err(err(400, "a layout is of a text's canvas: send the text with it"));
        }
        return Ok(body);
    };
    let plan = compile_text(text)?;
    let mut put = store.clone();
    for bytes in &plan.units {
        let unit = holon_core::decode_preimage(bytes).map_err(|e| err(500, format!("the text's units don't read back: {e:?}")))?;
        put.put(&unit).map_err(|e| err(500, format!("store error: {e:?}")))?;
    }
    // Their names made durable once, whether each put wrote its file or found it there.
    put.sync().map_err(|e| err(500, format!("store error: {e:?}")))?;
    if !body.unit.is_empty() && body.unit != plan.unit {
        let ours = env!("CARGO_PKG_VERSION");
        return Err(err(
            400,
            format!(
                "the text sent compiles here to {}, not to the unit sent ({}): this server is Holon {ours}, whose compiler may build it otherwise than the one that built the unit. Send the text alone, or update whichever is older (`holon update` for the command line or the server; reload the editor's page)",
                holon_author::first_chars(&plan.unit, 12),
                holon_author::first_chars(&body.unit, 12)
            ),
        ));
    }
    // Sites not sent are the deployment's as they are, not the text's to say
    // (docs/L4s/one-deploy-plan.md); sent, they are the text's line, as a person reads it there.
    if let Some(sent) = &body.browsers {
        let said: BTreeSet<&str> = plan.browsers.as_deref().unwrap_or_default().split_whitespace().collect();
        let asked: BTreeSet<&str> = sent.iter().map(String::as_str).collect();
        if said != asked {
            let line = |set: &BTreeSet<&str>| if set.is_empty() { "none".to_string() } else { set.iter().copied().collect::<Vec<_>>().join(" ") };
            return Err(err(400, format!("the text's browsers line ({}) isn't the browsers sent ({}): a person reads the text", line(&said), line(&asked))));
        }
    }
    if let Some(layout) = &body.layout {
        holon_author::kept_layout::check(layout).map_err(|why| err(400, why))?;
        if layout.unit != plan.unit {
            return Err(err(400, "the layout sent was drawn for other code than the text's: send the text's own, or none"));
        }
    }
    body.unit = plan.unit;
    Ok(body)
}

/// What a call of [`deploy`] is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A new version (`POST /deploy`).
    Deploy,
    /// An older version's code deployed again, as a new version.
    Restore(u32),
    /// The deployment's settings changed under the version it runs (`POST …/settings`): no new
    /// version, but checked, approved and proposed as a deploy is, by the same code.
    Settings,
}

/// Deploy `body` (`POST /deploy`'s, a restore's, or a settings change's, `kind`). Every deploy and
/// restore is a new version, kept for good; a settings change changes the deployment in place. One
/// by `who`, who doesn't approve what a deploy needs (an agent), that needs a person's approval is
/// kept as a proposal instead (proposals.rs).
fn deploy(state: &AppState, body: DeployRequestBody, by: Option<&str>, who: &Caller, kind: Kind) -> Response {
    let restored_from = match kind {
        Kind::Restore(n) => Some(n),
        Kind::Deploy | Kind::Settings => None,
    };
    let (store, deployments, deployments_path, secrets, folders, activity) = (&state.store, &state.deployments, &state.deployments_path, &state.secrets, &state.folders, &state.activity);
    let policy = &*state.policy();
    if !is_valid_slug(&body.slug) {
        return err(400, "slug must be non-empty ASCII alphanumeric, '-', or '_' only");
    }
    // A new slug's files are its own: said before the unit is read, and held again where it is
    // inserted, under the lock.
    if let Some((code, why)) = new_slug_refusal(deployments.lock().unwrap().keys(), &body.slug) {
        return err(code, why);
    }
    // The route asked about every flow at once; this is the flow, as it is deployed now, if it
    // is, and below, as this version would make it (D22). A restore was asked about it.
    let tagged_now = tags_now(deployments, &body.slug);
    if restored_from.is_none()
        && tagged_now.is_some()
        && let Err(refusal) = can(who, Action::FlowPropose, &Resource::Flow(&body.slug))
    {
        return refusal.response();
    }
    // An agent approves nothing, wherever it is bound: said before the unit is read.
    if who.kind == Some(crate::accounts::Kind::Agent) && !body.acknowledge.is_empty() {
        return err(403, "an agent doesn't approve what a flow may do: deploy without \"acknowledge\"; what needs approval waits for a person, as a proposal");
    }
    if let Err(e) = crate::flows::check_uses(body.uses.as_deref()) {
        return err(400, e);
    }
    if let Some(bad) = body.browsers.iter().flatten().find(|o| !crate::listeners::is_origin_or_any(o)) {
        return err(400, format!("browsers: {bad:?} isn't an origin (https://example.com) or *"));
    }
    let Some(unit_hash) = parse_hash(&body.unit) else {
        return err(400, "unit is not a 64-char hex hash");
    };

    let resolver = match closure(store, unit_hash) {
        Ok(r) => r,
        Err(e) => return e.response(),
    };
    let Some(root_unit) = resolver.resolve(&unit_hash) else {
        return err(404, "no unit stored at that hash — stage or publish it first");
    };
    // From the closure just loaded: the store has no more to say of them, and takes as long again.
    let kinds_of_steps = resolver.kinds_of_steps();

    // A flow is a server declaration: its routes answered on its own port (the data plane), its
    // clocks, file handlers and actions run by the host. A unit that isn't one, or a server with
    // no handler, has nothing to start a run.
    let server = match read_server(root_unit, &resolver) {
        Ok(s) => s,
        Err(holon_core::DeclError::NotAServer | holon_core::DeclError::NoHandlers) => return err(400, STARTS_NOTHING),
        Err(e) => return err(400, format!("not a valid server declaration: {e:?}")),
    };
    // As this version would make it, with its tags (D22): a binding on a tag neither takes a
    // flow over by tagging it, nor takes one out of reach by untagging it.
    let asks = if restored_from.is_some() { Action::FlowRestore } else { Action::FlowPropose };
    if let Err(refusal) = as_it_would_be(who, asks, &body.slug, tagged_now.as_deref(), &server.tags) {
        return refusal.response();
    }
    if let Some(gives) = state.access.accounts().and_then(|a| tag_gives(a, &body.slug, tagged_now.as_deref(), &server.tags)) {
        return err(409, gives);
    }
    let approves = may_approve(who, &body.slug, tagged_now.is_some(), &server.tags);
    if !approves && !body.acknowledge.is_empty() {
        let name = who.name.as_deref().unwrap_or_default();
        return err(403, format!("{name} doesn't approve what {:?} may do: deploy without \"acknowledge\"; what needs approval waits for someone who does, as a proposal", body.slug));
    }
    if !approves && deployments.lock().unwrap().get(&body.slug).is_some_and(|d| d.agents_propose_off) {
        return err(403, format!("a person turned off agents proposing versions of {:?}: they turn it back on in its settings", body.slug));
    }
    let tags = server.tags.clone();
    // A step whose permission can't be told (a statement Holon can't follow, a table Holon keeps
    // for itself) is refused for its reason, as `holon check` says it, never asked for as a
    // permission on something unnamed (the `<unknown>` its manifest fails closed to).
    if let Some(why) = holon_core::unclassified(root_unit, &resolver) {
        return err(400, why);
    }
    let previous = previous_of(deployments, &body.slug);
    // It answers on the deployment's port, kept from version to version, or the one this asks; a
    // first deploy, or the first version with routes, takes its flow's default.
    if body.port == Some(0) {
        return err(400, PORT_ZERO);
    }
    let server = {
        let port = port_for(body.port.or(previous.port), &server);
        serve_on(server, port)
    };
    if server.port.is_none() && (!server.routes.is_empty() || !server.websockets.is_empty()) {
        return err(400, NO_PORT);
    }
    if body.port.is_some() && server.port.is_none() {
        return err(400, no_routes(&body.slug));
    }
    let (mut asked, browsers, uses) = previous.asked_by(&body);
    // A version whose flow's floor is above what the deployment's settings give asks for the raise
    // (floors.rs); a deploy that says its settings is held to them.
    let raised = if body.requirements.is_none() { crate::floors::raise(&mut asked, Some(&server), policy) } else { Vec::new() };
    let whose = whose(&body);
    let caps = holon_core::deployed_capabilities(root_unit, &resolver);
    let arrivals = Arc::new(arrivals::Watch::open(deployments_path, &body.slug, &caps, holon_core::file_triggers(root_unit, &resolver)));
    // What starts its clocks' runs is never optional, beside routes too (the manifest names one
    // trigger, `NetworkIngress`, then).
    if !server.clocks.is_empty() && asked.optional.contains("Clock") {
        return err(400, format!("Clock starts this flow's clocks (its `every` handlers): it can't be optional{whose}"));
    }
    // Nor is what starts its file handlers' runs.
    for f in &server.files {
        let named = format!("FileArrival({:?})", f.trigger.folder);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} starts this flow's {}: it can't be optional{whose}", f.label));
        }
    }
    for m in &server.mails {
        let named = format!("MailArrival({:?})", m.mail);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} starts this flow's {}: it can't be optional{whose}", m.label));
        }
    }
    for f in &server.feeds {
        let named = format!("FeedEvent({:?})", f.feed);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} starts this flow's {}: it can't be optional{whose}", f.label));
        }
    }
    for q in &server.queues {
        let named = format!("QueueMessage({:?})", q.queue);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} starts this flow's {}: it can't be optional{whose}", q.label));
        }
    }
    for w in &server.websockets {
        let named = format!("WebSocket({:?})", w.path);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} opens this flow's WebSocket {}: it can't be optional{whose}", w.path));
        }
    }
    // A flow that never keeps a key doesn't wait, for now: a waiting run is stored whole until it
    // goes on, and what it holds under the key with it (the language says so where it waits).
    if let Some(key) = server.never_keep.first()
        && caps.iter().any(|c| matches!(c, Capability::Await(_) | Capability::Approval(_)))
    {
        return err(400, format!("a flow that never keeps {key:?} can't wait yet: a waiting run is stored whole until it goes on, and what it holds under the key would be stored with it"));
    }
    // Agents may run only actions it has.
    if let Some(name) = asked.agents.iter().find(|n| server.action(n).is_none()) {
        return err(400, format!("agents may run {name:?}{whose}, but it has no action {name:?}"));
    }
    // Nor its actions'.
    for a in &server.actions {
        let named = format!("Action({:?})", a.name);
        if asked.optional.contains(&named) {
            return err(400, format!("{named} starts this flow's {}: it can't be optional{whose}", a.label));
        }
    }

    // Deploy is a request (permissions.rs): the manifest is what the unit's graph derives plus
    // what its author declares; policy refuses what it never grants, grants what it grants
    // without asking, and everything else must be acknowledged. A redeploy asks only for what
    // the previous grant didn't already cover.
    let manifest = Manifest::new(caps.iter(), asked.clone().of_unit(root_unit, &resolver));
    // Two waits named alike (a canvas can build them; the language refuses them): the second
    // would take the first's decision, never asking what a review shows it asks.
    if let Some(why) = holon_core::approval::named_apart(manifest.items().iter().map(String::as_str)) {
        return err(400, why);
    }
    // Below a floor of its flow, on every path (floors.rs): what runs would get, all it asks
    // granted, under this host's ceilings.
    if let Some(why) = crate::floors::short(Some(&server), &Grant::for_manifest(&manifest, 0, "floors"), policy) {
        return err(400, format!("this deployment is below what its flow needs: {why}{whose}"));
    }
    let seen = Arc::new(folders::Scoped::new(Arc::clone(folders), &body.slug));
    if let Some(why) = policy
        .refuses(&manifest)
        .or_else(|| seen.refuses(&manifest))
        .or_else(|| secrets.refuses(&body.slug, &holon_core::sent_secrets(root_unit, &resolver)))
        .or_else(|| crate::bindings::approval_settings(state).refuses(&manifest))
    {
        return err(400, format!("this host can't grant that: {why}"));
    }
    // One held takes no version (asked again under the table's lock, below): said before what
    // this version would need is worked out against it.
    if let Some(refused) = deployments.lock().unwrap().get(&body.slug).and_then(|dep| dep.held_refusal(&body.slug, "deploy over")) {
        return refused;
    }
    // What it runs of other flows that whoever deploys it may not run: a person who approves is
    // refused it, and what someone proposes waits for someone who may run it.
    let borrowed = borrowed(deployments, &manifest.items(), &body.slug, who, DEPLOYS_IT);
    if approves && let Some((_, why)) = borrowed.first() {
        return err(403, why.clone());
    }
    let (mut needed, withheld) = approval_needed(policy, &manifest, &previous, Some(&server), &body.slug, unit_hash, &resolver, !approves);
    if !approves {
        needed.extend(browsers_added(&browsers, &previous.browsers));
        needed.extend(untainted(&server.taint, &server.never_keep, &previous.taint));
        needed.extend(kept_again(&server.never_keep, &previous.never_keep));
        needed.extend(borrowed.into_iter().map(|(item, _)| item));
    }
    // What it approves is what it needed approving: an item acknowledged that the grant already
    // covered asks nothing anew (so it doesn't raise a limit the host lowered, below), whichever
    // path sent it, all it may do or only what the preview named (docs/L4s/one-deploy-plan.md).
    let approved: BTreeSet<&String> = body.acknowledge.iter().filter(|item| needed.contains(*item)).collect();
    let missing: Vec<String> = needed.iter().filter(|item| !approved.contains(item)).cloned().collect();
    // An agent approves nothing: each version it deploys waits for a person, as a proposal, what
    // it asks for or not, unless the host takes none; so does a service's that doesn't approve.
    // A person who may approve its deploys may let a deployed flow's take theirs at once (its
    // settings, where the host lets them): then only what asks for more waits. A person who
    // doesn't approve its deploys wrote what they deploy: what asks for more waits for someone
    // who does, the rest deploys.
    let proposed = !approves && (!missing.is_empty() || waits_for_a_person(who, policy, &previous));
    if proposed {
        if !policy.agents_propose {
            let needs = if missing.is_empty() { String::new() } else { format!(", and this one needs {}", missing.join(", ")) };
            return err(
                403,
                format!(
                    "this host takes no proposals from agents (holon.toml: agents.propose = false): each version of {:?} an agent deploys waits for a person{needs}. A person deploys it",
                    body.slug
                ),
            );
        }
        let settings = (kind == Kind::Settings).then(|| crate::proposals::AskedSettings { requirements: asked.clone(), browsers: browsers.clone(), port: body.port });
        return crate::proposals::propose(state, &body, missing, who, settings);
    }
    if !missing.is_empty() {
        return err(
            400,
            format!(
                "this unit's manifest includes {} — list them in \"acknowledge\" to confirm you've reviewed what it may do",
                missing.join(", ")
            ),
        );
    }
    let mut grant = Grant::for_manifest(&manifest, epoch_now(), if kind == Kind::Settings { "settings" } else { "deploy" });
    if !withheld.is_empty() {
        grant.items.retain(|item| !withheld.contains(item));
        let named = withheld.iter().cloned().collect::<Vec<_>>().join(", ");
        grant.changes.push(crate::permissions::GrantChange { at: grant.granted_at, change: format!("withheld {named}: an agent changed the code, so a person grants it back") });
        grant.revoked = withheld;
    }
    // Limits the host lowered stay lowered: a new version doesn't undo the host's choice, unless
    // the deploy asks for that limit anew and a person approves it; or a person who approves its
    // deploys sets that limit in its settings (a settings change says what the limit is now, a
    // higher one asked of no one when the host grants it without asking).
    let set_anew = |name: &str| kind == Kind::Settings && approves && asked.limits.get(name) != previous.asked.limits.get(name);
    if let Some(previous) = &previous.grant {
        grant.lowered = previous
            .lowered
            .iter()
            .filter(|(name, _)| !set_anew(name) && !approved.iter().any(|item| item.starts_with(&format!("Limit({name}="))))
            .map(|(name, n)| (name.clone(), *n))
            .collect();
    }
    // Nor below a floor of the version's flow: the grant covers the floor (it was checked above),
    // so a lowering under it goes up to it, granting nothing.
    for f in crate::floors::of(Some(&server)) {
        if let Some(l) = grant.lowered.get_mut(&f.limit)
            && *l < f.min
        {
            grant.changes.push(crate::permissions::GrantChange { at: grant.granted_at, change: format!("lowered {} raised to {}, the least its flow needs", holon_author::deployment::label(&f.limit), holon_author::deployment::show(&f.limit, f.unit.as_deref(), f.min)) });
            *l = f.min;
        }
    }
    if !raised.is_empty() {
        grant.changes.extend(raised.iter().map(|r| crate::permissions::GrantChange { at: grant.granted_at, change: r.clone() }));
    }
    let permit = Arc::new(Permit::new(unit_hash, &grant, policy).never_keeping(Some(&server)));
    if let Some(why) = durable::refuses_waits(root_unit, &resolver, &permit) {
        return err(400, format!("this host can't grant that: {why}"));
    }

    let triggers = trigger_labels(&server);
    let is_state = derives_state(caps.iter());
    // Its text goes into the content store before anything changes, so a store that can't take
    // it refuses the deploy rather than losing the version's code. What a person reads of a
    // version is its text, and the text is what was compiled to its unit (`compiled`); a restore
    // keeps the text of the version it restores, with its unit, not compiled again.
    let text_ref = match &body.text {
        Some(text) => match store_text(store, text) {
            Ok(r) => Some(r),
            Err(e) => return err(500, format!("its text couldn't be kept: {e}")),
        },
        None => None,
    };
    let layout_ref = match body.layout.as_ref().map(serde_json::to_string) {
        Some(Ok(json)) => match store_text(store, &json) {
            Ok(r) => Some(r),
            Err(e) => return err(500, format!("its layout couldn't be kept: {e}")),
        },
        Some(Err(_)) | None => None,
    };
    // What the person deploying it says, kept with the grant on its event and in the activity.
    let note = body.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let version;

    #[cfg(test)]
    hold_here("deploy", &body.slug);
    {
        let mut deployments = deployments.lock().unwrap();
        // What it needs, and whether it waits for a person, were worked out from the deployment
        // as read before this lock: changed meanwhile (a revoke, a limit lowered, a setting turned,
        // another version), the grant built from that copy would undo the change. Asked again.
        if !previous.still(deployments.get(&body.slug)) {
            return err(
                409,
                format!("{:?} changed while this deploy was worked out (its grant, its settings or another version): deploy again, and what it needs is asked anew", body.slug),
            );
        }
        // One held takes no version: its state, its log and its events aren't open to go on from.
        if let Some(refused) = deployments.get(&body.slug).and_then(|dep| dep.held_refusal(&body.slug, "deploy over")) {
            return refused;
        }
        // A port is one deployment's, a deploy's or a settings change's alike; one held serves
        // nothing now, and keeps its port for when it is fixed.
        if let Some(other) = port_holder(deployments.iter().map(|(s, d)| (s.as_str(), d.port)), &body.slug, server.port) {
            return err(409, port_taken(server.port.unwrap_or_default(), other));
        }
        // And one no other program holds: tried here, under the lock, the socket kept for its
        // listener. A settings change tries the port it moves to; a deploy, a restore and an
        // approved proposal the port it will answer on, unless it answers there already. Refused,
        // nothing is committed, and the socket goes with this call.
        let tried = match port_tried(state, &body.slug, if kind == Kind::Settings { body.port.and(server.port) } else { server.port }) {
            Ok(tried) => tried,
            Err(why) => return err(409, why),
        };
        let bound = &state.bound;
        // A settings change: the deployment as it was, its grant and settings as now asked, said on
        // its timeline. No new version: its code is the same.
        if kind == Kind::Settings {
            let Some(dep) = deployments.get_mut(&body.slug) else { return err(404, format!("no deployment {:?}", body.slug)) };
            // Whether it keeps running when what it needs isn't granted is a person's, as it was.
            grant.keep_running = dep.grant.keep_running;
            (grant.paused, grant.paused_full) = (dep.grant.paused, dep.grant.paused_full);
            let actions: Vec<String> = server.actions.iter().map(|a| a.name.clone()).collect();
            let said = settings_said((&dep.asked, &dep.browsers, dep.port), (&asked, &browsers, server.port.or(dep.port)), &actions);
            let settings = crate::proposals::AskedSettings { requirements: asked.clone(), browsers: browsers.clone(), port: body.port };
            dep.grant = grant;
            dep.asked = asked;
            dep.browsers = browsers;
            // Its port, where this asks one: the listener moves to it (`sync_listeners`, after),
            // on the socket tried above; a stopped one listens on nothing, so lets it go.
            if body.port.is_some() {
                dep.port = server.port;
                if let Some(s) = dep.server.as_mut() {
                    s.port = server.port;
                }
            }
            if let Some((port, socket)) = tried
                && dep.life.status != crate::lifecycle::Status::Stopped
            {
                state.bound.lock().unwrap().insert(body.slug.clone(), (port, socket));
            }
            // Checked again under its new grant, as a grant change is (grants.rs): why it can't
            // run, if it can't (a limit lowered and now set anew no longer says so), paused or
            // resumed where the grant decides it, and its permit.
            crate::grants::recheck(dep, &caps, policy, epoch_now());
            if let Some(said) = said {
                let seq = dep.log.next_seq();
                dep.events.push("settings", said, by, seq, crate::events::Detail { note: note.clone(), ..Default::default() });
            }
            let entry = deployment_entry(&body.slug, dep, Some(policy));
            drop(deployments);
            if approves {
                state.proposals.approved(&body.slug, &to_hex(&unit_hash), Some(&settings), by);
            }
            if let Err(e) = persist_deployments(deployments_path, &state.deployments, Some(body.slug.as_str())) {
                return err(500, format!("{:?}'s settings are changed, but {e}: after a restart they are as they were before", body.slug));
            }
            return Response::json(&entry);
        }
        // Two deploys at once of slugs alike but for case both passed the look above.
        if let Some((code, why)) = new_slug_refusal(deployments.keys(), &body.slug) {
            return err(code, why);
        }
        // A redeploy keeps the slug's state: shipping a fix must never wipe the data the
        // previous version wrote. The *same* `Arc` is carried over (not a copy), so a fire still
        // in flight against the old version commits into the map the new version reads. Kept
        // even when the new unit is stateless, so redeploying a stateful version later finds
        // its data again; `DELETE /deployments/<slug>` is the one way to discard it.
        let now_secs = epoch_now();
        // A redeploy keeps the slug's sessions too, and runs it: a stopped deployment starts a new
        // session from its latest state, a paused one resumes. Starting is a person's, so an agent
        // replaces only a running deployment.
        let starts = can(who, Action::FlowLifecycle, &Resource::Flow(&body.slug)).is_ok();
        let life = match deployments.get(&body.slug) {
            Some(old) if !starts && old.life.status != crate::lifecycle::Status::Running => {
                let status = if old.life.status == crate::lifecycle::Status::Paused { "paused" } else { "stopped" };
                return err(
                    403,
                    format!("deployment {:?} is {status}, and an agent doesn't start one: a person runs it first, then deploy again", body.slug),
                );
            }
            Some(old) => {
                let mut life = old.life.clone();
                let _ = life.run(RunFrom::Latest, now_secs);
                life
            }
            None => Lifecycle::deployed(now_secs),
        };
        let carried = deployments.get(&body.slug).and_then(|old| old.state.clone());
        // It carries no state: a head left under its name (a removal that couldn't delete it) isn't
        // its state, and a restart would load it as that. Not deployed over one it can't clear:
        // refused here, before anything is taken from the deployment it replaces.
        if carried.is_none()
            && let Some(head) = state_head_for(deployments_path, &body.slug)
            && let Err(e) = std::fs::remove_file(&head)
            && !holon_host::no_file_at(&head, &e)
        {
            eprintln!("holon: {}: a state head left at {} can't be cleared: {e}", body.slug, head.display());
            return err(500, format!("a state file left under the name {:?} couldn't be cleared, so it isn't deployed", body.slug));
        }
        let (log, mut versions, mut events) = match deployments.get_mut(&body.slug) {
            // The log goes on across versions: a run of the old version still in flight logs to it.
            Some(old) => (Arc::clone(&old.log), std::mem::take(&mut old.versions), std::mem::take(&mut old.events)),
            None => {
                // Its keys made before it goes live: left to its first seal, a root that couldn't be
                // read then left it live with nothing it ran sealable, lazy runs answering 200 with
                // no record (release audit F17).
                // Where and why (keys.json's path, the OS's words, a line's place in a file) go to
                // the admin, never to whoever deploys (audit R71).
                if let Err(why) = crate::at_rest::keys().make_scope(&crate::at_rest::deployment(&body.slug)) {
                    let told = format!("{:?}'s keys couldn't be made, so nothing it runs could be kept", body.slug);
                    return err(503, crate::failing::Failed::reason(told, format!("{:?}'s keys: {why}", body.slug)).said());
                }
                let mut log = Log::for_deployment(deployments_path, &body.slug);
                let events = crate::events::Events::for_deployment(deployments_path, &body.slug);
                // A log or events left there that it can't read (a key missing) isn't started
                // over: numbered again from 0, what they hold would be cut (recorder.rs).
                if let Some(why) = log.refused() {
                    let told = format!("{:?}'s run log is there and can't be opened", body.slug);
                    return err(409, crate::failing::Failed::reason(told, format!("{:?}'s run log: {why}", body.slug)).said());
                }
                if let Some(why) = events.refused() {
                    let told = format!("{:?}'s events are there and can't be opened", body.slug);
                    return err(409, crate::failing::Failed::reason(told, format!("{:?}'s events: {why}", body.slug)).said());
                }
                // Writing what it lets go of to the backup from its first run, not only from the
                // housekeeping's next look (storage.rs `act`, which also says whether a full disk
                // may let them go without): or a flow running past its `keep` in its first seconds
                // lets its oldest go unbacked.
                log.set_backup(policy.storage.backup.dir().cloned().map(|dir| (dir.into(), false)));
                (Arc::new(LogCell::new(log)), Vec::new(), events)
            }
        };
        let state = match carried.clone() {
            Some(arc) => Some(arc),
            // Its first state, with its head written at once (commit 0, the empty state): a start
            // judges its runs' lines by the head (persist.rs's `lost_lines`), and one without a
            // head can't be told from one whose head a person moved aside. Made where its log
            // numbers its next line, so its lines are told from an earlier state's.
            None if is_state => {
                let cell = claims::StateCell::kept_at(State::new(), state_head_for(deployments_path, &body.slug)).begun_at(log.next_seq());
                if let Err(e) = cell.write_first_head(&State::new(), store) {
                    // Nothing of the deployment it replaces is changed yet: what was taken from
                    // it goes back.
                    if let Some(old) = deployments.get_mut(&body.slug) {
                        old.versions = versions;
                        old.events = events;
                    }
                    eprintln!("holon: {}: its first state head wasn't written: {e}", body.slug);
                    return err(500, format!("{:?}'s state couldn't be kept on the server's disk, so it isn't deployed", body.slug));
                }
                Some(Arc::new(cell))
            }
            None => None,
        };
        log.with(|log| log.retain(permit.log.keep_runs as usize, permit.log.max_age_ms()));
        // Every deploy is a version, kept for good with what it asked, so it can be deployed
        // again. One deployed as a unit alone has no text: it never shows another version's.
        version = versions.last().map_or(1, |v| v.number + 1);
        // And the state it carries, as a snapshot: the state the version before it left.
        let state_at_deploy = carried.as_ref().and_then(|arc| {
            crate::restore::save_snapshot(&arc.state.lock().unwrap(), None, store)
                .map_err(|e| eprintln!("holon: {}: the state version {version} carried wasn't kept: {e}", body.slug))
                .ok()
        });
        versions.push(Version {
            number: version,
            unit: to_hex(&unit_hash),
            deployed_at: Some(now_secs),
            by: by.map(String::from),
            restored_from,
            request: Some(VersionRequest { requirements: asked.clone(), uses: uses.clone(), browsers: browsers.clone() }),
            text_ref,
            layout_ref,
            state_at_deploy,
            first_seq: Some(log.next_seq()),
            // This server checked its units just now (`closure`), and compiled them if sent a text.
            holon: Some(crate::selfmanage::VERSION.to_string()),
        });
        let what = match restored_from {
            Some(n) => format!("restored version {n}'s code, as version {version}"),
            None => format!("deployed version {version}"),
        };
        events.push("deploy", what, by, log.next_seq(), crate::events::Detail { version: Some(version), note: note.clone(), ..Default::default() });
        // Its subscribers stay subscribed across a redeploy, and its kept packs stay kept.
        let channels = deployments.get(&body.slug).map(|old| Arc::clone(&old.channels)).unwrap_or_default();
        // So do its WebSocket connections, but those on a path this version has no websocket on.
        let sockets: Arc<websockets::Sockets> = deployments.get(&body.slug).map(|old| Arc::clone(&old.sockets)).unwrap_or_default();
        sockets.close_gone(Some(&server));
        // Runs waiting keep waiting, each on the unit it started on.
        let parked = deployments.get(&body.slug).map(|old| old.parked.clone()).unwrap_or_default();
        // And whether agents may propose its versions is as a person left it.
        let agents_propose_off = deployments.get(&body.slug).is_some_and(|old| old.agents_propose_off);
        let agents_deploy_at_once = deployments.get(&body.slug).is_some_and(|old| old.agents_deploy_at_once);
        arrivals.baseline(&seen);
        deployments.insert(
            body.slug.clone(),
            Deployment {
                grant,
                permit,
                attention: None,
                listen_error: None,
                secrets: secrets.vault(&body.slug),
                folders: seen,
                arrivals,
                parked,
                unit: unit_hash,
                triggers: triggers.clone(),
                clock_due: vec![SystemTime::now(); server.clocks.len()],
                history: Vec::new(),
                state,
                port: server.port.or(previous.port),
                server: Some(server),
                trigger_count: 0,
                error_count: 0,
                tallies: BTreeMap::new(),
                counts_changed: false,
                kinds_of_steps,
                deployed_at: SystemTime::now(),
                deployed_by: by.map(String::from),
                uses,
                browsers,
                asked,
                life,
                log,
                channels,
                sockets,
                versions,
                events,
                agents_propose_off,
                agents_deploy_at_once,
                held: None,
                states_saved: None,
                start_record: None,
            },
        );
        // Its listener starts on the socket tried above (`sync_listeners`, after).
        if let Some((port, socket)) = tried {
            bound.lock().unwrap().insert(body.slug.clone(), (port, socket));
        }
    }
    let saved = persist_deployments(deployments_path, deployments, Some(body.slug.as_str()));
    // A binding on a tag covers it from now on as this version is tagged.
    if let Some(accounts) = state.access.accounts() {
        accounts.set_tags(&body.slug, &tags);
    }
    activity.record_noted(if restored_from.is_some() { "restored" } else { "deployed" }, &body.slug, by, note.as_deref());
    // A person's deploy of a version proposed approves the proposal.
    if approves {
        state.proposals.approved(&body.slug, &to_hex(&unit_hash), None, by);
    }
    if let Err(e) = saved {
        return err(500, format!("{:?} is deployed, but {e}: after a restart it is as it was before", body.slug));
    }
    Response::json(&DeployResponseBody { slug: body.slug, unit: to_hex(&unit_hash), triggers, version })
}

/// The tags `slug` is deployed with now; none if it isn't deployed.
fn tags_now(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Option<Vec<String>> {
    deployments.lock().unwrap().get(slug).map(|d| d.server.as_ref().map(|s| s.tags.clone()).unwrap_or_default())
}

/// Whether `who` may do `action` to `slug` as a version tagged `then` would make it (D22); the
/// flow as it is now (tagged `now`, if deployed) is asked apart. A refusal of a version that takes
/// the flow off a tag its caller holds it by says so.
fn as_it_would_be(who: &Caller, action: Action, slug: &str, now: Option<&[String]>, then: &[String]) -> Result<(), crate::can::Refusal> {
    let refusal = match can(who, action, &Resource::Version { slug, tags: then }) {
        Ok(()) => return Ok(()),
        Err(refusal) => refusal,
    };
    let off: Vec<&str> = now.unwrap_or_default().iter().filter(|t| !then.contains(t)).map(String::as_str).collect();
    if off.is_empty() || can(who, action, &Resource::Flow(slug)).is_err() {
        return Err(refusal);
    }
    let name = who.name.as_deref().unwrap_or_default();
    Err(crate::can::Refusal(format!(
        "{name} may not do that: this version takes {slug:?} off the tag {}, which is how {name} holds it; someone who holds it otherwise deploys it",
        off.join(", ")
    )))
}

/// Who does it instead, as a deploy's refusal of a call of another flow's action says it.
const DEPLOYS_IT: &str = "deploys this version";

/// The actions of other flows that `items` (a version's) run, `RunsAction("billing/charge")`,
/// which `who` may not run, each with why, ending "so someone who may run it `then`". A call runs
/// the other flow's action under that flow's grant, with whatever this flow's code sends it, so
/// deploying the code runs it as surely as running it by hand: whoever deploys it may run it (the
/// launch review's H1), and so may whoever grants such a call back (grants.rs, R111). An agent runs
/// only what the other flow's grant lets agents run, as by hand. A flow starting its own action
/// runs nothing of another's.
pub(crate) fn borrowed(deployments: &Mutex<BTreeMap<String, Deployment>>, items: &BTreeSet<String>, slug: &str, who: &Caller, then: &str) -> Vec<(String, String)> {
    let deployments = deployments.lock().unwrap();
    items
        .iter()
        .filter_map(|item| {
            let ran = item.strip_prefix("RunsAction(\"")?.strip_suffix("\")")?;
            let (flow, action) = ran.split_once('/').unwrap_or((ran, ""));
            if flow == slug {
                return None;
            }
            let agents_may = deployments.get(flow).is_some_and(|d| d.grant.items.contains(&format!("AgentRuns({action:?})")));
            let refusal = can(who, Action::RunCall, &Resource::Action { slug: flow, name: action, agents_may }).err()?;
            let name = who.name.as_deref().unwrap_or_default();
            let why = refusal.0.strip_prefix(&format!("{name} may not do that: ")).unwrap_or(&refusal.0);
            Some((
                item.clone(),
                format!("this version runs {flow:?}'s action {action:?}, which {name} may not run ({why}): a call runs it under {flow:?}'s grant with what this flow sends, so someone who may run it {then}"),
            ))
        })
        .collect()
}

/// `slug`'s settings changed to `requirements`, `browsers` and `port`, each where sent (the rest as
/// they are), approving `acknowledge` (`POST /deployments/{slug}/settings`): the deploy of the version it
/// runs now, under those settings, as [`deploy`] works one out, policy, approvals and proposals
/// alike, but no new version. An agent's, or one by someone who doesn't approve its deploys, that
/// asks for more waits for a person, as a proposal of the settings.
pub(crate) fn change_settings(
    state: &AppState,
    slug: &str,
    (requirements, browsers, port): (Option<Requirements>, Option<Vec<String>>, Option<u16>),
    acknowledge: Vec<String>,
    why: Option<String>,
    who: &Caller,
) -> Response {
    // The text and layout of the version it runs, for a proposal's reviewer: its code, as it is.
    let Some((unit, version)) = state.deployments.lock().unwrap().get(slug).map(|d| (to_hex(&d.unit), d.versions.last().cloned())) else {
        return err(404, format!("no deployment {slug:?}"));
    };
    let text = version.as_ref().and_then(|v| version_text(&state.store, v));
    let layout = version.as_ref().and_then(|v| version_layout(&state.store, v));
    let body = DeployRequestBody { slug: slug.into(), unit, acknowledge, text, layout, requirements, uses: None, browsers, port, why, note: None };
    deploy(state, body, who.name.as_deref(), who, Kind::Settings)
}

/// What a settings change changed, in words, for the deployment's timeline: none when nothing did.
/// Each side: what it asks, the pages it answers, its port; which of its `actions` agents may run
/// said as every place says it (holon-author's `agents_changed`).
fn settings_said(was: (&Requirements, &[String], Option<u16>), now: (&Requirements, &[String], Option<u16>), actions: &[String]) -> Option<String> {
    let said = |(r, browsers, port): (&Requirements, &[String], Option<u16>)| {
        let mut s: Vec<String> = r.limits.iter().map(|(k, v)| format!("{k} at {v}")).collect();
        s.extend(r.plain_http.iter().map(|h| format!("plain HTTP to {h}")));
        s.extend(r.private_addresses.then(|| "private addresses".to_string()));
        s.extend(r.optional.iter().map(|o| format!("{o} optional")));
        s.extend(r.agent_logs.then(|| "agents may read its logs".to_string()));
        s.extend(browsers.iter().map(|b| format!("answers pages from {b}")));
        s.extend(port.map(|p| format!("answers on port {p}")));
        s
    };
    let (before, after) = (said(was), said(now));
    let agents = holon_author::describe::agents_changed(&was.0.agents.iter().cloned().collect::<Vec<_>>(), &now.0.agents.iter().cloned().collect::<Vec<_>>(), actions);
    let set: Vec<&String> = after.iter().filter(|s| !before.contains(s)).chain(&agents).collect();
    let gone: Vec<&String> = before.iter().filter(|s| !after.contains(s)).collect();
    let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    match (set.is_empty(), gone.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("settings: {}", join(&set))),
        (true, false) => Some(format!("settings: no longer {}", join(&gone))),
        (false, false) => Some(format!("settings: {}; no longer {}", join(&set), join(&gone))),
    }
}

/// Its code beside the version deployed now, handler by handler, as dry-run rows in the group
/// `code` (touches.rs): one added (`new`), one changed (its unit is another) and one removed
/// (`gone`). None for a first deploy, all of whose code is new, nor for a handler as it is.
fn code_rows(previous: &Previous, server: Option<&Server>) -> Vec<serde_json::Value> {
    if previous.unit.is_none() {
        return vec![];
    }
    let then: BTreeMap<String, Hash> = server.iter().flat_map(|s| s.handlers()).map(|(label, _, h)| (label, h)).collect();
    let row = |name: &str, change: &str| serde_json::json!({ "group": "code", "kind": "handler", "name": name, "change": change, "uses": [], "ready": null, "has": null });
    let mut rows = vec![];
    for (label, h) in &then {
        match previous.handlers.get(label) {
            None => rows.push(row(label, "new")),
            Some(was) if was != h => rows.push(row(label, "changed")),
            Some(_) => {}
        }
    }
    rows.extend(previous.handlers.keys().filter(|label| !then.contains_key(*label)).map(|label| row(label, "gone")));
    rows
}

/// Whether a version of `slug` that `who`, who doesn't approve its deploys, deploys waits for a
/// person even when it asks for nothing more: it does when a program (an agent, a service) deploys
/// it, unless a person who may approve its deploys let the flow take theirs at once (its settings,
/// proposals.rs) and the host lets them (`[agents] deploy_at_once`); never for a flow not deployed.
fn waits_for_a_person(who: &Caller, policy: &Policy, previous: &Previous) -> bool {
    let at_once = policy.agents_deploy_at_once && previous.agents_deploy_at_once;
    who.kind != Some(crate::accounts::Kind::Person) && !at_once
}

/// Whether `who` approves what deploying a version of `slug` tagged `then` needs: on the flow as
/// it is deployed now, if it is, and as the version would make it (D22).
fn may_approve(who: &Caller, slug: &str, deployed: bool, then: &[String]) -> bool {
    (!deployed || can(who, Action::FlowApproveDeploy, &Resource::Flow(slug)).is_ok()) && can(who, Action::FlowApproveDeploy, &Resource::Version { slug, tags: then }).is_ok()
}

/// Build the wire-facing summary of one deployment — shared by `GET /deployments` and
/// `DELETE /deployments/<slug>`'s response, so the two never drift apart on what a
/// deployment "is" from the outside. Under the host's `policy`, it says where it differs from what
/// its flow says of it (floors.rs); one being removed (`None`) says nothing of it.
pub(crate) fn deployment_entry(slug: &str, dep: &Deployment, policy: Option<&Policy>) -> DeploymentEntry {
    DeploymentEntry {
        slug: slug.to_string(),
        unit: to_hex(&dep.unit),
        triggers: dep.triggers.clone(),
        has_state: dep.state.is_some(),
        port: dep.server.as_ref().and_then(|s| s.port),
        routes: dep
            .server
            .iter()
            .flat_map(|s| &s.routes)
            .map(|r| {
                let label = format!("{} {}", r.method, r.path);
                let log = dep.permit.log_level(Some(&label), r.log).word().to_string();
                crate::wire::RouteEntry { method: r.method.clone(), path: r.path.clone(), log }
            })
            .collect(),
        status: dep.life.status,
        session: dep.life.sessions.last().map_or(0, |s| s.number),
        sessions: dep.life.sessions.len(),
        trigger_count: dep.trigger_count,
        error_count: dep.error_count,
        tallies: dep.tallies.clone(),
        deployed_at_epoch_seconds: dep.deployed_at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        deployed_by: dep.deployed_by.clone(),
        uses: dep.uses.clone(),
        browsers: dep.browsers.clone(),
        requirements: dep.asked.clone(),
        attention: dep.attention.clone(),
        listen_error: dep.listen_error.clone(),
        waiting: dep.parked.len(),
        agents_propose: !dep.agents_propose_off,
        agents_deploy_at_once: dep.agents_deploy_at_once,
        version: dep.versions.last().map(|v| v.number),
        holon: dep.versions.last().filter(|v| v.unit == to_hex(&dep.unit)).and_then(|v| v.holon.clone()),
        steps: dep.kinds_of_steps.clone(),
        tags: dep.server.as_ref().map(|s| s.tags.clone()).unwrap_or_default(),
        flow_deployment: crate::floors::block(dep.server.as_ref()),
        differences: policy.map(|p| crate::floors::differences(dep.server.as_ref(), &dep.grant, &dep.browsers, p)).unwrap_or_default(),
    }
}

/// `POST /deploy/preview` — what deploying would ask for, without deploying: the manifest's items,
/// which of them need approval (what `/deploy` will want acknowledged), which are already
/// granted (by host policy or the slug's current grant), and why policy would refuse it, if it
/// would. The body is a deploy request's (`acknowledge` is ignored). This is the consent screen's
/// source: it shows asked against granted before anything changes.
pub(crate) fn handle_post_deploy_preview(
    state: &AppState,
    request: &Request,
    // Who asks: what they need approved is what their deploy would.
    who: &Caller,
) -> Response {
    let bytes = match read_flow_body(request) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let body: DeployRequestBody = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return err(400, format!("not a valid deploy request JSON: {e}")),
    };
    if let Some(refusal) = refused_before_compiling(state, &body, who, false) {
        return refusal;
    }
    let body = match compiled(&state.store, body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    // The route asked about every flow at once; this is the flow, as it is now and as the
    // version would make it (D22), as the deploy asks.
    let tagged_now = tags_now(&state.deployments, &body.slug);
    if tagged_now.is_some()
        && let Err(refusal) = can(who, Action::FlowPropose, &Resource::Flow(&body.slug))
    {
        return refusal.response();
    }
    let then = unit_tags(&state.store, &body.unit);
    if let Err(refusal) = as_it_would_be(who, Action::FlowPropose, &body.slug, tagged_now.as_deref(), &then) {
        return refusal.response();
    }
    let proposes = !may_approve(who, &body.slug, tagged_now.is_some(), &then);
    match preview_value(state, &body, who, proposes) {
        Ok(v) => Response::json(&v),
        Err(r) => r,
    }
}

/// The tags of the flow the unit at `unit` (hex) declares: none for one that isn't stored, or
/// isn't a server (the preview says why).
fn unit_tags(store: &SharedStore, unit: &str) -> Vec<String> {
    let Some(hash) = parse_hash(unit) else { return vec![] };
    let Ok(resolver) = closure(store, hash) else { return vec![] };
    resolver.resolve(&hash).and_then(|root| read_server(root, &resolver).ok()).map(|s| s.tags).unwrap_or_default()
}

/// What deploying `body` would ask for (`POST /deploy/preview`'s answer, and, for a restore to add
/// to, its dry run's), as `who` would deploy it; `proposes` as `approval_needed` takes it.
fn preview_value(state: &AppState, body: &DeployRequestBody, who: &Caller, proposes: bool) -> Result<serde_json::Value, Response> {
    let (store, deployments, secrets, folders) = (&state.store, &state.deployments, &state.secrets, &state.folders);
    let policy = &*state.policy();
    let Some(unit_hash) = parse_hash(&body.unit) else {
        return Err(err(400, "unit is not a 64-char hex hash"));
    };
    let resolver = closure(store, unit_hash).map_err(|e| e.response())?;
    let Some(root_unit) = resolver.resolve(&unit_hash) else {
        return Err(err(404, "no unit stored at that hash — stage or publish it first"));
    };
    let previous = previous_of(deployments, &body.slug);
    let server = read_server(root_unit, &resolver).ok().map(|s| {
        let port = port_for(body.port.filter(|&p| p >= 1).or(previous.port), &s);
        serve_on(s, port)
    });
    let (mut asked, browsers, _) = previous.asked_by(body);
    let raised = if body.requirements.is_none() { crate::floors::raise(&mut asked, server.as_ref(), policy) } else { Vec::new() };
    let manifest = Manifest::new(holon_core::deployed_capabilities(root_unit, &resolver).iter(), asked.clone().of_unit(root_unit, &resolver));
    // What runs would get, all it asks granted: below a floor of its flow, or other than one of its
    // defaults (floors.rs).
    let all_granted = Grant::for_manifest(&manifest, 0, "preview");
    let (floor, differences) = (crate::floors::short(server.as_ref(), &all_granted, policy), crate::floors::differences(server.as_ref(), &all_granted, &browsers, policy));
    let (mut needs, withheld) = approval_needed(policy, &manifest, &previous, server.as_ref(), &body.slug, unit_hash, &resolver, proposes);
    let taint: Vec<String> = server.as_ref().map(|s| s.taint.clone()).unwrap_or_default();
    let never_keep: Vec<String> = server.as_ref().map(|s| s.never_keep.clone()).unwrap_or_default();
    let (port, logs): (Option<u16>, BTreeMap<String, holon_core::LogLevel>) = (server.as_ref().and_then(|s| s.port), server.iter().flat_map(|s| s.handlers()).map(|(label, log, _)| (label, log)).collect());
    let code = code_rows(&previous, server.as_ref());
    // What it runs of other flows that `who` may not run: refused to a person who approves,
    // waiting for someone who may when proposed.
    let borrowed = borrowed(deployments, &manifest.items(), &body.slug, who, DEPLOYS_IT);
    let name = who.name.as_deref().unwrap_or_default();
    let mut unready: BTreeMap<String, String> = borrowed
        .iter()
        .map(|(item, _)| {
            let then = if proposes { "it waits for someone who may, as a proposal" } else { "someone who may deploys this version" };
            (item.clone(), format!("{name} may not run it: {then}"))
        })
        .collect();
    if proposes {
        needs.extend(browsers_added(&browsers, &previous.browsers));
        needs.extend(untainted(&taint, &never_keep, &previous.taint));
        needs.extend(kept_again(&never_keep, &previous.never_keep));
        needs.extend(borrowed.iter().map(|(item, _)| item.clone()));
    }
    let items = manifest.items();
    // Its approvals whose steps can't all be taken here (§9), whoever deploys it set aside where
    // the host says so: a person who approves now; someone later, for a proposal. And which of
    // their runs would wait there undecided.
    let mut waits = BTreeMap::new();
    if let Some(server) = &server {
        for (item, (why, runs)) in approvals_unready(state, &body.slug, server, &items, &resolver, (!proposes).then_some(name)) {
            unready.insert(item.clone(), why);
            waits.insert(item, runs);
        }
    }
    let granted: Vec<&String> = items.iter().filter(|i| !needs.contains(*i) && !withheld.contains(*i)).collect();
    // What it touches, beside what it touches now, and the settings that change.
    let deployed = deployments.lock().unwrap().keys().cloned().collect();
    let now: Option<Vec<String>> = previous.grant.as_ref().map(|g| g.items.iter().cloned().collect());
    let optional: Vec<String> = manifest.requirements.optional.iter().cloned().collect();
    // Who each tag it joins or leaves lets act on it (D24).
    let tags = tag_holders(state, manifest.requirements.tags.iter().chain(previous.grant.iter().flat_map(|g| &g.requirements.tags)));
    let server = touches::Server { slug: &body.slug, secrets, folders, policy, deployed, tags };
    let list = |set: &BTreeSet<String>| set.iter().cloned().collect::<Vec<_>>();
    let (then, needing, withholding) = (list(&items), list(&needs), list(&withheld));
    // Where each secret it reads is sent (secret → destinations).
    let sent = holon_core::sent_secrets(root_unit, &resolver);
    let mut touches = touches::touches(&server, &touches::Ask { now: now.as_deref(), then: &then, needs: &needing, withheld: &withholding, optional: &optional, sent: &sent, unready: &unready, waits: &waits });
    // Its code, handler by handler, first.
    if let Some(rows) = touches.as_array_mut() {
        rows.splice(0..0, code);
    }
    // Beside the version deployed now: none for a first deploy, all of which is new.
    let settings = match previous.unit {
        Some(_) => touches::settings(touches::Settings {
            browsers: [&previous.browsers, &browsers],
            taint: [&previous.taint, &taint],
            never_keep: [&previous.never_keep, &never_keep],
            port: [previous.served, port],
            logs: [&previous.logs, &logs],
        }),
        None => serde_json::json!([]),
    };
    Ok(serde_json::json!({
        // Each thing it touches (a folder, a secret, a host…): new, gone or as now, and whether
        // this server is ready for it (touches.rs).
        "touches": touches,
        "settings": settings,
        // What it asks beyond its unit, and the web pages it answers: the deploy's where it says
        // them, else the deployment's as they are (a first deploy: none).
        "asked": asked,
        "browsers": browsers,
        "manifest": to_hex(&manifest.hash()),
        "items": items,
        "needs_approval": needs,
        // Whether `who` approves what it asks for, deploying it: if not (an agent, or one who may
        // propose but not approve), their deploy sends no `acknowledge`, and is kept as a proposal
        // where it waits for a person (`proposed`).
        "approves": !proposes,
        // Whether, deployed by `who`, it waits for a person as a proposal: an agent's version
        // does, what it asks for or not, unless a person let the flow's take it at once (deploy).
        "proposed": proposes && (!needs.is_empty() || waits_for_a_person(who, policy, &previous)),
        "already_granted": granted,
        // Where each secret it reads is sent (secret → hosts): said beside the secret's item.
        "sent": &sent,
        // What the slug's grant covers now (none for a first deploy): beside `items`, what changes.
        "granted_now": previous.grant.as_ref().map(|g| &g.items),
        // Secrets it can run without that an agent's deploy leaves out, for a person to grant back.
        "withheld": withheld,
        // Its flow's floors (floors.rs): the limits of the deployment's settings this version
        // raises to one, for approval; and every value the deployment holds other than its flow's
        // default, each with the line every path prints as it is.
        "raised": raised,
        "differences": differences,
        "refused": holon_core::unclassified(root_unit, &resolver).or_else(|| holon_core::approval::named_apart(manifest.items().iter().map(String::as_str))).or(floor).or_else(|| policy.refuses(&manifest)).or_else(|| {
            let permit = Permit::new(unit_hash, &Grant::for_manifest(&manifest, 0, "preview"), policy);
            durable::refuses_waits(root_unit, &resolver, &permit)
        }).or_else(|| folders::Scoped::new(Arc::clone(folders), &body.slug).refuses(&manifest))
        .or_else(|| secrets.refuses(&body.slug, &sent))
        .or_else(|| crate::bindings::approval_settings(state).refuses(&manifest)),
        // Secrets it reads that aren't set yet: it deploys, but those nodes stay empty until set.
        "missing_secrets": manifest
            .capabilities
            .iter()
            .filter_map(|c| c.strip_prefix("SecretRead(\"")?.strip_suffix("\")"))
            .filter(|name| !secrets.names(&body.slug).iter().any(|n| n == name))
            .collect::<Vec<_>>(),
    }))
}

/// For each approval a version of `slug` waits at whose steps can't all be taken here, why (the
/// access design's §9): a step takes a principal of its kind bound to its role where the approval
/// is (none named: to a role that decides there), as the version's tags would make it, and not
/// disabled; one principal a step, as many as the step's `people`, and one party a step
/// (accounts.rs `Parties`: whoever is one party with another through an agent or a service counts
/// as one with them here, so this may count fewer than there are). Whoever deploys it, and their
/// party, take none on a host that keeps them out (`approvals.exclude_deployer`), nor whoever
/// starts a run and their party, which, for an approval in one of its actions, may be anyone who
/// may run that action, but for a step that says `starter: true`, where the host lets one
/// (`approvals.starter`): those the starter's party fills, one principal each, and never an agent
/// that started it. None worked out on a server without accounts. With why, which of its runs
/// would wait there undecided: `every run` (a step no one here may take, or too few, whoever
/// starts it), or `some runs` (those a principal starts who would then take no step of them, or,
/// when a route, a schedule or a file starts runs too, which have no starter, those), which
/// deploying in the editor doesn't ask about again.
fn approvals_unready(state: &AppState, slug: &str, server: &Server, items: &BTreeSet<String>, resolver: &impl holon_core::Resolver, deployer: Option<&str>) -> BTreeMap<String, (String, &'static str)> {
    use crate::accounts::Kind;
    use holon_core::approval::{SlotKind, Steps};
    let Some(accounts) = state.access.accounts() else { return BTreeMap::new() };
    let settings = accounts.access_document().approvals.clone();
    let parties = accounts.parties();
    let kept_out = |name: &str| settings.exclude_deployer && deployer.is_some_and(|d| d == name || parties.joined(name, d).is_some());
    let callers: Vec<Caller> = accounts
        .principals()
        .into_iter()
        .filter(|p| !p.disabled && p.kind != Kind::Service && !kept_out(&p.name))
        .map(|p| {
            let holds: Arc<[crate::bindings::Held]> = accounts.holding(&p.name).iter().map(|h| as_tagged(h, slug, &server.tags)).collect();
            Caller { name: Some(p.name), kind: Some(p.kind), holds: Some(holds), local: None }
        })
        .collect();
    let named = |i: usize| callers[i].name.as_deref().unwrap_or_default();
    let party = parties_of(callers.len(), |a, b| parties.joined(named(a), named(b)).is_some());
    // Runs that no one starts: a route's, a schedule's, a file's.
    let starterless = server.handlers().any(|(_, _, h)| !server.actions.iter().any(|a| a.handler == h));
    let mut unready = BTreeMap::new();
    for item in items {
        let Some((name, steps)) = item.strip_prefix("Approval(\"").and_then(|r| r.strip_suffix("\")")).and_then(|r| r.split_once('/')) else { continue };
        let Some(steps) = Steps::parse(steps) else { continue };
        let on = Resource::Approval { slug, name: Some(name) };
        // Who may take each step.
        let takes: Vec<Taking> = steps
            .slots()
            .map(|(_, _, slot)| {
                let kind = if slot.kind == SlotKind::Agent { Kind::Agent } else { Kind::Person };
                let who = (0..callers.len())
                    .filter(|&i| {
                        let c = &callers[i];
                        c.kind == Some(kind) && can(c, Action::RunDecide, &on).is_ok() && crate::can::holding(c, slot.role.as_deref(), &on).is_some()
                    })
                    .collect();
                Taking { slot, who }
            })
            .collect();
        // A run no one started: one party a step.
        let strict = untaken(&takes, |p, _| party[p]);
        // Whoever may start a run that waits there, and their party, set aside from each step that
        // doesn't take them; on one that does, each of their party takes a step of their own.
        let started = server.actions.iter().filter(|a| resolver.resolve(&a.handler).is_some_and(|h| holon_core::capabilities(h, resolver).iter().any(|c| holon_core::consent_name(&c) == *item)));
        let starters = started.flat_map(|a| {
            let agents_may = items.contains(&format!("AgentRuns({:?})", a.name));
            let callers = &callers;
            (0..callers.len()).filter(move |&i| can(&callers[i], Action::RunCall, &Resource::Action { slug, name: &a.name, agents_may }).is_ok())
        });
        let takes_them = |slot: &holon_core::approval::Slot| slot.starter && settings.starter;
        let (mut decided, mut undecided) = (false, None);
        for i in starters.collect::<BTreeSet<_>>() {
            let ours = |p: usize| p == i || parties.joined(named(p), named(i)).is_some();
            let agent = callers[i].kind == Some(Kind::Agent);
            let theirs: Vec<Taking> = takes.iter().map(|t| Taking { slot: t.slot, who: t.who.iter().copied().filter(|&p| if takes_them(t.slot) { !(p == i && agent) } else { !ours(p) }).collect() }).collect();
            match untaken(&theirs, |p, slot| if takes_them(slot) && ours(p) { callers.len() + p } else { party[p] }) {
                None => decided = true,
                Some(why) => {
                    let with: Vec<&str> = (0..callers.len()).filter(|&p| p != i && ours(p) && takes.iter().any(|t| t.who.contains(&p))).map(named).collect();
                    undecided.get_or_insert((i, with, why));
                }
            }
        }
        match (strict, undecided) {
            (Some(why), _) if !decided => {
                unready.insert(item.clone(), (why, "every run"));
            }
            (Some(why), _) if starterless => {
                unready.insert(item.clone(), (format!("a run a route, a schedule or a file starts can't be decided: {why}"), "some runs"));
            }
            (_, Some((i, with, why))) => {
                let who = if with.is_empty() { "they take".to_string() } else { format!("they and {} take", with.join(" and ")) };
                unready.insert(item.clone(), (format!("a run {} starts can't be decided, as {who} no step of it: {why}", named(i)), "some runs"));
            }
            _ => {}
        }
    }
    unready
}

/// Each of `n` principals' party, by number (the least of its members): those `joined` says are
/// one party, and on through each of them.
fn parties_of(n: usize, joined: impl Fn(usize, usize) -> bool) -> Vec<usize> {
    fn root(party: &[usize], mut p: usize) -> usize {
        while party[p] != p {
            p = party[p];
        }
        p
    }
    let mut party: Vec<usize> = (0..n).collect();
    for a in 0..n {
        for b in a + 1..n {
            if joined(a, b) {
                let (ra, rb) = (root(&party, a), root(&party, b));
                party[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    (0..n).map(|p| root(&party, p)).collect()
}

/// A step of an approval, and who may take it (by their place in a list).
struct Taking<'a> {
    slot: &'a holon_core::approval::Slot,
    who: Vec<usize>,
}

/// Why `takes` can't all be taken, one principal a step and as many as each needs: a step fewer
/// may take than it needs ("approver: 1 person holds it here; it needs 2"), or fewer different
/// principals than the steps need together, each of another party: `party` of a principal on a
/// step.
fn untaken(takes: &[Taking], party: impl Fn(usize, &holon_core::approval::Slot) -> usize) -> Option<String> {
    use holon_core::approval::SlotKind;
    for Taking { slot, who } in takes {
        let n = who.len();
        if n >= slot.people as usize {
            continue;
        }
        let (one, many) = if slot.kind == SlotKind::Agent { ("agent", "agents") } else { ("person", "people") };
        let (who, verb) = match n {
            0 => (format!("no {one}"), "holds"),
            1 => (format!("1 {one}"), "holds"),
            n => (format!("{n} {many}"), "hold"),
        };
        let needs = if n > 0 || slot.people > 1 { format!("; it needs {}", slot.people) } else { String::new() };
        return Some(match &slot.role {
            Some(role) => format!("{role}: {who} {verb} it here{needs}"),
            None => format!("its step: {who} may decide it here{needs}"),
        });
    }
    // One seat a person a step needs; each principal, or party, takes one seat at most (Kuhn's
    // matching).
    fn seat(s: usize, seats: &[Vec<usize>], seen: &mut BTreeSet<usize>, taken: &mut BTreeMap<usize, usize>) -> bool {
        for &p in &seats[s] {
            if !seen.insert(p) {
                continue;
            }
            let other = taken.get(&p).copied();
            if other.is_none_or(|o| seat(o, seats, seen, taken)) {
                taken.insert(p, s);
                return true;
            }
        }
        false
    }
    let seated = |of: &dyn Fn(usize, &holon_core::approval::Slot) -> usize| {
        let seats: Vec<Vec<usize>> = takes
            .iter()
            .flat_map(|t| {
                let mut who: Vec<usize> = t.who.iter().map(|&p| of(p, t.slot)).collect();
                who.sort_unstable();
                who.dedup();
                std::iter::repeat_n(who, t.slot.people as usize)
            })
            .collect();
        let mut taken = BTreeMap::new();
        (0..seats.len()).all(|s| seat(s, &seats, &mut BTreeSet::new(), &mut taken))
    };
    let n: usize = takes.iter().map(|t| t.slot.people as usize).sum();
    if !seated(&|p, _| p) {
        return Some(format!("its steps take {n} different principals, one a step, and fewer can here"));
    }
    (!seated(&party)).then(|| format!("its steps take {n} principals of different parties, one a step, and fewer can here (an agent or a service is one party with whoever owns it or made its token)"))
}

/// `held` as a version of `slug` tagged `tags` would make it (D22): a binding on a tag covers the
/// flow when the version has the tag, whatever it has now.
fn as_tagged(held: &crate::bindings::Held, slug: &str, tags: &[String]) -> crate::bindings::Held {
    use crate::bindings::{Scope, Selector};
    match &held.scope {
        Scope::Flows(Selector::Tag(tag)) | Scope::Approval { flow: Selector::Tag(tag), .. } => {
            let mut tagged = (*held.tagged).clone();
            if tags.contains(tag) {
                tagged.insert(slug.to_string());
            } else {
                tagged.remove(slug);
            }
            crate::bindings::Held { tagged: Arc::new(tagged), ..held.clone() }
        }
        _ => held.clone(),
    }
}

/// Why a version of `slug` tagged `then` (`now` deployed, if it is) isn't deployed, if it isn't:
/// while this host has people approve what gives more (access_proposals.rs, `approvals.changes`),
/// a tag it adds gives someone, through a binding on the tag, what that waits for on the flow
/// (`run.decide`, or an admin's) and they don't hold on it now. A deploy's approval is one person's
/// and an access change's is the settings' (D6, D13), so whom the tag gives is given it on the flow
/// first, as an access change, which waits for them (the tag then gives them nothing new), or the
/// version goes without the tag.
fn tag_gives(accounts: &crate::accounts::Accounts, slug: &str, now: Option<&[String]>, then: &[String]) -> Option<String> {
    let n = accounts.access_document().approvals.changes?;
    let added: Vec<&String> = then.iter().filter(|t| !now.unwrap_or_default().contains(t)).collect();
    if added.is_empty() {
        return None;
    }
    let on = Resource::Flow(slug);
    let mut gains: Vec<String> = Vec::new();
    for p in accounts.principals() {
        let holds = accounts.holding(&p.name);
        let before = Caller { name: Some(p.name.clone()), kind: Some(p.kind), holds: Some(Arc::clone(&holds)), local: None };
        let after = Caller { holds: Some(holds.iter().map(|h| as_tagged(h, slug, then)).collect()), ..before.clone() };
        for h in holds.iter().filter(|h| h.role.kinds.contains(&p.kind)) {
            let crate::bindings::Scope::Flows(crate::bindings::Selector::Tag(tag)) = &h.scope else { continue };
            if !added.contains(&tag) {
                continue;
            }
            for action in h.role.allows() {
                let new = crate::access_proposals::governed(action) && on.takes(action) && can(&after, action, &on).is_ok() && can(&before, action, &on).is_err();
                let said = format!("{} {} (by {tag})", p.name, action.name());
                if new && !gains.contains(&said) {
                    gains.push(said);
                }
            }
        }
    }
    if gains.is_empty() {
        return None;
    }
    let people = if n == 1 { "1 person".to_string() } else { format!("{n} people") };
    Some(format!(
        "this version gives {} on {slug:?}, through the tags it adds, which they don't hold on it now; giving that waits here for {people} as an access change, not a deploy's approval: give it to them on {slug:?} first, which waits for them, or deploy it without the tag",
        gains.join(", ")
    ))
}

/// For each of `tags`, who a binding on it lets act on a flow deployed with it now (D24).
fn tag_holders<'a>(state: &AppState, tags: impl IntoIterator<Item = &'a String>) -> BTreeMap<String, String> {
    let document = state.access.accounts().map(|a| a.access_document()).unwrap_or_default();
    tags.into_iter().map(|t| (t.clone(), crate::bindings::on_tag(&document, t, epoch_now()))).collect()
}

/// `GET /deployments/<slug>/secrets` — its secrets' names, versions and sources, never values.
/// `POST /deployments/<slug>/secrets/<name>` (`{"value": "..."}`, or `{"from": "env:…"}` /
/// `{"from": "vault:…"}` for one kept elsewhere: secret_sources.rs) sets one, as a new version;
/// `DELETE` removes it, every version. `GET /deployments/<slug>/secrets/<name>` — its kept
/// versions and audit events; `POST …/<name>/rollback` (`{"version": n}`) makes an older version
/// current again, as a new one; with `"dry_run": true` it changes nothing and says what it would.
/// A slug may have secrets before it is first deployed.
/// `who`: who asked (access.rs), named in the audit.
pub(crate) fn handle_secrets(
    secrets: &SecretStore,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    slug: &str,
    name: Option<&str>,
    method: &str,
    request: &Request,
    who: &crate::access::Caller,
) -> Response {
    if !is_valid_slug(slug) {
        return err(400, "slug must be non-empty ASCII alphanumeric, '-', or '_' only");
    }
    secrets_of(secrets, deployments, slug, name, method, request, who)
}

/// The server's own secrets, for an admin (`/admin/secrets…`, auth.rs), as a deployment's are
/// ([`handle_secrets`]), kept as [`crate::secrets::SERVER`]'s: `GET /admin/secrets` lists them,
/// with where each may go; `POST /admin/secrets/<name>` sets one (`"to": ["api.stripe.com"]`
/// beside its value or source says where it may go too); `POST …/<name>/cap` (`{"to": [...]}`,
/// or `null` for wherever its flows' approvals show) changes only that; `DELETE` removes it.
pub(crate) fn handle_server_secrets(secrets: &SecretStore, deployments: &Mutex<BTreeMap<String, Deployment>>, name: Option<&str>, method: &str, request: &Request, who: &crate::access::Caller) -> Response {
    secrets_of(secrets, deployments, crate::secrets::SERVER, name, method, request, who)
}

fn secrets_of(
    secrets: &SecretStore,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    slug: &str,
    name: Option<&str>,
    method: &str,
    request: &Request,
    who: &crate::access::Caller,
) -> Response {
    let (by, sees_host) = (who.name.as_deref(), crate::can::sees_data(who));
    // Each change goes on the deployment's timeline: its name, version and source, never a value.
    let note = |name: &str, what: String| {
        crate::events::note(deployments, slug, "secret", what, by, crate::events::Detail { name: Some(name.to_string()), ..Default::default() })
    };
    let server = slug == crate::secrets::SERVER;
    // `<name>/rollback`: a secret name never holds a '/'.
    let (name, action) = match name.map(|n| n.split_once('/')) {
        Some(Some((name, action))) => (Some(name), Some(action)),
        _ => (name, None),
    };
    match (method, name, action) {
        ("GET", None, None) => Response::json(&serde_json::json!({ "names": secrets.names(slug), "secrets": secrets.list(slug) })),
        ("GET", Some(name), None) => match secrets.history(slug, name) {
            // How many lines of the whole history can't be read: to whoever views the host, as
            // which secret each is about can't be told.
            Some((versions, events, unreadable)) => {
                let mut said = serde_json::json!({ "name": name, "versions": versions, "events": events });
                if sees_host && unreadable > 0 {
                    said["unreadable"] = unreadable.into();
                }
                Response::json(&said)
            }
            None => err(404, format!("{slug:?} has no secret {name:?}")),
        },
        ("POST", Some(name), Some("rollback")) => {
            let bytes = match read_body(request) {
                Ok(b) => b,
                Err(r) => return r,
            };
            #[derive(Deserialize)]
            struct Rollback {
                version: u32,
                #[serde(default)]
                dry_run: bool,
            }
            match serde_json::from_slice::<Rollback>(&bytes) {
                Ok(body) if body.dry_run => match secrets.rollback_preview(slug, name, body.version) {
                    Ok(preview) => Response::json(&preview),
                    Err(e) => err(400, e),
                },
                Ok(body) => match secrets.rollback(slug, name, body.version, by) {
                    Ok(version) => {
                        note(name, format!("rolled the secret {name} back to version {}, as version {version}", body.version));
                        Response::json(&serde_json::json!({ "version": version }))
                    }
                    Err(e) => err(400, e),
                },
                Err(e) => err(400, format!("expected {{\"version\": n}}: {e}")),
            }
        }
        ("POST", Some(name), None) => {
            let bytes = match read_body(request) {
                Ok(b) => b,
                Err(r) => return r,
            };
            #[derive(Deserialize)]
            struct SetSecret {
                value: Option<String>,
                from: Option<String>,
                /// The server's: where it may go.
                to: Option<BTreeSet<String>>,
            }
            let mut source = "a value";
            let parsed: Result<SetSecret, _> = serde_json::from_slice(&bytes);
            let to = match parsed.as_ref().map(|p| p.to.clone()) {
                Ok(Some(_)) if !server => return err(400, "where a secret may go is said of the server's (POST /admin/secrets/<name>)"),
                Ok(to) => to,
                Err(_) => None,
            };
            let set = match parsed {
                Ok(SetSecret { value: Some(value), from: None, .. }) => secrets.set(slug, name, &value, by),
                Ok(SetSecret { value: None, from: Some(from), .. }) if from == "local" => Err("a local secret is set with a value".to_string()),
                Ok(SetSecret { value: None, from: Some(from), .. }) => {
                    source = if from.starts_with("vault:") { "vault" } else { "the environment" };
                    secrets.set_from(slug, name, &from, by)
                }
                Ok(_) => Err("expected {\"value\": \"...\"} or {\"from\": \"env:… | vault:…\"}".to_string()),
                Err(e) => Err(format!("expected {{\"value\": \"...\"}} or {{\"from\": \"...\"}}: {e}")),
            };
            let set = set.and_then(|version| match to {
                Some(to) => secrets.set_cap(name, Some(to), by).map(|()| version),
                None => Ok(version),
            });
            match set {
                Ok(version) => {
                    note(name, format!("set the secret {name}, version {version}, from {source}"));
                    Response::json(&serde_json::json!({ "version": version }))
                }
                Err(e) => err(400, e),
            }
        }
        ("POST", Some(name), Some("cap")) if server => {
            let bytes = match read_body(request) {
                Ok(b) => b,
                Err(r) => return r,
            };
            #[derive(Deserialize)]
            struct Cap {
                to: Option<BTreeSet<String>>,
            }
            match serde_json::from_slice::<Cap>(&bytes).map_err(|e| format!("expected {{\"to\": [\"api.stripe.com\", …]}} or {{\"to\": null}}: {e}")).and_then(|c| secrets.set_cap(name, c.to, by)) {
                Ok(()) => Response::json(&serde_json::json!({ "name": name, "to": secrets.list(slug).into_iter().find(|s| s.name == name).and_then(|s| s.to) })),
                Err(e) => err(400, e),
            }
        }
        ("DELETE", Some(name), None) => match secrets.remove(slug, name, by) {
            Ok(true) => {
                note(name, format!("removed the secret {name}"));
                Response::empty_204()
            }
            Ok(false) => err(404, format!("{slug:?} has no secret {name:?}")),
            Err(e) => err(500, e),
        },
        _ => Response::empty_404(),
    }
}

/// `GET /permissions` — this host's policy: each limit's default and ceiling, what it grants
/// without asking, which exceptions it ever grants, and its file's text as read: as `who` may
/// see it (`permissions_view`).
pub(crate) fn handle_get_permissions(policy: &Policy, who: &Caller) -> Response {
    Response::json(&permissions_view(policy, crate::can::sees_data(who)))
}

/// What a caller who doesn't view the host is told in place of the policy file's text
/// (`permissions_view`).
pub(crate) const POLICY_TEXT_WITHHELD: &str = "the policy file itself is read only by those who may view the host";

/// The policy, as `GET /permissions` and a reload answer it. To a caller who doesn't view the host
/// (`sees_host` false: `can::sees_data`), a backup folder is "a folder", and the file's text isn't
/// sent: [`POLICY_TEXT_WITHHELD`] says so in its place.
/// Why: the file names where the server's runs are backed up, and may name any other place on its
/// machine in a comment; a viewer, an agent and an editor may read the policy, and where the
/// server keeps its data goes only to whoever views the host (release audit R74, the rule of
/// R114). The whole text is withheld, not its backup line blanked: what else a file holds can't be
/// told line by line.
pub(crate) fn permissions_view(policy: &Policy, sees_host: bool) -> serde_json::Value {
    let backup = match &policy.storage.backup {
        crate::permissions::Backup::Folder(_) if !sees_host => serde_json::json!("a folder"),
        backup => backup.json(),
    };
    let mut view = serde_json::json!({
        "defaults": policy.defaults(),
        "ceilings": policy.ceilings,
        "auto": policy.auto,
        "allow_plain_http": policy.allow_plain_http,
        "allow_private_addresses": policy.allow_private_addresses,
        "allow_unrecorded": policy.allow_unrecorded,
        "agents_propose": policy.agents_propose,
        "agents_deploy_at_once": policy.agents_deploy_at_once,
        "storage": { "sweep_every": crate::permissions::every_text(policy.storage.sweep_every), "warn_at": crate::permissions::threshold_text(policy.storage.warn_at), "full_at": crate::permissions::threshold_text(policy.storage.full_at), "when_full": policy.storage.when_full.text(), "backup": backup },
    });
    match sees_host {
        true => view["text"] = serde_json::json!(policy.text),
        false => view["text_withheld"] = serde_json::json!(POLICY_TEXT_WITHHELD),
    }
    view
}

/// `GET /deployments/<slug>/manifest` — what it needs, re-derived from its unit; and
/// `GET /deployments/<slug>/grant` — what the host granted it, with the grant's hash, as a change
/// to it answers (grants.rs).
pub(crate) fn handle_get_permission_view(
    store: &SharedStore,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    slug: &str,
    which: &str,
) -> Response {
    let (unit, grant, view) = match deployments.lock().unwrap().get(slug) {
        Some(d) => (d.unit, d.grant.clone(), crate::grants::grant_view(d)),
        None => return err(404, format!("no deployment {slug:?}")),
    };
    if which == "grant" {
        return Response::json(&view);
    }
    let resolver = match closure(store, unit) {
        Ok(r) => r,
        Err(e) => return e.response(),
    };
    let Some(root) = resolver.resolve(&unit) else { return err(500, "deployed unit no longer resolves in the store") };
    let manifest = Manifest::new(holon_core::deployed_capabilities(root, &resolver).iter(), grant.requirements.clone().of_unit(root, &resolver));
    Response::json(&serde_json::json!({
        "hash": to_hex(&manifest.hash()),
        "capabilities": manifest.capabilities,
        "requirements": manifest.requirements,
        "items": manifest.items(),
        "optional": manifest.requirements.optional,
        "trigger": manifest.trigger(),
        "not_granted": grant.missing(&manifest),
    }))
}

/// `GET /deployments` — every deployment `who` may view, its derived triggers, and its interval if
/// clock-bound.
pub(crate) fn handle_get_deployments(deployments: &Mutex<BTreeMap<String, Deployment>>, who: &Caller, policy: &Policy) -> Response {
    let deployments = deployments.lock().unwrap();
    let list = deployments.iter().filter(|(slug, _)| can(who, Action::FlowView, &Resource::Flow(slug)).is_ok()).map(|(slug, dep)| deployment_entry(slug, dep, Some(policy))).collect();
    Response::json(&DeploymentsBody { deployments: list })
}

/// `GET /deployments/<slug>/history` — the bounded (last 20) clock-tick history for a
/// `Clock`-triggered deployment. Empty for a purely `Ingress`-triggered one — there's nothing
/// to show; each `/trigger/<slug>` call already returns its own result directly.
pub(crate) fn handle_get_history(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Response {
    let deployments = deployments.lock().unwrap();
    match deployments.get(slug) {
        Some(dep) => {
            // Redacted when kept; again here, against the secrets as they are now.
            let mut reply = serde_json::to_value(HistoryBody { slug: slug.to_string(), ticks: dep.history.clone() }).unwrap_or_default();
            Redactor::of(&dep.secrets).json(&mut reply);
            Response::json(&reply)
        }
        None => Response::empty_404(),
    }
}

/// `GET /deployments/<slug>/state` — a stateful deployment's current keyed state, in full.
/// 404 for an unknown slug (same convention as `/history`); 400 for a slug that exists but
/// isn't stateful (its derived capabilities never included `StateRead`/`StateWrite`) — a
/// different failure from "not found," so a different status, naming what's actually true
/// rather than pretending an empty map would mean the same thing as "this was never a stateful
/// deployment at all."
pub(crate) fn handle_get_state(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Response {
    let deployments = deployments.lock().unwrap();
    match deployments.get(slug) {
        Some(dep) => match &dep.state {
            Some(arc) => {
                let storage = arc.state.lock().unwrap();
                let state = storage.iter().map(|(k, v)| (k.clone(), SValue::from_core(v))).collect();
                let mut reply = serde_json::to_value(StateBody { slug: slug.to_string(), state, root: to_hex(&storage.root()) })
                    .unwrap_or_default();
                Redactor::of(&dep.secrets).json(&mut reply);
                Response::json(&reply)
            }
            None => err(
                400,
                "this deployment has no state — its derived capabilities don't include StateRead/StateWrite",
            ),
        },
        None => Response::empty_404(),
    }
}

/// `DELETE /deployments/<slug>` — closes the named gap from the clock-deploy L4's Fork 4: the
/// only way to stop a `Clock`-triggered deployment used to be killing the whole server. Removing
/// the slug from the table is sufficient — `start_due_clock_ticks` only ever acts on what's
/// currently in the table, so there's no separate "cancel" signal to build; the deployment
/// simply stops being something the scheduler can find. For an `Ingress`-triggered deployment,
/// `POST /trigger/<slug>` starts 404ing immediately afterward, the same 404 it already gives a
/// slug that was never deployed. Returns the removed deployment's last known info, or 404 if
/// the slug didn't exist.
///
/// Its run records stay (web console L4 §8.4): its log and its timeline, with the units its runs
/// ran and the file texts they read, are written first as an export `holon verify` checks
/// (`removed_file`), and the answer's `records` says where: in full for `sees_data` (whoever views
/// the host, whose page says where its data is), else within the data folder (audit R51). Only
/// then do its live files go, so the slug deployed again starts a new chain, and the old one stays
/// readable beside it. If they can't be written, nothing is removed.
///
/// Its log is closed first: a run still in flight (a stop doesn't wait for one) writes no line
/// after the records are taken, so they hold every run its log does, and a strict one is answered
/// 500, its record not kept, never 200 (release audit R41). The witness is told it is removed
/// (heads.rs, `"removed"`), so the old chain's last head stays apart from the new one's.
///
/// A sealed segment of its log that couldn't be read as the server started fails that, and
/// nothing is removed: the answer names its runs, and how to give them up. `give_up` (`?give_up=`,
/// an admin's word: http.rs) names them: when they are exactly the runs it can't read now, the
/// records are kept without them, naming them given up (`Export::given_up`, by `by`, for `holon
/// verify`), and the segments that held them are moved beside the records, never deleted
/// (`given_up_dir`). Other runs named, or none while some can't be read: 409 with those it can't
/// read now, nothing removed. All read again by then: removed as ever, nothing given up. What was
/// given up goes in `given` (release audit R110).
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_delete_deployment(
    store: &SharedStore,
    folders: &folders::Folders,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    deployments_path: &Place,
    slug: &str,
    sees_data: bool,
    give_up: &[(u64, u64)],
    by: Option<&str>,
    given: &mut Vec<(u64, u64)>,
) -> Response {
    // One held as the server started is removed its own way: nothing of it can be read.
    if deployments.lock().unwrap().get(slug).is_some_and(|dep| dep.held.is_some()) {
        return remove_held(deployments, deployments_path, slug, sees_data);
    }
    // What its records are read from, with the table's lock released while they are written.
    let held = match deployments.lock().unwrap().get(slug) {
        Some(dep) if dep.life.status != Status::Stopped => return err(409, format!("stop {slug:?} before deleting it")),
        Some(dep) => (Arc::clone(&dep.log), crate::secrets::Redactor::of(&dep.secrets), dep.events.lines(), dep.events.head().to_string()),
        None => return err(404, format!("no deployment {slug:?}")),
    };
    let log = Arc::clone(&held.0);
    log.with(|log| log.close());
    // Its records whole, or none and nothing removed: the log goes once they are kept.
    let read = match log.to_remove(give_up) {
        Ok(read) => read,
        Err(not) => {
            log.with(|log| log.reopen());
            return not_removed(slug, give_up, not);
        }
    };
    let (given_up_runs, segments) = (read.given_up.clone(), read.segments.clone());
    let at_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let given_up: Vec<verify::GivenUp> = given_up_runs.iter().map(|&(from, to)| verify::GivenUp { from, to, by: by.map(String::from), at_ms }).collect();
    let records = match keep_records(store, folders, deployments_path, slug, held, read, given_up, at_ms) {
        Ok(at) => at,
        // Its log read as its records were written, and not all of it could be: as a read that
        // failed before them, nothing written and nothing removed.
        Err(Kept::Unread(e)) => {
            log.with(|log| log.reopen());
            return not_removed(slug, give_up, recorder::NotGivenUp::Read(e));
        }
        Err(Kept::Unwritten(e)) => {
            log.with(|log| log.reopen());
            // Where and why (the removed records' file, the OS's words) go to the admin (R71).
            let told = format!("{slug:?}'s run records couldn't be kept, so nothing was removed");
            return err(500, crate::failing::Failed::reason(told, format!("{slug:?}'s run records: {e}")).said());
        }
    };
    // Taken out of the table, and its files deleted, under the table's lock, one step: a deploy of
    // the slug again (which opens the same files, by its slug) comes after, and starts on none.
    // With the lock let go between, a deploy landing there opened the old log, still there, and
    // went on from its chain, then had its files deleted under it: its first runs' lines, its
    // events, its state's head and where it was in its feeds and queues were gone, saying nothing.
    // These are a few files and folders, deleted; its records, the long part, were written above
    // with the lock let go.
    let removed = {
        let mut table = deployments.lock().unwrap();
        let removed = match table.get(slug) {
            Some(dep) if dep.life.status != Status::Stopped => {
                log.with(|log| log.reopen());
                return err(409, format!("stop {slug:?} before deleting it"));
            }
            _ => table.remove(slug),
        };
        #[cfg(test)]
        hold_here("remove", slug);
        if let Some(dep) = &removed {
            // What was given up, moved beside its records before its log's files go: the only copy
            // of those runs, should a copy of its keys or a repair read them later.
            if let Some(at) = &records {
                keep_given_up(at, &segments);
            }
            dep.log.with(|log| {
                log.note_removed();
                log.delete_file();
            });
            dep.events.delete_file();
            // Its head goes, and no run of it still going writes one again.
            match &dep.state {
                Some(cell) => cell.retire(),
                None => {
                    if let Some(head) = state_head_for(deployments_path, slug) {
                        let _ = std::fs::remove_file(head);
                    }
                }
            }
            dep.arrivals.forget(deployments_path);
            inbox::forget(deployments_path, slug);
            subscriptions::forget(deployments_path, slug, &dep.folders.all.feeds);
            dequeue::forget(deployments_path, slug, &dep.folders.all.queues);
            dep.folders.all.logs.forget(slug);
        }
        removed
    };
    match removed {
        Some(dep) => {
            *given = given_up_runs.clone();
            dep.channels.close();
            dep.sockets.close_all(websockets::REMOVED);
            if let Err(e) = persist_deployments(deployments_path, deployments, Some(slug)) {
                return err(500, format!("{slug:?} is deleted, but {e}: after a restart it is deployed again"));
            }
            let mut answer = serde_json::to_value(deployment_entry(slug, &dep, None)).unwrap_or_default();
            let data_folder = deployments_path.at().and_then(HostPath::parent);
            let records = records.map(|p| match data_folder.as_deref().and_then(|d| p.strip_prefix(d).ok()).filter(|_| !sees_data) {
                Some(within) => within.display().to_string(),
                None => p.display().to_string(),
            });
            answer["records"] = serde_json::json!(records);
            if !given_up_runs.is_empty() {
                answer["given_up"] = serde_json::json!(given_up_runs);
            }
            Response::json(&answer)
        }
        None => err(404, format!("no deployment {slug:?}")),
    }
}

/// Remove a deployment held as the server started (persist.rs, `Held`): the way out of a hold
/// besides fixing its file. Everything that was its own is moved, as it is, into a folder of its
/// own beside the removed deployments' records (`deployments.logs/held/<slug>-<ms>`), never
/// deleted: its record as the deployments file had it (`record.json`, sealed as that file is), its
/// run log with its sealed segments, its events and its state head (`state-head`). No export of
/// its runs can be written from a log that doesn't open, so the files themselves are what is kept,
/// for whoever restores a key or repairs them. What they name in the store is not held for them:
/// the sweeps let it go as after any removal. Where it has seen up to in its folders, mail, feeds
/// and queues is forgotten, as any removal forgets it. Its name is then free: a deploy under it
/// starts on no file of the old one.
///
/// All of it or none: a file that can't be moved, or a deployments file that can't be written
/// without it, puts back what was moved and leaves it held, in the table and on disk. (Between
/// the two, another request's save writes the file without it too; if this one's then fails, the
/// file lacks it until the next save that goes through, which writes it again. One lock over the
/// removal and its save would close that, and `persist_deployments` takes the table's lock
/// itself, for the reasons it gives.) A removal
/// half done would start, the next time, as a deployment with no log (run 0 again, on its old
/// state) or no state. It needn't be stopped first: it runs nothing.
fn remove_held(deployments: &Mutex<BTreeMap<String, Deployment>>, deployments_path: &Place, slug: &str, sees_data: bool) -> Response {
    let at_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let aside: Option<PathBuf> = deployments_path.beside("logs").map(|logs| PathBuf::from(logs).join("held").join(format!("{slug}-{at_ms}")));
    let log = recorder::file_for(deployments_path, slug);
    let head = state_head_for(deployments_path, slug);
    // Each file of its own that is there, and the name it is moved aside under: its head, named
    // for its slug alone, as what it is.
    let its: Vec<(PathBuf, std::ffi::OsString)> = [log.clone(), log.as_ref().map(|f| f.with_extension("sealed")), log.as_ref().map(|f| f.with_extension("events.jsonl"))]
        .into_iter()
        .flatten()
        .map(|p| (p.clone(), p.file_name().unwrap_or_default().to_os_string()))
        .chain(head.map(|h| (h, "state-head".into())))
        .filter(|(p, _)| p.exists())
        .collect();
    // What was moved is put back, newest first; its record's copy and the folder, if empty, go.
    let put_back = |moved: &[(PathBuf, PathBuf)], aside: &Path| {
        let mut left = Vec::new();
        for (from, to) in moved.iter().rev() {
            if let Err(e) = std::fs::rename(to, from) {
                eprintln!("holon: {slug:?}: {} couldn't be put back at {}: {e}", to.display(), from.display());
                left.push(to.display().to_string());
            }
        }
        if left.is_empty() {
            let _ = std::fs::remove_file(aside.join("record.json"));
            let _ = std::fs::remove_dir(aside);
        }
        left
    };
    let not_removed = |why: &str, left: Vec<String>| match left.is_empty() {
        true => err(500, format!("\"{slug}\" was not removed: {why}. It is still paused, as it was.")),
        // Said in full to the admin (stderr, above); here, that a person must look.
        false => err(500, format!("\"{slug}\" was not removed: {why}. {} of its files could not be put back from where they were being moved. Put them back by hand before the server is restarted: the server's output names them.", left.len())),
    };
    // It stays in the table, held, until the file is written without it and what was its own is
    // cleared (`Held::removing`): its name can't be deployed meanwhile, so nothing cleared below
    // is ever a new deployment's (the race `handle_delete_deployment` clears under its lock for).
    let moved = {
        let mut table = deployments.lock().unwrap();
        let Some(held) = table.get_mut(slug).and_then(|dep| dep.held.as_mut()).filter(|held| !held.removing) else {
            return err(409, format!("\"{slug}\" is already being removed, or changed while it was. Try again."));
        };
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        if let Some(aside) = &aside {
            let record = serde_json::to_vec_pretty(&[&held.record]).map_err(std::io::Error::other);
            let done = std::fs::create_dir_all(aside)
                .and_then(|()| crate::at_rest::write_table(&aside.join("record.json"), crate::at_rest::role::DEPLOYMENTS, &record?))
                .and_then(|()| {
                    its.iter().enumerate().try_for_each(|(i, (from, name))| {
                        // A test makes a move fail where the disk would: the first, or one partway.
                        if crate::faults::failing("a held deployment's move").is_some_and(|partway| i > 0 || !partway) {
                            return Err(crate::faults::error("a held deployment's move"));
                        }
                        let to = aside.join(name);
                        std::fs::rename(from, &to).map(|()| moved.push((from.clone(), to)))
                    })
                });
            if let Err(e) = done {
                eprintln!("holon: {slug:?}'s files couldn't be moved to {}: {e}", aside.display());
                return not_removed("its files couldn't be moved aside", put_back(&moved, aside));
            }
        }
        held.removing = true;
        moved
    };
    // The file without it. One that can't be written still names it: it is held again, its files
    // back, and the next save writes its record as before.
    let saved = persist_deployments(deployments_path, deployments, Some(slug));
    let mut table = deployments.lock().unwrap();
    if let Err(e) = saved {
        if let Some(held) = table.get_mut(slug).and_then(|dep| dep.held.as_mut()) {
            held.removing = false;
        }
        let left = aside.as_deref().map(|aside| put_back(&moved, aside)).unwrap_or_default();
        return not_removed(&e, left);
    }
    let Some(removed) = table.remove(slug) else { return err(404, format!("no deployment {slug:?}")) };
    // Under the table's lock, as any removal clears them: no deployment has its name yet.
    if let Some(arrivals) = deployments_path.beside("arrivals") {
        let _ = std::fs::remove_file(PathBuf::from(arrivals).join(format!("{slug}.json")));
    }
    inbox::forget(deployments_path, slug);
    subscriptions::forget(deployments_path, slug, &removed.folders.all.feeds);
    dequeue::forget(deployments_path, slug, &removed.folders.all.queues);
    removed.folders.all.logs.forget(slug);
    // What its log's opening left in the admin's warnings goes with it, as with any removal.
    if let Some(log) = &log {
        crate::failing::note_file(deployments_path, recorder::RUNS_UNREAD_AT_START, &log.display().to_string(), Ok(()));
    }
    drop(table);
    let mut answer = serde_json::to_value(deployment_entry(slug, &removed, None)).unwrap_or_default();
    let data_folder = deployments_path.at().and_then(HostPath::parent);
    let moved = aside.filter(|p| p.exists()).map(|p| match data_folder.as_deref().and_then(|d| p.strip_prefix(d).ok()).filter(|_| !sees_data) {
        Some(within) => within.display().to_string(),
        None => p.display().to_string(),
    });
    answer["moved_aside"] = serde_json::json!(moved);
    Response::json(&answer)
}

/// Where a removed deployment's run records are kept: beside the logs, in `removed/`, by its slug
/// and when it was removed (`shop-runs-1762963200000.json.gz`), and, when its retention lets runs
/// go by age, until when (`…-until-<ms>`: the housekeeping lets them go then, to the backup first
/// when there is one, storage.rs `expire_removed`). None without a data folder.
pub(crate) fn removed_file(deployments_path: &Place, slug: &str, at_ms: u64, until_ms: Option<u64>) -> Option<PathBuf> {
    deployments_path.beside("logs").map(|logs| PathBuf::from(logs).join("removed").join(crate::storage::removed_name(slug, at_ms, until_ms)))
}

/// Write a deployment's log and timeline (`held`: its log, its secrets' redactor, its events and
/// their head; `read`, its log's read to its head) as an export, gzipped and sealed as a
/// backup's is (storage.rs, at_rest.rs §5.5; `holon verify` opens it with the data folder's
/// keys), naming the runs `given_up` in it, sealed with it: kept as long as its retention would
/// have kept its newest run. Where it went, or None with no data folder or nothing on record.
///
/// Written as its log is read, a line at a time: read, written as JSON, gzipped and sealed as it
/// goes (verify.rs `write_export`, at_rest.rs `Pieces`), so what it holds is about one run's line
/// whatever the log keeps; read whole first, three to four times the log's bytes were held at
/// once (540 MiB of runs took the server from 256 MiB to 2 GiB for a few seconds, 2026-12-02).
/// The export in it is what writing it whole made, byte for byte. Written aside and renamed in
/// once whole (`sealing::write_private_with`): a read or a write that fails leaves none.
#[allow(clippy::too_many_arguments)]
fn keep_records(
    store: &SharedStore,
    folders: &folders::Folders,
    deployments_path: &Place,
    slug: &str,
    (log, redactor, events, events_head): (Arc<recorder::LogCell>, crate::secrets::Redactor, Vec<String>, String),
    read: recorder::Removal,
    given_up: Vec<verify::GivenUp>,
    at_ms: u64,
) -> Result<Option<PathBuf>, Kept> {
    let max_age_ms = log.with(|log| log.max_age_ms());
    let Some(to) = removed_file(deployments_path, slug, at_ms, max_age_ms.map(|age| at_ms.saturating_add(age))) else { return Ok(None) };
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Kept::Unwritten(e.to_string()))?;
    }
    let head = read.head.clone();
    let around = verify::Around { slug, head: &head, events: &events, events_head: &events_head, given_up: &given_up };
    let mut unread = None;
    let written = crate::at_rest::write_sealed_with(&to, &crate::at_rest::deployment(slug), &crate::at_rest::role::export(slug), |sealed| {
        let mut gz = flate2::write::GzEncoder::new(sealed, flate2::Compression::default());
        let lines = verify::write_export(&mut gz, store, folders, Some(&redactor), around, |each| {
            read.each_to_head(each).map_err(|e| {
                unread = Some(e);
                std::io::Error::other("its run log can't all be read")
            })
        })?;
        gz.finish()?;
        // Nothing on record: no file.
        Ok(lines > 0 || !events.is_empty() || !given_up.is_empty())
    });
    match (written, unread) {
        (_, Some(e)) => Err(Kept::Unread(e)),
        (Ok(true), None) => Ok(Some(to)),
        (Ok(false), None) => Ok(None),
        (Err(e), None) => Err(Kept::Unwritten(e.to_string())),
    }
}

/// Why a removed deployment's records weren't kept ([`keep_records`]).
enum Kept {
    /// Its log couldn't all be read, as a read before them fails (`recorder::NotGivenUp::Read`).
    Unread(std::io::Error),
    /// They couldn't be written: why, for the admin.
    Unwritten(String),
}

/// What a removal whose log's read didn't go answers (`handle_delete_deployment`): nothing kept,
/// nothing removed. The runs it can't read now, by number alone (no place, no system's words:
/// those are the admin's warnings'), and how to give them up.
fn not_removed(slug: &str, give_up: &[(u64, u64)], not: recorder::NotGivenUp) -> Response {
    let told = format!("{slug:?}'s run records couldn't be kept, so nothing was removed");
    let how = |now: &[(u64, u64)]| format!("to remove it anyway, giving them up (an admin's to do): holon remove {slug} --yes --give-up {}", give_up_arg(now));
    match not {
        recorder::NotGivenUp::Named(now) if give_up.is_empty() => err(500, format!("{told}: {} can't be read; {}", runs_said(&now), how(&now))),
        recorder::NotGivenUp::Named(now) => err(
            409,
            format!("nothing was removed: the runs of {slug:?} that can't be read now are {}, not {}; {}", spans_said(&now), spans_said(&recorder::joined(give_up.iter().copied())), how(&now)),
        ),
        recorder::NotGivenUp::Unknown => err(
            500,
            format!("{told}: what of its run log can't be read isn't known by run (the server's warnings say why), so none of it can be given up: make it readable again, or restore it from a copy of the data folder"),
        ),
        recorder::NotGivenUp::Read(e) => err(500, crate::failing::Failed::reason(told, format!("{slug:?}'s run records: its run log can't all be read: {e}")).said()),
    }
}

/// Where the sealed segments of a removed deployment's log whose runs were given up are kept:
/// beside its records, in a folder named after them (`shop-runs-1762963200000.given-up/`), each
/// by its own name. They go when the records do (storage.rs `expire_removed`).
pub(crate) fn given_up_dir(records: &std::path::Path) -> PathBuf {
    let name = records.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    records.with_file_name(format!("{}.given-up", name.strip_suffix(".json.gz").unwrap_or(&name)))
}

/// Move `segments`, given up, beside `records` ([`given_up_dir`]), copied where they can't be
/// moved: the only copy of those runs. One that can't be kept is said on stderr, for the admin;
/// it goes with its log.
fn keep_given_up(records: &std::path::Path, segments: &[PathBuf]) {
    if segments.is_empty() {
        return;
    }
    let dir = given_up_dir(records);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("holon: warning: {} can't be made, and the sealed segments given up go with their log: {e}", dir.display());
        return;
    }
    for segment in segments {
        let Some(name) = segment.file_name() else { continue };
        let to = dir.join(name);
        if let Err(e) = std::fs::rename(segment, &to).or_else(|_| std::fs::copy(segment, &to).map(drop)) {
            eprintln!("holon: warning: the sealed segment {} was given up, and can't be kept in {}: it goes with its log: {e}", segment.display(), dir.display());
        }
    }
}

/// Runs, as an answer says them: `run 7`, `runs 137 to 147`, `runs 137 to 147 and 286 to 298`.
pub(crate) fn runs_said(spans: &[(u64, u64)]) -> String {
    format!("{} {}", if matches!(spans, [(a, b)] if a == b) { "run" } else { "runs" }, spans_said(spans))
}

/// Runs, listed: `7`, `137 to 147`, `137 to 147 and 286 to 298`, `none`.
pub(crate) fn spans_said(spans: &[(u64, u64)]) -> String {
    let each: Vec<String> = spans.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a} to {b}") }).collect();
    match each.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "none".into(),
    }
}

/// Runs as `--give-up` and `?give_up=` take them: `137-147,286-298`.
pub(crate) fn give_up_arg(spans: &[(u64, u64)]) -> String {
    spans.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(",")
}

/// `?give_up=`'s runs: first-last spans, or single runs, by commas (`137-147,286-298`).
pub(crate) fn parse_give_up(text: &str) -> Result<Vec<(u64, u64)>, String> {
    text.split(',')
        .map(|span| {
            let span = span.trim();
            let (first, last) = span.split_once('-').unwrap_or((span, span));
            match (first.trim().parse::<u64>(), last.trim().parse::<u64>()) {
                (Ok(first), Ok(last)) if first <= last => Ok((first, last)),
                _ => Err(format!("give_up names runs, first-last by commas (137-147,286-298): {span:?} isn't one")),
            }
        })
        .collect()
}

/// Bump a deployment's trigger/error counters after a fire attempt — a small, shared tail
/// step for its runs (an action's, a clock's tick, a file's). Locks the table only
/// briefly; if the deployment was deleted concurrently between the earlier lookup and this
/// call, this quietly no-ops rather than panicking, the same defensive shape
/// `fire_one_clock_tick`'s own history write-back already uses.
pub(crate) fn record_trigger(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, ended: recorder::Ending) {
    if let Some(dep) = deployments.lock().unwrap().get_mut(slug) {
        dep.count_run(ended);
    }
}

impl Deployment {
    /// One run counted, failed or not: its run and failure counts and its session's, all kept by
    /// the deployments file, so marked for the periodic sync to write (`counts_changed`), as an
    /// unrecorded run's tally is. A run doesn't write the file itself (request-path-L4.md, C3).
    /// Whether it failed is the one rule's, for every kind of run ([`recorder::Ending::failed`]):
    /// a kind hands it how its run ended, never its own verdict.
    pub(crate) fn count_run(&mut self, ended: recorder::Ending) {
        let is_error = ended.failed();
        self.trigger_count += 1;
        if is_error {
            self.error_count += 1;
        }
        self.life.record(is_error);
        self.counts_changed = true;
    }
}

/// `POST /trigger/<slug>`, naming no action: how its actions are run, if it has any.
pub(crate) fn unnamed_action(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Response {
    match deployments.lock().unwrap().get(slug).and_then(|d| d.server.as_ref()?.actions.first().map(|a| a.name.clone())) {
        Some(name) => err(400, format!("this deployment's actions run by name: POST /trigger/{slug}/{name}")),
        None => Response::empty_404(),
    }
}

/// `POST /trigger/<slug>/<name>`: run the deployment's action `name` by hand, what was sent the
/// body as JSON (nothing is `{}`). Its handler alone runs, logged as a trigger run under its label
/// (`action reset`) with what was sent and who ran it. The answer is `{answer, seq}`: the
/// respond's body (`null` for an action that only writes) and the run's log entry. A respond's
/// error (its `missing`) answers with its status; a run that failed, with why in its log. An
/// agent runs only an action its grant lets agents run (`AgentRuns("reset")`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_post_action(
    store: &SharedStore,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    deployments_path: &Place,
    slug: &str,
    name: &str,
    request: &Request,
    by: Option<&str>,
    who: &Caller,
) -> Response {
    let bytes = match read_body(request) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let input = String::from_utf8(bytes).map_err(|_| "what is sent to an action is JSON, and this isn't UTF-8 text".to_string()).and_then(|text| {
        if text.trim().is_empty() {
            Ok(Value::Record(Default::default()))
        } else {
            holon_core::parse_json(&text).ok_or_else(|| "what is sent to an action is JSON, and this isn't".to_string())
        }
    });
    let ran = run_action(store, deployments, deployments_path, slug, name, input, by, by, Some(who), &[]);
    if ran.status == 404 && ran.reply.is_null() {
        return Response::empty_404();
    }
    Response::json(&ran.reply).with_status_code(ran.status)
}

/// What running an action came to: the reply a caller over HTTP gets, and, for a flow's call, the
/// answer as a value and the run's number (docs/L4s/triggers-L4.md §9).
pub(crate) struct ActionRan {
    pub(crate) status: u16,
    /// `{answer, seq}`; a run that waits, `{answer: null, seq, waiting: true}`; why it didn't run,
    /// `{error}`; no deployment, `null` with a 404.
    pub(crate) reply: serde_json::Value,
    /// What it answered, as the reply says it (redacted as it is): none for an action that only
    /// writes, or that didn't run.
    pub(crate) answer: Option<Value>,
    /// The run's number in the deployment's log, when it ran.
    pub(crate) seq: Option<u64>,
    /// It parked at an `await`: the run goes on when the event arrives.
    pub(crate) waiting: bool,
    /// Each point it parked at, with the token that resumes it there: what a start hands back
    /// (calls.rs).
    pub(crate) waiting_at: Vec<(String, String)>,
    /// Why it didn't answer, in words.
    pub(crate) error: Option<String>,
    /// Which refusal or failure it was, for a flow's call to say as `error`.
    pub(crate) why: Option<&'static str>,
}

impl ActionRan {
    fn refused(status: u16, why: &'static str, message: impl Into<String>) -> ActionRan {
        let message = message.into();
        ActionRan { status, reply: serde_json::json!({ "error": message }), answer: None, seq: None, waiting: false, waiting_at: Vec::new(), error: Some(message), why: Some(why) }
    }
}

/// An action's answer, from its run's first output: the respond's envelope's status and body, or
/// (an action that only writes) an effect's 200 and nothing; anything else, a 200 and itself.
/// What its line says (`response_body`, [`action_json`]), and what `holon verify` makes again.
pub(crate) fn action_answer(first: Option<Value>) -> (u16, Option<Value>) {
    match first {
        Some(Value::Record(f)) if matches!(f.get("status"), Some(Value::Number(_))) => {
            let Some(Value::Number(n)) = f.get("status") else { unreachable!() };
            (*n as u16, f.get("body").cloned())
        }
        Some(Value::Effect { .. }) => (200, None),
        Some(other) => (200, Some(other)),
        None => (500, None),
    }
}

/// An action's answer as JSON, `null` for none; none for one with no JSON form.
pub(crate) fn action_json(answer: Option<&Value>) -> Option<String> {
    answer.map_or(Some("null".to_string()), holon_core::stringify_json)
}

/// Run the deployment `slug`'s action `name` with `input` (or why that isn't one: a 400), as `by`,
/// and say what came of it. `chain` is the flows whose calls led here, the first being the caller
/// that started it (empty for a person's or an agent's run): the run carries it, so a flow called
/// down a chain can't call one already in it, and the chain can't run past `max_call_depth`. `who`
/// is whoever runs it over HTTP, whom `can` asks whether they may; none for a flow's call, which its
/// grant lets (calls.rs).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_action(
    store: &SharedStore,
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    deployments_path: &Place,
    slug: &str,
    name: &str,
    input: Result<Value, String>,
    by: Option<&str>,
    started_by: Option<&str>,
    who: Option<&Caller>,
    chain: &[String],
) -> ActionRan {
    let (action, state, permit, vault, folders, channels) = {
        let deployments = deployments.lock().unwrap();
        let Some(dep) = deployments.get(slug) else {
            return ActionRan { status: 404, reply: serde_json::Value::Null, answer: None, seq: None, waiting: false, waiting_at: Vec::new(), error: Some(format!("no deployment {slug:?}")), why: Some("not_found") };
        };
        if dep.life.status != Status::Running {
            return ActionRan::refused(409, "not_running", format!("{slug:?} is {}", status_word(dep.life.status)));
        }
        let Some(action) = dep.server.as_ref().and_then(|s| s.action(name)) else {
            return ActionRan::refused(404, "no_action", format!("{slug:?} has no action {name:?}"));
        };
        // An agent runs only what its grant lets agents run, as a person granted it.
        let agents_may = dep.grant.items.contains(&format!("AgentRuns({name:?})"));
        if let Some(Err(refusal)) = who.map(|who| can(who, Action::RunCall, &Resource::Action { slug, name, agents_may })) {
            return ActionRan::refused(403, "refused", refusal.0);
        }
        (action.clone(), dep.state.clone(), Arc::clone(&dep.permit), Arc::clone(&dep.secrets), Arc::clone(&dep.folders), Arc::clone(&dep.channels))
    };
    let input = match input {
        Ok(input) => input,
        Err(why) => return ActionRan::refused(400, "bad_input", why),
    };
    let failed_to_start = |message: String| {
        record_trigger(deployments, slug, recorder::Ending::not_started());
        ActionRan::refused(500, "failed", message)
    };
    let resolver = match closure(store, action.handler) {
        Ok(r) => r,
        Err(e) => return failed_to_start(format!("store error while materializing closure: {e:?}")),
    };
    let Some(handler) = resolver.resolve(&action.handler) else {
        return failed_to_start("the action's handler no longer resolves in the store".into());
    };

    let epoch_seconds = clock_seconds();
    let sourced = [(Capability::Clock, Value::Number(epoch_seconds as f64)), (Capability::Random, random_bytes())];
    let started = started_now();
    let inputs = [Some(input.clone())];
    let mut waits = RunWaits { folders: Some(folders), channels: Some(channels), slug: Some(slug.to_string()), chain: chain.to_vec(), started_by: started_by.map(String::from), ..Default::default() };
    let resolver = holon_module::WithEngine::new(&resolver, holon_module::shared());
    // As a route's (listeners.rs): an unrecorded run keeps no timeline, and is never logged, failed
    // or not (resilience-audit-L4.md, §2.8).
    waits.recorded_at(permit.log_level(Some(&action.label), action.log));
    let run = fire_with_state(handler, &inputs, &resolver, store, state.as_ref(), &sourced, &permit, false, &vault, &mut waits, None);

    let (status, answer) = action_answer(run.outputs.first().cloned().flatten());
    let mut entry = run_entry("trigger", started, &sourced, &run);
    entry.route = Some(action.label.clone());
    entry.request = Some(SValue::from_core(&input));
    entry.by = by.map(String::from);
    let answer_json = action_json(answer.as_ref());
    // A line of it that failed outside a `try` (2f): it doesn't answer its `return`, and its
    // record says why, `{"error": "Name: message"}`, as a route's 500 does; withheld in every run
    // where whether it failed is a secret's to say (`FiredRun::uncaught_tied`).
    let reason = run.uncaught_said();
    entry.response_body = Some(match &reason {
        Some(r) if r == crate::taint::WITHHELD => r.clone(),
        Some(r) => serde_json::json!({ "error": r }).to_string(),
        None if run.withholds_output(0) => crate::taint::WITHHELD.to_string(),
        None => answer_json.clone().unwrap_or_default(),
    });
    match durable::park_if_waiting(deployments, store, slug, &action.handler, "trigger", Some(action.label.clone()), action.log, &inputs, &sourced, &run, &waits) {
        Ok(names) => entry.parked = names,
        Err(e) => entry.error = Some(e),
    }
    // A run that waits has no answer yet, which isn't a failure (its log entry says it waits).
    // How it ended: what it answered, with its record; counted by the one rule.
    let ended = recorder::Ending { error: run.error.is_some() || entry.error.is_some(), status: Some(status), ..recorder::Ending::of(&entry) };
    let failed = ended.failed();
    record_trigger(deployments, slug, run.counted(ended));
    // A failed one says so in its entry (an unrecorded action's tally takes it from there).
    if failed {
        entry.status = Some(status.max(500));
    }
    let (parked_any, error) = (!entry.parked.is_empty(), entry.error.is_some());
    // One stopped at one of its limits: whoever ran it is told which, as a route's caller is
    // (`FiredRun::limit_said`).
    let limit = run.limit_said(entry.error.as_deref()).map(str::to_string);
    // Where it waits, each point with its token, for a start to hand back: derived from the run's
    // id as the run's own `resume_token` is. Not an approval's: people decide it, and no token does.
    let waiting_at: Vec<(String, String)> = match &waits.run_id {
        Some(id) => entry
            .parked
            .iter()
            .filter(|name| run.waiting.iter().any(|w| &w.name == *name && w.approval.is_none()))
            .map(|name| (name.clone(), durable::token_for(id, name)))
            .collect(),
        None => Vec::new(),
    };
    // The seq its entry got, not the next one read beforehand: another run may log between.
    let (seq, kept) = log_run(deployments, slug, entry, Redactor::tokens(&waits.tokens).and(Redactor::handed(&calls::handed(&run.rounds))), action.log).map_or((None, Ok(())), |l| (l.seq, l.kept));
    // The state is kept by its head, written as the change landed (claims.rs); the deployments
    // file changes only with the deployment's definition, here its waiting runs.
    let saved = if parked_any { persist_deployments(deployments_path, deployments, Some(slug)) } else { Ok(()) };
    let ran = |status: u16, reply: serde_json::Value, answer: Option<Value>, waiting: bool, error: Option<String>, why: Option<&'static str>| ActionRan { status, reply, answer, seq, waiting, waiting_at: if waiting { waiting_at.clone() } else { Vec::new() }, error, why };
    // A strict run whose record isn't on disk isn't answered as done: it may not be on record.
    if let Err(e) = kept {
        let message = format!("the action ran, but {e}");
        return ran(500, serde_json::json!({ "error": message }), None, false, Some(message), Some("failed"));
    }
    if error {
        // A recorded run is in its log; an unrecorded one isn't, failed or not: its tally keeps the
        // last failure.
        let message = match seq {
            Some(seq) => format!("the action failed: its run log says why (entry {seq})"),
            None => "the action failed; its runs aren't logged (it is unrecorded): its tally keeps the last failure".to_string(),
        };
        // A flow's call is told only that it failed and where, as for a line that failed (below).
        let said = limit.unwrap_or_else(|| message.clone());
        return ran(500, serde_json::json!({ "error": said }), None, false, Some(message), Some("failed"));
    }
    // A line of it failed outside a `try` (2f): it failed, as an awaited async function that
    // throws rejects, so a flow that awaited it gets a failure (core's `CALL_FAILS`), and whoever
    // ran it is answered 500 with why, as a route's caller is. A flow's call is told only that it
    // failed and where its log says why: the other flow's record keeps its words, not the caller's.
    if run.failed_uncaught() {
        let message = match seq {
            Some(seq) => format!("the action failed: its run log says why (entry {seq})"),
            None => "the action failed; its runs aren't logged (it is unrecorded)".to_string(),
        };
        let said = reason.filter(|r| r != crate::taint::WITHHELD).unwrap_or_else(|| message.clone());
        let mut reply = serde_json::json!({ "error": said });
        Redactor::of(&vault).json(&mut reply);
        return ran(500, reply, None, false, Some(message), Some("failed"));
    }
    // One that waits, not saved, isn't answered as waiting: after a restart it isn't.
    if let Err(e) = saved {
        let message = format!("the action's run waits, but {e}: after a restart it isn't waiting");
        return ran(500, serde_json::json!({ "error": message }), None, false, Some(message), Some("failed"));
    }
    if parked_any {
        return ran(202, serde_json::json!({ "answer": null, "seq": seq, "waiting": true }), None, true, None, Some("waiting"));
    }
    let Some(answer_json) = answer_json else {
        let message = "the action's answer has no JSON form".to_string();
        return ran(500, serde_json::json!({ "error": message }), None, false, Some(message), Some("failed"));
    };
    let answer: serde_json::Value = if run.secret_fed.derives_output(0) {
        serde_json::Value::String(crate::taint::WITHHELD.to_string())
    } else {
        serde_json::from_str(&answer_json).unwrap_or_default()
    };
    let mut reply = if (200..300).contains(&status) { serde_json::json!({ "answer": answer, "seq": seq }) } else { answer };
    Redactor::of(&vault).json(&mut reply);
    Redactor::tokens(&waits.tokens).json(&mut reply);
    // What a flow's call is answered with: the reply's answer, as it was redacted.
    let said = reply.get("answer").filter(|a| !a.is_null()).and_then(|a| holon_core::parse_json(&a.to_string()));
    // An action whose `return` gave nothing answers 404 to whoever ran it, and to a flow's call it
    // answered nothing (2f): an async function that returns `undefined` resolves, it doesn't
    // reject, so the call has no answer and no failure, as one that only writes.
    let nothing = status == 404 && said.is_none();
    let message = (!(200..300).contains(&status) && !nothing).then(|| format!("the action answered {status}"));
    let why = message.as_ref().map(|_| "failed");
    ran(status, reply, said, false, message, why)
}

/// `GET /deployments/<slug>/log?after=<seq>&limit=<n>` — the flow log past `after` (all of it
/// without), oldest first, at most `limit` (default 200) newest. `next` is the seq the next
/// entry will get, so a poller can ask for `after=next-1`. `head` is the hash of the newest
/// entry's line, and `breaks` the seqs of entries that don't follow the one before them: the log
/// file was changed outside holon there (recorder.rs). `tallies` counts the runs of its unrecorded
/// handlers, by label (`{runs, failed, total_ms, last_at_ms, last_failure}`): the log holds none of
/// their runs, failed or not. `syncs` is how many times its file was synced to disk since the
/// server started (one sync covers every run written before it: group commit). `limit=0` asks for
/// the counts alone, without looking at the runs it keeps. `through=<seq>` stops at that run
/// (`after=N-1&through=N` is run N alone, however many came after it). `brief=1` makes each run
/// brief ([`crate::recorder::brief`]): its values cut to their first part, its timeline left out,
/// for a page listing many. Each run whole, its steps and values: run.steps' (can.rs; the audit
/// register's R55). Whole runs come a page of at most [`crate::recorder::PAGE_BYTES`] of their
/// lines at a time, the newest that fit (and the newest asked for, however long): `earlier` then
/// names the newest left out, and `through=<earlier>` asks for the next page.
pub(crate) fn handle_get_log(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, request: &Request) -> Response {
    log_page(deployments, slug, request, true)
}

/// `GET /deployments/<slug>/log/heads?after=<seq>&limit=<n>` — the list of runs, run.view's: as
/// `…/log` pages them, each run as [`RunHead`](crate::recorder::RunHead) says it, never its values;
/// and the counts of its unrecorded handlers' runs, their last failure without its error.
pub(crate) fn handle_get_log_heads(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, request: &Request) -> Response {
    log_page(deployments, slug, request, false)
}

/// A page of `slug`'s log: its runs `whole`, or as the list of runs says them.
fn log_page(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, request: &Request, whole: bool) -> Response {
    let after = request.get_param("after").and_then(|a| a.parse::<u64>().ok());
    let through = request.get_param("through").and_then(|t| t.parse::<u64>().ok());
    let limit = request.get_param("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(200);
    let brief = request.get_param("brief").is_some_and(|b| b == "1" || b == "true");
    // The table only to find the log (and the counts of its unrecorded handlers' runs, which
    // the log doesn't hold), so a page reading it never holds up another deployment.
    let Some((log, tallies, lost)) = deployments.lock().unwrap().get(slug).map(|dep| (Arc::clone(&dep.log), dep.tallies.clone(), dep.events.lost())) else {
        return err(404, format!("no deployment {slug:?}"));
    };
    // Planned under one lock, so the entries, the head and the breaks agree; the older runs read
    // from its file with the lock released (R8).
    // Whole runs are a page of at most PAGE_BYTES of their lines; a brief or a head is made of each
    // run as it is read, one run whole at a time, and isn't bounded so (each is short).
    let shortened = brief || !whole;
    let most = if shortened { u64::MAX } else { crate::recorder::page_bytes() };
    let (wanted, next, head, breaks) =
        log.with(|log| ((limit > 0).then(|| log.plan_page(after, through, limit, most)), log.next_seq(), log.head().to_string(), log.breaks().to_vec()));
    let syncs = log.syncs();
    let tallies = if whole {
        tallies
    } else {
        tallies.into_iter().map(|(label, tally)| (label, Tally { last_failure: tally.last_failure.map(|f| Failure { error: None, ..f }), ..tally })).collect()
    };
    // The page's runs a start named lost, by their commit (`Events::lost`), marked as they are read.
    let mut marks = BTreeMap::new();
    let mark = |marks: &mut BTreeMap<u64, LostMark>, e: &crate::recorder::LogEntry| {
        if let Some(&(event, why)) = crate::events::named(&lost, e.commit.as_ref()) {
            marks.insert(e.seq, LostMark { event, why, said: lost_said(why).to_string() });
        }
    };
    macro_rules! page {
        ($entries:expr, $earlier:expr, $marks:expr) => {
            LogPage { entries: $entries, next, head: &head, breaks: &breaks, tallies: &tallies, syncs, earlier: $earlier, lost: $marks }
        };
    }
    let read = match wanted {
        None => return Response::json(&page!(Vec::<()>::new(), None, &BTreeMap::new())),
        Some(w) if whole && brief => {
            let mut briefs = Vec::new();
            let read = w.read_each(|e| {
                mark(&mut marks, &e);
                briefs.push(crate::recorder::brief(&e))
            });
            read.map(|earlier| Response::json(&page!(briefs, earlier, &marks)))
        }
        Some(w) if whole => w.read_page().map(|(entries, earlier)| {
            entries.iter().for_each(|e| mark(&mut marks, e));
            Response::json(&page!(entries, earlier, &marks))
        }),
        Some(w) => {
            let mut heads: Vec<crate::recorder::RunHead> = Vec::new();
            let read = w.read_each(|e| {
                mark(&mut marks, &e);
                heads.push((&e).into())
            });
            read.map(|earlier| Response::json(&page!(heads, earlier, &marks)))
        }
    };
    read.unwrap_or_else(|_| err(500, crate::recorder::runs_unread(slug)))
}

/// A page of a log, as `GET …/log` and `…/log/heads` answer it: written as it is, its runs never
/// made a JSON value first (that and the text took several times the runs' size).
#[derive(Serialize)]
struct LogPage<'a, E: Serialize> {
    entries: Vec<E>,
    next: u64,
    head: &'a str,
    breaks: &'a [u64],
    tallies: &'a BTreeMap<String, Tally>,
    syncs: u64,
    /// The newest run asked for that the page leaves out (by `limit`, or as the runs past it
    /// would take the page past [`crate::recorder::PAGE_BYTES`]), older than every run on it:
    /// `through=<earlier>` asks for the next page. Absent when it holds every run asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    earlier: Option<u64>,
    /// The page's runs a start named lost (`Event::lost`, matched by their commit), by seq: their
    /// line is what they did, their state isn't on disk. Absent when none was.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    lost: &'a BTreeMap<u64, LostMark>,
}

/// How a page of runs marks one a start named lost ([`LogPage::lost`]).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct LostMark {
    /// The event that names it (`Event::seq`).
    pub(crate) event: u64,
    pub(crate) why: crate::events::LostWhy,
    /// How it is said. A draft: the words are the owner's to set.
    pub(crate) said: String,
}

/// What a page of runs says of a run a start named lost: the owner's words, settled 2026-12-11.
pub(crate) fn lost_said(why: crate::events::LostWhy) -> &'static str {
    match why {
        crate::events::LostWhy::AfterHead => "the state it saved didn't reach the disk before the server stopped; the server started again from the state before it",
        crate::events::LostWhy::LaterState => "the state it saved didn't reach the disk before the server stopped; the server started again from an earlier state",
    }
}

/// Keep a flow's text in the content store, as a text value: its hash (hex).
fn store_text(store: &SharedStore, text: &str) -> Result<String, String> {
    store.clone().put_value(&Value::Text(text.to_string())).map(|h| to_hex(&h)).map_err(|e| format!("{e:?}"))
}

/// A text value of the content store, by its hash (hex).
fn stored_text(store: &SharedStore, at: Option<&str>) -> Option<String> {
    match store.get_value(&parse_hash(at?)?).ok()?? {
        Value::Text(text) => Some(text),
        _ => None,
    }
}

/// A version's text, from the content store.
fn version_text(store: &SharedStore, version: &Version) -> Option<String> {
    stored_text(store, version.text_ref.as_deref())
}

/// A version's hand-drawn layout, from the content store.
fn version_layout(store: &SharedStore, version: &Version) -> Option<holon_author::kept_layout::Layout> {
    serde_json::from_str(&stored_text(store, version.layout_ref.as_deref())?).ok()
}

/// A deployment's versions as this release keeps them, from what a file of any release held:
/// each numbered, and `current` last unless it is there already. Files before rc.30 kept only
/// earlier versions (the last 10), without what their deploys asked: those don't restore.
pub(crate) fn complete_versions(kept: Vec<Version>, current: Version) -> Vec<Version> {
    let mut versions: Vec<Version> = Vec::with_capacity(kept.len() + 1);
    let mut next = 1;
    for mut v in kept.into_iter().chain(std::iter::once(current)) {
        if v.number == 0 {
            // The current version, when the file already ends with it.
            if versions.last().is_some_and(|last| last.unit == v.unit) {
                continue;
            }
            v.number = next;
        }
        next = v.number + 1;
        versions.push(v);
    }
    versions
}

/// `GET /deployments/<slug>/text` — the text its current version was compiled from, with where its
/// canvas was drawn by hand, as `{unit, version, text, layout}`: whoever shows its code, its canvas
/// or a run on it compiles the text (docs/L4s/text-deploy-plan.md) and puts the layout on it
/// (`kept_layout::apply`). With `?unit=<hex>`, the text of that code (the current one, or an
/// earlier one), for a run logged on it: the newest version deployed with it that keeps one; with
/// `?version=<n>`, that version's own, none if it was deployed as a unit alone.
pub(crate) fn handle_get_text(store: &SharedStore, deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str, request: &Request) -> Response {
    let deployments = deployments.lock().unwrap();
    let Some(dep) = deployments.get(slug) else { return err(404, format!("no deployment {slug:?}")) };
    let answer = |v: &Version, text: String| Response::json(&serde_json::json!({ "unit": v.unit, "version": v.number, "text": text, "layout": version_layout(store, v) }));
    if let Some(n) = request.get_param("version") {
        let Some(v) = n.parse::<u32>().ok().and_then(|n| dep.versions.iter().find(|v| v.number == n)) else {
            return err(404, format!("{slug:?} has no version {n}"));
        };
        return match version_text(store, v) {
            Some(text) => answer(v, text),
            None => err(404, format!("version {n} of {slug:?} keeps no text: it was deployed as a unit alone, or by a release before flows were kept as their text")),
        };
    }
    // By code, not by version: any text compiled to that unit is its text, the current version's
    // included, so a run is shown on its code even when the version it ran on was deployed as a
    // unit alone.
    let wanted = request.get_param("unit");
    let found = match &wanted {
        None => dep.versions.last().and_then(|v| version_text(store, v).map(|t| (v, t))),
        Some(unit) => dep.versions.iter().rev().filter(|v| &v.unit == unit).find_map(|v| version_text(store, v).map(|t| (v, t))),
    };
    match (found, wanted) {
        (Some((v, text)), _) => answer(v, text),
        (None, None) => err(404, format!("{slug:?} keeps no text: it was deployed as a unit alone, or by a release before flows were kept as their text; deploy it again from its text to have one")),
        (None, Some(unit)) => err(404, format!("{slug:?} keeps no text of the code {}", holon_author::first_chars(&unit, 12))),
    }
}

/// `GET /deployments/<slug>/versions` — every version deployed, newest first: its number, unit,
/// when and by whom, the version it restored, whether it is the one deployed now, whether it
/// can be restored (what its deploy asked is kept), and the log's seq at its deploy.
pub(crate) fn handle_get_versions(deployments: &Mutex<BTreeMap<String, Deployment>>, slug: &str) -> Response {
    let deployments = deployments.lock().unwrap();
    let Some(dep) = deployments.get(slug) else { return err(404, format!("no deployment {slug:?}")) };
    let current = dep.versions.last().map(|v| v.number);
    let versions: Vec<serde_json::Value> = dep
        .versions
        .iter()
        .enumerate()
        .rev()
        .map(|(i, v)| {
            serde_json::json!({
                "number": v.number,
                "unit": v.unit,
                "deployed_at": v.deployed_at,
                "by": v.by,
                "restored_from": v.restored_from,
                "current": Some(v.number) == current,
                "restorable": v.request.is_some(),
                // It keeps the text it was compiled from.
                "text": v.text_ref.is_some(),
                // The state it left is kept: the one the next version carried.
                "state_kept": dep.versions.get(i + 1).is_some_and(|next| next.state_at_deploy.is_some()),
                // Where it starts in the log: the seq its first run got (absent from before rc.30).
                "first_seq": v.first_seq,
            })
        })
        .collect();
    Response::json(&serde_json::json!({ "slug": slug, "versions": versions }))
}

/// `POST /deployments/<slug>/restore` — go back to an earlier point (docs/L4s/history-L4.md §4): a
/// version (`"version": n`) or a run (`"run": seq`), its code (`"code": true`), its state
/// (`"state": true`), or both.
///
/// - **Code** is deployed again: the version's unit (for a run, the version it ran on), with what
///   its deploy asked and its canvas, as a new version that names the one it restores. It is a
///   deploy like any other, checked against today's policy and grant rather than those it had:
///   what it needs that isn't granted now is approved again (`acknowledge`).
/// - **State** is put back as the live state: the state a version left (the one the version after
///   it carried when deployed), or a run left. The session ends, keeping the state it replaces,
///   and a new one starts from the one put back (`Lifecycle::restart`), so a restore can be undone
///   in turn. The deployment must be running or paused.
///
/// Both together: the code first, then the state, and nothing changes if the state can't be read.
/// `"dry_run": true` changes nothing and says what it would: the deploy's preview for code, and for
/// state, the keys it would change and the runs logged since that point, with the outside effects
/// they performed, which a restore doesn't undo.
///
/// An agent restores nothing: its restore (not a dry run) is saved for a person to approve, an
/// `ask` event on the deployment's timeline naming the point and what of it, answered 202. The
/// editor's history offers it as a restore, which a person makes (history-L4 §4).
///
/// A state, put back or its dry run, is read as the state is: whoever doesn't hold state.view on
/// the flow is refused, naming it (R57).
pub(crate) fn handle_post_restore(state: &AppState, slug: &str, request: &Request, by: Option<&str>, who: &Caller) -> Response {
    let bytes = match read_body(request) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let restore: RestoreRequestBody = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return err(400, format!("not a valid restore request JSON: {e}")),
    };
    if !restore.code && !restore.state {
        return err(400, "say what to restore: \"code\": true, \"state\": true, or both");
    }
    if let Some(refused) = state.deployments.lock().unwrap().get(slug).and_then(|dep| dep.held_refusal(slug, "restore")) {
        return refused;
    }
    // A state put back, or what putting it back would change, is the flow's state: state.view's,
    // as reading it is (R57).
    if restore.state
        && let Err(refused) = can(who, Action::StateView, &Resource::Flow(slug))
    {
        return refused.response();
    }
    let point = match (restore.version, restore.run) {
        (Some(n), None) => Point::Version(n),
        (None, Some(seq)) => Point::Run(seq),
        _ => return err(400, "name one point to go back to: \"version\": N or \"run\": SEQ"),
    };
    let Plan { code, state: put_back } = match restore_plan(state, slug, point, restore.code, restore.state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    // Restoring is a person's: an agent's is saved for one to approve.
    if can(who, Action::FlowRestore, &Resource::Flow(slug)).is_err() && !restore.dry_run {
        return ask_restore(state, slug, point, code.as_ref().map(|(n, _)| *n), put_back.is_some(), by);
    }
    let code = code.map(|(n, body)| (n, DeployRequestBody { acknowledge: restore.acknowledge, ..body }));
    if restore.dry_run {
        let mut answer = match &code {
            Some((_, body)) => match preview_value(state, body, who, can(who, Action::FlowApproveDeploy, &Resource::Flow(slug)).is_err()) {
                Ok(v) => v,
                Err(r) => return r,
            },
            None => serde_json::json!({}),
        };
        answer["code"] = serde_json::json!(code.as_ref().map(|(n, _)| n));
        // Whether the version keeps the text to show its code.
        if let Some((_, body)) = &code {
            answer["text"] = serde_json::json!(body.text.is_some());
        }
        if code.is_none() {
            // Its code stays: what it touches is what it touches now.
            let (items, optional, deployed, tagged) = {
                let table = state.deployments.lock().unwrap();
                let grant = table.get(slug).map(|d| (d.grant.items.iter().cloned().collect(), d.grant.requirements.optional.iter().cloned().collect()));
                let (items, optional): (Vec<String>, Vec<String>) = grant.unwrap_or_default();
                (items, optional, table.keys().cloned().collect(), table.get(slug).map(|d| d.grant.requirements.tags.clone()).unwrap_or_default())
            };
            let policy = state.policy();
            let server = touches::Server { slug, secrets: &state.secrets, folders: &state.folders, policy: &policy, deployed, tags: tag_holders(state, &tagged) };
            // Its code isn't worked out again here: where its secrets go isn't said.
            answer["touches"] = touches::touches(&server, &touches::Ask { now: Some(&items), then: &items, needs: &[], withheld: &[], optional: &optional, sent: &Default::default(), unready: &Default::default(), waits: &Default::default() });
            answer["settings"] = serde_json::json!([]);
        }
        if let Some((snapshot, label, since)) = &put_back {
            answer["state"] = match state_change(state, slug, snapshot, label, since) {
                Ok(v) => v,
                Err(r) => return r,
            };
            let change = answer["state"].clone();
            crate::touches::with_restore(&mut answer["touches"], since, &change);
        }
        return Response::json(&answer);
    }
    // The state is read (and checked) before anything changes.
    let put_back = match put_back.map(|(snapshot, label, _)| crate::restore::load_snapshot(&snapshot, &state.store).map(|s| (s, label.clone())).map_err(|e| (e, label))).transpose() {
        Ok(p) => p,
        Err((e, label)) => return err(500, format!("the state {label} left can't be read: {e}")),
    };
    let mut answer = serde_json::json!({ "slug": slug });
    if let Some((number, body)) = code {
        let deployed =
            deploy(state, body, by, who, Kind::Restore(number));
        if !deployed.is_success() {
            return deployed;
        }
        if let Some(v) = state.deployments.lock().unwrap().get(slug).and_then(|d| d.versions.last()) {
            answer["version"] = serde_json::json!(v.number);
            answer["unit"] = serde_json::json!(v.unit);
        }
        answer["code"] = serde_json::json!(number);
    }
    if let Some((loaded, label)) = put_back {
        let session = match put_state_back(state, slug, loaded, &label, by) {
            Ok(n) => n,
            Err(r) => return r,
        };
        let saved = persist_deployments(&state.deployments_path, &state.deployments, Some(slug));
        state.activity.record("restored state", slug, by);
        if let Err(e) = saved {
            return err(500, format!("the state {label} left is put back, in session {session}, but {e}: after a restart its sessions are as they were before"));
        }
        answer["state"] = serde_json::json!({ "from": label, "session": session });
    }
    Response::json(&answer)
}

/// Save an agent's restore for a person to approve: an `ask` event naming the point and what of it
/// a restore would put back (`code`: the version whose code it deploys again).
fn ask_restore(state: &AppState, slug: &str, point: Point, code: Option<u32>, with_state: bool, by: Option<&str>) -> Response {
    let label = match point {
        Point::Version(n) => format!("version {n}"),
        Point::Run(seq) => format!("run {seq}"),
    };
    let what = match (code, with_state) {
        (Some(_), true) => format!("asks to restore {label}'s code and the state it left"),
        (Some(n), false) => format!("asks to deploy version {n}'s code again"),
        (None, true) => format!("asks to put back the state {label} left"),
        (None, false) => return err(409, format!("{label} ran on the code deployed now: there is no code to restore")),
    };
    let restores: Vec<String> = [(code.is_some(), "code"), (with_state, "state")].into_iter().filter(|(on, _)| *on).map(|(_, part)| part.to_string()).collect();
    let mut table = state.deployments.lock().unwrap();
    let Some(dep) = table.get_mut(slug) else { return err(404, format!("no deployment {slug:?}")) };
    dep.note("ask", what.clone(), by, crate::events::Detail { from: Some(label.clone()), restores: restores.clone(), ..Default::default() });
    let event = dep.events.entries().last().map(|e| e.seq);
    drop(table);
    state.activity.record("asked to restore", slug, by);
    Response::json(&serde_json::json!({ "asked": true, "event": event, "what": what, "from": label, "restores": restores })).with_status_code(202)
}

/// The point a restore goes back to.
#[derive(Clone, Copy)]
enum Point {
    Version(u32),
    Run(u64),
}

/// What a restore puts back, worked out before anything changes.
struct Plan {
    /// The version whose code is deployed again, and its deploy as it asked it.
    code: Option<(u32, DeployRequestBody)>,
    /// The snapshot put back as the state, what it is (`"version 3"`, `"run 41"`), and the runs
    /// logged since.
    state: Option<(String, String, Vec<LogEntry>)>,
}

fn restore_plan(state: &AppState, slug: &str, point: Point, code: bool, with_state: bool) -> Result<Plan, Response> {
    let deployments = state.deployments.lock().unwrap();
    let Some(dep) = deployments.get(slug) else { return Err(err(404, format!("no deployment {slug:?}"))) };
    let current = dep.versions.last();
    if with_state {
        if dep.state.is_none() {
            return Err(err(409, format!("{slug:?} keeps no state: there is none to restore")));
        }
        if dep.life.status == Status::Stopped {
            return Err(err(409, format!("can't restore {slug:?}'s state: {}", crate::lifecycle::LifecycleError::Stopped.message())));
        }
    }
    let Ok(kept) = dep.log.after(None, usize::MAX) else { return Err(err(500, crate::recorder::runs_unread(slug))) };
    let (version, put_back) = match point {
        Point::Version(n) => {
            let Some(i) = dep.versions.iter().position(|v| v.number == n) else {
                let newest = current.map_or(0, |v| v.number);
                return Err(err(404, format!("{slug:?} has no version {n}: its versions are 1 to {newest}")));
            };
            let Some(next) = dep.versions.get(i + 1) else {
                let has = if with_state { ", and the state it left is the live one" } else { "" };
                return Err(err(409, format!("version {n} is the one deployed now{has}")));
            };
            let put_back = if with_state {
                let Some(snapshot) = next.state_at_deploy.clone() else {
                    return Err(err(
                        409,
                        format!(
                            "the state version {n} left wasn't kept: version {} was deployed before Holon kept the state a deploy carries (rc.29 or earlier)",
                            next.number
                        ),
                    ));
                };
                let since = next.first_seq.unwrap_or_default();
                Some((snapshot, format!("version {n}"), kept.into_iter().filter(|e| e.seq >= since).collect()))
            } else {
                None
            };
            (code.then(|| dep.versions[i].clone()), put_back)
        }
        Point::Run(seq) => {
            let Some(entry) = kept.iter().find(|e| e.seq == seq) else {
                return Err(err(
                    404,
                    if seq >= dep.log.next_seq() {
                        format!("{slug:?} has no run {seq} yet")
                    } else {
                        format!("run {seq} isn't in {slug:?}'s log any more: it keeps {}", dep.permit.log.kept())
                    },
                ));
            };
            let put_back = if with_state {
                let Some(snapshot) = entry.state_after.clone() else {
                    return Err(err(
                        409,
                        format!("run {seq} left no state to restore: it didn't commit, or it ran before Holon kept the state runs leave (rc.29 or earlier)"),
                    ));
                };
                Some((snapshot, format!("run {seq}"), kept.iter().filter(|e| e.seq > seq).cloned().collect()))
            } else {
                None
            };
            // Its code: the newest version deployed with the unit it ran on, unless that is the
            // code deployed now.
            let version = if !code {
                None
            } else if current.is_some_and(|c| c.unit == entry.unit) {
                if !with_state {
                    return Err(err(409, format!("run {seq} ran on the code deployed now")));
                }
                None
            } else {
                match dep.versions.iter().rev().find(|v| v.unit == entry.unit) {
                    Some(v) => Some(v.clone()),
                    None => return Err(err(409, format!("the code run {seq} ran on isn't one of {slug:?}'s versions"))),
                }
            };
            (version, put_back)
        }
    };
    let code = match version {
        None => None,
        Some(v) => {
            // Its code under the deployment's settings as they are now (requirements and browsers
            // not said: kept), with the saved flows its canvas places (docs/L4s/one-deploy-plan.md).
            let body = DeployRequestBody {
                slug: slug.to_string(),
                unit: v.unit.clone(),
                acknowledge: Vec::new(),
                text: version_text(&state.store, &v),
                layout: version_layout(&state.store, &v),
                requirements: None,
                uses: v.request.as_ref().and_then(|r| r.uses.clone()),
                browsers: None,
                port: None,
                why: None,
                note: None,
            };
            Some((v.number, body))
        }
    };
    Ok(Plan { code, state: put_back })
}

/// What putting `snapshot` back would change: the keys whose values differ, those it brings back
/// and those it drops (each with its value now and then; a collection, its items that differ),
/// and the runs logged since `label`, with the outside effects they performed (calls, files,
/// database rows, messages), which a restore doesn't undo. Writes to the deployment's own state
/// and collections aren't counted: those are what it puts back.
fn state_change(state: &AppState, slug: &str, snapshot: &str, label: &str, since: &[LogEntry]) -> Result<serde_json::Value, Response> {
    let back = crate::restore::snapshot_refs(snapshot, &state.store).map_err(|e| err(500, format!("the state {label} left can't be read: {e}")))?;
    let (live, redactor, before, unrecorded) = match state.deployments.lock().unwrap().get(slug) {
        Some(d) => {
            // The runs before the point: what a file was there, the last write before it.
            let first = since.first().map_or(u64::MAX, |e| e.seq);
            let log = (!since.is_empty()).then(|| (Arc::clone(&d.log), first));
            // Only when it keeps a handler unrecorded: finding which do something outside its
            // state loads its unit's closure.
            let unrecorded = d.server.as_ref().filter(|_| !d.permit.unrecorded.is_empty()).map(|s| (s.clone(), d.unit, Arc::clone(&d.permit)));
            (d.state.clone(), Some(Redactor::of(&d.secrets)), log, unrecorded)
        }
        None => (None, None, None, None),
    };
    // The handlers it keeps unrecorded that do something outside its state: what their runs did
    // isn't in the runs since.
    let unrecorded: Vec<String> = unrecorded
        .and_then(|(server, unit, permit)| {
            let resolver = closure(&state.store, unit).ok()?;
            let outside = |h: &Hash| resolver.resolve(h).is_none_or(|u| capabilities(u, &resolver).iter().any(|c| !c.is_sourced() && !matches!(c, Capability::StateWrite(_) | Capability::CollectionWrite(_))));
            Some(server.handlers().filter(|(label, _, h)| permit.unrecorded.contains(label) && outside(h)).map(|(label, _, _)| label).collect())
        })
        .unwrap_or_default();
    // Read with the table let go.
    let before: Vec<LogEntry> = match before.map(|(log, first)| log.after(None, usize::MAX).map(|kept| kept.into_iter().filter(|e| e.seq < first).collect())) {
        Some(Ok(before)) => before,
        Some(Err(_)) => return Err(err(500, crate::recorder::runs_unread(slug))),
        None => Vec::new(),
    };
    let now = live.as_ref().map(|arc| arc.state.lock().unwrap().refs()).unwrap_or_default();
    let changed: Vec<&String> = back.iter().filter(|(k, h)| now.get(*k).is_some_and(|n| n != *h)).map(|(k, _)| k).collect();
    let added: Vec<&String> = back.keys().filter(|k| !now.contains_key(*k)).collect();
    let removed: Vec<&String> = now.keys().filter(|k| !back.contains_key(*k)).collect();
    // Each key it touches, as it is now and as it would be (null: absent), for a diff; a
    // collection's, the items that differ, its root saying nothing to a person. Past
    // STATE_DIFF_KEYS keys, the names alone say what changes. Redacted as the control plane is.
    let unreadable = |e: StoreError| err(500, format!("the state {label} left can't be read: {e:?}"));
    let mut values = serde_json::Map::new();
    let mut collections = serde_json::Map::new();
    for key in changed.iter().chain(&added).chain(&removed).take(STATE_DIFF_KEYS) {
        let then = back.get(*key).map(|h| state.store.get_value(h)).transpose().map_err(unreadable)?.flatten();
        let now = live.as_ref().and_then(|arc| arc.state.lock().unwrap().get(key).cloned());
        if let Some(name) = key.strip_prefix("#collection:") {
            collections.insert(name.to_string(), collection_change(&state.store, now.as_ref(), then.as_ref()).map_err(|e| err(500, format!("the state {label} left can't be read: {e}")))?);
        } else {
            values.insert((*key).clone(), serde_json::json!({ "now": now.as_ref().map(SValue::from_core), "then": then.as_ref().map(SValue::from_core) }));
        }
    }
    let files = folders::files_since(&folders::Scoped::new(Arc::clone(&state.folders), slug), &before, since);
    let mut values = serde_json::json!({ "values": values, "collections": collections, "files": files });
    if let Some(r) = &redactor {
        r.json(&mut values);
    }
    let mut effects: BTreeMap<&str, u64> = BTreeMap::new();
    for p in since.iter().flat_map(|e| &e.performed) {
        let name = p.capability.split('(').next().unwrap_or_default();
        if name != "StateWrite" && name != "CollectionWrite" && !name.ends_with("Read") {
            *effects.entry(name).or_default() += 1;
        }
    }
    Ok(serde_json::json!({
        "from": label,
        "changed": changed,
        "added": added,
        "removed": removed,
        "values": values["values"],
        "collections": values["collections"],
        // The files the runs since wrote, which a restore doesn't put back, as they are now.
        "files": values["files"]["files"],
        "files_more": values["files"]["more"],
        "runs_since": since.len(),
        "effects_since": effects,
        "unrecorded": unrecorded,
    }))
}

/// How many keys a restore's dry run shows the values of.
const STATE_DIFF_KEYS: usize = 50;
/// How many items of a collection a restore's dry run compares, and shows of those that differ.
const COLLECTION_DIFF_READ: usize = 1000;
const COLLECTION_DIFF_ITEMS: usize = 50;

/// The items that differ between a collection now and as a restore would put it back (each its
/// cell's value, a root; absent: no collection), as `{now, then}` by key; `more` when it compared
/// or shows only some of them.
pub(crate) fn collection_change(store: &SharedStore, now: Option<&Value>, then: Option<&Value>) -> Result<serde_json::Value, String> {
    let read = |cell: Option<&Value>| -> Result<(BTreeMap<String, Value>, bool), String> {
        let Some(root) = cell.and_then(|v| match v {
            Value::Text(hex) => parse_hash(hex),
            _ => None,
        }) else {
            return Ok((BTreeMap::new(), false));
        };
        let items = holon_host::collection::list(store, &root, "", None, COLLECTION_DIFF_READ + 1).map_err(|e| format!("{e:?}"))?;
        let more = items.len() > COLLECTION_DIFF_READ;
        Ok((items.into_iter().take(COLLECTION_DIFF_READ).collect(), more))
    };
    let ((now, more_now), (then, more_then)) = (read(now)?, read(then)?);
    // A side cut short is read up to its last key: past the first such key, neither is compared.
    let bound = [(more_now, &now), (more_then, &then)].into_iter().filter(|(more, _)| *more).filter_map(|(_, side)| side.keys().next_back()).min();
    let keys: BTreeSet<&String> =
        now.keys().chain(then.keys()).filter(|k| bound.is_none_or(|b| *k <= b) && now.get(*k) != then.get(*k)).collect();
    let items: serde_json::Map<String, serde_json::Value> = keys
        .iter()
        .take(COLLECTION_DIFF_ITEMS)
        .map(|k| ((*k).clone(), serde_json::json!({ "now": now.get(*k).map(SValue::from_core), "then": then.get(*k).map(SValue::from_core) })))
        .collect();
    Ok(serde_json::json!({ "items": items, "more": more_now || more_then || keys.len() > COLLECTION_DIFF_ITEMS }))
}

/// Make `loaded` `slug`'s live state, in a new session: the one it replaces is kept as the ending
/// session's, as a stop keeps it. Answers the new session's number.
fn put_state_back(state: &AppState, slug: &str, loaded: State, label: &str, by: Option<&str>) -> Result<u32, Response> {
    let mut table = state.deployments.lock().unwrap();
    let Some(dep) = table.get_mut(slug) else { return Err(err(404, format!("no deployment {slug:?}"))) };
    let Some(arc) = dep.state.clone() else { return Err(err(409, format!("{slug:?} keeps no state: there is none to restore"))) };
    let mut live = arc.state.lock().unwrap();
    let refs = live.save(&mut state.store.clone()).map_err(|e| err(500, format!("the state it has now couldn't be kept: {e:?}")))?;
    dep.life.restart(Some(&refs), label, epoch_now()).map_err(|e| err(409, format!("can't restore {slug:?}'s state: {}", e.message())))?;
    *live = loaded;
    arc.keep(&live, &state.store);
    drop(live);
    let session = dep.life.sessions.last().map_or(0, |s| s.number);
    dep.note("restore", format!("put back the state {label} left, in session {session}"), by, crate::events::Detail { session: Some(session), from: Some(label.to_string()), ..Default::default() });
    Ok(session)
}

pub(crate) fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub(crate) fn status_word(status: Status) -> &'static str {
    match status {
        Status::Running => "running",
        Status::Paused => "paused",
        Status::Stopped => "stopped",
    }
}

/// `POST /deployments/<slug>/run|pause|stop` — move a deployment through its lifecycle
/// (lifecycle.rs). `run` takes an optional `{"from": "latest" | "fresh" | <session number>}`,
/// used only when starting after a stop. Answers with the deployment's entry; 409 when the
/// move doesn't apply (pausing a stopped deployment, running a running one, a session with no
/// saved state).
pub(crate) fn handle_lifecycle(state: &AppState, slug: &str, action: &str, request: &Request, by: Option<&str>) -> Response {
    let from = if action == "run" {
        let bytes = match read_body(request) {
            Ok(b) => b,
            Err(r) => return r,
        };
        if bytes.is_empty() {
            RunFrom::Latest
        } else {
            let v: serde_json::Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(e) => return err(400, format!("not a valid run request JSON: {e}")),
            };
            let from = match &v["from"] {
                serde_json::Value::Null => Some(RunFrom::Latest),
                serde_json::Value::String(s) => RunFrom::parse(s),
                serde_json::Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()).map(RunFrom::Session),
                _ => None,
            };
            match from {
                Some(f) => f,
                None => return err(400, "from must be \"latest\", \"fresh\" or a session number"),
            }
        }
    } else {
        RunFrom::Latest
    };
    let entry = {
        let mut table = state.deployments.lock().unwrap();
        let Some(dep) = table.get_mut(slug) else {
            return err(404, format!("no deployment {slug:?}"));
        };
        let now = epoch_now();
        if let Some(refused) = dep.held_refusal(slug, action) {
            return refused;
        }
        if action == "run"
            && let Some(why) = &dep.attention
        {
            return err(409, format!("can't run {slug:?}: {why}"));
        }
        let live = dep.state.clone();
        let mut values = state.store.clone();
        // A session to restore is loaded (and verified) before anything changes, so a missing
        // value leaves the deployment as it was.
        let restored = match (action, from) {
            ("run", RunFrom::Session(n)) if dep.life.status == Status::Stopped => match dep.life.snapshot(n) {
                Some(refs) => match State::load(&refs, &values) {
                    Ok(s) => Some(s),
                    Err(e) => return err(500, format!("session {n}'s state can't be loaded: {e:?}")),
                },
                None => None, // `run` reports it
            },
            _ => None,
        };
        let sessions_before = dep.life.sessions.len();
        let result = match action {
            "pause" => dep.life.pause(),
            "stop" => {
                // The snapshot keeps references, so its values go into the store now.
                let refs = match live.as_ref().map(|arc| arc.state.lock().unwrap().save(&mut values)).transpose() {
                    Ok(refs) => refs,
                    Err(e) => return err(500, format!("the state couldn't be stored: {e:?}")),
                };
                dep.life.stop(refs.as_ref(), now)
            }
            _ => dep.life.run(from, now).map(|start_from| {
                if let (Some(arc), Some(_)) = (&live, start_from) {
                    let mut now_live = arc.state.lock().unwrap();
                    *now_live = restored.unwrap_or_default();
                    arc.keep(&now_live, &state.store);
                }
                // A clock deployment fires on its next pass once running again.
                dep.arm_clocks(SystemTime::now());
            }),
        };
        if let Err(e) = result {
            return err(409, format!("can't {action} {slug:?}: {}", e.message()));
        }
        // What it did: a run after a stop started a session, named after where its state came from.
        let started = dep.life.sessions.last().filter(|_| dep.life.sessions.len() > sessions_before).map(|s| (s.number, s.from.clone()));
        let (what, session) = match (action, started) {
            ("pause", _) => ("paused".to_string(), None),
            ("stop", _) => ("stopped".to_string(), None),
            (_, Some((n, from))) => (format!("ran from {from}, in session {n}"), Some(n)),
            _ => ("resumed".to_string(), None),
        };
        dep.note("lifecycle", what, by, crate::events::Detail { session, ..Default::default() });
        // A paused or stopped deployment answers nobody: its subscribers hear so.
        if dep.life.status != Status::Running {
            dep.channels.close();
            dep.sockets.close_all(websockets::PAUSED);
        }
        // From here on the status is the person's choice, not the grant's.
        dep.grant.paused = false;
        deployment_entry(slug, dep, Some(&state.policy()))
    };
    // Not saved, a pause or a stop doesn't hold past a restart: the caller is told.
    if let Err(e) = persist_deployments(&state.deployments_path, &state.deployments, Some(slug)) {
        return err(500, format!("{slug:?} is {}, but {e}: after a restart it is as it was before", status_word(entry.status)));
    }
    Response::json(&entry)
}

/// `GET /deployments/<slug>/sessions` — every run session, oldest first, each with its
/// end-of-session state snapshot (`null` while it runs, or for a deployment without state).
pub(crate) fn handle_get_sessions(
    deployments: &Mutex<BTreeMap<String, Deployment>>,
    store: &SharedStore,
    slug: &str,
) -> Response {
    let (status, sessions, redactor) = match deployments.lock().unwrap().get(slug) {
        Some(dep) => (dep.life.status, dep.life.sessions.clone(), Redactor::of(&dep.secrets)),
        None => return err(404, format!("no deployment {slug:?}")),
    };
    // Each snapshot with its values (from the store) and its root.
    let sessions: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            let mut json = serde_json::to_value(s).unwrap_or_default();
            let refs = s.state_refs.as_ref().map(|r| {
                r.iter().filter_map(|(k, h)| Some((k.clone(), parse_hash(h)?))).collect::<BTreeMap<String, Hash>>()
            });
            if let Some(refs) = refs {
                match State::load(&refs, store) {
                    Ok(state) => {
                        let values: BTreeMap<String, SValue> =
                            state.iter().map(|(k, v)| (k.clone(), SValue::from_core(v))).collect();
                        json["state"] = serde_json::to_value(values).unwrap_or_default();
                        json["root"] = serde_json::Value::String(to_hex(&state.root()));
                    }
                    Err(e) => json["state_error"] = serde_json::Value::String(format!("{e:?}")),
                }
            }
            json
        })
        .collect();
    let mut reply = serde_json::json!({ "status": status, "sessions": sessions });
    redactor.json(&mut reply);
    Response::json(&reply)
}


#[cfg(test)]
mod slug_tests {
    use super::*;

    /// Guards: a new deployment's slug is refused when it would share its files with another's
    /// or name none: one that differs from a deployed slug only by case, a Windows device's name
    /// in any case, one past [`MAX_SLUG`]; a slug deployed already is never refused, whatever it
    /// is, so its next version deploys.
    /// Why: a slug names the deployment's log, events and state head. `pay` and `Pay` deployed on
    /// Windows kept one `Pay.jsonl` and one state head: after a restart `pay` read `Pay`'s state
    /// (its counter went from 5 back to 2) and `holon verify` passed; removing either removed the
    /// other's log. `nul` reads back as nothing, and the server then can't load its deployments.
    /// If it fails: `new_slug_refusal` lets through a slug the file system can't tell from
    /// another's, or the deploy no longer asks it (before the unit is read, and under the table's
    /// lock where the deployment is inserted).
    #[test]
    fn a_new_slug_shares_no_file_with_another_and_names_one() {
        let deployed: Vec<String> = ["pay", "Notes-API", "con"].map(String::from).to_vec();
        let refusal = |slug: &str| new_slug_refusal(deployed.iter(), slug).map(|(code, _)| code);
        // Deployed already, as it is spelled: its next version.
        for slug in ["pay", "Notes-API", "con"] {
            assert_eq!(refusal(slug), None, "{slug}");
        }
        // Another's files, by case.
        for slug in ["Pay", "PAY", "pAy", "notes-api", "NOTES-API", "CON"] {
            assert_eq!(refusal(slug), Some(409), "{slug}");
        }
        // No file at all on Windows, in any case.
        for slug in ["nul", "NUL", "Nul", "prn", "aux", "com1", "COM9", "lpt1", "LPT9"] {
            assert_eq!(refusal(slug), Some(400), "{slug}");
        }
        // A device's name inside a longer one is a file's.
        for slug in ["null", "nul-1", "com10", "console", "payments", "pay-2", "pay_"] {
            assert_eq!(refusal(slug), None, "{slug}");
        }
        assert_eq!(refusal(&"a".repeat(MAX_SLUG)), None);
        assert_eq!(refusal(&"a".repeat(MAX_SLUG + 1)), Some(400));
        // Every slug the samples deploy under is one a new deployment may have.
        for sample in holon_author::samples::samples() {
            assert!(is_valid_slug(sample.name) && new_slug_refusal(std::iter::empty(), sample.name).is_none(), "{}", sample.name);
        }
    }
}
