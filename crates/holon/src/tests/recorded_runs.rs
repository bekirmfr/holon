//! Every sample's runs, as the server records them, for the editor's replay to be held to
//! (`editor/src/recordedRuns.test.ts`, through `editor/src/recorded.fixture.json`, which this
//! writes).
//!
//! **Marks:** docs/engineering/capabilities/run-records-and-verify.md#An entry;
//! docs/engineering/components/editor.md#5

use super::*;

/// What every host a sample calls answers here: one JSON body that the samples' fetches read a
/// field of (`uuid`, `id`, …) from, or fail on, as a run would.
const ANSWER: &str = r#"{"uuid":"u-1","id":"s-1","ok":true,"price":"10.5","data":[]}"#;

/// What the editor's replay reads of a log entry (replay.ts: what it starts from, what it was
/// answered, which nodes ran and what each gave), and no more: the steps one level down, where the
/// editor places them, with what each gave (what a node fed a secret, or reading from outside
/// within itself, replays from; the verdict of a run without an answer). A step's times change from one test run to the next: each step's start and end
/// are its place in the log's list (as steps ended), which the replay reads only for the order it
/// takes its roots in.
fn for_editor(entry: &serde_json::Value) -> serde_json::Value {
    const READ: &[&str] = &["kind", "route", "request", "sourced", "state_before", "events", "secrets", "reads", "rounds", "skipped", "parked", "outputs", "status", "error"];
    let mut kept: serde_json::Map<String, serde_json::Value> = READ.iter().filter_map(|k| entry.get(*k).map(|v| (k.to_string(), v.clone()))).collect();
    let steps: Vec<serde_json::Value> = entry["timeline"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["path"].as_array().is_some_and(|p| p.len() <= 2))
        .enumerate()
        .map(|(i, t)| {
            let mut t = t.clone();
            let o = t.as_object_mut().unwrap();
            o.insert("start_us".into(), serde_json::json!(i));
            o.insert("end_us".into(), serde_json::json!(i));
            t
        })
        .collect();
    kept.insert("timeline".into(), serde_json::Value::Array(steps));
    // An exchange's times go the same way.
    for r in kept.get_mut("rounds").and_then(|r| r.as_array_mut()).into_iter().flatten() {
        for x in r.get_mut("exchanges").and_then(|x| x.as_array_mut()).into_iter().flatten() {
            if let Some(x) = x.as_object_mut() {
                x.insert("start_us".into(), serde_json::json!(0));
                x.insert("end_us".into(), serde_json::json!(0));
            }
        }
    }
    serde_json::Value::Object(kept)
}

/// When a file dropped here was last changed, and when a clock here ticks: one time, so a run of
/// either writes the same record every time.
fn fixed_time() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000)
}

/// A file name a handler's glob takes (empty: any): each `*` a word, each `?` a letter, a `{a,b}`
/// its first choice.
fn file_matching(glob: &str) -> String {
    if glob.is_empty() {
        return "dropped.csv".into();
    }
    let mut out = String::new();
    let mut chars = glob.chars();
    while let Some(c) = chars.next() {
        match c {
            '*' => out.push_str("tea"),
            '?' => out.push('x'),
            '{' => {
                let inside: String = chars.by_ref().take_while(|c| *c != '}').collect();
                out.push_str(inside.split(',').next().unwrap_or(""));
            }
            c => out.push(c),
        }
    }
    out
}

