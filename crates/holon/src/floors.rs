//! A flow's floors and defaults (docs/L4s/one-deploy-plan.md §3.2): its flow line's `deployment`
//! block, kept in its server unit. A floor (`min`) holds on every path through [`short`]: a deploy,
//! a new version, a settings change and a restore are refused below one (deploy.rs), a limit
//! lowered below one too (grants.rs `change_grant`), and a policy reload that leaves a deployment
//! below one pauses it (`grants::recheck`, by its attention). A floor never grants: what runs get
//! is what the grant and the host give, as for any limit; a new version whose floor is above the
//! deployment's value asks for the raise ([`raise`]), for a person to approve.
//!
//! Where the deployment's value differs from the flow's default, above or below, it goes ahead and
//! is said ([`differences`]): one list, worked out here alone, that every way of deploying and of
//! showing a deployment's settings prints as it is (the browser, `holon deploy`, `holon settings`,
//! the terminal's Settings, the agents' tools). Every sentence it says is worded in [`worded`].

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
            raised.push(format!("{} raised from {} to {}, the least the flow needs{}", dep::label(&f.limit), dep::show(&f.limit, unit, now), dep::show(&f.limit, unit, f.min), reason(&f.reason)));
        }
    }
    raised
}

/// Where a deployment differs from what its flow says of it: a value of the flow's `deployment`
/// block with a default, beside what runs under `grant` and `policy` get (or the web pages it
/// answers), when they aren't the same.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Difference {
    /// The host's name for it: a limit's (`request_timeout_ms`), or `allowed_origins`.
    pub(crate) name: String,
    /// What the flow says, as a person reads it (`45 s`).
    pub(crate) flow: String,
    /// What the deployment gives.
    pub(crate) deployment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    /// The line every path prints, as it is ([`worded`]).
    pub(crate) said: String,
}

/// Each value of `server`'s flow's deployment block with a default that runs under `grant` and
/// `policy` (or, for its web pages, `browsers`) don't get. Its port is the unit's, not the
/// deployment's, and isn't among them; a value with a floor and no default is held by the floor.
pub(crate) fn differences(server: Option<&holon_core::Server>, grant: &Grant, browsers: &[String], policy: &Policy) -> Vec<Difference> {
    let Some(d) = block(server) else { return Vec::new() };
    let mut out = Vec::new();
    for (limit, s) in d.settings() {
        let (Some(default), Some(n)) = (s.default, grant.held(&limit, policy)) else { continue };
        if n != default {
            let unit = s.unit.as_deref();
            out.push(difference(Said::Limit, limit.clone(), dep::show(&limit, unit, default), dep::show(&limit, unit, n), s.reason.clone()));
        }
    }
    // Its port is the deployment's: a version's default other than it is said, never taken.
    if let (Some(flow), Some(now)) = (d.port(), server.and_then(|s| s.port))
        && flow != u64::from(now)
    {
        out.push(difference(Said::Port, "port".into(), flow.to_string(), now.to_string(), d.port.as_ref().and_then(|p| p.reason.clone())));
    }
    if let Some(o) = &d.allowed_origins {
        let sorted = |l: &[String]| {
            let mut l = l.to_vec();
            l.sort();
            l
        };
        let (flow, now) = (sorted(&o.default), sorted(browsers));
        if flow != now {
            out.push(difference(Said::Pages, "allowed_origins".into(), pages(&flow), pages(&now), o.reason.clone()));
        }
    }
    out
}

/// The lines of the `differences` a preview or a deployment's entry (`answer`) carries, as the
/// server wrote them: what every client of the server's prints, never worked out again.
pub(crate) fn said_in(answer: &serde_json::Value) -> Vec<String> {
    answer["differences"].as_array().into_iter().flatten().filter_map(|d| d["said"].as_str().map(str::to_string)).collect()
}

/// What a difference is of, for its wording.
enum Said {
    Limit,
    Pages,
    Port,
}

fn difference(of: Said, name: String, flow: String, deployment: String, reason: Option<String>) -> Difference {
    let said = worded(&of, &name, &flow, &deployment, &reason);
    Difference { name, flow, deployment, reason, said }
}

/// Every sentence of the list, here alone: a rewording is one edit. A limit by its plain label
/// (holon-author's `LIMIT_LABELS`), as everywhere one is named.
fn worded(of: &Said, name: &str, flow: &str, deployment: &str, why: &Option<String>) -> String {
    match of {
        Said::Limit => format!("{}: the flow says {flow}{}; this deployment gives {deployment}", dep::label(name), reason(why)),
        Said::Pages => format!("web pages: the flow says {flow}{}; this deployment answers {deployment}", reason(why)),
        Said::Port => format!("port: the flow says {flow}{}; this deployment answers on {deployment}", reason(why)),
    }
}

