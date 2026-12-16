//! Changing what a deployment is granted while it is deployed (§4.2.1, lifecycle point 4): the
//! host revokes an item, grants back one the manifest asks for, or lowers a limit, and can reload
//! its policy so a lowered ceiling or a withdrawn exception applies to every deployment, all
//! without a redeploy.
//!
//! After any of these, the deployment is re-checked like at load: a grant that no longer covers
//! what it needs (or that the policy no longer allows) pauses it, flagged, unless the host chose to
//! keep it running; a grant that covers it again resumes it, if the grant was what paused it. Its
//! permit is rebuilt, so the next run is held to the new grant, waiting runs included.

use holon_core::Capabilities;

use crate::access::Caller;
use crate::permissions::ChangeRequest;
use crate::*;

/// What `unit` needs as its graph derives it, read from the store with no table lock held.
pub(crate) fn derived_capabilities(store: &SharedStore, unit: Hash) -> Result<Capabilities, String> {
    let resolver = closure(store, unit).map_err(|e| format!("store error while materializing closure: {e:?}"))?;
    let root = resolver.resolve(&unit).ok_or("the deployed unit no longer resolves in the store")?;
    Ok(holon_core::deployed_capabilities(root, &resolver))
}

/// Re-check `dep` against its grant and `policy`: its attention, its status where the grant
/// decides it, and its permit.
pub(crate) fn recheck(dep: &mut Deployment, caps: &Capabilities, policy: &Policy, now: u64) {
    // One held is paused for what is on its disk, not for its grant: nothing here resumes it.
    if dep.held.is_some() {
        return;
    }
    let manifest = dep.grant.manifest_of(caps.iter());
    dep.attention = dep.grant.attention(&manifest, policy).or_else(|| crate::floors::short(dep.server.as_ref(), &dep.grant, policy).map(|why| format!("below its flow's floor: {why}")));
    match (&dep.attention, dep.life.status) {
        (Some(why), Status::Running) => {
            let _ = dep.life.pause();
            dep.channels.close();
            dep.sockets.close_all(crate::websockets::PAUSED);
            dep.grant.paused = true;
            eprintln!("holon: paused: {why}");
            let what = format!("paused: {why}");
            dep.note("lifecycle", what, None, Default::default());
        }
        (None, Status::Paused) if dep.grant.paused => {
            let _ = dep.life.run(RunFrom::Latest, now);
            dep.grant.paused = false;
            dep.arm_clocks(SystemTime::now());
            dep.note("lifecycle", "resumed: its grant covers it again".into(), None, Default::default());
        }
        _ => {}
    }
    dep.permit = Arc::new(Permit::new(dep.unit, &dep.grant, policy).never_keeping(dep.server.as_ref()));
    let (keep, age) = (dep.permit.log.keep_runs as usize, dep.permit.log.max_age_ms());
    dep.log.with(|log| log.retain(keep, age));
}

/// What the grant view says about a deployment: its grant, the grant's hash, why it can't run, if
/// it can't, and whether an agent's version of it that asks for nothing more deploys without a
/// person (deploy.rs), which a person granted it.
pub(crate) fn grant_view(dep: &Deployment) -> serde_json::Value {
    serde_json::json!({
        "grant": dep.grant,
        "hash": to_hex(&dep.grant.hash()),
        "attention": dep.attention,
        "status": dep.life.status,
        "agents_deploy_at_once": dep.agents_deploy_at_once,
    })
}

/// `GET /admin/grants` — who holds what: each deployment's granted items and those revoked since,
/// with its status and why it can't run, if it can't. The admin page's permissions turn it round,
/// by resource (`docs/L4s/databases-L4.md` §9.1); a grant changes only on its deployment's card
/// (`POST /deployments/<slug>/grant`).
pub(crate) fn handle_get_admin_grants(state: &AppState) -> Response {
    let table = state.deployments.lock().unwrap();
    let held: Vec<serde_json::Value> = table
        .iter()
        .map(|(slug, dep)| {
            serde_json::json!({
                "slug": slug,
                "status": dep.life.status,
                "attention": dep.attention,
                "items": dep.grant.items,
                "revoked": dep.grant.revoked,
            })
        })
        .collect();
    Response::json(&held)
}

/// `POST /deployments/<slug>/grant` — change what it is granted:
/// `{"revoke": [item], "grant": [item], "lower": {limit: n}, "keep_running": bool}`, every part
/// optional. Applied whole or not at all; answers with the grant as it now is.
pub(crate) fn handle_post_grant(state: &AppState, slug: &str, request: &Request, who: &Caller) -> Response {
    let bytes = match read_body(request) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let change: ChangeRequest = match serde_json::from_slice(&bytes) {
        Ok(c) => c,
        Err(e) => return err(400, format!("not a valid grant change: {e}")),
    };
    match change_grant(state, slug, &change, who) {
        Ok(view) => Response::json(&view),
        Err(r) => r,
    }
}

