//! A run of every kind shows its steps (R151): one flow with a handler of each kind the server
//! logs a run as (`verify::KINDS`), each run started as the server starts it, read by `explain`
//! with values on its handler's lines, and placed on the same nodes by the editor (`placedBy`, held
//! to this test by `editor/src/placed.fixture.json`, which it writes).
//!
//! **Marks:** docs/engineering/capabilities/triggers-and-clocks.md#How each run is recorded

use super::*;
use std::net::TcpStream;
use tungstenite::client::IntoClientRequest;
use tungstenite::Message;

/// A handler of every kind, each counting its runs in the state: what explain shows under it.
fn text(port: u16) -> String {
    format!(
        r#"import {{ action, event, every, flow, on, route }} from "holon"
import state from "state"
import inbox from "folder:inbox"
import remit from "mail:remit"
import prices from "feed:prices"
import events from "queue:events"

flow("kinds", {{ deployment: {{ port: {port} }} }})

route.get("/hit", () => `hit ${{++state.hits}}`)

route.websocket("/ws", {{
  message: (m) => {{
    ++state.said
    return m.text
  }},
}})

export const bump = action(() => ++state.bumps)

export const later = action(async () => {{
  const go = await event("go", {{ expires: "1h" }})
  state.later = go.expired
}})

every("1s", () => {{
  ++state.ticks
}})

on.file.created(inbox, (f) => {{
  ++state.files
}})

on.mail(remit, (m) => {{
  ++state.mails
}})

on.feed(prices, (e) => {{
  ++state.feeds
}})

on.queue(events, (m) => {{
  ++state.queued
}})
"#
    )
}