/// Web pages as a person reads them: `none`, `any site`, or the list.
fn pages(list: &[String]) -> String {
    match list {
        [] => "none".into(),
        l if l.iter().any(|p| p == "*") => "any site".into(),
        l => l.join(", "),
    }
}

fn reason(r: &Option<String>) -> String {
    r.as_ref().map(|r| format!(" ({r:?})")).unwrap_or_default()
}

fn said(f: &Floor, n: u64, policy: &Policy) -> String {
    let unit = f.unit.as_deref();
    let ceiling = policy.ceilings.get(&f.limit).is_some_and(|c| *c < f.min);
    let gives = if ceiling { "this server allows at most" } else { "this deployment gives" };
    format!("the flow needs its {} to be at least {}{}; {gives} {}", dep::label(&f.limit), dep::show(&f.limit, unit, f.min), reason(&f.reason), dep::show(&f.limit, unit, n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use holon_author::deployment::{label, LIMIT_LABELS};

    /// A limit is named one way on screen, by holon-author's one table, in every sentence of the
    /// server's that names one: a difference, what a flow needs (below a deployment's value and
    /// above this server's most), a change of settings, the settings listed, the terminal's
    /// Settings rows, an approval item, the "Its limits" row of what a flow touches, and holon
    /// grant's lowering and its refusal to raise, the policy's refusal above a ceiling and the
    /// terminal review's check against the policy. If this fails, a place names a limit by its code name, or by words of its
    /// own, and a person reads one limit two ways.
    #[test]
    fn every_sentence_names_a_limit_by_its_one_plain_label() {
        let policy = Policy::default();
        let rows = |name: &str| {
            let grant = serde_json::json!({ "requirements": { "limits": { name: 7 } }, "items": [] });
            let policy = serde_json::json!({ "defaults": { name: 5 } });
            crate::workbench::settings::limit_rows_of(&grant, &policy)
        };
        for (name, plain) in LIMIT_LABELS {
            let floor = Floor { limit: name.to_string(), min: 30_000, reason: None, unit: None };
            let grant = Grant::for_manifest(&crate::permissions::Manifest::new(std::iter::empty(), Default::default()), 0, "t");
            let current = grant.held(name, &policy);
            let change = |n: u64| grant.change(&crate::permissions::Manifest::new(std::iter::empty(), Default::default()), &policy, &crate::permissions::ChangeRequest { lower: [(name.to_string(), n)].into(), ..Default::default() }, 1);
            let (part_name, part_value) = { let (_, _, n, v) = crate::touches::part(&format!("Limit({name}=45000)")); (n, v) };
            let lines = [
                holon_author::describe::describe_item(&format!("Limit({name}=45000)")),
                format!("{part_name} = {part_value}"),
                current.map(|c| change(c.saturating_sub(1).max(1)).map(|g| g.changes.last().map(|c| c.change.clone()).unwrap_or_default()).unwrap_or_else(|e| e)).unwrap_or_else(|| plain.to_string()),
                current.map(|c| change(c + 1).err().unwrap_or_default()).unwrap_or_else(|| plain.to_string()),
                worded(&Said::Limit, name, "a", "b", &None),
                said(&floor, 20_000, &policy),
                holon_author::describe::limit_changed(name, Some(1), Some(2)),
                crate::settingscmd::shown("s", "here", &serde_json::json!({ "requirements": { "limits": { name: 5 } } })).join("\n"),
                policy.ceilings.get(name).map(|c| policy.refuses_item(&format!("Limit({name}={})", c + 1)).unwrap_or_default()).unwrap_or_else(|| plain.to_string()),
                crate::workbench::policy::policy_rows(&serde_json::json!([]), &[], &serde_json::json!({ *name: 20 }), false, Some(&serde_json::json!({ "defaults": { *name: 10 }, "ceilings": { *name: 50 } })), Ok(()), false)
                    .into_iter().map(|(_, t)| t).find(|t| t.contains("ceiling")).unwrap_or_default(),
            ];
            for (k, line) in lines.iter().enumerate() {
                // keep's approval items say it in a sentence of their own ("keep its newest 500
                // runs in its log"), which names no name.
                if !(k == 0 && name.starts_with("keep_")) {
                    assert!(line.contains(plain), "{name} is {plain:?} wherever it is named: {line}");
                }
                assert!(!line.replace(&format!("({name})"), "").contains(name), "{name} by its code name: {line}");
            }
            assert_eq!(rows(name), vec![label(name).to_string()], "the terminal's Settings row of {name}");
        }
    }
}
