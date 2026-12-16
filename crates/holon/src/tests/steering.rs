//! What a value computed from a secret only steers, against what it is used as (S2 2i, the light
//! way: "hide a value computed from a secret, not what that value steers"). One class test over
//! the shapes a test of a secret takes, each plain, negated, and-ed, or-ed and behind a function,
//! each steering a write, a value and an early answer; and each also answered, written and
//! logged, which stay as they were.
//!
//! **Marks:** docs/engineering/capabilities/secrets.md#2;
//! docs/engineering/themes/testing.md#Secrets

use super::*;

/// A test of the secret: its name, as the text writes it, and whether it is true of a secret.
type Test = (&'static str, &'static str, fn(&str) -> bool);

/// A way to write a test in a condition, and what that makes of its truth.
type Variant = (&'static str, &'static str, fn(bool) -> bool);

/// What a route's runs keep given the secret: the state value expected, or none, and the answer.
type Expect = Box<dyn Fn(&str) -> (Option<serde_json::Value>, String)>;

/// The tests of the secret `k`, as the text writes them: what each is, and whether it is true of
/// a secret.
const TESTS: [Test; 3] = [
    ("len", "text_length(k) > 10", |s| s.chars().count() > 10),
    ("has", "k.includes(\"alpha\")", |s| s.contains("alpha")),
    ("fn", "steer(k)", |s| s.contains("alpha")),
];

/// How each test is written in a condition, and what that makes of its truth.
const VARIANTS: [Variant; 4] = [
    ("plain", "{t}", |b| b),
    ("not", "!({t})", |b| !b),
    ("and", "({t}) && req.path !== \"/zz\"", |b| b),
    ("or", "({t}) || req.path === \"/zz\"", |b| b),
];

/// Two secrets: a JSON text, long, holding "alpha"; and a short one that is neither.
const SECRETS: [&str; 2] = ["\"alpha-secret-value\"", "zulu-plain"];

