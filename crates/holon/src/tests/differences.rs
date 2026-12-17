//! Where a deployment differs from what its flow says of it (floors.rs `differences`): one list,
//! worked out by the server alone, and every way of deploying or of showing a deployment's
//! settings says each line of it as the server wrote it.
//!
//! One class test, a row a setting a text can give a default, written plainly as a person would
//! (every limit its `deployment` block takes, keep's runs and days, the web pages it answers, its
//! port):
//! deployed from its text, the deployment then set otherwise, and every path read again with
//! nothing said. Each path says exactly the server's lines: the preview, `holon deploy`'s, `holon
//! settings` and a change of them, the terminal's Settings, and the agents' deploy tool. A path
//! that misses one, or words one its own way, fails it. The browser shows the same lines from the
//! preview and the deployment's entry (editor/src/deploymentSettings.test.ts holds that it words
//! none itself).
//!
//! If it fails: someone deploying from one place reads that the deployment differs from its text,
//! and someone deploying from another reads nothing, or something else.
//!
//! **Marks:** docs/manual/guides/deploying.md#Deploy settings

use super::*;
use crate::settingscmd::{Op, Outcome};
use serde_json::Value;

const SLUG: &str = "differs";

/// A setting a text can give a default: its host name, the flow line's block giving its default,
/// and a change of the deployment's settings to another value.
struct Row {
    name: String,
    block: String,
    op: Op,
}

