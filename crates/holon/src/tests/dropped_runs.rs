//! A run whose writes and sends the server dropped past a limit it holds them to once the run is
//! over (`firing::past_its_limits`): its line says which limit, and at what number (`dropped`), and
//! `holon verify` runs it to its end and drops it again by the same check.
//!
//! **Marks:** docs/engineering/capabilities/run-records-and-verify.md#holon verify

use super::*;

/// **Guards:** a run the server dropped past a limit reads as checked where Holon can check it,
/// as failed to check where it can't, and as nothing else. Past one of the server's own limits (a
/// run's mails, its queue's messages), its line is run again and held to all it says: the same
/// drop, the limit's words as its error, the answer its caller got. Past one its deployment sets
/// (a run's packs, what it writes to files), the export doesn't hold the number, and the check
/// takes its line's: the run reads as failed to check, saying why. Each line, one value of it
/// changed (each way `changes_of` knows, but deep inside a step or an output, each item of a list
/// of a hundred: the class sweeps hold those), the lines chained again, passes only where the
/// change is in a field verify doesn't hold (`verify::NOT_HELD`) or names another format
/// ([`ANOTHER_FORMAT`]): its `dropped` taken out included, a line the server never writes (owner
/// 2026-12-27, "Yes, in stage 3").
///
/// **Why:** such a line kept no limit, and verify read every run that failed and, run again, got
/// further than its line said as saying less (exit 3): what it answered, its error and the state
/// it left could then be anything and still pass.
///
/// **If it fails:** "honest" means the server's drop isn't the one verify makes again
/// (`firing::past_its_limits`, verify's `Held` and `files_read`) or its answer isn't
/// (`answered_dropped`); a change named "passes" is one verify takes from the line on its say-so.
#[test]
fn a_dropped_runs_line_reads_as_checked_and_changed_as_forged() {
    let sink = smtp::sink::start("PLAIN LOGIN");
    let sqs = sqs::stand_in::StandIn::start();
    sqs.make("outbox");
    let dir = std::env::temp_dir().join(format!("holon-dropped-{}-{}", std::process::id(), rand::random::<u32>()));
    let (logs, archive) = (dir.join("logs"), dir.join("archive"));
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(logs.join("app.log"), "a line of a log\n".repeat(200)).unwrap();
    let env = dir.join(".env");
    std::fs::write(&env, format!("HOLON_SECRET_OPS_SMTP=smtp://ops:s3cret@127.0.0.1:{}\nHOLON_SECRET_OUTBOX_URL={}\n", sink.port, sqs.url("outbox"))).unwrap();
    let sources = || secret_sources::Sources::new(Some(env.clone())).unwrap();
    let mut state = claims_state("[limits]\nmax_packs_per_run = 2\nmax_file_write_bytes = 1000");
    state.folders = Arc::new(folders::Folders::memory().with_mails(mails::Mails::memory().with_sources(sources())).with_queues(queues::Queues::memory().with_sources(sources())));
    state.folders.mails.serve(Arc::clone(&state.deployments));
    state.folders.queues.serve(Arc::clone(&state.deployments));
    for (path, body) in [
        ("/admin/mails", serde_json::json!({ "name": "ops", "smtp": "env:HOLON_SECRET_OPS_SMTP", "from": "Ops <ops@acme.com>", "to": "*@acme.com" })),
        ("/admin/queues", serde_json::json!({ "name": "outbox", "url": "env:HOLON_SECRET_OUTBOX_URL" })),
        ("/admin/folders", serde_json::json!({ "name": "logs", "path": logs.display().to_string(), "access": "read" })),
        ("/admin/folders", serde_json::json!({ "name": "archive", "path": archive.display().to_string(), "access": "read-write" })),
    ] {
        let bound = route(&state, &req("POST", path, serde_json::to_vec(&body).unwrap()));
        let status = bound.status_code;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body_bytes(bound)));
    }
    // A flow that sends `n` of one kind, one an item.
    let sends = |name: &str, port: u16, import: &str, send: &str| {
        format!(
            "import {{ flow, range, route }} from \"holon\"\n{import}\n\nflow(\"{name}\", {{ deployment: {{ port: {port} }} }})\n\nfunction each(i) {{\n  {send}\n  return i + 1\n}}\n\nroute.post(\"/send\", (req) => {{\n  const sent = range(req.json.n).map(each)\n  return `sent ${{sent.length}}`\n}})\n"
        )
    };
    // Each: its deployment, a request within its limits (so the dropped run isn't the export's
    // first), the request past one, the limit its line names and at what number, the status its
    // caller got, and whether Holon checks it (the server's own limit) or can't (its deployment's).
    type Case<'a> = (String, (&'a str, &'a str, String), (&'a str, String), &'a str, u64, u16, bool);
    let mut cases: Vec<Case> = Vec::new();
    for (name, port, import, send, n, limit, max, status, checked) in [
        ("dropped-mails", 8230, "import ops from \"mail:ops\"", "ops.send({ to: \"a@acme.com\", subject: `n ${i}`, text: \"hi\" })", 101, "max_mails_per_run", 100, 200, true),
        ("dropped-queued", 8231, "import outbox from \"queue:outbox\"", "outbox.send({ data: { n: i } })", 101, "max_queue_sends", 100, 200, true),
        ("dropped-packs", 8232, "import news from \"channel:news\"", "news.send({ n: i })", 3, "max_packs_per_run", 2, 500, false),
    ] {
        let slug = deploy_text(&state, &sends(name, port, import, send), "127.0.0.1");
        cases.push((slug, ("POST", "/send", r#"{"n":1}"#.into()), ("/send", format!("{{\"n\":{n}}}")), limit, max, status, checked));
    }
    let slug = deploy_text(&state, include_str!("../../../holon-author/samples/log-archive.holon.ts"), "");
    cases.push((slug, ("GET", "/logs/app.log/head", String::new()), ("/archive", r#"{"name":"app.log"}"#.into()), "max_file_write_bytes", 1000, 500, false));

    let not_held = |at: &str| {
        verify::NOT_HELD.iter().any(|(f, _)| {
            let (at, f): (Vec<&str>, Vec<&str>) = (at.split('/').collect(), f.split('/').collect());
            f.len() <= at.len() && f.iter().zip(&at).all(|(f, a)| f == a || *f == "*")
        })
    };
    let read = |v: &serde_json::Value| crate::wire::read_json::<recorder::LogEntry>(serde_json::to_string(v).unwrap().as_bytes()).ok().map(|e| serde_json::to_value(e).unwrap());
    for (slug, (method, within, first), (path, body), limit, max, status, checked) in cases {
        let (answered, said, _) = data_call(&state, &slug, method, within, &first);
        assert_eq!(answered, 200, "{slug}: {said}");
        let (answered, said, _) = data_call(&state, &slug, "POST", path, &body);
        assert_eq!(answered, status, "{slug}: {said}");
        let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
        let values: Vec<serde_json::Value> = export.lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        let at = values.len() - 1;
        let line = &values[at];
        assert_eq!((line["dropped"]["limit"].as_str(), line["dropped"]["max"].as_u64()), (Some(limit), Some(max)), "{slug}: {line}");
        assert!(line["performed"].as_array().is_none_or(Vec::is_empty), "{slug}: nothing it did was done: {line}");
        let seq = line["seq"].as_u64().unwrap();
        let honest = verify::check(&export, None, &BTreeMap::new());
        let as_said = honest.reruns.iter().any(|(s, r)| {
            *s == seq
                && match r {
                    verify::Rerun::Matched => checked,
                    verify::Rerun::Skipped(why) => !checked && why.starts_with(verify::DROPPED) && why.contains(verify::PAST_UNHELD) && why.contains(limit),
                    _ => false,
                }
        });
        assert!(honest.ok() && as_said, "{slug}, honest: {}", verify::describe(&honest, None));

        let said = read(line);
        let (mut tried, mut wrong, mut by_field) = (0, Vec::new(), BTreeMap::<String, usize>::new());
        for (where_, changed) in changes_of(line) {
            let parts: Vec<&str> = where_.split('/').collect();
            if matches!(parts[0], "timeline" | "outputs") && parts.len() > 3 {
                continue;
            }
            *by_field.entry(parts[0].to_string()).or_default() += 1;
            if said.is_some() && read(&changed) == said {
                continue;
            }
            tried += 1;
            let mut lines: Vec<String> = Vec::new();
            for (j, v) in values.iter().enumerate() {
                let mut v = if j == at { changed.clone() } else { v.clone() };
                if let Some(before) = lines.last() {
                    v["prev"] = recorder::line_hash(before).into();
                }
                lines.push(serde_json::to_string(&v).unwrap());
            }
            let head = recorder::line_hash(lines.last().unwrap());
            let copy = verify::Export { lines, head, ..serde_json::from_value(serde_json::to_value(&export).unwrap()).unwrap() };
            let report = verify::check(&copy, None, &BTreeMap::new());
            let said_so = not_held(&where_) || (ANOTHER_FORMAT.contains(&where_.as_str()) && another_holons(&report, seq));
            if report.ok() && !said_so {
                wrong.push(format!("{where_}: passes: {:?}", report.reruns));
            }
            if where_ == "dropped/out" {
                assert!(!report.ok(), "{slug}: its line without `dropped` passes: {}", verify::describe(&report, None));
            }
        }
        eprintln!("{slug}: {tried} changes of a dropped run's line tried ({by_field:?})");
        assert!(tried > 20, "{slug}: too few changes: {tried}");
        assert!(wrong.is_empty(), "{slug}: {} changes of a dropped run's line pass:\n{}", wrong.len(), wrong.join("\n"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
