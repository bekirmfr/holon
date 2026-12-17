//! A flow's floors (docs/L4s/one-deploy-plan.md §3.2, floors.rs): its flow line's `deployment`
//! block says a limit's default and the least it can run with, and why. One class test, a table
//! of paths by values: on every path (a first deploy, a settings change, a limit lowered, a new
//! version, a restore, a policy reload), a value at the default goes ahead, one other than the
//! default and at or above the floor goes ahead and is said (floors.rs `differences`), and one below the floor is refused (a reload
//! pauses). A new version or a restore whose floor is above the deployment's value asks for the
//! raise, for a person to approve; a lowering under it goes up to it.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings; docs/LANGUAGE.md#5.1 Imports, settings and handlers

use super::*;
use serde_json::{json, Value};

const SLUG: &str = "floors";

/// The flow, its request timeout defaulting to 50 s (or its floor, when higher) with a floor of
/// `min` seconds; `n` tells its versions apart.
fn flow(n: u32, min: u32) -> String {
    let default = min.max(50);
    format!(
        r#"import {{ flow, route }} from "holon"

flow("floors", {{
  deployment: {{
    port: 8903,
    limits: {{
      request_timeout_seconds: {{ default: {default}, min: {min}, reason: "the bank answers in up to 25 s" }},
    }},
  }},
}})

route.get("/ping", () => "{n}")
"#
    )
}

/// The host: a request timeout of 20 s unless granted more, up to `ceiling` ms.
fn host(ceiling: u64) -> Arc<Policy> {
    Arc::new(Policy::parse(&format!("[limits]\nrequest_timeout_ms = 20000\n[ceilings]\nrequest_timeout_ms = {ceiling}\n")).unwrap())
}