/// **Guards:** a run of each kind the server logs (`verify::KINDS`) shows its steps in `explain`,
/// a value on a line of the handler that ran, and the editor places its steps on the nodes explain
/// does. Each kind is a row; a kind added to KINDS with no row here fails the test until a run of
/// it is started below.
///
/// **Why:** explain and the editor placed a run by a list of kinds, and the list had no mail, feed
/// or queue: their runs read the whole flow's trace, which a flow with handlers doesn't have, and
/// showed no steps (R151). Now one rule places every kind: by its route where the flow has a trace
/// of that name, else by the whole flow's.
///
/// **If it fails:** a kind of run shows no values in explain or the editor's run view, or the two
/// place its steps on different nodes. `HOLON_BLESS=1` rewrites the fixture where only the flow
/// or the runs it records changed.
#[test]
fn a_run_of_every_kind_shows_its_steps_in_explain_and_the_editor() {
    // What the rows' triggers stand in for: a mailbox, a feed and a queue.
    let imap = imap::stand_in::start("remit", "s3cret", true);
    let feed = sse::stand_in::StandIn::start();
    let sqs = sqs::stand_in::StandIn::start();
    sqs.make("events");
    let dir = std::env::temp_dir().join(format!("holon-kinds-{}-{}", std::process::id(), rand::random::<u32>()));
    let inbox = dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let env = dir.join(".env");
    let secrets = format!(
        "HOLON_SECRET_REMIT_IMAP=imap://remit:s3cret@127.0.0.1:{}\nHOLON_SECRET_PRICES_URL={}\nHOLON_SECRET_EVENTS_URL={}\n",
        imap.port,
        feed.url("/events"),
        sqs.url("events")
    );
    std::fs::write(&env, secrets).unwrap();
    let sources = || secret_sources::Sources::new(Some(env.clone())).unwrap();
    let mut state = claims_state("");
    state.listeners = Some(Mutex::new(BTreeMap::new()));
    let folders = folders::Folders::memory().with_mails(mails::Mails::memory().with_sources(sources())).with_feeds(feeds::Feeds::memory().with_sources(sources())).with_queues(queues::Queues::memory().with_sources(sources()));
    state.folders = Arc::new(folders);
    state.folders.mails.serve(Arc::clone(&state.deployments));
    state.folders.queues.serve(Arc::clone(&state.deployments));
    for (path, bind) in [
        ("/admin/folders", serde_json::json!({ "name": "inbox", "path": inbox.display().to_string(), "access": "read-write" })),
        ("/admin/mails", serde_json::json!({ "name": "remit", "imap": "env:HOLON_SECRET_REMIT_IMAP", "verdict_from": "mx.acme.com" })),
        ("/admin/feeds", serde_json::json!({ "name": "prices", "url": "env:HOLON_SECRET_PRICES_URL" })),
        ("/admin/queues", serde_json::json!({ "name": "events", "url": "env:HOLON_SECRET_EVENTS_URL" })),
    ] {
        let bound = route(&state, &req("POST", path, serde_json::to_vec(&bind).unwrap()));
        let status = bound.status_code;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body_bytes(bound)));
    }
    let port = free_port();
    let text = text(port);
    let slug = deploy_text(&state, &text, "");
    sync_listeners(&state);
    let document = holon_author::agent::plan(&text).unwrap().document;
    let ran = |kind: &str| -> Option<serde_json::Value> {
        crate::recorder::sync_logs(&state.deployments).unwrap();
        log_entries(&state, &slug).into_iter().find(|e| e["kind"] == kind && e["error"].is_null())
    };
    // Tried until a run of `kind` is on record, a bounded number of times: a pass that drives runs
    // nobody asks for may first take note of what is there.
    let start = |kind: &str, mut once: Box<dyn FnMut(u64) + '_>| {
        for pass in 1..=10 {
            once(pass);
            if ran(kind).is_some() {
                return;
            }
        }
        eventually(&format!("a {kind} run"), || ran(kind).is_some());
    };

    // Each kind, started as the server starts it.
    assert_eq!(data_call(&state, &slug, "GET", "/hit", "").0, 200);
    assert_eq!(run_action_named(&state, &slug, "bump", serde_json::json!({})).status_code, 200);
    assert_eq!(run_action_named(&state, &slug, "later", serde_json::json!({})).status_code, 202, "it waits");
    durable::expire_waiting(&state.store, &state.deployments, &state.deployments_path, epoch_now() + 4000).wait();
    start("tick", Box::new(|pass| scheduler::run_due_clock_ticks(&state.store, &state.deployments, &state.deployments_path, SystemTime::now() + Duration::from_secs(2 * pass))));
    arrivals::run_arrivals(&state.store, &state.deployments, &state.deployments_path);
    std::fs::write(inbox.join("a.txt"), "arrived").unwrap();
    start("file", Box::new(|_| arrivals::run_arrivals(&state.store, &state.deployments, &state.deployments_path)));
    let mut looks = inbox::Looks::default();
    inbox::run_mail(&state.store, &state.deployments, &state.deployments_path, &mut looks);
    imap.folders.lock().unwrap().put("INBOX", &remittance("r1", "billing@customer.example", "mx.acme.com", "INV-1,100.00"));
    start("mail", Box::new(|_| inbox::run_mail(&state.store, &state.deployments, &state.deployments_path, &mut looks)));
    let mut held = subscriptions::Held::default();
    subscriptions::reconcile(&state.store, &state.deployments, &state.deployments_path, &mut held);
    eventually("the feed is listened to", || feed.asked().len() == 2);
    feed.send("1", r#"{"symbol":"ACME","price":10.5}"#);
    eventually("a feed run", || ran("feed").is_some());
    sqs.put("events", r#"{"type":"payout.paid"}"#, None);
    let mut dequeued = dequeue::Held::default();
    dequeue::reconcile(&state.store, &state.deployments, &state.deployments_path, &mut dequeued);
    eventually("a queue run", || ran("queue").is_some());
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(EVENTUALLY)).unwrap();
    let (mut ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap(), stream).unwrap();
    ws.send(Message::text("hi")).unwrap();
    assert!(matches!(ws.read().unwrap(), Message::Text(_)), "its message answered");
    eventually("a websocket run", || ran("websocket").is_some());

    // A row a kind: the line its handler begins on (one line, or down to the `})` that ends it).
    let rows = [
        ("request", "route.get(\"/hit\""),
        ("trigger", "export const bump"),
        ("resume", "export const later"),
        ("tick", "every(\"1s\""),
        ("file", "on.file.created("),
        ("mail", "on.mail("),
        ("feed", "on.feed("),
        ("queue", "on.queue("),
        ("websocket", "route.websocket(\"/ws\""),
    ];
    let kinds: BTreeSet<&str> = rows.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, verify::KINDS.iter().copied().collect::<BTreeSet<_>>(), "a row for each kind the server logs a run as");
    let mut fixture = Vec::new();
    // Every kind that shows no value on its handler's lines, each said, so one run names them all.
    let mut unshown = Vec::new();
    for (kind, begins) in rows {
        let entry = ran(kind).unwrap_or_else(|| panic!("no {kind} run"));
        let shown = holon_author::agent::explain("kinds", &document, &entry).unwrap();
        let view = holon_author::agent::run_view("kinds", &document, &entry).unwrap();
        let first = view.text.iter().position(|l| l.starts_with(begins)).unwrap_or_else(|| panic!("{begins:?} isn't a line of:\n{}", view.text.join("\n")));
        let last = if view.text[first].ends_with(')') { first } else { first + view.text[first..].iter().position(|l| l == "})").unwrap() };
        if view.no_steps || !(first + 1..=last + 1).any(|line| view.notes.contains_key(&(line as u32))) {
            unshown.push(format!("a {kind} run ({}) shows no value on its handler's lines {}–{}:\n{shown}", entry["route"], first + 1, last + 1));
            continue;
        }
        // Where the editor places it: the steps one level down in its handler's unit, on the nodes
        // of the trace its route names.
        let route = entry["route"].as_str().unwrap_or_else(|| panic!("a {kind} run has a route: {entry}"));
        let map: Vec<String> = serde_json::from_value(document["trace"][route].clone()).unwrap_or_else(|_| panic!("the flow has a trace of {route:?}"));
        let last_round = entry["timeline"].as_array().unwrap().iter().filter_map(|t| t["round"].as_u64()).max().unwrap_or(0);
        let mut paths: Vec<Vec<u64>> = entry["timeline"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["round"].as_u64().unwrap_or(0) == last_round)
            .map(|t| t["path"].as_array().unwrap().iter().map(|p| p.as_u64().unwrap()).collect::<Vec<u64>>())
            .filter(|p| p.len() == 2 && p[0] == 0)
            .collect();
        paths.sort();
        paths.dedup();
        let nodes: BTreeSet<&String> = paths.iter().map(|p| &map[p[1] as usize]).collect();
        assert!(!nodes.is_empty(), "a {kind} run's steps sit in its handler's unit: {}", entry["timeline"]);
        fixture.push(serde_json::json!({ "kind": kind, "route": route, "paths": paths, "nodes": nodes }));
    }
    ws.close(None).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(unshown.is_empty(), "{} kind(s) show no steps:\n\n{}", unshown.len(), unshown.join("\n\n"));

    let written = serde_json::to_string_pretty(&serde_json::json!({ "trace": document["trace"], "runs": fixture })).unwrap() + "\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../editor/src/placed.fixture.json");
    let kept = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    if kept != written && std::env::var_os("HOLON_BLESS").is_some() {
        std::fs::write(&path, &written).unwrap();
        return;
    }
    assert!(kept == written, "{} is out of date: HOLON_BLESS=1 cargo test -p holon --bin holon a_run_of_every_kind_shows_its_steps writes it again", path.display());
}

