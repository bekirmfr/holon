//! When a settings change holds, in the owner's three forms (holon-author's `settings_hold`): none
//! moves its port ("They hold from its next run, on the version it runs."), only its port ("It
//! answers on port N now, on the version it runs."), its port with others ("It answers on port N
//! now; the rest hold from its next run, on the version it runs.").
//!
//! One class test, a row a place that says it, each in the three forms: `holon settings` (and the
//! agents' tool, which prints the same lines), the terminal's review of a change that asks for
//! approval, and the terminal's note after a change. The browser's dialog and note are held by
//! editor/src/settingsHold.test.ts.
//!
//! If it fails: someone moves a port and is told it holds from its next run, while it already
//! answers on the new port and no longer on the old one.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings; docs/manual/reference/cli.md#`holon settings`

use super::*;
use crate::mcp::{Api, Body};
use crate::settingscmd::{said, Op, Outcome};
use holon_author::describe::settings_hold;
use serde_json::json;

/// A flow with a route and two actions, on `port`.
fn text(port: u16) -> String {
    format!("import {{ action, flow, route }} from \"holon\"\n\nflow(\"h\", {{ deployment: {{ port: {port} }} }})\n\nexport const reset = action(() => 1)\nexport const go = action(() => 2)\n\nroute.get(\"/x\", () => \"x\")\n")
}

#[test]
fn when_a_settings_change_holds_is_said_alike_on_every_place() {
    let mut state = test_state();
    state.deployments_path = unique_temp_path("settings-hold").into();
    let people = with_people(&mut state);
    let state: &'static AppState = Box::leak(Box::new(state));
    let token: &'static str = Box::leak(people.ada.clone().into_boxed_str());
    let ada = Signed { state, token };
    let plan = holon_author::agent::plan(&text(free_port())).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(ada.send("POST", "/unit", Some(Body::Bytes(u.clone()))).unwrap().0, 200);
    }
    let (_, preview) = ada.send("POST", "/deploy/preview", Some(Body::Json(json!({ "slug": "h", "unit": plan.unit })))).unwrap();
    let asked = crate::wire::answer(&preview).unwrap()["needs_approval"].clone();
    assert_eq!(ada.send("POST", "/deploy", Some(Body::Json(json!({ "slug": "h", "unit": plan.unit, "acknowledge": asked })))).unwrap().0, 200);
    let server = ada.server();
    let (q, r, s, t) = (free_port(), free_port(), free_port(), free_port());

    // holon settings (and the agents' tool, which prints said's lines): its header.
    for (ops, holds) in [
        (vec![Op::Limit("run_budget_ms".into(), Some(3000))], settings_hold(None, false)),
        (vec![Op::Port(q)], settings_hold(Some(q), false)),
        (vec![Op::Port(r), Op::Limit("run_budget_ms".into(), Some(4000))], settings_hold(Some(r), true)),
    ] {
        let outcome = crate::settingscmd::change(&ada, "h", &ops, true, None).unwrap();
        assert!(matches!(&outcome, Outcome::Changed { holds: h, .. } if h == &holds), "{ops:?}: {outcome:?}");
        assert_eq!(said("h", &server, &outcome)[0], format!("changed \"h\"'s settings on {server}. {holds}"), "holon settings, {ops:?}");
    }

    // The terminal: its review where the change asks for approval, and its note after.
    let terminal = |ops: Vec<Op>| crate::workbench::tests::settings_from_terminal(Box::new(Signed { state, token }), "h", ops);
    let (foot, note) = terminal(vec![Op::Agent("reset".into(), true)]);
    assert_eq!(foot, vec![settings_hold(None, false)], "the terminal's review, none moving its port");
    assert!(note.ends_with(&format!(". {}", settings_hold(None, false))), "the terminal's note: {note}");
    let (foot, note) = terminal(vec![Op::Port(s)]);
    assert!(foot.is_empty(), "a port alone asks no one");
    assert!(note.ends_with(&format!(". {}", settings_hold(Some(s), false))), "the terminal's note, only its port: {note}");
    let (foot, note) = terminal(vec![Op::Agent("go".into(), true), Op::Port(t)]);
    assert_eq!(foot, vec![settings_hold(Some(t), true)], "the terminal's review, its port with others");
    assert!(note.ends_with(&format!(". {}", settings_hold(Some(t), true))), "the terminal's note, its port with others: {note}");
}