/// **Guards:** a value computed from a secret that only steers (a condition, the link a line
/// that can fail holds the next by) leaves its run whole: what it steered is kept (a counter
/// under `if`, a text a ternary chose written, an early answer), the run's record holds no
/// withheld value, `holon verify` runs it again and it matches, and `holon check` states each
/// steered write. Each test plain, negated, and-ed, or-ed and behind a function; and the chain
/// below `base64(k)` and `JSON.parse(k)` (which fails on the second secret: its 500 and fixed
/// reason are in the record). Run on two secrets, one server each. And the same tests used as a
/// value (answered, written, logged) stay as they were: the answer withheld in the record, the
/// write refused, the line withheld. And a route answering `k.includes("alpha") ? "yes" : "no"`:
/// both runs whole, "yes" and "no" in the record, run again, and check still lists the answer's
/// approval.
///
/// **Why:** the coordinator's steering rule (S2 2i): a value is steering when every use of it is
/// a choice's input, `not`, `and`, `or`, or a function's, whose own uses are steering; anything
/// else makes it a value, hidden as before.
///
/// **If it fails:** a steering use is taken as a value (a run withheld, a write refused, verify
/// skipping), or a value use is taken as steering (a true or false from the secret in the clear,
/// or written).
#[test]
fn what_a_test_of_a_secret_only_steers_is_kept_and_what_uses_it_as_a_value_is_not() {
    // (route, its body, what its runs keep given the secret: per secret, the state key and value
    // expected, or none, and the answer)
    struct Row {
        path: String,
        body: String,
        steering: bool,
        // Whether its runs are whole (nothing withheld, run again by verify).
        whole: bool,
        expect: Expect,
    }
    let mut rows: Vec<Row> = Vec::new();
    for (tname, t, truth) in TESTS {
        for (vname, v, apply) in VARIANTS {
            let cond = v.replace("{t}", t);
            let id = format!("{tname}_{vname}");
            let holds = move |s: &str| apply(truth(s));
            rows.push(Row {
                path: format!("/if_{id}"),
                body: format!("if ({cond}) {{\n    state.if_{id} = 1\n  }}\n  return \"done\""),
                steering: true,
                whole: tname != "len",
                expect: Box::new(move |s| (holds(s).then(|| serde_json::json!(1.0)), "done".into())),
            });
            rows.push(Row {
                path: format!("/pick_{id}"),
                body: format!("state.pick_{id} = {cond} ? \"a\" : \"b\"\n  return \"done\""),
                steering: true,
                whole: tname != "len",
                expect: Box::new(move |s| (Some(serde_json::json!(if holds(s) { "a" } else { "b" })), "done".into())),
            });
            rows.push(Row {
                path: format!("/guard_{id}"),
                body: format!("if (!({cond})) return \"no\"\n  state.guard_{id} = 1\n  return \"done\""),
                steering: true,
                whole: tname != "len",
                expect: Box::new(move |s| if holds(s) { (Some(serde_json::json!(1.0)), "done".into()) } else { (None, "no".into()) }),
            });
        }
        // The same test as a value: answered, written, logged.
        rows.push(Row { path: format!("/answer_{tname}"), body: format!("return {{ v: {t} }}"), steering: false, whole: false, expect: Box::new(move |s| (None, format!("{{\"v\":{}}}", truth(s)))) });
        rows.push(Row { path: format!("/write_{tname}"), body: format!("state.write_{tname} = {t}\n  return \"done\""), steering: false, whole: false, expect: Box::new(|_| (None, "done".into())) });
        rows.push(Row { path: format!("/log_{tname}"), body: format!("console.log(\"is\", {t})\n  return \"done\""), steering: false, whole: false, expect: Box::new(|_| (None, "done".into())) });
    }
    // The chain below a step the secret can make fail.
    rows.push(Row { path: "/chain_b64".into(), body: "const t = base64(k)\n  state.chain_b64 = 1\n  return \"done\"".into(), steering: true, whole: true, expect: Box::new(|_| (Some(serde_json::json!(1.0)), "done".into())) });
    rows.push(Row {
        path: "/chain_json".into(),
        body: "const p = JSON.parse(k)\n  state.chain_json = 1\n  return \"done\"".into(),
        steering: true,
        whole: true,
        expect: Box::new(|s| if s.starts_with('"') { (Some(serde_json::json!(1.0)), "done".into()) } else { (None, r#"{"error":"JSON.parse: the text is not valid JSON"}"#.into()) }),
    });
    // An answer the secret only steers.
    rows.push(Row { path: "/yes".into(), body: "return k.includes(\"alpha\") ? \"yes\" : \"no\"".into(), steering: true, whole: true, expect: Box::new(|s| (None, if s.contains("alpha") { "yes" } else { "no" }.into())) });

    let routes: String = rows.iter().map(|r| format!("route.get(\"{}\", (req) => {{\n  {}\n}})\n\n", r.path, r.body)).collect();
    let text = format!("import {{ base64, flow, route, text_length }} from \"holon\"\nimport state from \"state\"\nimport k from \"secret:k\"\n\nflow(\"steering\", {{ deployment: {{ port: {} }} }})\n\nfunction steer(s) {{\n  return s.includes(\"alpha\")\n}}\n\n{routes}", free_port());

    // What check says: each steered write stated, each value write refused, and the answer's
    // approval still asked.
    let checked = holon_author::commands::check("steering.holon.ts", &text);
    assert_eq!(checked.code, 0, "{checked:?}");
    let plan = holon_author::agent::plan(&text).unwrap();
    assert!(plan.may.iter().any(|m| m == "SecretAnswer(\"k\")"), "the answer's approval: {:?}", plan.may);
    let mut wrong: Vec<String> = Vec::new();
    for r in &rows {
        let key = r.path.trim_start_matches('/');
        let line = checked.out.iter().find(|l| l.contains(&format!("GET {}, line ", r.path)) && l.contains(&format!("state \"{key}\"")));
        match (r.steering, key.starts_with("write_"), line) {
            (true, _, Some(l)) if l.ends_with(holon_author::describe::STEERED) => {}
            (false, true, Some(l)) if l.ends_with(": the host refuses it") => {}
            (false, false, None) => {}
            (true, _, None) if key == "yes" => {}
            (_, _, l) => wrong.push(format!("{}: check says {l:?}", r.path)),
        }
    }
    assert!(checked.out.iter().any(|l| l.contains("GET /yes, line ") && l.ends_with(holon_author::describe::STEERED)), "the steered answer stated: {:#?}", checked.out);

    let mut records = Vec::new();
    for secret in SECRETS {
        let state = claims_state("");
        let slug = deploy_text(&state, &text, "x");
        let set = req("POST", &format!("/deployments/{slug}/secrets/k"), serde_json::to_vec(&serde_json::json!({ "value": secret })).unwrap());
        assert_eq!(route(&state, &set).status_code, 200);
        for r in &rows {
            let (_, body, _) = data_call(&state, &slug, "GET", &r.path, "");
            let (_, answer) = (r.expect)(secret);
            if body != answer {
                wrong.push(format!("{} with {secret}: answered {body:?}, not {answer:?}", r.path));
            }
        }
        let current = body_json(route(&state, &req("GET", &format!("/deployments/{slug}/state"), vec![])));
        for r in &rows {
            let key = r.path.trim_start_matches('/');
            let (kept, _) = (r.expect)(secret);
            let has = current["state"].get(key).map(|v| v["value"].as_f64().map_or_else(|| v["value"].clone(), |n| serde_json::json!(n)));
            if has != kept {
                wrong.push(format!("{} with {secret}: state {key} is {has:?}, not {kept:?}", r.path));
            }
        }
        let entries = log_entries(&state, &slug);
        let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
        let report = verify::check(&export, None, &BTreeMap::new());
        for (i, r) in rows.iter().enumerate() {
            let entry = &entries[i];
            assert_eq!(entry["url"], r.path, "{entry}");
            let line = entry.to_string();
            let rerun = &report.reruns[i].1;
            let lines = state.folders.logs.read(&slug, &crate::logs::Query::default());
            match r.steering {
                // The number `text_length(k)` is a value (compared with 10, not a choice's
                // input): its record withholds it as before, so the run isn't whole. What it
                // steers is kept all the same (above), and the comparison's true or false isn't
                // what leaves the run withheld.
                true if !r.whole => {
                    if entry["withheld"] != true {
                        wrong.push(format!("{} with {secret}: its record withholds nothing: {line}", r.path));
                    }
                }
                true => {
                    if line.contains("‹withheld") || entry["withheld"] == true {
                        wrong.push(format!("{} with {secret}: withholds: {line}", r.path));
                    }
                    if !matches!(rerun, verify::Rerun::Matched) {
                        wrong.push(format!("{} with {secret}: verify {rerun:?}", r.path));
                    }
                    let (_, answer) = (r.expect)(secret);
                    if entry["response_body"] != answer.as_str() {
                        wrong.push(format!("{} with {secret}: its record's answer {} isn't {answer:?}", r.path, entry["response_body"]));
                    }
                }
                false if r.path.starts_with("/answer_") => {
                    if entry["response_body"] != crate::taint::WITHHELD {
                        wrong.push(format!("{}: its answer isn't withheld: {line}", r.path));
                    }
                }
                false if r.path.starts_with("/log_") => {
                    if lines.iter().any(|l| l.text.starts_with("is ")) {
                        wrong.push(format!("{}: the line is written: {:?}", r.path, lines.iter().map(|l| &l.text).collect::<Vec<_>>()));
                    }
                }
                false => {}
            }
        }
        records.push(entries);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(records[0].len(), rows.len());
}
