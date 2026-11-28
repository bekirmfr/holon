//! A flow's tags, through the real gate and handlers (docs/L4s/roles-and-bindings-plan.md, step
//! 3d): a binding on a tag covers the flows deployed with it, while they are; a version is deployed
//! only by who holds the flow as it is and as the version would make it (D22); an agent's new tag
//! waits for a person, as a proposal; and the review says who a tag lets in (D24).
//!
//! **Marks:** docs/engineering/themes/security.md#2.1

use super::access_table::{ask, deploy, error_of};
use super::*;
use crate::accounts::{Accounts, Kind};
use serde_json::{json, Value};

const PW: &str = "correct horse battery";

/// scopes.rs's flow, which pays at an approval point, with `settings` as its flow(…) line writes
/// them.
fn pay(settings: &str) -> String {
    format!(
        r#"import {{ action, approval, flow }} from "holon"

flow("pay"{settings})

export const pay = action(async (order) => {{
  const decision = await approval("payout", {{ expires: "1h" }})
  return decision.approved
}})
"#
    )
}

/// A server with accounts: ada, the admin, and bob, a person bound `editor` on the tag
/// `payments` only. Answered with their tokens, and the units of `pay` untagged and tagged.
fn server() -> (AppState, String, String, String, String) {
    let mut state = test_state();
    let untagged = to_hex(&stage_text(&state, &pay("")));
    let tagged = to_hex(&stage_text(&state, &pay(", { tags: [\"payments\"] }")));
    let book = Arc::new(Accounts::memory());
    let (ada, _) = book.setup(&book.setup_code().unwrap(), "ada", PW).unwrap();
    let bob = book.accept(&book.invite("bob", "viewer", None, "ada").unwrap(), PW).unwrap().0;
    state.access = access::Access::new(book, vec![], vec![]);
    let (code, said) = send(&state, &ada, "POST", "/bindings", json!({ "who": { "principal": "bob" }, "role": "editor", "scope": { "flows": { "tag": "payments" } } }));
    assert_eq!(code, 200, "{said}");
    let host = state.access.accounts().unwrap().bindings_of("bob").into_iter().find(|b| b.scope == crate::bindings::Scope::Host).unwrap();
    assert_eq!(send(&state, &ada, "DELETE", &format!("/bindings/{}", host.id), Value::Null).0, 204);
    (state, ada, bob, untagged, tagged)
}

/// `method` `path` with `body` (none when null) as the holder of `token`: its status and its body.
fn send(state: &AppState, token: &str, method: &str, path: &str, body: Value) -> (u16, String) {
    ask(state, Some(token), method, path, if body.is_null() { vec![] } else { serde_json::to_vec(&body).unwrap() })
}

/// `(status, error)` of an answer.
fn refusal((code, said): (u16, String)) -> (u16, String) {
    (code, error_of(&said))
}

/// The slugs `token`'s holder is listed by `GET /deployments`, each with its tags.
fn deployments(state: &AppState, token: &str) -> Vec<(String, Value)> {
    let v: Value = serde_json::from_str(&send(state, token, "GET", "/deployments", Value::Null).1).unwrap();
    v["deployments"].as_array().unwrap().iter().map(|d| (d["slug"].as_str().unwrap().to_string(), d.get("tags").cloned().unwrap_or(json!([])))).collect()
}

/// Whether `token`'s holder may view `slug`'s runs, as `/auth/me/can` answers.
fn views(state: &AppState, token: &str, slug: &str) -> bool {
    let can: Value = serde_json::from_str(&send(state, token, "GET", &format!("/auth/me/can?actions=run.view&flow={slug}"), Value::Null).1).unwrap();
    can["run.view"] == true
}

