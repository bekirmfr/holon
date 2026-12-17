//! Proposals: versions someone asks a person to deploy (gaps-web.md §7). An agent's deploy that
//! needs a person's approval is kept as one (deploy.rs), with its author's why and note, what it
//! asked to be approved, and what became of it: approved when a person deploys its unit, declined
//! with a reason, or replaced by a newer proposal of the same flow. One waits per flow at most.
//!
//! Kept beside the saved flows (`flows.proposals.json`), written through as they are. A deployed
//! flow's timeline names each too (events.rs, kind `"proposal"`).

use std::path::PathBuf;
use crate::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::*;
use crate::access::Caller;
use crate::can::{can, Action, Resource};

/// What became of a proposal.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Decision {
    Waiting,
    Approved,
    Declined,
    /// A newer proposal of the same flow came before a person decided.
    Replaced,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Proposal {
    pub(crate) id: u64,
    pub(crate) slug: String,
    pub(crate) unit: String,
    /// One line from its author: what it changes, and why.
    pub(crate) why: String,
    /// More, when its author has more to say (what they tried, who asked for it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) by: Option<String>,
    pub(crate) agent: bool,
    pub(crate) at_ms: u64,
    /// What it asked a person to approve when it was made (the deploy's `acknowledge` items).
    pub(crate) needs: Vec<String>,
    /// The stamp of the save it made of the flow (`FlowRecord::saved_at_epoch_seconds`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) saved_at: Option<u64>,
    pub(crate) state: Decision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decided_at_ms: Option<u64>,
    /// Why it was declined, for its author to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    /// Its text, as proposed: what approving it deploys, whatever is saved since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
    /// Where its canvas's nodes were drawn by hand, as proposed (`kept_layout`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) layout: Option<holon_author::kept_layout::Layout>,
    /// A settings change's: the deployment's settings as it asks them, under the version it runs
    /// (deploy.rs `change_settings`); none for a version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) settings: Option<AskedSettings>,
}

/// The settings a settings change asks of a deployment: what it may do beyond its code, and the
/// web pages it answers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct AskedSettings {
    pub(crate) requirements: crate::permissions::Requirements,
    pub(crate) browsers: Vec<String>,
    /// The port asked, where the change asks one: kept as it is otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) port: Option<u16>,
}

/// How many decided proposals `GET /proposals` lists, newest first.
const DECIDED: usize = 50;

