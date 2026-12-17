//! What a flow needs that its code says, beyond the hosts it calls (docs/L4s/one-deploy-plan.md
//! §3.1): plain HTTP to a host its import writes `http://`, and private addresses for a host
//! written as one (`localhost`, a private IP). Inferred from the code, never only asked, and
//! inferred alike by the language's plan (what `holon check`, the terminal and an agent see), the
//! server's preview (what a person approves) and the grant, so a call over plain HTTP reaches its
//! host as written.
//!
//! **Marks:** docs/engineering/themes/security.md#2.5; docs/LANGUAGE.md#5.4

use super::*;
use serde_json::json;

/// A flow that calls the host its import writes as `written`.
fn flow(written: &str) -> String {
    format!(
        r#"import {{ flow, route }} from "holon"
import meter from "host:{written}"

flow("metered", {{ deployment: {{ port: 8902 }} }})

route.get("/read", async () => {{
  const answer = await meter.get("/reading")
  return answer.body
}})
"#
    )
}

/// The class: each way a host is written, the needs it gives (plain HTTP to which host, private
/// addresses or not), and the import as `holon fmt` writes it back. Each row through the
/// language's plan, the formatter, the server's preview and the grant a deploy makes.
#[test]
fn every_need_a_host_is_written_with_is_inferred_alike() {
    let rows: [(&str, &str, Option<&str>, bool, &str); 8] = [
        ("a name", "api.example.com", None, false, "api.example.com"),
        ("a name, https://", "https://api.example.com", None, false, "https://api.example.com"),
        ("a name, http://", "http://api.example.com", Some("api.example.com"), false, "http://api.example.com"),
        ("a name with a port, http://", "http://api.example.com:8080", Some("api.example.com:8080"), false, "http://api.example.com:8080"),
        ("localhost", "localhost:9000", None, true, "localhost:9000"),
        ("a private address, http://", "http://192.168.1.20:8080", Some("192.168.1.20:8080"), true, "http://192.168.1.20:8080"),
        ("a public address", "8.8.8.8", None, false, "8.8.8.8"),
        ("a name that may be private", "db.internal", None, false, "db.internal"),
    ];
    for (what, written, plain, private, formatted) in rows {
        let text = flow(written);
        // The language's plan: what may it do.
        let plan = holon_author::agent::plan(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
        let said = |items: &[String]| (items.iter().filter_map(|i| i.strip_prefix("PlainHttp(\"").and_then(|h| h.strip_suffix("\")")).map(String::from)).collect::<Vec<_>>(), items.iter().any(|i| i == "PrivateAddresses"));
        let want = (plain.map(String::from).into_iter().collect::<Vec<_>>(), private);
        assert_eq!(said(&plan.may), want, "{what}: the plan says {:?}", plan.may);
        // Written back as `holon fmt` writes it, and the same unit.
        let canonical = holon_author::editing::format(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(canonical.contains(&format!("from \"host:{formatted}\"")), "{what}: {canonical}");
        assert_eq!(holon_author::agent::plan(&canonical).unwrap().unit, plan.unit, "{what}: formatted, the same unit");

        // The server's preview, and the grant: on a host that grants both without asking.
        let state = test_state();
        *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true\n").unwrap());
        for u in &plan.units {
            assert_eq!(route(&state, &req("POST", "/unit", u.clone())).status_code, 200);
        }
        let ask = json!({ "slug": "metered", "unit": plan.unit });
        let preview = body_json(route(&state, &req("POST", "/deploy/preview", serde_json::to_vec(&ask).unwrap())));
        let items: Vec<String> = serde_json::from_value(preview["items"].clone()).unwrap_or_else(|_| panic!("{what}: {preview}"));
        assert_eq!(said(&items), want, "{what}: the preview says {items:?}");
        let mut ask = ask;
        ask["acknowledge"] = preview["needs_approval"].clone();
        let r = deploy_json(&state, "metered", parse_hash(&plan.unit).unwrap(), ask);
        let status = r.status_code;
        assert_eq!(status, 200, "{what}: {}", String::from_utf8_lossy(&body_bytes(r)));
        let granted: Vec<String> = state.deployments.lock().unwrap()["metered"].grant.items.iter().cloned().collect();
        assert_eq!(said(&granted), want, "{what}: granted {granted:?}");
    }
}

/// A need the code says is needed whatever the deploy asks: a deploy that asks for nothing, on a
/// host that grants plain HTTP only when asked, waits for its approval; one approved, the call
/// goes out as written, `http://`, and a host that never grants it refuses the deploy.
#[test]
fn a_need_the_code_says_is_asked_whatever_the_deploy_says() {
    let plan = holon_author::agent::plan(&flow("http://api.example.com")).unwrap();
    let staged = |state: &AppState| {
        for u in &plan.units {
            assert_eq!(route(state, &req("POST", "/unit", u.clone())).status_code, 200);
        }
        parse_hash(&plan.unit).unwrap()
    };
    // Granted only when a person approves it.
    let state = test_state();
    *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\n").unwrap());
    let unit = staged(&state);
    let ask = json!({ "slug": "metered", "unit": plan.unit, "requirements": {} });
    let preview = body_json(route(&state, &req("POST", "/deploy/preview", serde_json::to_vec(&ask).unwrap())));
    let needs: Vec<String> = serde_json::from_value(preview["needs_approval"].clone()).unwrap();
    assert!(needs.contains(&"PlainHttp(\"api.example.com\")".to_string()), "{preview}");
    let r = deploy_json(&state, "metered", unit, json!({ "requirements": {}, "acknowledge": ["HttpRequest(\"api.example.com\")", "NetworkIngress"] }));
    let (status, said) = (r.status_code, String::from_utf8_lossy(&body_bytes(r)).to_string());
    assert_eq!(status, 400, "{said}");
    assert!(said.contains("PlainHttp(\\\"api.example.com\\\")"), "{said}");
    let r = deploy_json(&state, "metered", unit, json!({ "requirements": {}, "acknowledge": needs }));
    assert_eq!(r.status_code, 200);
    assert!(state.deployments.lock().unwrap()["metered"].grant.items.contains("PlainHttp(\"api.example.com\")"));
    // A host that never grants plain HTTP refuses it, the code saying it.
    let state = test_state();
    let unit = staged(&state);
    let r = deploy_json(&state, "metered", unit, json!({ "acknowledge": needs }));
    let (status, said) = (r.status_code, String::from_utf8_lossy(&body_bytes(r)).to_string());
    assert_eq!(status, 400, "{said}");
    assert!(said.contains("this host can't grant that"), "{said}");
}

/// Live: a real server at `HOLON_LIVE` (fresh, set up with the code `HOLON-LIVE`, its policy
/// granting plain HTTP and private addresses). A flow calling `host:http://127.0.0.1:<port>`, a
/// tiny server here, is deployed as the terminal and `holon deploy` do (`deploycmd::stage`,
/// `commit`), asking for nothing: its preview needs both, inferred, and its route's call goes out
/// over plain HTTP and comes back.
#[test]
#[ignore = "runs against a live server at HOLON_LIVE"]
fn live_plain_http_from_the_code() {
    use crate::mcp::{json_of, Body, Http};
    use std::io::{Read, Write};
    let meter = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = meter.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut s in meter.incoming().flatten() {
            let mut head = [0u8; 2048];
            let n = s.read(&mut head).unwrap_or(0);
            println!("the meter was asked: {}", String::from_utf8_lossy(&head[..n]).lines().next().unwrap_or(""));
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 8\r\nconnection: close\r\n\r\nreading7");
        }
    });
    let server = std::env::var("HOLON_LIVE").expect("HOLON_LIVE: the server's address");
    let setup = json!({ "code": "HOLON-LIVE", "name": "ada", "password": "correct horse battery" });
    let ada = json_of(&Http::new(&server, None), "POST", "/auth/setup", Some(Body::Json(setup))).unwrap()["token"].as_str().unwrap().to_string();
    let api = Http::new(&server, Some(&ada));
    let text = flow(&format!("http://{at}"));
    let plan = holon_author::agent::plan(&text).unwrap();
    println!("the plan says it may: {:?}", plan.may);
    let staged = crate::deploycmd::stage(&api, &plan, "metered", &text).unwrap();
    println!("its preview needs approving: {:?}", staged.needs);
    assert!(staged.needs.contains(&format!("PlainHttp({at:?})")) && staged.needs.contains(&"PrivateAddresses".to_string()), "{:?}", staged.needs);
    crate::deploycmd::commit(&api, staged).unwrap();
    let mut answer = String::new();
    for _ in 0..50 {
        if let Ok(mut s) = std::net::TcpStream::connect("127.0.0.1:8902") {
            s.write_all(b"GET /read HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\n\r\n").unwrap();
            s.read_to_string(&mut answer).unwrap();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("GET /read answered: {:?}", answer.lines().last());
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("reading7"), "{answer}");
}
