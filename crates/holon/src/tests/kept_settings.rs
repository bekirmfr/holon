//! A deployment's settings are its own (docs/L4s/one-deploy-plan.md): a deploy that sends them
//! sets them (the browser's, a first deploy's), and one that doesn't (the terminal's, `holon
//! deploy`'s, an agent's, a restore) keeps them. Before, each version was granted only what its own
//! deploy sent, so a typo fixed in the terminal took back what someone set in the browser (D2).
//!
//! One class test, a row a setting: each set by one deploy, then the flow deployed again with
//! nothing said, and an older version restored, and each is still set, as asked and as granted.

use super::*;
use serde_json::{json, Value};

/// A flow with a route, an action and a host it calls: every setting has something to hold to.
fn flow(n: u32) -> String {
    format!(
        r#"import {{ action, flow, route }} from "holon"
import api from "host:api.example.com"
import state from "state"

flow("kept-settings", {{ port: 8901 }})

export const reset = action(() => {{
  state.n = {n}
}})

route.get("/ping", async () => {{
  const answer = await api.get("/ping")
  return answer.body
}})
"#
    )
}

/// The flow's version `n` staged; its unit.
fn staged(state: &AppState, n: u32) -> Hash {
    let plan = holon_author::agent::plan(&flow(n)).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(route(state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    parse_hash(&plan.unit).unwrap()
}

/// Deployed with `extra` (requirements, browsers, or nothing), approving what its preview asks.
fn deployed(state: &AppState, unit: Hash, extra: Value) {
    let mut ask = json!({ "slug": "kept-settings", "unit": to_hex(&unit) });
    for (k, v) in extra.as_object().unwrap() {
        ask[k] = v.clone();
    }
    let preview = body_json(route(state, &req("POST", "/deploy/preview", serde_json::to_vec(&ask).unwrap())));
    assert!(preview["refused"].is_null(), "{preview}");
    ask["acknowledge"] = preview["needs_approval"].clone();
    let r = deploy_json(state, "kept-settings", unit, ask);
    let status = r.status_code;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body_bytes(r)));
}

/// What the deployment holds now: what was asked for it, and its grant's items and web pages.
fn held(state: &AppState) -> (crate::permissions::Requirements, BTreeSet<String>, Vec<String>) {
    let deployments = state.deployments.lock().unwrap();
    let d = &deployments["kept-settings"];
    (d.asked.clone(), d.grant.items.clone(), d.browsers.clone())
}

#[test]
fn a_deployments_settings_stay_when_a_deploy_doesnt_say_them() {
    // Each setting, as the deploy request says it, and what holding it looks like.
    type Holds = fn(&crate::permissions::Requirements, &BTreeSet<String>, &[String]) -> bool;
    let rows: [(&str, Value, Holds); 7] = [
        ("a limit", json!({ "requirements": { "limits": { "request_timeout_ms": 60000 } } }), |a, items, _| {
            a.limits.get("request_timeout_ms") == Some(&60000) && items.contains("Limit(request_timeout_ms=60000)")
        }),
        ("plain HTTP to a host", json!({ "requirements": { "plain_http": ["api.example.com"] } }), |a, items, _| {
            a.plain_http.contains("api.example.com") && items.contains("PlainHttp(\"api.example.com\")")
        }),
        ("private addresses", json!({ "requirements": { "private_addresses": true } }), |a, items, _| a.private_addresses && items.contains("PrivateAddresses")),
        ("optional", json!({ "requirements": { "optional": ["HttpRequest(\"api.example.com\")"] } }), |a, _, _| a.optional.contains("HttpRequest(\"api.example.com\")")),
        ("agents may run an action", json!({ "requirements": { "agents": ["reset"] } }), |a, items, _| a.agents.contains("reset") && items.contains("AgentRuns(\"reset\")")),
        ("agents may read its logs", json!({ "requirements": { "agent_logs": true } }), |a, items, _| a.agent_logs && items.contains("AgentReadsLogs")),
        ("the web pages it answers", json!({ "browsers": ["https://app.example"] }), |_, _, browsers| browsers == ["https://app.example"]),
    ];
    for (what, set, holds) in rows {
        let state = test_state();
        *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
        let (one, two) = (staged(&state, 1), staged(&state, 2));
        let check = |when: &str| {
            let (asked, items, browsers) = held(&state);
            assert!(holds(&asked, &items, &browsers), "{what}, {when}: asked {asked:?}, granted {items:?}, browsers {browsers:?}");
        };
        // Set by one deploy (the browser's), then the code fixed and deployed with nothing said
        // (the terminal's), then the first version restored: still set, each time.
        deployed(&state, one, set);
        check("as set");
        deployed(&state, two, json!({}));
        check("after a deploy that doesn't say it");
        let restore = route(&state, &req("POST", "/deployments/kept-settings/restore", serde_json::to_vec(&json!({ "version": 1, "code": true, "acknowledge": [] })).unwrap()));
        let status = restore.status_code;
        assert_eq!(status, 200, "{what}: {}", String::from_utf8_lossy(&body_bytes(restore)));
        check("after version 1 is restored");
        // And a deploy that says otherwise sets it otherwise: the deployment's to change.
        deployed(&state, two, json!({ "requirements": {}, "browsers": [] }));
        let (asked, items, browsers) = held(&state);
        assert!(!holds(&asked, &items, &browsers), "{what}: still set after a deploy that took it away");
    }
}