/// `text` with each resume token shown as a token: one is keyed by the host's key, drawn once per
/// process, so its value changes from one test run to the next (as the server golden masks it).
fn masked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("rt_") {
        let after = &rest[i + 3..];
        let is_token = after.len() >= 32 && after.as_bytes()[..32].iter().all(|b| b.is_ascii_hexdigit());
        out.push_str(&rest[..i + 3]);
        if is_token {
            out.push_str("‹token›");
            rest = &after[32..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// **Guards:** the editor's replay of a run is held to the run as the server made it, for every
/// sample: this deploys each sample that needs nothing but the server, the hosts it calls (each
/// answered by a server of the test's, `outbound::stand_in`) and folders (each bound here), sends
/// each route the server golden's first two bodies and runs each action on them (so a route that
/// keeps what it fetched answers the second from what it kept, as cache-aside does), drops a file
/// for each file handler and ticks each clock once, at a fixed time, and writes what the log holds
/// of each run to `editor/src/recorded.fixture.json`. `recordedRuns.test.ts` replays each there as
/// view mode does and fails where the replay runs other nodes than the run did, or answers
/// otherwise. Beside each run it writes the steps explain reads as not run (`explain_not_run`:
/// core held them back, its `held` read off the record), which the editor's replay must show as
/// not run too, and no other: the record notes such a step (C4 made a call tied to a branch not
/// taken a step that gives nothing), and the owner's word is that it wasn't run, read so by every
/// reader from the one rule while the record stays as it is.
///
/// **Why:** the replay is the editor's own walk of the canvas, beside core's. When core began to
/// make a call tied to a branch's trigger even where nothing reads its answer (S1's C4), the walk
/// still skipped it, and view mode said cache-aside's run that took its collection's arm differed
/// from itself (#158). Only an end-to-end test of that one sample saw it: the server's golden
/// deploys no sample that calls a host, and no sweep held the walk to the server's runs. Runs
/// with no answer to hold the replay to (a file's, a clock's) were left out until the replay
/// said drop-box's run differed from itself, a browser test of that one sample again: the replay
/// gave a request only its answer where it now has `failed` beside it.
///
/// **If it fails:** a sample's runs changed, or the samples did: `HOLON_BLESS=1 cargo test -p
/// holon --bin holon every_samples_runs_go_to_the_editor` writes the fixture again, and the
/// editor's test says whether its replay still follows them.
#[test]
fn every_samples_runs_go_to_the_editor() {
    use std::io::Write;
    const OUTSIDE: &[&str] = &["DbRead(", "DbWrite(", "RunsAction("];
    // Each folder a sample reads, writes or watches, bound here (read and write) under its name,
    // once for every sample that names it.
    const FOLDER: &[&str] = &["FileRead(\"", "FileWrite(\"", "FileArrival(\""];
    let folders = std::env::temp_dir().join(format!("holon-recorded-{}-{}", std::process::id(), rand::random::<u32>()));
    let mut bound = std::collections::BTreeSet::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = read_request(&mut stream);
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ANSWER}", ANSWER.len());
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    let bodies = [
        String::new(),
        r#"{"id":"x","name":"tea","price":4,"amount":5,"qty":2,"items":[{"name":"tea","qty":2},{"name":"cake","qty":1}],"event":"gig","count":2,"text":"Hello World","title":"Hello World","author":"Ada","op":"mul","a":6,"b":7,"by":"ops","to":5}"#.to_string(),
    ];
    firing::fixed::from(Some(0));
    let state = test_state();
    *state.policy.write().unwrap() = Arc::new(Policy::parse("[grants]\nallow_plain_http = true\nallow_private_addresses = true").unwrap());
    let mut runs = Vec::new();
    for sample in holon_author::samples::samples() {
        let Ok(plan) = holon_author::agent::plan(sample.text) else { continue };
        // Each sample's runs from the same fixed sources, so a sample added or taken in leaves the
        // others' runs as they were.
        firing::fixed::from(Some(0));
        for u in &plan.units {
            route(&state, &req("POST", "/unit", u.clone()));
        }
        let preview_of = || body_json(route(&state, &req("POST", "/deploy/preview", serde_json::to_vec(&serde_json::json!({ "slug": plan.name, "unit": plan.unit })).unwrap())));
        let mut preview = preview_of();
        let named: Vec<String> = serde_json::from_value::<Vec<String>>(preview["needs_approval"].clone())
            .unwrap_or_default()
            .iter()
            .filter_map(|a| FOLDER.iter().find_map(|f| a.strip_prefix(f)).and_then(|n| n.strip_suffix("\")")).map(str::to_string))
            .filter(|n| !bound.contains(n))
            .collect();
        for name in &named {
            let path = folders.join(name);
            std::fs::create_dir_all(&path).unwrap();
            let body = serde_json::json!({ "name": name, "path": path.display().to_string(), "access": "read-write" });
            let r = route(&state, &req("POST", "/admin/folders", serde_json::to_vec(&body).unwrap()));
            let status = r.status_code;
            assert_eq!(status, 200, "the folder {name}: {}", String::from_utf8_lossy(&body_bytes(r)));
            bound.insert(name.clone());
        }
        if !named.is_empty() {
            preview = preview_of();
        }
        let asked: Vec<String> = serde_json::from_value(preview["needs_approval"].clone()).unwrap_or_default();
        let own = format!("RunsAction(\"{}/", plan.name);
        if !preview["refused"].is_null() || asked.iter().any(|a| !a.starts_with(&own) && OUTSIDE.iter().any(|o| a.starts_with(o))) {
            continue;
        }
        // Each host it calls, answered here, over plain HTTP.
        let hosts: Vec<String> = asked.iter().filter_map(|a| a.strip_prefix("HttpRequest(\"").and_then(|h| h.strip_suffix("\")"))).map(str::to_string).collect();
        for h in &hosts {
            crate::outbound::stand_in::answer(h, at);
        }
        let mut acknowledge = asked.clone();
        acknowledge.extend(hosts.iter().map(|h| format!("PlainHttp({h:?})")));
        if !hosts.is_empty() {
            acknowledge.push("PrivateAddresses".into());
        }
        let browsers: Vec<&str> = plan.browsers.as_deref().map(|b| b.split_whitespace().collect()).unwrap_or_default();
        let requirements = serde_json::json!({ "plain_http": hosts, "private_addresses": !hosts.is_empty() });
        let r = deploy_json(&state, &plan.name, parse_hash(&plan.unit).unwrap(), serde_json::json!({ "acknowledge": acknowledge, "text": sample.text, "browsers": browsers, "requirements": requirements }));
        if r.status_code != 200 {
            continue;
        }
        let slug = plan.name.clone();
        // Routes sorted (method, path) and actions by name, as the server golden sends them: the
        // stored order follows the children's hashes, and would move the runs with them.
        let (mut routes, mut actions, files, clocks) = {
            let table = state.deployments.lock().unwrap();
            let server = table[&slug].server.clone().unwrap_or_else(|| holon_core::Server { port: None, taint: vec![], never_keep: vec![], tags: vec![], deployment: None, routes: vec![], clocks: vec![], files: vec![], mails: vec![], feeds: vec![], queues: vec![], websockets: vec![], actions: vec![] });
            (
                server.routes.iter().map(|r| (r.method.clone(), r.path.clone())).collect::<Vec<_>>(),
                server.actions.iter().map(|a| a.name.clone()).collect::<Vec<_>>(),
                server.files.iter().filter(|f| !f.trigger.deleted).map(|f| (f.trigger.folder.clone(), file_matching(&f.trigger.matching))).collect::<Vec<_>>(),
                server.clocks.iter().map(|c| c.label.clone()).collect::<Vec<_>>(),
            )
        };
        routes.sort();
        actions.sort();
        for (method, path) in &routes {
            let url: String = path.split('/').map(|seg| if seg.starts_with(':') || seg.starts_with('*') { "tea" } else { seg }).collect::<Vec<_>>().join("/");
            let url = if url.is_empty() { "/".to_string() } else { url };
            for body in &bodies {
                let request = data::DataRequest { headers: vec![("content-type".into(), "application/json".into())], ..fake_data(method, &url, body.as_bytes().to_vec()) };
                serve_data(&state.store, &state.deployments, &state.deployments_path, &slug, &request);
            }
        }
        for name in &actions {
            for body in &bodies {
                let input = holon_core::parse_json(if body.is_empty() { "{}" } else { body }).unwrap_or(Value::Record(BTreeMap::new()));
                run_action(&state.store, &state.deployments, &state.deployments_path, &slug, name, Ok(input), None, None, None, &[]);
            }
        }
        // A file dropped in each watched folder, a name each handler takes, as a look that found
        // it new runs them; then each clock ticks once.
        for (folder, name) in &files {
            let file = folders.join(folder).join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "region,amount\nnorth,10\nsouth,32\n").unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(fixed_time()).unwrap();
            assert!(arrivals::fire_for_test(&state.store, &state.deployments, &state.deployments_path, &slug, folder, name), "{slug}: {name} in {folder} ran nothing");
        }
        // At a fixed time, as `POST /deployments/<slug>/tick` ticks it at the time it is asked.
        for label in &clocks {
            let (unit, cell, permit, secrets, clock) = {
                let table = state.deployments.lock().unwrap();
                let d = &table[&slug];
                let clock = d.server.as_ref().and_then(|s| s.clocks.iter().find(|c| &c.label == label)).cloned().unwrap();
                (d.unit, d.state.clone(), Arc::clone(&d.permit), Arc::clone(&d.secrets), clock)
            };
            scheduler::fire_one_clock_tick(&state.store, &state.deployments, &state.deployments_path, slug.clone(), unit, cell, &permit, &secrets, &clock, fixed_time());
        }
        let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
        // Beside each run, the steps explain (and `holon runs --run N`, which prints it) reads as
        // held back and so not run, by core's one rule read off the record: the editor's test holds
        // its replay to the same nodes.
        let document = serde_json::to_value(&plan.document).unwrap();
        let entries: Vec<String> = export
            .lines
            .iter()
            .map(|l| {
                let line: serde_json::Value = serde_json::from_str(l).unwrap();
                let view = holon_author::agent::run_view(&slug, &document, &line).unwrap_or_else(|e| panic!("{slug}: explain reads its run: {e}"));
                let mut entry = for_editor(&line);
                entry["explain_not_run"] = serde_json::json!(view.not_run);
                entry.to_string()
            })
            .collect();
        // A run a line, so a change shows as the runs it changed.
        runs.push(format!("{{\"sample\":{},\"unit\":{},\"entries\":[\n{}\n]}}", serde_json::json!(sample.name), serde_json::json!(plan.unit), entries.join(",\n")));
    }
    firing::fixed::from(None);
    let _ = std::fs::remove_dir_all(&folders);
    assert!(runs.iter().any(|r| r.starts_with("{\"sample\":\"cache-aside\"")), "cache-aside, which calls a host, is among them");
    // A sample started by a file and one started by a clock are among them too.
    for kind in ["drop-box", "heartbeat"] {
        assert!(runs.iter().any(|r| r.starts_with(&format!("{{\"sample\":{kind:?}"))), "{kind} is among them");
    }
    let written = masked(&format!("{{\"runs\":[\n{}\n]}}\n", runs.join(",\n")));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../editor/src/recorded.fixture.json");
    let kept = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    if kept != written && std::env::var_os("HOLON_BLESS").is_some() {
        std::fs::write(&path, &written).unwrap();
        return;
    }
    assert!(kept == written, "{} is out of date: HOLON_BLESS=1 cargo test -p holon --bin holon every_samples_runs_go_to_the_editor writes it again", path.display());
}