/// Apply `change` to the grant of `slug`, whole or not at all, as `who`: each change noted on the
/// deployment, which is checked again and kept. The grant as it now is, or the refusal.
///
/// What it grants back is held as a deploy holds it: a call of another flow's action only by
/// someone who may run that action (deploy.rs's `borrowed`, the launch review's H1). Without it,
/// an editor of the flow alone, refused the deploy of a version calling it, gave it back here once
/// an admin had taken it away (R111).
pub(crate) fn change_grant(state: &AppState, slug: &str, change: &ChangeRequest, who: &Caller) -> Result<serde_json::Value, Response> {
    let by = who.name.as_deref();
    let Some(unit) = state.deployments.lock().unwrap().get(slug).map(|d| d.unit) else {
        return Err(err(404, format!("no deployment {slug:?}")));
    };
    let back: BTreeSet<String> = change.grant.iter().cloned().collect();
    if let Some((_, why)) = crate::deploy::borrowed(&state.deployments, &back, slug, who, "grants it back").into_iter().next() {
        return Err(err(403, why));
    }
    let caps = derived_capabilities(&state.store, unit).map_err(|e| err(500, e))?;
    let policy = state.policy();
    let reply = {
        let mut table = state.deployments.lock().unwrap();
        let Some(dep) = table.get_mut(slug) else {
            return Err(err(404, format!("no deployment {slug:?}")));
        };
        if dep.unit != unit {
            return Err(err(409, format!("{slug:?} was redeployed meanwhile; look at its grant again")));
        }
        let manifest = dep.grant.manifest_of(caps.iter());
        let now = epoch_now();
        let grant = dep.grant.change(&manifest, &policy, change, now).map_err(|e| err(400, e))?;
        // Lowering never pauses: one below its flow's floor is refused (floors.rs).
        if !change.lower.is_empty()
            && let Some(why) = crate::floors::short(dep.server.as_ref(), &grant, &policy)
        {
            return Err(err(400, format!("that's below its flow's floor: {why}")));
        }
        let made: Vec<String> = grant.changes.iter().skip(dep.grant.changes.len()).map(|c| c.change.clone()).collect();
        dep.grant = grant;
        for change in made {
            eprintln!("holon: grant of {slug:?}: {change}");
            dep.note("grant", change, by, Default::default());
        }
        recheck(dep, &caps, &policy, now);
        grant_view(dep)
    };
    let saved = persist_deployments(&state.deployments_path, &state.deployments, Some(slug));
    sync_listeners(state);
    saved.map_err(|e| err(500, format!("{slug:?}'s grant is changed, but {e}: after a restart it is as it was before")))?;
    Ok(reply)
}

/// `POST /permissions/reload` — read the policy file again and hold every deployment to it: a
/// lowered ceiling or a withdrawn exception applies at once. A file that doesn't parse changes
/// nothing. Answers with the policy as `who` may see it (`permissions_view`) and each deployment's
/// attention.
pub(crate) fn handle_post_permissions_reload(state: &AppState, who: &Caller) -> Response {
    let file = state.hold_policy_file();
    reload_policy(state, &file, crate::can::sees_data(who))
}

/// A reload, with the policy file held (`AppState::hold_policy_file`) by whoever asked for it: no
/// setting is written into the file between this reading it and putting it in force, so a reload
/// that read it before a write never puts the policy before that write back after it (R75). Its
/// answer gives the policy as a caller who views the host (`sees_host`) or one who doesn't sees it.
pub(crate) fn reload_policy(state: &AppState, _file: &crate::policy_file::Held<'_>, sees_host: bool) -> Response {
    let policy = match Policy::load(&state.policy_path) {
        Ok(p) => Arc::new(p),
        Err(e) => return err(400, format!("the policy wasn't reloaded: {}", e.said())),
    };
    // One whose unit this server doesn't run (loaded paused, persist.rs) has nothing to hold to
    // the policy until it is deployed again, and stays paused, saying why.
    let units: Vec<(String, Hash)> = state.deployments.lock().unwrap().iter().filter(|(_, d)| d.server.is_some()).map(|(s, d)| (s.clone(), d.unit)).collect();
    let mut derived = BTreeMap::new();
    for (slug, unit) in units {
        match derived_capabilities(&state.store, unit) {
            Ok(caps) => {
                derived.insert(slug, (unit, caps));
            }
            Err(e) => return err(500, format!("{slug:?}: {e}")),
        }
    }
    let attention: BTreeMap<String, Option<String>> = {
        let mut table = state.deployments.lock().unwrap();
        *state.policy.write().unwrap() = Arc::clone(&policy);
        let now = epoch_now();
        table
            .iter_mut()
            .map(|(slug, dep)| {
                // Redeployed meanwhile: that deploy already checked it against the policy it saw.
                if let Some((unit, caps)) = derived.get(slug)
                    && *unit == dep.unit
                {
                    recheck(dep, caps, &policy, now);
                }
                (slug.clone(), dep.attention.clone())
            })
            .collect()
    };
    eprintln!("holon: policy reloaded from {:?}", state.policy_path);
    // Not saved, nothing is lost: a restart reads the policy again and holds each deployment to it.
    let _ = persist_deployments(&state.deployments_path, &state.deployments, None);
    sync_listeners(state);
    let mut reply = permissions_view(&policy, sees_host);
    reply["attention"] = serde_json::to_value(attention).unwrap_or_default();
    Response::json(&reply)
}