/// A handler of every kind, each a run's fate by what it is handed: `throw` fails outside a
/// `try`, `catch` fails and catches it, anything else goes well. Each writes the state first, so
/// a state that can't be kept ends its run with an error.
fn fates(port: u16) -> String {
    format!(
        r#"import {{ action, event, every, flow, on, route }} from "holon"
import state from "state"
import inbox from "folder:inbox"
import remit from "mail:remit"
import prices from "feed:prices"
import events from "queue:events"

flow("fates", {{ deployment: {{ port: {port} }} }})

function fate(how) {{
  if (how.includes("throw")) {{
    throw new Error("no")
  }}
  if (how.includes("catch")) {{
    try {{
      throw new Error("no")
    }} catch (e) {{
      return e.message
    }}
  }}
  return how
}}

route.get("/r/:how", (req) => {{
  state.n = (state.n ?? 0) + 1
  return fate(req.params.how)
}})

route.websocket("/ws", {{
  message: (m) => {{
    state.n = (state.n ?? 0) + 1
    return fate(m.text)
  }},
}})

export const act = action((input) => {{
  state.n = (state.n ?? 0) + 1
  return fate(input.how)
}})

export const later = action(async () => {{
  const go = await event("go", {{ expires: "1h" }})
  state.later = go.expired
}})

every("1h", () => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate("well")
}})

every("2h", () => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate("catch")
}})

every("3h", () => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate("throw")
}})

on.file.created(inbox, (f) => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate(f.name)
}})

on.mail(remit, (m) => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate(m.subject)
}})

on.feed(prices, (e) => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate(e.data.how)
}})

on.queue(events, (m) => {{
  state.n = (state.n ?? 0) + 1
  state.last = fate(m.data.how)
}})
"#
    )
}