/// bob, `editor` on `payments`, acts on `d` while the version deployed of it is tagged so, and
/// on nothing else: a version without the tag takes `d` out of his reach, restoring the tagged
/// one brings it back, and deleting it takes it out for good. `GET /deployments` says each flow's
/// tags, and `GET /bindings?flow=d` lists the binding on the tag while it covers `d`.
#[test]
fn a_binding_on_a_tag_covers_the_flows_deployed_with_it() {
    let (state, ada, bob, untagged, tagged) = server();
    assert_eq!(deploy(&state, Some(&ada), "d", &tagged, json!({})).0, 200);
    // Tags are the unit's: ones a client sends with the requirements are no tag.
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({ "tags": ["payments"] })).0, 200);
    assert_eq!(deployments(&state, &ada), [("d".to_string(), json!(["payments"])), ("e".to_string(), json!([]))]);
    assert_eq!(deployments(&state, &bob), [("d".to_string(), json!(["payments"]))]);
    assert!(views(&state, &bob, "d") && !views(&state, &bob, "e"));
    assert_eq!(send(&state, &bob, "POST", "/deployments/d/pause", Value::Null).0, 200);
    let (code, said) = send(&state, &bob, "GET", "/deployments/e/runs", Value::Null);
    assert_eq!((code, error_of(&said)), (403, "bob may not do that: no role bob holds on \"e\" holds run.view".into()));
    let on_d: Value = serde_json::from_str(&send(&state, &ada, "GET", "/bindings?flow=d&who=bob", Value::Null).1).unwrap();
    assert_eq!(on_d["bindings"].as_array().unwrap().len(), 1, "{on_d}");

    // A version without the tag: d is out of bob's reach, and the binding no longer lists on it.
    assert_eq!(deploy(&state, Some(&ada), "d", &untagged, json!({})).0, 200);
    assert!(!views(&state, &bob, "d"));
    assert!(deployments(&state, &bob).is_empty());
    let on_d: Value = serde_json::from_str(&send(&state, &ada, "GET", "/bindings?flow=d&who=bob", Value::Null).1).unwrap();
    assert_eq!(on_d["bindings"], json!([]));

    // The tagged version restored: back in, the tag approved again as anything new is.
    let restore = |dry_run: bool, acknowledge: Value| send(&state, &ada, "POST", "/deployments/d/restore", json!({ "version": 1, "code": true, "dry_run": dry_run, "acknowledge": acknowledge }));
    let (code, said) = restore(true, json!([]));
    assert_eq!(code, 200, "{said}");
    let needs = serde_json::from_str::<Value>(&said).unwrap()["needs_approval"].clone();
    assert_eq!(needs, json!(["Tag(\"payments\")"]));
    let (code, said) = restore(false, needs);
    assert_eq!(code, 200, "{said}");
    assert!(views(&state, &bob, "d"));

    // Deleted, it is on no tag.
    assert_eq!(send(&state, &ada, "POST", "/deployments/d/stop", Value::Null).0, 200);
    assert_eq!(send(&state, &ada, "DELETE", "/deployments/d", Value::Null).0, 200);
    assert!(state.access.accounts().unwrap().tagged("payments").is_empty());
    assert!(!views(&state, &bob, "d"));
}