#[derive(Debug, Default)]
pub(crate) struct Proposals {
    /// Where they are kept (none: memory only).
    path: Option<PathBuf>,
    kept: Mutex<Vec<Proposal>>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Proposals {
    /// The proposals kept beside the saved flows at `flows_path`, read back. A file that can't be
    /// read is an error: the next write would lose every proposal in it.
    pub(crate) fn beside(flows_path: &Place) -> Result<Proposals, crate::at_rest::Unread> {
        let path = flows_path.beside("proposals.json").map(PathBuf::from);
        let kept = match &path {
            None => Vec::new(),
            Some(p) => match crate::at_rest::read_sealed(p, crate::at_rest::role::FLOW_PROPOSALS)? {
                Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{p:?} is not valid proposals JSON: {e}"))?,
                None => Vec::new(),
            },
        };
        Ok(Proposals { path, kept: Mutex::new(kept) })
    }

    fn persist(&self, kept: &[Proposal]) {
        let Some(path) = &self.path else { return };
        match serde_json::to_vec_pretty(kept) {
            Ok(bytes) => {
                if let Err(e) = crate::at_rest::write_table(path, crate::at_rest::role::FLOW_PROPOSALS, &bytes) {
                    eprintln!("warning: failed to persist proposals to {path:?}: {e}");
                }
            }
            Err(e) => eprintln!("warning: failed to serialize proposals: {e}"),
        }
    }

    /// Keep `proposal` (its id and state are given here); the one waiting for the same flow, if
    /// any, is replaced.
    fn add(&self, mut proposal: Proposal) -> Proposal {
        let mut kept = self.kept.lock().unwrap();
        for p in kept.iter_mut().filter(|p| p.slug == proposal.slug && p.state == Decision::Waiting) {
            p.state = Decision::Replaced;
            p.decided_at_ms = Some(proposal.at_ms);
        }
        proposal.id = kept.iter().map(|p| p.id).max().map_or(1, |n| n + 1);
        proposal.state = Decision::Waiting;
        kept.push(proposal.clone());
        self.persist(&kept);
        proposal
    }

    /// A person deployed `unit` as `slug`, or set its settings to `settings`: the proposal of it
    /// that waits is approved (a version's by a deploy of its unit, a settings change's by setting
    /// what it asked).
    pub(crate) fn approved(&self, slug: &str, unit: &str, settings: Option<&AskedSettings>, by: Option<&str>) {
        let mut kept = self.kept.lock().unwrap();
        let mut changed = false;
        for p in kept.iter_mut().filter(|p| p.slug == slug && p.unit == unit && p.settings.as_ref() == settings && p.state == Decision::Waiting) {
            p.state = Decision::Approved;
            p.decided_by = by.map(String::from);
            p.decided_at_ms = Some(now_ms());
            changed = true;
        }
        if changed {
            self.persist(&kept);
        }
    }

    /// The waiting proposal `id`, declined by `by` for `reason`.
    fn decline(&self, id: u64, by: Option<&str>, reason: Option<String>) -> Result<Proposal, Response> {
        let mut kept = self.kept.lock().unwrap();
        let Some(p) = kept.iter_mut().find(|p| p.id == id) else { return Err(err(404, format!("no proposal {id}"))) };
        if p.state != Decision::Waiting {
            return Err(err(409, format!("proposal {id} isn't waiting: it was {}", word(p.state))));
        }
        p.state = Decision::Declined;
        p.decided_by = by.map(String::from);
        p.decided_at_ms = Some(now_ms());
        p.reason = reason;
        let declined = p.clone();
        self.persist(&kept);
        Ok(declined)
    }

    /// Every proposal, as kept (oldest first).
    pub(crate) fn all(&self) -> Vec<Proposal> {
        self.kept.lock().unwrap().clone()
    }
}

fn word(d: Decision) -> &'static str {
    match d {
        Decision::Waiting => "waiting",
        Decision::Approved => "approved",
        Decision::Declined => "declined",
        Decision::Replaced => "replaced by a newer one",
    }
}

/// The number `slug`'s next deploy would make.
fn next_version(state: &AppState, slug: &str) -> u32 {
    state.deployments.lock().unwrap().get(slug).and_then(|d| d.versions.last()).map_or(1, |v| v.number + 1)
}

/// A proposal as listed: without its text, with the version it would deploy as while it waits.
fn listed(state: &AppState, p: &Proposal, with_text: bool) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    if !with_text && let Some(o) = v.as_object_mut() {
        o.remove("text");
        o.remove("layout");
    }
    if p.state == Decision::Waiting {
        v["version"] = json!(next_version(state, &p.slug));
    }
    v
}

/// Put `what` on `slug`'s timeline, when it is deployed.
fn on_timeline(state: &AppState, slug: &str, what: String, by: Option<&str>) {
    if let Some(dep) = state.deployments.lock().unwrap().get_mut(slug) {
        let seq = dep.log.next_seq();
        dep.events.push("proposal", what, by, seq, crate::events::Detail::default());
    }
}

