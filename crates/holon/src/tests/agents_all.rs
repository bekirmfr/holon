//! Agents may run all of a flow's actions at once, or all but some (settingscmd.rs `AgentsAll`):
//! "all" is the actions of the version the deployment runs, written into its list as if each were
//! ticked, so an action a later version adds stays off; "none" empties it; an action left out
//! that the flow doesn't have is refused. Every place that says the list says it one way
//! (holon-author's `agents_may_run`, `agents_changed`, `asks_grouped`), so it reads the same at
//! five actions and at 123.
//!
//! One class test, a row a place: a change through `settingscmd::change` (what `holon settings`,
//! the agents' tool and the terminal send), its review, the settings as read, the deployment's
//! timeline, the terminal's tick all and untick all rows, and a version with a new action. The
//! browser's tick all and untick all are held by editor/src/agentsAll.test.tsx.
//!
//! If it fails: someone ticks all and an agent may run an action no one ticked, or left out an
//! action with a typo and agents may run it, or reads a change of 120 actions as 120 lines.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings; docs/manual/reference/cli.md#`holon settings`

use super::*;
use crate::mcp::{Api, Body};
use crate::settingscmd::{said, Op, Outcome};
use serde_json::json;

/// A flow of actions only, named `names`.
fn text(names: &[&str]) -> String {
    let actions: String = names.iter().map(|n| format!("export const {n} = action(() => 1)\n")).collect();
    format!("import {{ action, flow }} from \"holon\"\n\nflow(\"many\")\n\n{actions}")
}

/// A deploy of `text` by `who`, its needs approved.
fn deployed(who: &Signed, text: &str) {
    let plan = holon_author::agent::plan(text).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(who.send("POST", "/unit", Some(Body::Bytes(u.clone()))).unwrap().0, 200);
    }
    let (_, preview) = who.send("POST", "/deploy/preview", Some(Body::Json(json!({ "slug": plan.name, "unit": plan.unit })))).unwrap();
    let asked = crate::wire::answer(&preview).unwrap()["needs_approval"].clone();
    let (code, body) = who.send("POST", "/deploy", Some(Body::Json(json!({ "slug": plan.name, "unit": plan.unit, "acknowledge": asked, "text": text })))).unwrap();
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&body));
}