/// Every setting a text can give a default, on a host with `policy`: each at the host's default in
/// the text, the deployment then set to another value.
fn rows(policy: &Policy) -> Vec<Row> {
    let defaults = policy.defaults();
    let mut out = Vec::new();
    for limit in holon_author::deployment::limits().chain(["keep_runs", "keep_run_days"]) {
        let d = *defaults.get(limit).unwrap_or_else(|| panic!("the host has no default for {limit}"));
        let other = if d > 1 { d / 2 } else { d + 1 };
        let block = match limit {
            "keep_runs" => format!("keep: {{ runs: {d} }}"),
            "keep_run_days" => format!("keep: {{ days: {d} }}"),
            // As a person writes it: in the largest unit it is whole in (60000 ms is
            // `run_budget_minutes: 1`), a count as it is.
            _ => {
                let unit = holon_author::deployment::fitting_unit(limit, d);
                let n = holon_author::deployment::from_server(limit, unit, d).unwrap_or(d);
                format!("limits: {{ {}: {n} }}", holon_author::deployment::written_name(limit, unit))
            }
        };
        out.push(Row { name: limit.to_string(), block, op: Op::Limit(limit.to_string(), Some(other)) });
    }
    out.push(Row { name: "allowed_origins".into(), block: r#"allowed_origins: ["https://shop.example"]"#.into(), op: Op::Browsers(vec!["https://other.example".into()]) });
    // Every text gives its port (it has routes): the row moves the deployment off it.
    out.push(Row { name: "port".into(), block: String::new(), op: Op::Port(8905) });
    out
}

fn text(block: &str) -> String {
    let block = if block.is_empty() { String::new() } else { format!(", {block}") };
    format!("import {{ flow, route }} from \"holon\"\n\nflow(\"{SLUG}\", {{\n  deployment: {{ port: 8904{block} }},\n}})\n\nroute.get(\"/ping\", () => \"pong\")\n")
}

/// The lines among `lines` that say a difference, as a person reads them (a list's mark taken off).
fn differs(lines: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = lines
        .into_iter()
        .flat_map(|l| l.lines().map(str::to_string).collect::<Vec<_>>())
        .map(|l| l.trim().trim_start_matches("- ").trim_start_matches("• ").trim().to_string())
        .filter(|l| l.contains("the flow says") || l.contains("this deployment gives") || l.contains("this deployment answers"))
        .collect();
    out.sort();
    out
}

/// What each path says of where `SLUG` differs from its flow, by path: the server's own list first.
fn every_path(state: &'static AppState, person: &Signed<'static>, agent: &Signed<'static>, text: &str, change: &[String]) -> Vec<(&'static str, Vec<String>)> {
    let plan = holon_author::agent::plan(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let entry = crate::mcp::json_of(person, "GET", "/deployments", None).unwrap()["deployments"].as_array().unwrap().iter().find(|d| d["slug"] == SLUG).cloned().unwrap();
    let (_, preview) = crate::deploycmd::previewed(person, &plan, SLUG, text).unwrap();
    let staged = crate::deploycmd::stage(person, &plan, SLUG, text).unwrap();
    let mut client = crate::workbench::client::Client::new(Box::new(Signed { state, token: person.token }));
    client.refresh().unwrap();
    let detail = client.detail(SLUG).unwrap();
    let screen = crate::workbench::settings::settings_rows(&detail).iter().map(|r| crate::workbench::settings::setting_line(r, "running").1).collect::<Vec<_>>();
    let connect = || -> Result<Box<dyn crate::mcp::Api + '_>, String> { Ok(Box::new(Signed { state, token: agent.token })) };
    let tool = crate::mcp::call_tool("deploy", &serde_json::json!({ "text": text, "why": "the same text again" }), &connect, &crate::mcp::Ctx::default()).unwrap();
    vec![
        ("the deployment's entry", differs(crate::floors::said_in(&entry))),
        ("the preview", differs(crate::floors::said_in(&preview))),
        ("holon deploy", differs(staged.floors)),
        ("holon settings", differs(crate::settingscmd::shown(SLUG, "here", &entry))),
        ("holon settings, a change", differs(change.iter().cloned())),
        ("the terminal's Settings", differs(screen)),
        ("the agents' deploy tool", differs([tool])),
    ]
}

#[test]
fn every_path_says_each_difference_as_the_server_wrote_it() {
    let policy = test_state().policy();
    let rows = rows(&policy);
    assert!(rows.len() > 10, "{} settings: the table lost its way", rows.len());
    for row in rows {
        let mut state = test_state();
        let people = with_people(&mut state);
        let state: &'static AppState = Box::leak(Box::new(state));
        let token = |t: String| -> &'static str { Box::leak(t.into_boxed_str()) };
        let (person, agent) = (Signed { state, token: token(people.ada) }, Signed { state, token: token(people.claude) });
        let text = text(&row.block);

        // Deployed from its text: the deployment is what its flow says, and no path says otherwise.
        let plan = holon_author::agent::plan(&text).unwrap_or_else(|e| panic!("{}: {e}\n{text}", row.name));
        let staged = crate::deploycmd::stage(&person, &plan, SLUG, &text).unwrap_or_else(|e| panic!("{}: {e}", row.name));
        assert!(crate::deploycmd::commit(&person, staged).unwrap().is_none(), "{}: deployed", row.name);
        for (path, said) in every_path(state, &person, &agent, &text, &[]) {
            assert_eq!(said, Vec::<String>::new(), "{}: {path} says a difference where there is none", row.name);
        }

        // Set otherwise: each path says that one difference, as the server wrote it.
        let change = match crate::settingscmd::change(&person, SLUG, std::slice::from_ref(&row.op), true, None) {
            Ok(Outcome::Changed { lines, .. }) => lines,
            other => panic!("{}: {:?} changed nothing: {other:?}", row.name, row.op),
        };
        let entry = crate::mcp::json_of(&person, "GET", "/deployments", None).unwrap()["deployments"].as_array().unwrap().iter().find(|d| d["slug"] == SLUG).cloned().unwrap();
        let named: Vec<&Value> = entry["differences"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
        assert_eq!(named.iter().map(|d| d["name"].as_str().unwrap_or_default()).collect::<Vec<_>>(), [row.name.as_str()], "{}: {entry}", row.name);
        let server = differs(crate::floors::said_in(&entry));
        assert_eq!(server.len(), 1, "{}: {entry}", row.name);
        for (path, said) in every_path(state, &person, &agent, &text, &change) {
            assert_eq!(said, server, "{}: {path} doesn't say the server's line", row.name);
        }
    }
}
