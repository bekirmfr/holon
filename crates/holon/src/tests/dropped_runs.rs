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

/// **Guards:** a run the server dropped past how many files a run may touch reads as one Holon
/// failed to check, however it read them: a read of a file that isn't there, one refused as one
/// too many, a part that went on after a wait (its reads before the wait read again), a try after
/// one overtaken (that read fewer). Its count is said in its error, so a line Holon counts other
/// than the server reads FAILED. And the other limits the first test leaves: a pack with no JSON
/// form, a queue message the queue won't take after one it would (both failed to check: an
/// earlier limit could have come first), the same message alone (checked), and a part that waits
/// whose packs went past its deployment's limit (failed to check).
///
/// **Why:** the server counts the files a run reads as it reads them (`folders::Readable`), and
/// verify counts them again from its line (`files_read`); a count of its own that drifts from
/// the server's would make an honest line read as forged.
///
/// **If it fails:** a case named "honest" reads other than its row says: its words say how.
#[test]
fn a_run_dropped_however_it_read_reads_as_its_limit_says() {
    let sqs = sqs::stand_in::StandIn::start();
    sqs.make("outbox");
    let (host, _hits, gate) = gated_counting_server();
    let dir = std::env::temp_dir().join(format!("holon-dropped-count-{}-{}", std::process::id(), rand::random::<u32>()));
    let (logs, archive) = (dir.join("logs"), dir.join("archive"));
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    for i in 0..4 {
        std::fs::write(logs.join(format!("f{i}.log")), "a line\n").unwrap();
    }
    let env = dir.join(".env");
    std::fs::write(&env, format!("HOLON_SECRET_OUTBOX_URL={}\n", sqs.url("outbox"))).unwrap();
    let sources = || secret_sources::Sources::new(Some(env.clone())).unwrap();
    let mut state = claims_state("[limits]\nmax_packs_per_run = 2\nmax_files_per_run = 2");
    state.folders = Arc::new(folders::Folders::memory().with_queues(queues::Queues::memory().with_sources(sources())));
    state.folders.queues.serve(Arc::clone(&state.deployments));
    let schema = "create table prices (id integer primary key, price integer not null); insert into prices values (1, 5)";
    for (path, body) in [
        ("/admin/queues", serde_json::json!({ "name": "outbox", "url": "env:HOLON_SECRET_OUTBOX_URL" })),
        ("/admin/folders", serde_json::json!({ "name": "logs", "path": logs.display().to_string(), "access": "read" })),
        ("/admin/folders", serde_json::json!({ "name": "archive", "path": archive.display().to_string(), "access": "read-write" })),
        ("/admin/databases", serde_json::json!({ "name": "shop", "path": dir.join("shop.db").display().to_string(), "access": "read-write", "schema": schema })),
    ] {
        let bound = route(&state, &req("POST", path, serde_json::to_vec(&body).unwrap()));
        let status = bound.status_code;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body_bytes(bound)));
    }
    let counted = deploy_text(&state, &COUNTED.replace("PORT", &free_port().to_string()), "");
    let retried = deploy_text(&state, &RETRIED.replace("PORT", &free_port().to_string()).replace("HOST", &host), &host);
    let writer = deploy_text(
        &state,
        &format!("import {{ flow, route }} from \"holon\"\nimport shop from \"database:shop\"\n\nflow(\"writer\", {{ deployment: {{ port: {} }} }})\n\nroute.post(\"/change\", () => {{\n  shop.exec(\"update prices set price = $1 where id = $2\", 7, 1, {{ expect: 1 }})\n  return \"set\"\n}})\n", free_port()),
        "",
    );
    let dropped = |slug: &str| log_entries(&state, slug).into_iter().filter(|e| !e["dropped"].is_null()).collect::<Vec<_>>();
    let parked = |slug: &str| state.deployments.lock().unwrap()[slug].parked.keys().cloned().collect::<Vec<_>>();
    // A run within its limits first, so none dropped is its export's first.
    let (code, said, _) = data_call(&state, &counted, "POST", "/plain", r#"{"n":1}"#);
    assert_eq!(code, 200, "{said}");

    // Each: why, what is sent, the status its caller gets, the limit its line names and the words
    // its error holds, and how Holon reads it: checked (None), or failed to check, with words.
    type Row = (&'static str, Vec<(&'static str, String)>, u16, &'static str, &'static str, Option<(&'static str, &'static str)>);
    let rows: Vec<Row> = vec![
        ("two reads and a write", vec![("/plain", r#"{"n":2}"#.into())], 500, "max_files_per_run", "touches 3 files", Some((verify::DROPPED, verify::PAST_UNHELD))),
        ("a read of a file that isn't there, caught", vec![("/missing", r#"{"there":"f0.log","not_there":"none.log"}"#.into())], 500, "max_files_per_run", "touches 3 files", Some((verify::DROPPED, verify::PAST_UNHELD))),
        ("a read refused as one too many, caught", vec![("/too-many", r#"{"n":2,"more":"f2.log"}"#.into())], 500, "max_files_per_run", "touches 3 files", Some((verify::DROPPED, verify::PAST_UNHELD))),
        ("a part that went on after its wait, its read before it read again", vec![("/waits", String::new()), ("go", String::new())], 200, "max_files_per_run", "touches 3 files", Some((verify::DROPPED, verify::PAST_UNHELD))),
        ("a pack with no JSON form", vec![("/bytes", r#"{"text":"x"}"#.into())], 500, "pack_json", "", Some((verify::DROPPED, verify::PAST_OWN))),
        ("an empty queue message alone", vec![("/empty", r#"{"text":""}"#.into())], 200, "queue_message", "", None),
        ("an empty queue message after one the queue takes", vec![("/after", r#"{"text":""}"#.into())], 200, "queue_message", "", Some((verify::DROPPED, verify::PAST_OWN))),
        ("a part that waits, its packs past its deployment's limit", vec![("/parks", String::new())], 200, "max_packs_per_run", "", Some((verify::PARKED_DROPPED, verify::PARKED_UNHELD))),
    ];
    let mut seqs = Vec::new();
    for (why, sends, status, limit, words, _) in &rows {
        let before = dropped(&counted).len();
        let mut last = 0;
        for (path, body) in sends {
            if *path == "go" {
                let run = parked(&counted).pop().expect("it waits");
                let (code, said, _) = data_call(&state, &counted, "GET", &format!("/go/{}", durable::token_for(&run, "go")), "");
                assert_eq!(code, 200, "{why}: {said}");
                continue;
            }
            let (code, said, _) = data_call(&state, &counted, "POST", path, body);
            last = code;
            assert!(soon(|| !path.ends_with("waits") || parked(&counted).len() == 1), "{why}: it waits");
            assert!(code < 500 || *status >= 500, "{why}: {code} {said}");
        }
        assert_eq!(last, *status, "{why}");
        assert!(soon(|| dropped(&counted).len() == before + 1), "{why}: one more run dropped");
        let line = dropped(&counted).pop().unwrap();
        assert_eq!(line["dropped"]["limit"].as_str(), Some(*limit), "{why}: {line}");
        assert!(line["performed"].as_array().is_none_or(Vec::is_empty), "{why}: nothing it did was done: {line}");
        let error = line["error"].as_str().unwrap_or("");
        assert!(error.contains(words), "{why}: its error says what the server counted: {line}");
        seqs.push((line["seq"].as_u64().unwrap(), error.to_string()));
    }
    // A run overtaken while its call was out, whose try before read one file and whose try after
    // reads three, the third refused as one too many (so it writes none): its count is its last
    // try's.
    let ((code, said, _), set) = second_while_first_is_out(&gate, || data_call(&state, &retried, "POST", "/sell", ""), || data_call(&state, &writer, "POST", "/change", ""));
    assert_eq!((code, set.0), (500, 200), "{said} {set:?}");
    let line = dropped(&retried).pop().expect("the retried run dropped");
    assert_eq!((line["retries"].as_u64(), line["dropped"]["limit"].as_str()), (Some(1), Some("max_files_per_run")), "{line}");
    assert!(line["error"].as_str().is_some_and(|e| e.contains("touches 3 files")), "{line}");

    let read = |slug: &str| verify::check(&serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap(), None, &BTreeMap::new());
    let report = read(&counted);
    let said = verify::describe(&report, None);
    assert!(report.ok(), "honest: {said}");
    // Its words name the limit, or say its error (a limit of the server's own says why in its own).
    for ((why, _, _, limit, _, reads), (seq, error)) in rows.iter().zip(&seqs) {
        let rerun = report.reruns.iter().find(|(s, _)| s == seq).map(|(_, r)| r);
        let as_said = match (rerun, reads) {
            (Some(verify::Rerun::Matched), None) => true,
            (Some(verify::Rerun::Skipped(words)), Some((first, then))) => words.starts_with(first) && words.contains(then) && (words.contains(limit) || words.contains(error.as_str())),
            _ => false,
        };
        assert!(as_said, "{why}, honest: run {seq} reads {rerun:?}");
    }
    let report = read(&retried);
    let skipped = report.reruns.iter().any(|(_, r)| matches!(r, verify::Rerun::Skipped(w) if w.starts_with(verify::DROPPED) && w.contains("max_files_per_run")));
    assert!(report.ok() && skipped, "the retried run, honest: {}", verify::describe(&report, None));
    let _ = std::fs::remove_dir_all(&dir);
}

/// **Guards:** a run the server dropped past its deployment's pack limits keeps the owner's words
/// in its record ("it sends 3 packs, more than the 2 a run may (max_packs_per_run)", "a pack holds
/// 75 bytes, more than the 64 a pack may (max_pack_bytes)"), and that record, and one kept before
/// in the older words ("3 packs, more than max_packs_per_run (2)", "a pack of 75 bytes, more than
/// max_pack_bytes (64)"), each checks end to end: the lines chained as the server chains them,
/// whole under their own witnessed head; the run within its limits matched; each dropped one
/// failed to check (the export doesn't hold its deployment's limit), saying its record's words as
/// they are; its caller's answer, which quotes neither, held as the server gives it; exit 3. Older
/// words with another number read as changed, as the new ones do: only the same limit and the
/// same numbers pass.
///
/// **Why:** the owner's answer 3 (2026-12-27, "Yes, reword"): these were the only limit words that
/// weren't a sentence. Verify holds a dropped run's error to its record word for word, so a record
/// kept before has to pass in its own words (`firing::Past::says`).
///
/// **If it fails:** "the new words" means the server's error is no longer the owner's; "older"
/// names what a record kept before no longer passes as; "changed" that a number no longer counts.
#[test]
fn a_dropped_runs_pack_words_check_in_the_new_words_and_in_the_older() {
    let state = claims_state("[limits]\nmax_packs_per_run = 2\nmax_pack_bytes = 64");
    let text = format!(
        "import {{ flow, route }} from \"holon\"\nimport news from \"channel:news\"\n\nflow(\"pack-words\", {{ deployment: {{ port: {} }} }})\n\nroute.post(\"/one\", () => {{\n  news.send({{ n: 1 }})\n  return \"sent\"\n}})\n\nroute.post(\"/three\", () => {{\n  news.send({{ n: 1 }})\n  news.send({{ n: 2 }})\n  news.send({{ n: 3 }})\n  return \"sent\"\n}})\n\nroute.post(\"/big\", (req) => {{\n  news.send({{ text: req.json.text }})\n  return \"sent\"\n}})\n",
        free_port()
    );
    let slug = deploy_text(&state, &text, "");
    assert_eq!(data_call(&state, &slug, "POST", "/one", "").0, 200);
    for (path, body) in [("/three", ""), ("/big", r#"{"text":"a text longer than the sixty-four bytes a pack may hold, as JSON"}"#)] {
        let (code, said, _) = data_call(&state, &slug, "POST", path, body);
        assert!(code == 500 && said.contains(channels::PAST_LIMITS_TOLD), "{path}: its caller is told: {code} {said}");
    }
    let export: verify::Export = serde_json::from_value(body_json(route(&state, &req("GET", &format!("/deployments/{slug}/export"), vec![])))).unwrap();
    let values: Vec<serde_json::Value> = export.lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(values.len(), 3);
    let seqs: Vec<u64> = values.iter().map(|v| v["seq"].as_u64().unwrap()).collect();
    let error = |i: usize| values[i]["error"].as_str().unwrap_or_default().to_string();
    let bytes = error(2).strip_prefix("packs not sent: a pack holds ").and_then(|rest| rest.split(' ').next()?.parse::<u64>().ok()).unwrap_or_else(|| panic!("the new words: {}", error(2)));
    let new = [
        "packs not sent: it sends 3 packs, more than the 2 a run may (max_packs_per_run)".to_string(),
        format!("packs not sent: a pack holds {bytes} bytes, more than the 64 a pack may (max_pack_bytes)"),
    ];
    assert_eq!([error(1), error(2)], new, "the new words");
    assert_eq!(bytes, 75, "the pack as JSON");
    // As the server wrote them before.
    let older = ["packs not sent: 3 packs, more than max_packs_per_run (2)".to_string(), format!("packs not sent: a pack of {bytes} bytes, more than max_pack_bytes (64)")];
    // The export with these errors in the two dropped runs' records, as the server writes a line
    // but for them, and each line naming the fingerprint of the one before it as it now is.
    let with = |errors: &[String; 2]| -> verify::Export {
        let mut lines: Vec<String> = vec![export.lines[0].clone()];
        for (i, line) in export.lines.iter().enumerate().skip(1) {
            let quoted = |s: &str| serde_json::to_string(s).unwrap();
            let line = line.replacen(&quoted(&error(i)), &quoted(&errors[i - 1]), 1);
            let prev = |hash: &str| format!("\"prev\":\"{hash}\"");
            let line = line.replacen(&prev(values[i]["prev"].as_str().unwrap()), &prev(&recorder::line_hash(lines.last().unwrap())), 1);
            assert_eq!(serde_json::from_str::<serde_json::Value>(&line).unwrap()["error"], errors[i - 1].as_str(), "its error, in its line");
            lines.push(line);
        }
        let head = recorder::line_hash(lines.last().unwrap());
        verify::Export { lines, head, ..serde_json::from_value(serde_json::to_value(&export).unwrap()).unwrap() }
    };
    assert_eq!(with(&new).lines, export.lines, "the new words, chained again, are the export");
    for (what, errors) in [("new", &new), ("older", &older)] {
        let export = with(errors);
        let report = verify::check(&export, Some(&export.head), &BTreeMap::new());
        let said = verify::describe(&report, None);
        assert!(report.ok() && report.witnessed == Some(Some(seqs[2])) && said.contains("chain: unbroken"), "{what}: its chain and head:\n{said}");
        let unchecked = |error: &str| verify::Rerun::Skipped(format!("{}, {}: {error}", verify::DROPPED, verify::PAST_UNHELD));
        let expected = vec![(seqs[0], verify::Rerun::Matched), (seqs[1], unchecked(&errors[0])), (seqs[2], unchecked(&errors[1]))];
        assert_eq!(report.reruns, expected, "{what}:\n{said}");
        let file = unique_temp_path("pack-words");
        std::fs::write(&file, serde_json::to_vec(&export).unwrap()).unwrap();
        assert_eq!(verify::run(std::slice::from_ref(&file)), 3, "{what}: the exit:\n{said}");
        let _ = std::fs::remove_file(&file);
    }
    // Another number, in either words: changed.
    let other = (bytes + 1).to_string();
    let changed = [
        ("older, another count", [older[0].replacen('3', "4", 1), older[1].clone()]),
        ("older, another most", [older[0].replace("(2)", "(1)"), older[1].clone()]),
        ("older, another size", [older[0].clone(), older[1].replace(&bytes.to_string(), &other)]),
        ("new, another count", [new[0].replace("sends 3", "sends 4"), new[1].clone()]),
        ("new, another size", [new[0].clone(), new[1].replace(&bytes.to_string(), &other)]),
    ];
    for (what, errors) in changed {
        let report = verify::check(&with(&errors), None, &BTreeMap::new());
        let differs = report.reruns.iter().any(|(_, r)| matches!(r, verify::Rerun::Differs(why) if why.contains("the error in its record is not that limit's message")));
        assert!(!report.ok() && differs, "{what}: changed: {}", verify::describe(&report, None));
    }
}

/// The flow `a_run_dropped_however_it_read_reads_as_its_limit_says` sends to.
const COUNTED: &str = r#"import { action, event, flow, range, route, text_to_bytes } from "holon"
import archive from "folder:archive"
import logs from "folder:logs"
import news from "channel:news"
import outbox from "queue:outbox"

flow("counted", { deployment: { port: PORT } })

function line(i) {
  return logs.lines(`f${i}.log`, { from: 0, limit: 1 })
}

route.post("/plain", (req) => {
  const read = range(req.json.n).map(line)
  archive["out.txt"] = "x"
  return `read ${read.length}`
})

route.post("/missing", (req) => {
  const a = logs.lines(req.json.there, { from: 0, limit: 1 })
  try {
    const b = logs.lines(req.json.not_there, { from: 0, limit: 1 })
    archive["out.txt"] = "x"
    return "read"
  } catch (e) {
    archive["out.txt"] = "x"
    return "missing"
  }
})

route.post("/too-many", (req) => {
  const read = range(req.json.n).map(line)
  try {
    const c = logs.lines(req.json.more, { from: 0, limit: 1 })
    return "read"
  } catch (e) {
    return `refused after ${read.length}`
  }
})

route.post("/waits", () => {
  waits()
  return "started"
})

export const waits = action(async () => {
  const a = logs.lines("f0.log", { from: 0, limit: 1 })
  const go = await event("go", { expires: "1h" })
  const b = logs.lines("f1.log", { from: 0, limit: 1 })
  archive["out.txt"] = "x"
  return "went"
})

route.get("/go/:token", () => "ok", { resumes: "go" })

route.post("/bytes", (req) => {
  news.send({ b: text_to_bytes(req.json.text, { encoding: "utf8" }) })
  return "sent"
})

route.post("/empty", (req) => {
  outbox.send({ data: req.json.text })
  return "queued"
})

route.post("/after", (req) => {
  outbox.send({ data: "x" })
  outbox.send({ data: req.json.text })
  return "queued"
})

route.post("/parks", () => {
  parks()
  return "started"
})

export const parks = action(async () => {
  news.send({ n: 1 })
  news.send({ n: 2 })
  news.send({ n: 3 })
  const go = await event("went", { expires: "1h" })
  return "went"
})

route.get("/went/:token", () => "ok", { resumes: "went" })
"#;

/// A flow that reads a price, calls out, then reads a file for each its price is past 4, and
/// writes one: at 5, two files; at 7, three reads, the third one too many.
const RETRIED: &str = r#"import { flow, range, route } from "holon"
import archive from "folder:archive"
import logs from "folder:logs"
import shop from "database:shop"
import host from "host:HOST"

flow("retried", { deployment: { port: PORT } })

function line(i) {
  return logs.lines(`f${i}.log`, { from: 0, limit: 1 })
}

route.post("/sell", async () => {
  const row = shop.one("select price from prices where id = $1", 1)
  const sent = (await host.get("/slow", { headers: { "x-price": "fixed" } })).body
  const read = range(row.price - 4).map(line)
  archive["out.txt"] = "x"
  return `read ${read.length}`
})
"#;
