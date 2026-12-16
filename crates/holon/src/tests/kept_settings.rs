//! A deployment's settings are its own (docs/L4s/one-deploy-plan.md): a deploy that sends them
//! sets them (the browser's, a first deploy's), and one that doesn't (the terminal's, `holon
//! deploy`'s, an agent's, a restore) keeps them. Before, each version was granted only what its own
//! deploy sent, so a typo fixed in the terminal took back what someone set in the browser (D2).
//!
//! One class test, a row a setting: each set by one deploy, then the flow deployed again with
//! nothing said, and an older version restored, and each is still set, as asked and as granted.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings; docs/engineering/themes/security.md#2.4

use super::*;
use serde_json::{json, Value};

/// A flow with a route, an action and a host it calls: every setting has something to hold to.
pub(super) fn flow(n: u32) -> String {
    format!(
        r#"import {{ action, flow, route }} from "holon"
import api from "host:api.example.com"
import state from "state"

flow("kept-settings", {{ deployment: {{ port: 8901 }} }})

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

/// Whether a setting holds: of what was asked of the deployment, its grant's items, its web pages.
type Holds = fn(&crate::permissions::Requirements, &BTreeSet<String>, &[String]) -> bool;

/// Each setting, as a deploy or a settings change says it, and what holding it looks like.
fn rows() -> [(&'static str, Value, Holds); 7] {
    [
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
    ]
}

#[test]
fn a_deployments_settings_stay_when_a_deploy_doesnt_say_them() {
    for (what, set, holds) in rows() {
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

/// F20: an agent's version, proposed saying nothing and approved by a person, keeps every setting
/// too. Each row set by a person's deploy; then an agent deploys a new version, kept as a proposal
/// (nothing changes while it waits); then ada deploys that version, as approving the proposal does,
/// saying nothing; and each setting is still asked and granted, the proposal approved. Before step
/// 1, a version an agent proposed listed what agents may run as taken away, and approving it took
/// it (the headquarters app's owner ticked them again each time).
#[test]
fn a_deployments_settings_stay_when_an_agents_version_is_approved() {
    use super::access_table::ask;
    use crate::accounts::{Accounts, Kind};
    for (what, set, holds) in rows() {
        let mut state = test_state();
        *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]
allow_plain_http = true
allow_private_addresses = true
").unwrap());
        // Staged and set before accounts, which a stage and a deploy then need a sign-in for.
        let (one, two) = (staged(&state, 1), staged(&state, 2));
        deployed(&state, one, set);
        let book = Arc::new(Accounts::memory());
        let (ada, _) = book.setup(&book.setup_code().unwrap(), "ada", "correct horse battery").unwrap();
        book.add("scout", Kind::Agent, "agent", "ada", "ada").unwrap();
        let scout = book.create_token("scout", "scout", "ada").unwrap().0;
        state.access = crate::access::Access::new(Arc::clone(&book), vec![], vec![]);
        let check = |when: &str| {
            let (asked, items, browsers) = held(&state);
            assert!(holds(&asked, &items, &browsers), "{what}, {when}: asked {asked:?}, granted {items:?}, browsers {browsers:?}");
        };
        let document = holon_author::agent::plan(&flow(2)).unwrap().document;
        let send = |token: &str, path: &str, body: Value| {
            let (code, said) = ask(&state, Some(token), "POST", path, serde_json::to_vec(&body).unwrap());
            (code, serde_json::from_str::<Value>(&said).unwrap_or(Value::Null))
        };
        // A proposal keeps its text for the person who reviews it.
        let version = json!({ "slug": "kept-settings", "unit": to_hex(&two), "document": document, "text": flow(2) });
        let (code, proposed) = send(&scout, "/deploy", version.clone());
        assert_eq!(code, 202, "{what}: the agent's version is a proposal: {proposed}");
        let id = proposed["proposal"]["id"].as_u64().unwrap_or_else(|| panic!("{what}: {proposed}"));
        check("while the agent's version waits");
        let (code, preview) = send(&ada, "/deploy/preview", version.clone());
        assert_eq!(code, 200, "{what}: {preview}");
        let mut approve = version;
        approve["acknowledge"] = preview["needs_approval"].clone();
        let (code, said) = send(&ada, "/deploy", approve);
        assert_eq!(code, 200, "{what}: ada approves it: {said}");
        check("after the agent's version is approved");
        let (_, listed) = ask(&state, Some(&ada), "GET", &format!("/proposals/{id}"), vec![]);
        assert!(listed.contains("\"approved\""), "{what}: the proposal approved: {listed}");
    }
}

/// `POST /deployments/kept-settings/settings` with `body`: its status and answer.
fn change(state: &AppState, body: Value) -> (u16, Value) {
    let r = route(state, &req("POST", "/deployments/kept-settings/settings", serde_json::to_vec(&body).unwrap()));
    let code = r.status_code;
    (code, serde_json::from_slice(&body_bytes(r)).unwrap_or(Value::Null))
}

/// What a settings change of `set` needs approving, as the preview says it: the deploy of the
/// version it runs, under those settings.
fn needs(state: &AppState, set: &Value) -> Value {
    let unit = to_hex(&state.deployments.lock().unwrap()["kept-settings"].unit);
    let mut ask = json!({ "slug": "kept-settings", "unit": unit });
    for (k, v) in set.as_object().unwrap() {
        ask[k] = v.clone();
    }
    body_json(route(state, &req("POST", "/deploy/preview", serde_json::to_vec(&ask).unwrap())))["needs_approval"].clone()
}

/// A deployment's settings change in place, each through one route that asks what a deploy asks
/// (docs/L4s/one-deploy-plan.md, part 1 step 2): every setting, a row, is set by
/// `POST …/settings` approving what its preview needs, with no new version and a line on its
/// timeline, and taken off the same way. Whatever the setting, the host's policy refuses what it
/// never grants, what needs approving and isn't acknowledged is refused, a limit the host lowered
/// stays lowered, and a refused change changes nothing.
#[test]
fn a_settings_change_is_asked_as_a_deploy_asks_it() {
    for (what, set, holds) in rows() {
        let state = test_state();
        *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
        deployed(&state, staged(&state, 1), json!({}));
        let (asked, items, browsers) = held(&state);
        assert!(!holds(&asked, &items, &browsers), "{what}: set before it was asked");
        let lowered = change(&state, json!({ "lower": { "max_requests": 5 } }));
        assert_eq!(lowered.0, 200, "{what}: {}", lowered.1);

        let mut ask = set.clone();
        ask["acknowledge"] = needs(&state, &set);
        let (code, answer) = change(&state, ask);
        assert_eq!(code, 200, "{what}: {answer}");
        let (asked, items, browsers) = held(&state);
        assert!(holds(&asked, &items, &browsers), "{what}, as set: asked {asked:?}, granted {items:?}, browsers {browsers:?}");
        {
            let deployments = state.deployments.lock().unwrap();
            let d = &deployments["kept-settings"];
            assert_eq!(d.versions.len(), 1, "{what}: no new version");
            assert_eq!(d.grant.lowered.get("max_requests"), Some(&5), "{what}: the lowered limit stays");
            assert!(d.events.entries().iter().any(|e| e.kind == "settings" && e.what.starts_with("settings: ")), "{what}: said on its timeline");
        }

        // Taken off as it was set.
        let off = json!({ "requirements": {}, "browsers": [] });
        assert_eq!(change(&state, off).0, 200, "{what}");
        let (asked, items, browsers) = held(&state);
        assert!(!holds(&asked, &items, &browsers), "{what}: still set after it was taken off");
    }

    // A limit set anew in its settings, by a person who approves its deploys, is no longer held to
    // what it was lowered to: the change says what it is now (a raise past a lowering, from the
    // browser's Limits or the terminal's Settings).
    // Lowered below what it asked for, it keeps running, that item still granted (lowering never
    // pauses); set anew, the lowering is lifted.
    let state = test_state();
    deployed(&state, staged(&state, 1), json!({}));
    let set = |state: &AppState, n: u64| {
        let mut ask = json!({ "requirements": { "limits": { "max_requests": n } } });
        ask["acknowledge"] = needs(state, &ask);
        let (code, answer) = change(state, ask);
        assert_eq!(code, 200, "{answer}");
    };
    set(&state, 50);
    assert_eq!(change(&state, json!({ "lower": { "max_requests": 5 } })).0, 200);
    {
        let deployments = state.deployments.lock().unwrap();
        let d = &deployments["kept-settings"];
        assert_eq!((d.attention.as_deref(), d.life.status), (None, Status::Running), "lowered below what it asked for");
        assert!(d.grant.items.contains("Limit(max_requests=50)"), "{:?}", d.grant.items);
    }
    set(&state, 80);
    {
        let deployments = state.deployments.lock().unwrap();
        let d = &deployments["kept-settings"];
        assert_eq!((d.asked.limits.get("max_requests"), d.grant.lowered.get("max_requests")), (Some(&80), None), "lowered: {:?}", d.grant.lowered);
        assert_eq!(d.attention, None, "set anew: {:?}", d.attention);
    }

    // Set anew between the lowering and what is granted, it asks nothing (the granted limit covers
    // it), so nothing is acknowledged: the lowering is lifted all the same, the limit being what
    // the change says it is now.
    let state = test_state();
    deployed(&state, staged(&state, 1), json!({}));
    set(&state, 50);
    assert_eq!(change(&state, json!({ "lower": { "max_requests": 5 } })).0, 200);
    let between = json!({ "requirements": { "limits": { "max_requests": 30 } } });
    assert_eq!(needs(&state, &between), json!([]), "covered by the limit granted");
    let (code, answer) = change(&state, between);
    assert_eq!(code, 200, "{answer}");
    {
        let deployments = state.deployments.lock().unwrap();
        let d = &deployments["kept-settings"];
        assert_eq!((d.asked.limits.get("max_requests"), d.grant.lowered.get("max_requests")), (Some(&30), None), "lowered: {:?}", d.grant.lowered);
    }

    // Paused for want of a grant (an item a person revoked), it runs again once a settings change
    // grants it: checked again under its new grant, as a grant change is.
    let state = test_state();
    deployed(&state, staged(&state, 1), json!({}));
    set(&state, 50);
    let revoke = json!({ "revoke": ["Limit(max_requests=50)"] });
    assert_eq!(route(&state, &req("POST", "/deployments/kept-settings/grant", serde_json::to_vec(&revoke).unwrap())).status_code, 200);
    {
        let deployments = state.deployments.lock().unwrap();
        let d = &deployments["kept-settings"];
        assert!(d.attention.is_some() && d.life.status == Status::Paused, "revoked: {:?} {:?}", d.attention, d.life.status);
    }
    set(&state, 60);
    {
        let deployments = state.deployments.lock().unwrap();
        let d = &deployments["kept-settings"];
        assert_eq!((d.attention.as_deref(), d.life.status), (None, Status::Running), "granted by its settings");
        assert!(!d.grant.paused, "no longer paused by its grant");
    }

    // Refused, it changes nothing: what the host never grants, and what isn't acknowledged.
    let state = test_state();
    deployed(&state, staged(&state, 1), json!({}));
    let before = held(&state);
    let refusals = [
        ("plain HTTP, on a host that never grants it", json!({ "requirements": { "plain_http": ["api.example.com"] } }), 400, "this host can't grant that"),
        ("agents, not acknowledged", json!({ "requirements": { "agents": ["reset"] } }), 400, "AgentRuns(\"reset\")"),
        ("an action it hasn't", json!({ "requirements": { "agents": ["nope"] } }), 400, "it has no action \"nope\""),
        ("a page that isn't an origin", json!({ "browsers": ["app.example"] }), 400, "isn't an origin"),
    ];
    for (what, ask, want, said) in refusals {
        let (code, answer) = change(&state, ask);
        assert_eq!(code, want, "{what}: {answer}");
        assert!(answer["error"].as_str().unwrap_or_default().contains(said), "{what}: {answer}");
        assert_eq!(held(&state), before, "{what}: changed nothing");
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
    crate::deploycmd::commit(&api, staged).unwrap();
    let items = granted();
    println!("deployed again from the terminal's request, granted: {items}");
    for item in ["AgentRuns(\"reset\")", "PlainHttp(\"api.example.com\")"] {
        assert!(items.as_array().unwrap().contains(&json!(item)), "{item} kept: {items}");
    }
    let versions = json_of(&api, "GET", "/deployments/kept-settings/versions", None).unwrap();
    println!("versions: {}", versions["versions"].as_array().map_or(0, Vec::len));
}

/// A settings change, live: a fresh server at `HOLON_LIVE` (set up with the code `HOLON-LIVE`).
/// Ada deploys the flow saying nothing, then lets agents run `reset` and answers a web page through
/// `POST …/settings`, approving what its preview needs: granted, with no new version, said on its
/// timeline.
#[test]
#[ignore = "runs against a live server at HOLON_LIVE"]
fn live_settings_change() {
    use crate::mcp::{json_of, Body, Http};
    let server = std::env::var("HOLON_LIVE").expect("HOLON_LIVE: the server's address");
    let setup = json!({ "code": "HOLON-LIVE", "name": "ada", "password": "correct horse battery" });
    let ada = json_of(&Http::new(&server, None), "POST", "/auth/setup", Some(Body::Json(setup))).unwrap()["token"].as_str().unwrap().to_string();
    let api = Http::new(&server, Some(&ada));
    let one = holon_author::agent::plan(&flow(1)).unwrap();
    let mut ask = json!({ "slug": "kept-settings", "unit": one.unit, "text": flow(1) });
    let preview = json_of(&api, "POST", "/deploy/preview", Some(Body::Json(ask.clone()))).unwrap();
    ask["acknowledge"] = preview["needs_approval"].clone();
    json_of(&api, "POST", "/deploy", Some(Body::Json(ask))).unwrap();
    let set = json!({ "slug": "kept-settings", "unit": one.unit, "requirements": { "agents": ["reset"] }, "browsers": ["https://app.example"] });
    let needs = json_of(&api, "POST", "/deploy/preview", Some(Body::Json(set))).unwrap()["needs_approval"].clone();
    println!("the settings change needs approving: {needs}");
    let change = json!({ "requirements": { "agents": ["reset"] }, "browsers": ["https://app.example"], "acknowledge": needs });
    let entry = json_of(&api, "POST", "/deployments/kept-settings/settings", Some(Body::Json(change))).unwrap();
    println!("answered: browsers {}", entry["browsers"]);
    let items = json_of(&api, "GET", "/deployments/kept-settings/grant", None).unwrap()["grant"]["items"].clone();
    println!("granted: {items}");
    assert!(items.as_array().unwrap().contains(&json!("AgentRuns(\"reset\")")), "{items}");
    let versions = json_of(&api, "GET", "/deployments/kept-settings/versions", None).unwrap()["versions"].as_array().map_or(0, Vec::len);
    println!("versions: {versions}");
    assert_eq!(versions, 1, "no new version");
    let events = json_of(&api, "GET", "/deployments/kept-settings/events", None).unwrap();
    let said: Vec<&str> = events["events"].as_array().into_iter().flatten().filter(|e| e["kind"] == "settings").filter_map(|e| e["what"].as_str()).collect();
    println!("on its timeline: {said:?}");
    assert!(!said.is_empty(), "{events}");
}