/// **Guards:** what a flow's counts say failed is what its runs list says failed, for every kind
/// of run the server logs (`verify::KINDS`), each a row: a run that goes well, one whose handler
/// catches its failure, one that fails outside a `try`, and one that ends with an error (its
/// state can't be kept). Each counted run raises the run count and its session's requests by one,
/// and the failure count and its session's errors by one exactly when its record says it failed
/// (`recorder::ran_failed`). A kind added to KINDS with no row fails the test. The exceptions,
/// each with its reason: a resumed run (`resume`) isn't counted, as its run was counted when it
/// started and parked; and a failure outside a `try` whose record withholds it (a secret decided
/// whether it failed) is counted but not listed, the secrets design's to settle (not provoked).
///
/// **Why:** each kind decided "failed" by a rule of its own: a clock's tick never failed, and a
/// file's, a queue's, a mail's or a feed's run only on a line outside a `try`, so a run whose
/// writes didn't land was listed failed and counted among those that went well.
///
/// **If it fails:** the row names the kind and the run: hand `Deployment::count_run` how the run
/// ended (`recorder::Ending`), never a verdict of the kind's own.
#[test]
fn what_the_count_says_failed_is_what_the_runs_list_says_for_every_kind_of_run() {
    let dir = std::env::temp_dir().join(format!("holon-fates-{}-{}", std::process::id(), rand::random::<u32>()));
    let inbox = dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let env = dir.join(".env");
    // What the bindings stand for, which a binding is checked against: each run below is started
    // as its listener starts it, without them.
    let imap = imap::stand_in::start("remit", "s3cret", true);
    let feed = sse::stand_in::StandIn::start();
    let sqs = sqs::stand_in::StandIn::start();
    sqs.make("events");
    let secrets = format!(
        "HOLON_SECRET_REMIT_IMAP=imap://remit:s3cret@127.0.0.1:{}\nHOLON_SECRET_PRICES_URL={}\nHOLON_SECRET_EVENTS_URL={}\n",
        imap.port,
        feed.url("/events"),
        sqs.url("events")
    );
    std::fs::write(&env, secrets).unwrap();
    let sources = || secret_sources::Sources::new(Some(env.clone())).unwrap();
    let mut state = claims_state("");
    state.deployments_path = Place::parse(&dir.join("deployments.json").to_string_lossy());
    state.listeners = Some(Mutex::new(BTreeMap::new()));
    state.folders = Arc::new(folders::Folders::memory().with_mails(mails::Mails::memory().with_sources(sources())).with_feeds(feeds::Feeds::memory().with_sources(sources())).with_queues(queues::Queues::memory().with_sources(sources())));
    for (path, bind) in [
        ("/admin/folders", serde_json::json!({ "name": "inbox", "path": inbox.display().to_string(), "access": "read-write" })),
        ("/admin/mails", serde_json::json!({ "name": "remit", "imap": "env:HOLON_SECRET_REMIT_IMAP", "verdict_from": "mx.acme.com" })),
        ("/admin/feeds", serde_json::json!({ "name": "prices", "url": "env:HOLON_SECRET_PRICES_URL" })),
        ("/admin/queues", serde_json::json!({ "name": "events", "url": "env:HOLON_SECRET_EVENTS_URL" })),
    ] {
        let bound = route(&state, &req("POST", path, serde_json::to_vec(&bind).unwrap()));
        let status = bound.status_code;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body_bytes(bound)));
    }
    let port = free_port();
    let slug = deploy_text(&state, &fates(port), "");
    // The feed's and the queue's stand-ins send nothing: no run starts but those below.
    let _ = (&feed, &sqs);
    sync_listeners(&state);
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(EVENTUALLY)).unwrap();
    let (mut ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap(), stream).unwrap();

    // Its runs, its failures, and its session's requests and errors, as the listing and the
    // sessions show them.
    let counts = || -> [u64; 4] {
        let listed = body_json(route(&state, &req("GET", "/deployments", vec![])));
        let row = listed["deployments"].as_array().unwrap().iter().find(|d| d["slug"] == slug.as_str()).unwrap().clone();
        let sessions = body_json(route(&state, &req("GET", &format!("/deployments/{slug}/sessions"), vec![])));
        let session = sessions["sessions"].as_array().unwrap().last().unwrap().clone();
        [&row["trigger_count"], &row["error_count"], &session["requests"], &session["errors"]].map(|n| n.as_u64().unwrap())
    };
    // The newest run of `kind` on its runs list, if any.
    let newest = |kind: &str| -> Option<crate::recorder::LogEntry> {
        let entry = log_entries(&state, &slug).into_iter().filter(|e| e["kind"] == kind).max_by_key(|e| e["seq"].as_u64().unwrap_or(0))?;
        Some(serde_json::from_value(entry).unwrap())
    };
    let seq_of = |entry: &Option<crate::recorder::LogEntry>| entry.as_ref().map(|e| e.seq);
    let data = |v: serde_json::Value| holon_core::parse_json(&v.to_string()).unwrap();
    // One run of `kind`, handed `how`, as the server starts it.
    let mut n = 0;
    let mut run = |kind: &str, how: &str| {
        n += 1;
        let ran = match kind {
            "request" => data_call(&state, &slug, "GET", &format!("/r/{how}"), "").0 != 0,
            "trigger" => run_action_named(&state, &slug, "act", serde_json::json!({ "how": how })).status_code != 0,
            "tick" => {
                let clock = match how {
                    "throw" => "every 3h",
                    "catch" => "every 2h",
                    _ => "every 1h",
                };
                route(&state, &req("POST", &format!("/deployments/{slug}/tick"), serde_json::to_vec(&serde_json::json!({ "clock": clock })).unwrap())).status_code == 200
            }
            "file" => {
                let name = format!("{how}-{n}.txt");
                std::fs::write(inbox.join(&name), "arrived").unwrap();
                arrivals::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, "inbox", &name)
            }
            "mail" => {
                let message = data(serde_json::json!({ "from": "a@acme.com", "name": "A", "to": ["ops@acme.com"], "cc": [], "subject": how, "date": 0, "message_id": format!("<{n}@acme.com>"), "text": "hi", "attachments": [], "authenticated": true, "verdict": "pass" }));
                inbox::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, "remit", message)
            }
            "feed" => subscriptions::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, "prices", data(serde_json::json!({ "how": how }))),
            "queue" => dequeue::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, "events", data(serde_json::json!({ "how": how }))),
            "websocket" => ws.send(Message::text(how)).is_ok(),
            other => panic!("a kind of run with no row here: {other} (verify::KINDS)"),
        };
        assert!(ran, "a {kind} run handed {how:?} didn't start");
    };
    // One run of `kind`: counted as its runs list says it ended, and ended as `fails` says.
    let mut counted = |kind: &str, how: &str, fails: bool| {
        let (was, before) = (counts(), seq_of(&newest(kind)));
        run(kind, how);
        // A websocket's message is run on its connection's thread: counted, then listed.
        eventually(&format!("a {kind} run handed {how:?} counted and listed"), || counts()[0] > was[0] && seq_of(&newest(kind)) != before);
        let entry = newest(kind).unwrap();
        let listed = crate::recorder::ran_failed(&entry);
        assert_eq!(listed, fails, "a {kind} run handed {how:?} is listed {}: {entry:?}", if listed { "failed" } else { "as going well" });
        let f = u64::from(listed);
        assert_eq!(counts(), [was[0] + 1, was[1] + f, was[2] + 1, was[3] + f], "a {kind} run handed {how:?}, listed failed: {listed}: [runs, failed, session requests, session errors]");
    };
    let counted_kinds: Vec<&str> = verify::KINDS.iter().copied().filter(|k| *k != "resume").collect();
    for kind in &counted_kinds {
        for (how, fails) in [("well", false), ("catch", false), ("throw", true)] {
            counted(kind, how, fails);
        }
    }
    // A state that can't be kept (a folder where its head goes): every run ends with an error.
    let head = crate::persist::state_head_for(&state.deployments_path, &slug).unwrap();
    std::fs::remove_file(&head).unwrap();
    std::fs::create_dir_all(&head).unwrap();
    for kind in &counted_kinds {
        counted(kind, "well", true);
    }
    std::fs::remove_dir(&head).unwrap();

    // The exception: a resumed run isn't counted; its run was, as it started and parked.
    assert_eq!(run_action_named(&state, &slug, "later", serde_json::json!({})).status_code, 202, "it waits");
    let was = counts();
    durable::expire_waiting(&state.store, &state.deployments, &state.deployments_path, epoch_now() + 4000).wait();
    eventually("the resumed run on its list", || log_entries(&state, &slug).iter().any(|e| e["kind"] == "resume"));
    assert_eq!(counts(), was, "a resumed run isn't counted");

    ws.close(None).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