/// A deploy of `body` that waits for a person who approves it (deploy.rs): an agent's or a
/// service's, whatever it asks for (`needs`, maybe nothing), or one by a person who doesn't
/// approve its deploys that asks for more. The flow saved under its author's name (never over
/// someone else's), and kept as a proposal. 202, with the proposal.
pub(crate) fn propose(state: &AppState, body: &DeployRequestBody, needs: Vec<String>, who: &crate::access::Caller, settings: Option<AskedSettings>) -> Response {
    let by = who.name.as_deref();
    // A settings change's code is the deployment's as it is (its version's text, kept to read):
    // nothing new to save.
    let text = body.text.clone();
    if text.is_none() && settings.is_none() {
        return err(400, "a proposal keeps its text for the person who reviews it: send \"text\"");
    }
    let saved_at = match (settings.as_ref(), text.clone()) {
        (None, Some(text)) => match crate::flows::save(state, &body.slug, text, body.layout.clone(), body.uses.clone(), who, None) {
            Ok(at) => Some(at),
            Err(refused) => return refused,
        },
        _ => None,
    };
    let why = body.why.as_deref().map(str::trim).filter(|w| !w.is_empty()).unwrap_or("").to_string();
    let note = body.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let proposal = state.proposals.add(Proposal {
        id: 0,
        slug: body.slug.clone(),
        unit: body.unit.clone(),
        why,
        note,
        by: by.map(String::from),
        agent: who.kind == Some(crate::accounts::Kind::Agent),
        at_ms: now_ms(),
        needs,
        saved_at,
        state: Decision::Waiting,
        decided_by: None,
        decided_at_ms: None,
        reason: None,
        text,
        layout: body.layout.clone(),
        settings,
    });
    let said = if proposal.why.is_empty() { String::new() } else { format!(": {}", proposal.why) };
    let what = match &proposal.settings {
        Some(_) => format!("a settings change proposed{said}"),
        None => format!("version {} proposed{said}", next_version(state, &body.slug)),
    };
    on_timeline(state, &body.slug, what, by);
    state.activity.record("proposed", &body.slug, by);
    Response::json(&json!({ "proposal": listed(state, &proposal, false) })).with_status_code(202)
}

/// Whether `who` may view the flow `p` proposes a version of.
fn views(who: &Caller, p: &Proposal) -> bool {
    can(who, Action::FlowView, &Resource::Flow(&p.slug)).is_ok()
}

/// `GET /proposals`: of the flows `who` may view, the waiting ones, oldest first (the queue a
/// person goes through), then the decided ones, newest first, the last `DECIDED`.
pub(crate) fn handle_get_proposals(state: &AppState, who: &Caller) -> Response {
    let all = state.proposals.all();
    let waiting = all.iter().filter(|p| p.state == Decision::Waiting && views(who, p));
    let decided = all.iter().rev().filter(|p| p.state != Decision::Waiting && views(who, p)).take(DECIDED);
    let listed: Vec<Value> = waiting.chain(decided).map(|p| listed(state, p, false)).collect();
    Response::json(&json!({ "proposals": listed }))
}

/// `GET /proposals/<id>`: one, with its text; none of a flow `who` may not view.
pub(crate) fn handle_get_proposal(state: &AppState, id: &str, who: &Caller) -> Response {
    match id.parse::<u64>().ok().and_then(|id| state.proposals.all().into_iter().find(|p| p.id == id && views(who, p))) {
        Some(p) => Response::json(&listed(state, &p, true)),
        None => err(404, format!("no proposal {id}")),
    }
}