/// The actions agents may run, as the deployment's record keeps them.
fn agents(state: &AppState) -> Vec<String> {
    state.deployments.lock().unwrap()["many"].asked.agents.iter().cloned().collect()
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn agents_may_run_all_of_its_actions_or_all_but_some_said_alike_on_every_place() {
    let mut state = test_state();
    state.deployments_path = unique_temp_path("agents-all").into();
    let people = with_people(&mut state);
    let state: &'static AppState = Box::leak(Box::new(state));
    let token: &'static str = Box::leak(people.ada.clone().into_boxed_str());
    let ada = Signed { state, token };
    deployed(&ada, &text(&["a", "b", "c", "d", "e"]));

    // All but b, asked without approving: its review says the list as one line, and what it asks
    // for as one line, not a line an action.
    let ops = [Op::Agent("b".into(), false), Op::AgentsAll(true)];
    let asked = crate::settingscmd::change(&ada, "many", &ops, false, None).unwrap();
    let Outcome::NeedsApproval { lines, needs, .. } = &asked else { panic!("{asked:?}") };
    assert_eq!(needs.len(), 4, "each action is still an item a person approves: {needs:?}");
    assert!(lines.contains(&"agents may run: none of its actions → all 5 of its actions except b".to_string()), "the change, as one line: {lines:?}");
    let review = said("many", "here", &asked).join("\n");
    assert!(review.contains("let agents run the 4 actions above") && !review.contains("let agents run its action "), "what it asks for, as one line: {review}");

    // Approved: all of them but b, whichever order the ops came in.
    assert!(matches!(crate::settingscmd::change(&ada, "many", &ops, true, None).unwrap(), Outcome::Changed { .. }));
    assert_eq!(agents(state), names(&["a", "c", "d", "e"]), "all but b");
    let timeline = String::from_utf8_lossy(&ada.send("GET", "/deployments/many/events", None).unwrap().1).to_string();
    assert!(timeline.contains("agents may run: none of its actions → all 5 of its actions except b"), "its timeline: {timeline}");

    // An action left out that it doesn't have: refused, and nothing changes.
    let refused = crate::settingscmd::change(&ada, "many", &[Op::AgentsAll(true), Op::Agent("bb".into(), false)], true, None).unwrap_err();
    assert_eq!(refused, "many has no action \"bb\" to leave out; `holon settings many` lists its actions");
    assert_eq!(agents(state), names(&["a", "c", "d", "e"]), "nothing changed");

    // A version with a new action: it stays off, and the settings as read say so.
    deployed(&ada, &text(&["a", "b", "c", "d", "e", "f"]));
    assert_eq!(agents(state), names(&["a", "c", "d", "e"]), "a later version's new action stays off");
    let entry = crate::settingscmd::entry(&ada, "many").unwrap();
    let shown = crate::settingscmd::shown("many", "here", &entry).join("\n");
    assert!(shown.contains("agents may run: all 6 of its actions except b, f"), "the settings as read: {shown}");
    let tool = crate::settingscmd::tool(&ada, &json!({ "slug": "many" })).unwrap();
    assert!(tool.contains("agents may run: all 6 of its actions except b, f"), "the agents' tool: {tool}");

    // The terminal's untick all, then tick all: none, then every action this version has.
    let (_, told) = crate::workbench::tests::all_from_terminal(Box::new(Signed { state, token }), "many", false);
    assert!(told.contains("agents may run: all 6 of its actions except b, f → none of its actions"), "untick all, said: {told}");
    assert!(agents(state).is_empty(), "untick all");
    let (review, told) = crate::workbench::tests::all_from_terminal(Box::new(Signed { state, token }), "many", true);
    assert!(review.iter().any(|l| l == "+ let agents run the 6 actions above") && !review.iter().any(|l| l.contains("run its action ")), "tick all's review: {review:?}");
    assert!(told.contains("agents may run: none of its actions → all 6 of its actions"), "tick all, said: {told}");
    assert_eq!(agents(state), names(&["a", "b", "c", "d", "e", "f"]), "tick all");

    // `holon settings many --agents …`, read as the rule's ops: all but some, all, none; an
    // exception it doesn't have refused when made; a word that isn't one of the three refused.
    let line = |args: &[&str]| crate::settingscmd::ops_of_line(args);
    assert_eq!(line(&["many", "--agents", "all-except", "a,c"]).unwrap(), vec![Op::AgentsAll(true), Op::Agent("a".into(), false), Op::Agent("c".into(), false)]);
    assert_eq!(line(&["many", "--agents", "all-except a, c"]).unwrap(), line(&["many", "--agents", "all-except", "a,c"]).unwrap(), "in one pair of quotes, the same");
    assert_eq!(line(&["many", "--agents", "all"]).unwrap(), vec![Op::AgentsAll(true)]);
    assert_eq!(line(&["many", "--agents", "none"]).unwrap(), vec![Op::AgentsAll(false)]);
    assert_eq!(line(&["many", "--agents", "some"]).unwrap_err(), "--agents is all, none or all-except ACTION,ACTION, not \"some\"");
    assert_eq!(line(&["many", "--agents", "all-except"]).unwrap_err(), "--agents all-except names the actions left out: --agents all-except refund,void");
    let ops = line(&["many", "--agents", "all-except", "a,c"]).unwrap();
    assert!(matches!(crate::settingscmd::change(&ada, "many", &ops, true, None).unwrap(), Outcome::Changed { .. }));
    assert_eq!(agents(state), names(&["b", "d", "e", "f"]), "holon settings --agents all-except a,c");
    // An action named like the word: `--agent all` is the action `all`, refused here since it has none.
    assert_eq!(line(&["many", "--agent", "all"]).unwrap(), vec![Op::Agent("all".into(), true)]);

    // The agents' tool: `agents_all`, made before `agents`; proposed for a person, as every
    // change an agent asks.
    let said = crate::settingscmd::tool(&ada, &json!({ "slug": "many", "agents_all": true, "agents": { "f": false } })).unwrap();
    assert!(said.contains("agents may run: all 6 of its actions except a, c → all 6 of its actions except f"), "the agents' tool: {said}");
    assert_eq!(crate::settingscmd::tool(&ada, &json!({ "slug": "many", "agents_all": "yes" })).unwrap_err(), "agents_all: true or false");
    assert!(matches!(crate::settingscmd::change(&ada, "many", &[Op::AgentsAll(true)], true, None).unwrap(), Outcome::Changed { .. }));

    // One action, said by its name, as before.
    assert!(matches!(crate::settingscmd::change(&ada, "many", &[Op::Agent("f".into(), false)], true, None).unwrap(), Outcome::Changed { ref lines, .. } if lines == &["agents may no longer run f".to_string()]));
}