/// D22: bob, `editor` on `payments`, deploys a new flow tagged so; he doesn't tag `payments` onto
/// a flow he holds nothing on, taking it over, nor take it off one, taking it out of his own reach
/// (and his team's). The host's admin does both.
#[test]
fn a_version_is_deployed_only_by_who_holds_it_as_it_is_and_as_it_would_be() {
    let (state, ada, bob, untagged, tagged) = server();
    assert_eq!(deploy(&state, Some(&ada), "d", &tagged, json!({})).0, 200);
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({})).0, 200);

    let (code, said) = deploy(&state, Some(&bob), "n", &tagged, json!({}));
    assert_eq!(code, 200, "a new flow on his tag: {said}");
    assert!(views(&state, &bob, "n"));
    let asked = |slug: &str, unit: &str| json!({ "slug": slug, "unit": unit });
    let taken_over = (403, "bob may not do that: no role bob holds on \"e\" holds flow.propose".to_string());
    assert_eq!(refusal(send(&state, &bob, "POST", "/deploy/preview", asked("e", &tagged))), taken_over);
    assert_eq!(refusal(send(&state, &bob, "POST", "/deploy", asked("e", &tagged))), taken_over);
    let untagging = (403, "bob may not do that: this version takes \"d\" off the tag payments, which is how bob holds it; someone who holds it otherwise deploys it".to_string());
    assert_eq!(refusal(send(&state, &bob, "POST", "/deploy/preview", asked("d", &untagged))), untagging);
    assert_eq!(refusal(send(&state, &bob, "POST", "/deploy", asked("d", &untagged))), untagging);
    // An untagged flow of his own, he can't make: it would be out of his reach as it is made.
    assert_eq!(refusal(send(&state, &bob, "POST", "/deploy", asked("m", &untagged))), (403, "bob may not do that: no role bob holds on \"m\" without tags holds flow.propose".into()));

    assert_eq!(deploy(&state, Some(&ada), "e", &tagged, json!({})).0, 200);
    assert_eq!(deploy(&state, Some(&ada), "d", &untagged, json!({})).0, 200);
    assert!(views(&state, &bob, "e") && !views(&state, &bob, "d"));
}

/// An agent's version that adds a tag is kept as a proposal, the tag among what a person
/// approves: the flow isn't on the tag until one does. An agent that acknowledges what a version
/// needs is refused that first, whatever the version, stored or not.
#[test]
fn an_agents_new_tag_is_a_proposal() {
    let (state, ada, _, untagged, tagged) = server();
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({})).0, 200);
    let accounts = Arc::clone(state.access.accounts().unwrap());
    accounts.add("scout", Kind::Agent, "agent", "ada", "ada").unwrap();
    let (scout, _) = accounts.create_token("scout", "Scout", "ada").unwrap();
    let (code, said) = send(&state, &scout, "POST", "/deploy", json!({ "slug": "e", "unit": tagged, "text": staged_text(&tagged), "why": "on the payments team's flows" }));
    assert_eq!(code, 202, "{said}");
    let proposal: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(proposal["proposal"]["needs"], json!(["Tag(\"payments\")"]));
    assert_eq!(deployments(&state, &ada), [("e".to_string(), json!([]))]);
    assert!(accounts.tagged("payments").is_empty());
    let approving = "an agent doesn't approve what a flow may do: deploy without \"acknowledge\"; what needs approval waits for a person, as a proposal";
    for unit in [tagged.clone(), "0".repeat(64)] {
        let asked = json!({ "slug": "e", "unit": unit, "text": staged_text(&unit), "acknowledge": ["Tag(\"payments\")"] });
        assert_eq!(refusal(send(&state, &scout, "POST", "/deploy", asked)), (403, approving.to_string()), "{unit}");
    }
}

/// D24: the review of a version that joins a tag says who the tag lets act on the flow now, in
/// its own group; one that leaves it, who no longer may. The policy never grants a tag.
#[test]
fn the_preview_says_who_a_tag_lets_in() {
    let (state, ada, _, untagged, tagged) = server();
    assert_eq!(send(&state, &ada, "PUT", "/groups/ops", json!({ "members": ["bob"] })).0, 200);
    let (code, said) = send(&state, &ada, "POST", "/bindings", json!({ "who": { "group": "ops" }, "role": "viewer", "scope": { "flows": { "tag": "payments" } } }));
    assert_eq!(code, 200, "{said}");
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({})).0, 200);
    let review = |unit: &str| {
        let (code, said) = send(&state, &ada, "POST", "/deploy/preview", json!({ "slug": "e", "unit": unit }));
        assert_eq!(code, 200, "{said}");
        let preview: Value = serde_json::from_str(&said).unwrap();
        (preview["needs_approval"].clone(), crate::touches::text(&crate::touches::lines(&preview["touches"], &preview["settings"])))
    };
    let (needs, lines) = review(&tagged);
    assert_eq!(needs, json!(["Tag(\"payments\")"]));
    let at = lines.iter().position(|l| l == "Who may act on it").expect("the group");
    assert_eq!(lines[at + 1], "  + joins payments: bob as editor, the group ops as viewer — approved by confirming");
    assert_eq!(deploy(&state, Some(&ada), "e", &tagged, json!({})).0, 200);
    let (_, lines) = review(&untagged);
    assert!(lines.contains(&"  - leaves payments: bob as editor, the group ops as viewer — no longer".to_string()), "{lines:?}");
}