/// The same, live: a real server at `HOLON_LIVE` (a fresh one, set up with the code `HOLON-LIVE`,
/// its policy granting plain HTTP). Ada deploys the flow as the browser does, letting agents run
/// `reset` and calling its host over plain HTTP; then deploys a fix as `holon deploy` and the
/// terminal do (`deploycmd::stage`, `commit`), saying nothing of either: both are still granted.
#[test]
#[ignore = "runs against a live server at HOLON_LIVE"]
fn live_kept_settings() {
    use crate::mcp::{json_of, Body, Http};
    let server = std::env::var("HOLON_LIVE").expect("HOLON_LIVE: the server's address");
    let setup = json!({ "code": "HOLON-LIVE", "name": "ada", "password": "correct horse battery" });
    let ada = json_of(&Http::new(&server, None), "POST", "/auth/setup", Some(Body::Json(setup))).unwrap()["token"].as_str().unwrap().to_string();
    let api = Http::new(&server, Some(&ada));
    // The browser's deploy: the panel's settings sent.
    let one = holon_author::agent::plan(&flow(1)).unwrap();
    let mut ask = json!({ "slug": "kept-settings", "unit": one.unit, "requirements": { "agents": ["reset"], "plain_http": ["api.example.com"] }, "text": flow(1) });
    let preview = json_of(&api, "POST", "/deploy/preview", Some(Body::Json(ask.clone()))).unwrap();
    ask["acknowledge"] = preview["needs_approval"].clone();
    json_of(&api, "POST", "/deploy", Some(Body::Json(ask))).unwrap();
    let granted = || json_of(&api, "GET", "/deployments/kept-settings/grant", None).unwrap()["grant"]["items"].clone();
    println!("deployed from the browser's request, granted: {}", granted());
    // The terminal's: the text alone.
    let two = holon_author::agent::plan(&flow(2)).unwrap();
    let staged = crate::deploycmd::stage(&api, &two, "kept-settings", &flow(2)).unwrap();
    println!("the terminal's preview asks: {} (needs approval: {:?})", staged.asked, staged.needs);
    crate::deploycmd::commit(&api, &two, staged).unwrap();
    let items = granted();
    println!("deployed again from the terminal's request, granted: {items}");
    for item in ["AgentRuns(\"reset\")", "PlainHttp(\"api.example.com\")"] {
        assert!(items.as_array().unwrap().contains(&json!(item)), "{item} kept: {items}");
    }
    let versions = json_of(&api, "GET", "/deployments/kept-settings/versions", None).unwrap();
    println!("versions: {}", versions["versions"].as_array().map_or(0, Vec::len));
}
