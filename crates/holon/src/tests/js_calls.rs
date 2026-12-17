//! A `js()` call that runs and can't give its value fails on its line (S2 step 5): as a throw
//! does in JavaScript, a `catch (e)` around it reads it, and outside one it ends the handler,
//! which answers 500 with its message and is listed failed.
//!
//! **Marks:** docs/LANGUAGE.md#5.8a
//!
//! **Guards:** every ending of a call a text can make (its body throws, it returns a value that
//! can't cross, it runs past its fuel, past its memory) × {outside a `try`, inside one with a
//! `catch (e)`}: the answer, the message's fixed words and kind, that the line after the call
//! didn't run, and the runs list's `failed`; a call not reached (the side of `??` not taken)
//! gives no failure; and a body fed a secret fails with its failure withheld.
//!
//! **If it fails:** the row names the ending and the place: the `js()` call's composite doesn't
//! give its `failed` (lower.rs `js_node`), a kind's words changed (holon-core `MODULE_KINDS`), or
//! the runs list reads another rule than `ran_failed`.

use super::*;

/// One ending: its name, the js function's body (it is handed `x`), the `js()` options, and the
/// start of the message its failure says.
const ENDINGS: &[(&str, &str, &str, &str)] = &[
    ("throws", r#"throw new TypeError("bad input " + x)"#, "", "the js call failed (threw): TypeError: bad input zz"),
    ("returns a Map", "return new Map([[x, 1]])", "", "the js call failed (threw): "),
    // Another session's live run of `while (true)` (2026-11-29, before this change) answered 404,
    // listed "→ 404", its record "spin gave nothing: out of fuel (200000000 instructions)". A
    // smaller budget here, for a debug build's time; the words are the same.
    ("spins", "while (true) {}", ", { fuel: 1000000 }", "the js call failed (fuel): out of fuel (1000000 instructions)"),
    ("grows past its memory", r#"const a = []; while (true) a.push(x.repeat(100000))"#, ", { memory: 4194304 }", "the js call failed (memory): out of memory (4194304 bytes)"),
];

/// The flow of one ending: `/bare` calls it with no `try` and notes, on the line after, that it
/// went on; `/caught` in a `try` whose `catch (e)` answers 422 with `e.message`; `/either` calls
/// it only where the query has no `k`; `/after` says whether `/bare` went on.
fn text(slug: &str, port: usize, body: &str, options: &str) -> String {
    format!(
        r#"import {{ flow, js, route, status }} from "holon"
import state from "state"

flow("{slug}", {{ deployment: {{ port: {port} }} }})

const f = js(function body(x) {{
  {body}
}}{options})

route.post("/bare", (req) => {{
  const v = f(req.body)
  state.after = "went on"
  return {{ v }}
}})

route.post("/caught", (req) => {{
  try {{
    return {{ v: f(req.body) }}
  }} catch (e) {{
    return status(422, {{ said: e.message }})
  }}
}})

route.post("/either", (req) => {{
  return {{ v: req.query.k ?? f(req.body) }}
}})

route.get("/after", () => state.after ?? "stopped")
"#
    )
}

fn said(body: &str, field: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body).ok().and_then(|b| b[field].as_str().map(String::from)).unwrap_or_default()
}

#[test]
fn a_js_call_that_cant_give_its_value_fails_on_its_line() {
    let state = claims_state("");
    let mut wrong = Vec::new();
    for (i, (ending, body, options, words)) in ENDINGS.iter().enumerate() {
        let slug = deploy_text_to(&state, &text(&format!("js-ending-{i}"), 18661 + i, body, options), &[]);
        let (bare, bare_body, _) = data_call(&state, &slug, "POST", "/bare", "zz");
        if bare != 500 || !said(&bare_body, "error").starts_with(words) {
            wrong.push(format!("{ending}, outside a try: {bare} {bare_body}"));
        }
        let (_, after, _) = data_call(&state, &slug, "GET", "/after", "");
        if after != "stopped" {
            wrong.push(format!("{ending}: the line after the call ran: {after}"));
        }
        let (caught, caught_body, _) = data_call(&state, &slug, "POST", "/caught", "zz");
        if caught != 422 || !said(&caught_body, "said").starts_with(words) {
            wrong.push(format!("{ending}, in a try: {caught} {caught_body}"));
        }
        let (either, either_body, _) = data_call(&state, &slug, "POST", "/either?k=given", "zz");
        if either != 200 || said(&either_body, "v") != "given" {
            wrong.push(format!("{ending}, not reached: {either} {either_body}"));
        }
        let heads = body_json(route(&state, &req("GET", &format!("/deployments/{slug}/log/heads"), vec![])));
        let listed: Vec<(String, bool)> = heads["entries"].as_array().unwrap().iter().map(|h| (h["route"].as_str().unwrap_or("").to_string(), h["failed"] == true)).collect();
        let failed: Vec<&str> = listed.iter().filter(|(_, f)| *f).map(|(r, _)| r.as_str()).collect();
        if failed != ["POST /bare"] {
            wrong.push(format!("{ending}: listed failed {failed:?}, not the bare run alone: {listed:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A body handed a secret that throws: the route answers 500 and its failure is withheld from the
/// run's record, as `throw`'s is (the message would say what it was made from).
#[test]
fn a_js_call_fed_a_secret_fails_with_its_failure_withheld() {
    let state = claims_state("");
    let text = r#"import { flow, js, route } from "holon"
import key from "secret:api_key"

flow("js-secret", { deployment: { port: 18666 } })

const f = js(function body(x) {
  throw new Error("refused " + x)
})

route.post("/use", () => {
  return { v: f(key) }
})
"#;
    let slug = deploy_text_to(&state, text, &[]);
    let value = "sk_made_up_7Qx2";
    let body = serde_json::to_vec(&serde_json::json!({ "value": value })).unwrap();
    assert_eq!(route(&state, &req("POST", &format!("/deployments/{slug}/secrets/api_key"), body)).status_code, 200);
    let (status, answer, _) = data_call(&state, &slug, "POST", "/use", "");
    // The caller is answered the message, as a route answering a secret is where its deploy
    // granted that (`SecretAnswer`, acknowledged here); the run's record never holds it.
    assert_eq!(status, 500, "{answer}");
    let log = String::from_utf8(body_bytes(route(&state, &req("GET", &format!("/deployments/{slug}/log"), vec![])))).unwrap();
    assert!(!log.contains(value), "the secret is in the run's record");
    assert!(log.contains(crate::taint::WITHHELD), "the failure isn't said withheld: {log}");
}