/// While this host has people approve what gives more (`approvals.changes`), a version that joins
/// a tag giving someone what that waits for on the flow (`run.decide`, or an admin's) and they
/// don't hold on it now isn't deployed, whoever approves the deploy: that giving is the access
/// settings' people's, not one deploy approver's. Given to them on the flow first, as an access
/// change approved, the tag gives them nothing new and the version deploys; a tag whose bindings
/// give nothing that waits (bob, viewer on it) is joined as before.
#[test]
fn a_tag_gives_no_one_through_a_deploy_what_waits_for_people() {
    let (state, ada, _, untagged, tagged) = server();
    let accounts = Arc::clone(state.access.accounts().unwrap());
    accounts.accept(&accounts.invite("cy", "viewer", None, "ada").unwrap(), PW).unwrap();
    let dee = accounts.accept(&accounts.invite("dee", "admin", None, "ada").unwrap(), PW).unwrap().0;
    let as_ada = |method: &str, path: &str, body: Value| send(&state, &ada, method, path, body);
    // bob views the flows on payments: nothing of that waits for people.
    let bobs = accounts.bindings_of("bob").into_iter().find(|b| b.role == "editor").unwrap();
    assert_eq!(as_ada("DELETE", &format!("/bindings/{}", bobs.id), Value::Null).0, 204);
    assert_eq!(as_ada("POST", "/bindings", json!({ "who": { "principal": "bob" }, "role": "viewer", "scope": { "flows": { "tag": "payments" } } })).0, 200);
    assert_eq!(as_ada("PUT", "/roles/approver", json!({ "allows": ["run.decide", "run.view"], "kinds": ["person"] })).0, 200);
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({})).0, 200);
    assert_eq!(as_ada("POST", "/bindings", json!({ "who": { "principal": "cy" }, "role": "approver", "scope": { "flows": { "tag": "payments" } } })).0, 200);
    assert_eq!(as_ada("PUT", "/access/approvals", json!({ "changes": 1 })).0, 200);
    let deploying = |slug: &str, unit: &str| deploy(&state, Some(&ada), slug, unit, json!({}));

    let gives = |slug: &str| (409, format!("this version gives cy run.decide (by payments) on \"{slug}\", through the tags it adds, which they don't hold on it now; giving that waits here for 1 person as an access change, not a deploy's approval: give it to them on \"{slug}\" first, which waits for them, or deploy it without the tag"));
    assert_eq!(refusal(deploying("e", &tagged)), gives("e"));
    assert_eq!(refusal(deploying("n", &tagged)), gives("n"), "a new flow too");
    assert!(!accounts.tagged("payments").contains("e"));
    // With cy's binding gone, bob's gives nothing that waits: it deploys.
    let cys = accounts.bindings_of("cy").into_iter().find(|b| b.role == "approver").unwrap();
    assert_eq!(as_ada("DELETE", &format!("/bindings/{}", cys.id), Value::Null).0, 204);
    let (code, said) = deploying("b", &tagged);
    assert_eq!(code, 200, "{said}");
    let (code, said) = as_ada("POST", "/bindings", json!({ "who": { "principal": "cy" }, "role": "approver", "scope": { "flows": { "tag": "payments" } } }));
    assert_eq!(code, 202, "giving waits now: {said}");
    let id = serde_json::from_str::<Value>(&said).unwrap()["proposal"]["id"].clone();
    assert_eq!(send(&state, &dee, "POST", &format!("/access/proposals/{id}/approve"), Value::Null).0, 200);
    let (code, said) = deploying("b", &tagged);
    assert_eq!(code, 200, "on the tag already, it adds none: {said}");

    // Given on e as an access change, which waits for dee and is made when she approves it.
    let (code, said) = as_ada("POST", "/bindings", json!({ "who": { "principal": "cy" }, "role": "approver", "scope": { "flows": { "slug": "e" } } }));
    assert_eq!(code, 202, "{said}");
    let id = serde_json::from_str::<Value>(&said).unwrap()["proposal"]["id"].clone();
    assert_eq!(send(&state, &dee, "POST", &format!("/access/proposals/{id}/approve"), Value::Null).0, 200);
    let (code, said) = deploying("e", &tagged);
    assert_eq!(code, 200, "cy decides e's approvals already: {said}");
    assert!(accounts.tagged("payments").contains("e"));
}

