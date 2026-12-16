//! A flow's floors and defaults (docs/L4s/one-deploy-plan.md §3.2): its flow line's `deployment`
//! block, kept in its server unit. A floor (`min`) holds on every path through [`short`]: a deploy,
//! a new version, a settings change and a restore are refused below one (deploy.rs), a limit
//! lowered below one too (grants.rs `change_grant`), and a policy reload that leaves a deployment
//! below one pauses it (`grants::recheck`, by its attention). A floor never grants: what runs get
//! is what the grant and the host give, as for any limit; a new version whose floor is above the
//! deployment's value asks for the raise ([`raise`]), for a person to approve. Below a default goes
//! ahead, said ([`below_defaults`]).

use holon_author::deployment::{self as dep, Deployment, Floor};

use crate::permissions::{Grant, Policy, Requirements};

/// The deployment block of the flow `server` declares, if it writes one.
pub(crate) fn block(server: Option<&holon_core::Server>) -> Option<Deployment> {
    server.and_then(|s| s.deployment.as_deref()).and_then(Deployment::from_param)
}

/// Its floors.
pub(crate) fn of(server: Option<&holon_core::Server>) -> Vec<Floor> {
    block(server).map(|d| d.floors()).unwrap_or_default()
}

/// Why runs under `grant` and `policy` fall below a floor of `server`'s flow, if they do: the
/// first, with its reason.
pub(crate) fn short(server: Option<&holon_core::Server>, grant: &Grant, policy: &Policy) -> Option<String> {
    of(server).into_iter().find_map(|f| {
        let n = grant.held(&f.limit, policy)?;
        (n < f.min).then(|| said(&f, n, policy))
    })
}

/// `asked`, the deployment's settings a new version keeps, with each limit below a floor of the
/// version's flow raised to it (its value, or the host's default where it sets none): the raise is
/// then asked as any is, `Limit(request_timeout_ms=30000)`, for a person to approve. What it
/// raised, said.
pub(crate) fn raise(asked: &mut Requirements, server: Option<&holon_core::Server>, policy: &Policy) -> Vec<String> {
    let defaults = policy.defaults();
    let mut raised = Vec::new();
    for f in of(server) {
        let Some(now) = asked.limits.get(&f.limit).or(defaults.get(&f.limit)).copied() else { continue };
        if now < f.min {
            asked.limits.insert(f.limit.clone(), f.min);
            let unit = f.unit.as_deref();
            raised.push(format!("{} raised from {} to {}, the flow's floor{}", f.limit, dep::show(&f.limit, unit, now), dep::show(&f.limit, unit, f.min), reason(&f.reason)));
        }
    }
    raised
}

/// The values runs get below the flow's defaults, each said with its reason: warned, not refused.
pub(crate) fn below_defaults(server: Option<&holon_core::Server>, grant: &Grant, policy: &Policy) -> Vec<String> {
    let Some(d) = block(server) else { return Vec::new() };
    let mut out = Vec::new();
    for (limit, s) in d.settings() {
        let (Some(default), Some(n)) = (s.default, grant.held(&limit, policy)) else { continue };
        if n < default {
            let unit = s.unit.as_deref();
            out.push(format!("{limit} is {}, below the flow's default of {}{}", dep::show(&limit, unit, n), dep::show(&limit, unit, default), reason(&s.reason)));
        }
    }
    out
}

fn reason(r: &Option<String>) -> String {
    r.as_ref().map(|r| format!(" ({r:?})")).unwrap_or_default()
}

fn said(f: &Floor, n: u64, policy: &Policy) -> String {
    let unit = f.unit.as_deref();
    let ceiling = policy.ceilings.get(&f.limit).is_some_and(|c| *c < f.min);
    let gives = if ceiling { "this host's ceiling is" } else { "this deployment gives" };
    format!("the flow needs {} of at least {}{}; {gives} {}", f.limit, dep::show(&f.limit, unit, f.min), reason(&f.reason), dep::show(&f.limit, unit, n))
}