#[derive(Deserialize, Default)]
struct DeclineBody {
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /proposals/<id>/decline`, `{ "reason" }`: a person who approves its flow's deploys
/// declines it (can.rs keeps agents and viewers out). It stays saved, and what runs keeps
/// running; its author reads the reason.
pub(crate) fn handle_post_decline(state: &AppState, id: &str, request: &Request, who: &Caller) -> Response {
    let by = who.name.as_deref();
    let Ok(id) = id.parse::<u64>() else { return err(404, format!("no proposal {id}")) };
    // A proposal of a flow they may not view is none; one they view but don't approve, refused.
    match state.proposals.all().into_iter().find(|p| p.id == id && views(who, p)) {
        None => return err(404, format!("no proposal {id}")),
        Some(p) => {
            if let Err(refusal) = can(who, Action::FlowApproveDeploy, &Resource::Flow(&p.slug)) {
                return refusal.response();
            }
        }
    }
    let body: DeclineBody = match read_body(request) {
        Ok(b) if b.is_empty() => DeclineBody::default(),
        Ok(b) => match serde_json::from_slice(&b) {
            Ok(body) => body,
            Err(e) => return err(400, format!("not a valid decline JSON: {e}")),
        },
        Err(r) => return r,
    };
    let reason = body.reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    let declined = match state.proposals.decline(id, by, reason) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let version = next_version(state, &declined.slug);
    let because = declined.reason.as_deref().map(|r| format!(": {r}")).unwrap_or_default();
    on_timeline(state, &declined.slug, format!("version {version} declined{because}"), by);
    state.activity.record("declined", &declined.slug, by);
    Response::json(&listed(state, &declined, false))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    /// Whether agents may propose its versions.
    #[serde(default)]
    agents_propose: Option<bool>,
    /// Whether an agent's version that asks for nothing more deploys without a person.
    #[serde(default)]
    agents_deploy_at_once: Option<bool>,
    /// Limits to lower in place, by name (`keep_runs` and `keep_run_days` among them): each to at
    /// most what it is now, at once, asking no one (docs/L4s/web-console-L4.md §8.4).
    #[serde(default)]
    lower: BTreeMap<String, u64>,
    /// What it may do beyond its code (limits, plain HTTP, private addresses, what agents may run
    /// and read, what is optional), all of it, replacing what it has; and the web pages it answers.
    /// Each a deploy of the version it runs under them would ask (deploy.rs `change_settings`):
    /// what needs approving is acknowledged, or waits for a person as a proposal.
    #[serde(default)]
    requirements: Option<crate::permissions::Requirements>,
    #[serde(default)]
    browsers: Option<Vec<String>>,
    /// The port its routes answer on: the deployment's, moved there.
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    acknowledge: Vec<String>,
    /// A proposal's line: what the change is for.
    #[serde(default)]
    why: Option<String>,
}

/// `POST /deployments/<slug>/settings`, `{ "requirements", "browsers", "port", "acknowledge", "why",
/// "agents_propose", "agents_deploy_at_once", "lower" }`, each optional: the settings a deployer
/// changes in place. What it may do and the pages it answers first, as a deploy would ask them
/// (deploy.rs `change_settings`): what that refuses, or keeps as a proposal, is the answer, and
/// nothing else changes. Whether agents may propose its
/// versions (off, an agent's deploy of it is refused, deploy.rs), and whether an agent's version
/// that asks for nothing more deploys without a person, each kept as an event; and limits
/// lowered, as its grant's (grants.rs), which a deploy that asks for them could have set without
/// anyone's approval. Letting agents' versions deploy at once widens who changes what it runs: a
/// person who may approve its deploys turns it on, where the host lets them (`[agents]
/// deploy_at_once`); turning it off, anyone who changes its settings. What is refused changes
/// nothing; then the limits, one that would be raised changing nothing.
pub(crate) fn handle_post_settings(state: &AppState, slug: &str, request: &Request, who: &Caller) -> Response {
    let by = who.name.as_deref();
    let body: SettingsBody = match read_body(request).map(|b| serde_json::from_slice(&b)) {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => return err(400, format!("not a valid settings JSON: {e}")),
        Err(r) => return r,
    };
    let (asks, rest) = (body.requirements.is_some() || body.browsers.is_some() || body.port.is_some(), body.agents_propose.is_some() || body.agents_deploy_at_once.is_some() || !body.lower.is_empty());
    if !asks && !rest {
        return err(400, "nothing to change: send requirements, browsers, port, agents_propose, agents_deploy_at_once, or limits to lower");
    }
    if !state.deployments.lock().unwrap().contains_key(slug) {
        return err(404, format!("no deployment {slug:?}"));
    }
    // What changes in place, asking no one, is for whoever deploys it; what it may do is asked as
    // a deploy asks it, by whoever may propose one.
    if rest && let Err(refusal) = can(who, Action::FlowDeploy, &Resource::Flow(slug)) {
        return refusal.response();
    }
    if asks {
        let changed = crate::deploy::change_settings(state, slug, (body.requirements, body.browsers, body.port), body.acknowledge, body.why, who);
        if changed.status_code != 200 || !rest {
            return changed;
        }
    }
    if body.agents_deploy_at_once == Some(true) {
        if let Err(refusal) = can(who, Action::FlowApproveDeploy, &Resource::Flow(slug)) {
            return err(403, format!("{}: letting an agent's versions of {slug:?} deploy without a person is for someone who may approve its deploys", refusal.0));
        }
        if !state.policy().agents_deploy_at_once {
            return err(403, format!("this host lets no flow's agent versions deploy without a person (holon.toml: agents.deploy_at_once = false): each version of {slug:?} an agent deploys waits for one"));
        }
    }
    if !body.lower.is_empty() {
        let change = crate::permissions::ChangeRequest { lower: body.lower, ..Default::default() };
        if let Err(r) = crate::grants::change_grant(state, slug, &change, who) {
            return r;
        }
    }
    let entry = {
        let mut deployments = state.deployments.lock().unwrap();
        let Some(dep) = deployments.get_mut(slug) else { return err(404, format!("no deployment {slug:?}")) };
        if let Some(on) = body.agents_propose
            && dep.agents_propose_off == on
        {
            dep.agents_propose_off = !on;
            let what = if on { "agents may propose versions" } else { "agents may no longer propose versions" };
            let seq = dep.log.next_seq();
            dep.events.push("settings", what.into(), by, seq, crate::events::Detail::default());
        }
        if let Some(on) = body.agents_deploy_at_once
            && dep.agents_deploy_at_once != on
        {
            dep.agents_deploy_at_once = on;
            let what = if on {
                "an agent's version that asks for nothing more now deploys without a person: what asks for more still waits for one"
            } else {
                "each agent's version waits for a person again"
            };
            let seq = dep.log.next_seq();
            dep.events.push("settings", what.into(), by, seq, crate::events::Detail::default());
        }
        crate::deploy::deployment_entry(slug, dep, Some(&state.policy()))
    };
    if let Err(e) = persist_deployments(&state.deployments_path, &state.deployments, Some(slug)) {
        return err(500, format!("{slug:?}'s settings are changed, but {e}: after a restart they are as they were before"));
    }
    Response::json(&entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal(slug: &str, unit: &str) -> Proposal {
        Proposal {
            id: 0,
            slug: slug.into(),
            unit: unit.into(),
            why: "calls httpbin".into(),
            note: None,
            by: Some("claude".into()),
            agent: true,
            at_ms: 1,
            needs: vec!["NetworkEgress(\"httpbin.org\")".into()],
            saved_at: Some(1),
            state: Decision::Waiting,
            decided_by: None,
            decided_at_ms: None,
            reason: None,
            text: None,
            layout: None,
            settings: None,
        }
    }

    #[test]
    fn a_newer_proposal_replaces_the_one_waiting_and_a_deploy_of_its_unit_approves_it() {
        let kept = Proposals::default();
        let first = kept.add(proposal("a", "u1"));
        let other = kept.add(proposal("b", "u9"));
        let second = kept.add(proposal("a", "u2"));
        assert_eq!((first.id, other.id, second.id), (1, 2, 3));
        let state = |id: u64| kept.all().into_iter().find(|p| p.id == id).unwrap().state;
        assert_eq!((state(1), state(2), state(3)), (Decision::Replaced, Decision::Waiting, Decision::Waiting));
        // A deploy of another unit approves nothing; of its unit, it.
        kept.approved("a", "u1", None, Some("mira"));
        assert_eq!(state(3), Decision::Waiting);
        kept.approved("a", "u2", None, Some("mira"));
        assert_eq!(state(3), Decision::Approved);
        assert_eq!(kept.all()[2].decided_by.as_deref(), Some("mira"));
    }

    #[test]
    fn a_proposal_declined_keeps_its_reason_and_is_declined_once() {
        let kept = Proposals::default();
        let p = kept.add(proposal("a", "u1"));
        let declined = kept.decline(p.id, Some("mira"), Some("use the sandbox".into())).unwrap();
        assert_eq!((declined.state, declined.reason.as_deref()), (Decision::Declined, Some("use the sandbox")));
        assert_eq!(kept.decline(p.id, Some("mira"), None).unwrap_err().status_code, 409);
        assert_eq!(kept.decline(99, Some("mira"), None).unwrap_err().status_code, 404);
    }

    #[test]
    fn proposals_are_read_back_from_beside_the_flows() {
        let dir = std::env::temp_dir().join(format!("holon-proposals-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let flows = Place::parse(dir.join("flows.json").to_str().unwrap());
        Proposals::beside(&flows).unwrap().add(proposal("a", "u1"));
        let again = Proposals::beside(&flows).unwrap();
        assert_eq!(again.all().len(), 1);
        assert_eq!(again.all()[0].why, "calls httpbin");
        std::fs::write(dir.join("flows.proposals.json"), b"not json").unwrap();
        assert!(Proposals::beside(&flows).is_err(), "an unreadable file refuses rather than losing them");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