fn staged(state: &AppState, n: u32, min: u32) -> Hash {
    let plan = holon_author::agent::plan(&flow(n, min)).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(route(state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    parse_hash(&plan.unit).unwrap()
}

fn timeout(ms: u64) -> Value {
    json!({ "requirements": { "limits": { "request_timeout_ms": ms } } })
}

/// The preview of deploying `unit` with `extra` said.
fn preview(state: &AppState, unit: Hash, extra: &Value) -> (Value, Value) {
    let mut ask = json!({ "slug": SLUG, "unit": to_hex(&unit) });
    for (k, v) in extra.as_object().unwrap() {
        ask[k] = v.clone();
    }
    let preview = body_json(route(state, &req("POST", "/deploy/preview", serde_json::to_vec(&ask).unwrap())));
    (ask, preview)
}

/// Deployed with `extra`, approving what its preview asks: its status and answer, and the preview.
fn deploy(state: &AppState, unit: Hash, extra: Value) -> (u16, String, Value) {
    let (mut ask, preview) = preview(state, unit, &extra);
    ask["acknowledge"] = preview["needs_approval"].clone();
    let r = deploy_json(state, SLUG, unit, ask);
    let code = r.status_code;
    (code, String::from_utf8_lossy(&body_bytes(r)).into_owned(), preview)
}

/// Its settings changed to `ms`, approving what that asks.
fn settings(state: &AppState, ms: u64) -> (u16, String) {
    let unit = state.deployments.lock().unwrap()[SLUG].unit;
    let (_, preview) = preview(state, unit, &timeout(ms));
    let mut ask = timeout(ms);
    ask["acknowledge"] = preview["needs_approval"].clone();
    let r = route(state, &req("POST", &format!("/deployments/{SLUG}/settings"), serde_json::to_vec(&ask).unwrap()));
    let code = r.status_code;
    (code, String::from_utf8_lossy(&body_bytes(r)).into_owned())
}

fn lower(state: &AppState, ms: u64) -> (u16, String) {
    let r = route(state, &req("POST", &format!("/deployments/{SLUG}/grant"), serde_json::to_vec(&json!({ "lower": { "request_timeout_ms": ms } })).unwrap()));
    let code = r.status_code;
    (code, String::from_utf8_lossy(&body_bytes(r)).into_owned())
}

fn restore(state: &AppState, version: u64) -> (u16, String) {
    let ask = |acknowledge: Value, dry: bool| serde_json::to_vec(&json!({ "version": version, "code": true, "dry_run": dry, "acknowledge": acknowledge })).unwrap();
    let preview = body_json(route(state, &req("POST", &format!("/deployments/{SLUG}/restore"), ask(json!([]), true))));
    let r = route(state, &req("POST", &format!("/deployments/{SLUG}/restore"), ask(preview["needs_approval"].clone(), false)));
    let code = r.status_code;
    (code, String::from_utf8_lossy(&body_bytes(r)).into_owned())
}

/// What runs get now, and why it can't run, if it can't.
fn held(state: &AppState) -> (u64, Option<String>, Status) {
    let policy = state.policy();
    let table = state.deployments.lock().unwrap();
    let d = &table[SLUG];
    (d.grant.held("request_timeout_ms", &policy).unwrap(), d.attention.clone(), d.life.status)
}

/// A first deploy with `ms` said, at a floor of 30 s.
fn first(ms: u64) -> (AppState, u16, String, Value) {
    let state = test_state();
    *state.policy.write().unwrap() = host(120_000);
    let unit = staged(&state, 1, 30);
    let (code, answer, preview) = deploy(&state, unit, timeout(ms));
    (state, code, answer, preview)
}

#[derive(Debug, PartialEq)]
enum Went {
    Ahead,
    Said,
    Refused,
}

#[test]
fn a_floor_holds_on_every_path_and_a_default_is_said() {
    // The values, by what they are beside the default (50 s) and the floor (30 s).
    let values = [(50_000, Went::Ahead), (60_000, Went::Said), (40_000, Went::Said), (25_000, Went::Refused)];
    for (ms, went) in values {
        // A first deploy that says it.
        let (state, code, answer, preview) = first(ms);
        let said = preview["differences"].as_array().is_some_and(|b| !b.is_empty());
        let got = match code {
            200 if said => Went::Said,
            200 => Went::Ahead,
            _ => Went::Refused,
        };
        assert_eq!(got, went, "a first deploy at {ms}: {answer} {preview}");
        if went == Went::Refused {
            let said = serde_json::from_str::<Value>(&answer).unwrap()["error"].as_str().unwrap().to_string();
            assert!(said.ends_with("the flow needs its request timeout to be at least 30 s (\"the bank answers in up to 25 s\"); this deployment gives 25 s"), "{said}");
            assert!(preview["refused"].as_str().is_some_and(|r| r.contains("at least 30 s")), "{preview}");
            continue;
        }
        if went == Went::Said {
            assert_eq!(preview["differences"][0]["said"], format!("request timeout: the flow says 50 s (\"the bank answers in up to 25 s\"); this deployment gives {} s", ms / 1000), "{preview}");
        }
        assert_eq!(held(&state).0, ms);
        // holon settings shows what the flow says beside the value.
        let entry = serde_json::to_value(crate::deploy::deployment_entry(SLUG, &state.deployments.lock().unwrap()[SLUG], Some(&state.policy()))).unwrap();
        let shown = crate::settingscmd::shown(SLUG, "here", &entry).join("
");
        assert!(shown.contains(&format!("request timeout (request_timeout_ms): {} (the flow: default 50 s, at least 30 s: \"the bank answers in up to 25 s\")", holon_author::deployment::show("request_timeout_ms", holon_author::deployment::fitting_unit("request_timeout_ms", ms), ms))), "{shown}");

        // A settings change to each value, from this one.
        for (to, to_went) in [(60_000, Went::Ahead), (40_000, Went::Said), (25_000, Went::Refused)] {
            let (code, answer) = settings(&state, to);
            assert_eq!(code == 200, to_went != Went::Refused, "settings {ms} → {to}: {answer}");
            if to_went == Went::Refused {
                assert!(answer.contains("at least 30 s"), "{answer}");
                assert_eq!(held(&state).0, ms, "refused, it changes nothing");
            } else {
                assert_eq!(held(&state).0, to);
                assert_eq!(settings(&state, ms).0, 200, "back to {ms}");
            }
        }

        // A limit lowered: never paused, refused below the floor.
        let (code, answer) = lower(&state, 25_000);
        assert_eq!(code, 400, "lowered below the floor: {answer}");
        assert!(answer.contains("not lowered: the flow needs its request timeout to be at least 30 s"), "{answer}");
        let to = 35_000.min(ms);
        let (code, answer) = lower(&state, to);
        assert_eq!(code, 200, "{answer}");
        assert_eq!(held(&state), (to, None, Status::Running), "lowered above the floor, it runs");
    }
}

#[test]
fn a_version_with_a_higher_floor_asks_for_the_raise_and_a_reload_below_one_pauses() {
    // At 40 s, lowered to 35 s; then a version whose floor is 45 s, deployed with nothing said:
    // the raise to 45 s is asked, approved, and the lowering goes up to it.
    let (state, code, answer, _) = first(40_000);
    assert_eq!(code, 200, "{answer}");
    assert_eq!(lower(&state, 35_000).0, 200);
    let two = staged(&state, 2, 45);
    let (_, preview) = preview(&state, two, &json!({}));
    assert!(preview["refused"].is_null(), "{preview}");
    assert!(preview["needs_approval"].as_array().unwrap().iter().any(|i| i == "Limit(request_timeout_ms=45000)"), "{preview}");
    assert!(preview["raised"][0].as_str().unwrap().contains("request timeout raised from 40 s to 45 s, the least the flow needs"), "{preview}");
    let (code, answer, _) = deploy(&state, two, json!({}));
    assert_eq!(code, 200, "{answer}");
    assert_eq!(held(&state), (45_000, None, Status::Running));
    assert_eq!(state.deployments.lock().unwrap()[SLUG].asked.limits.get("request_timeout_ms"), Some(&45_000));

    // Asked more than the floor and lowered under it: a version with that floor lifts the lowering
    // to it, granting nothing new.
    assert_eq!(settings(&state, 60_000).0, 200);
    assert_eq!(lower(&state, 50_000).0, 200);
    let three = staged(&state, 3, 55);
    let (code, answer, preview) = deploy(&state, three, json!({}));
    assert_eq!(code, 200, "{answer}");
    assert!(preview["needs_approval"].as_array().unwrap().iter().all(|i| !i.as_str().unwrap().starts_with("Limit(")), "{preview}");
    assert_eq!(held(&state).0, 55_000, "the lowering went up to the floor");

    // Back to version 1 (floor 30 s), set to 35 s; then version 3 restored: the raise asked again.
    assert_eq!(restore(&state, 1).0, 200);
    assert_eq!(settings(&state, 35_000).0, 200);
    let (code, answer) = restore(&state, 3);
    assert_eq!(code, 200, "{answer}");
    assert_eq!(held(&state).0, 55_000);

    // A host whose ceiling falls below the floor: a reload pauses the deployment (what it asks is
    // above the ceiling, which its attention says), and a deploy there is refused, by the floor;
    // the ceiling raised again, it runs.
    let path = std::path::PathBuf::from(unique_temp_path("floors-policy")).with_extension("toml");
    let mut state = state;
    state.policy_path = path.display().to_string().into();
    std::fs::write(&path, "[limits]\nrequest_timeout_ms = 20000\n[ceilings]\nrequest_timeout_ms = 40000\n").unwrap();
    assert_eq!(route(&state, &req("POST", "/permissions/reload", vec![])).status_code, 200);
    let (n, attention, status) = held(&state);
    assert_eq!((n, status), (40_000, Status::Paused));
    assert!(attention.as_deref().is_some_and(|a| a.contains("request timeout of 55 s is above this host's ceiling of 40 s")), "{attention:?}");
    let (code, answer, _) = deploy(&state, three, json!({}));
    assert_eq!(code, 400, "{answer}");
    assert!(answer.contains("the flow needs its request timeout to be at least 55 s") && answer.contains("this server allows at most 40 s"), "{answer}");
    std::fs::write(&path, "[limits]\nrequest_timeout_ms = 20000\n[ceilings]\nrequest_timeout_ms = 120000\n").unwrap();
    assert_eq!(route(&state, &req("POST", "/permissions/reload", vec![])).status_code, 200);
    assert_eq!(held(&state), (55_000, None, Status::Running));
}