/// **Guards:** every refusal of a deploy or its preview that needs no compile is said before the
/// text is compiled: a slug that isn't one, a flow the caller may not propose to, a unit that isn't
/// a hash (one cut inside a character among them), an agent that approves, browsers that aren't
/// origins. Each case sends a text that doesn't compile, so a compile run first would answer
/// "the text doesn't compile" instead.
///
/// **Why:** the server compiles two texts at once, for seconds to minutes each. Compiled before
/// these refusals, a caller who may do nothing on a flow held both compiles in a loop, and every
/// real deploy and preview answered 503, its units put in the store before it was refused (review
/// of #161).
///
/// **If it fails:** a refusal moved after `compiled` in `handle_post_deploy` or its preview (or a
/// new one was added only in `deploy`): say it in `refused_before_compiling` too.
#[test]
fn a_deploy_is_refused_what_needs_no_compile_before_its_text_is_compiled() {
    let (state, ada, bob, untagged, _) = server();
    assert_eq!(deploy(&state, Some(&ada), "e", &untagged, json!({})).0, 200);
    let accounts = Arc::clone(state.access.accounts().unwrap());
    accounts.add("scout", Kind::Agent, "agent", "ada", "ada").unwrap();
    let (scout, _) = accounts.create_token("scout", "Scout", "ada").unwrap();
    let broken = "import { flow } from \"holon\"\n\nflow(\"e\"";
    // What is asked, on which route, by whom, with which body, and the refusal it gets.
    type Row<'a> = (&'a str, &'a str, &'a str, Value, (u16, &'a str));
    let rows: [Row<'_>; 6] = [
        ("a slug that isn't one", "/deploy/preview", &ada, json!({ "slug": "no slug!" }), (400, "slug must be")),
        ("another's flow, previewed", "/deploy/preview", &bob, json!({ "slug": "e" }), (403, "bob may not do that")),
        ("another's flow, deployed", "/deploy", &bob, json!({ "slug": "e" }), (403, "bob may not do that")),
        ("a unit cut inside a character", "/deploy", &ada, json!({ "slug": "e", "unit": "a€€€€" }), (400, "unit is not a 64-char hex hash")),
        ("an agent that approves", "/deploy", &scout, json!({ "slug": "e", "acknowledge": ["NetworkIngress"] }), (403, "an agent doesn't approve")),
        ("browsers that aren't origins", "/deploy", &ada, json!({ "slug": "e", "browsers": ["not an origin"] }), (400, "browsers: ")),
    ];
    for (what, path, token, mut body, (code, said)) in rows {
        body["text"] = json!(broken);
        let (got, answer) = refusal(send(&state, token, "POST", path, body));
        assert!(got == code && answer.starts_with(said), "{what}: {got} {answer}");
    }
    // And the text alone, sent by someone who may: it is compiled, and refused for not compiling.
    let (got, answer) = refusal(send(&state, &ada, "POST", "/deploy", json!({ "slug": "e", "text": broken })));
    assert!(got == 400 && answer.starts_with("the text doesn't compile"), "{got} {answer}");
}
