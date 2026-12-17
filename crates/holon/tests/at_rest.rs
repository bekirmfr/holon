//! Nothing the server keeps holds a run's data in clear (docs/L4s/at-rest-encryption-L4.md,
//! step 6), against the real server: `holon serve` as it is installed, flows deployed with `holon
//! deploy` that leave a canary in every kind of file a run leaves, then every file under its home
//! and its backup folder read, and every gzip or deflate stream found in one opened. And the
//! server's sources: no writer under the data folder goes around at_rest.rs. A test binary of its
//! own, as owner_only.rs.
//!
//! **Marks:** docs/engineering/capabilities/storage.md#Sealed at rest;
//! docs/engineering/themes/security.md#2.8

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

mod common;
use common::{answering, free_port, raw_http, status, EVENTUALLY};
/// Which lines of a source file are a test module's (R78): the server's tests ask it too.
#[path = "../src/tests/source.rs"]
mod source;
/// Whether an answer names a place on the server's disk (R127): the server's tests ask it too,
/// and use what this one doesn't.
#[path = "../src/tests/places.rs"]
#[allow(dead_code)]
mod places;

/// A kind of file the test means to look at: what it is, and how its path (with `/`) is known.
type Kind = (&'static str, fn(&str) -> bool);

const HOLON: &str = env!("CARGO_BIN_EXE_holon");

fn post(port: u16, path: &str, body: &str) -> String {
    raw_http(port, format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
}

fn get(port: u16, path: &str) -> String {
    raw_http(port, format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes())
}

/// Every file under `dir`, folders walked into.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Wait up to `secs` for `done` ([`EVENTUALLY`] at least), saying `what` if it never is.
fn until(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let by = Instant::now() + Duration::from_secs(secs).max(EVENTUALLY);
    while !done() {
        assert!(Instant::now() < by, "{what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn b64(bytes: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..=c.len() {
            out.push(alphabet[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Each form the canary may take in a file: as it is (and so inside JSON, which escapes nothing
/// of it), in hex either case, and in base64 (standard or URL-safe) at each of the three places
/// it may start in a group of three bytes: the stretch of its encoding no neighbour changes.
fn forms(canary: &str) -> Vec<Vec<u8>> {
    let mut out = vec![canary.as_bytes().to_vec()];
    let hex: String = canary.bytes().map(|b| format!("{b:02x}")).collect();
    out.push(hex.clone().into_bytes());
    out.push(hex.to_uppercase().into_bytes());
    const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for alphabet in [STANDARD, URL] {
        for lead in 0..3 {
            let mut bytes = vec![b'x'; lead];
            bytes.extend_from_slice(canary.as_bytes());
            let encoded = b64(&bytes, alphabet);
            // The characters that depend only on the canary's bytes: past the lead's group, short
            // of the last (which a byte after it changes).
            let from = if lead == 0 { 0 } else { 4 };
            let to = (bytes.len() / 3) * 4;
            out.push(encoded.as_bytes()[from..to].to_vec());
        }
    }
    out
}

fn holds(bytes: &[u8], forms: &[Vec<u8>]) -> Option<usize> {
    forms.iter().position(|f| bytes.windows(f.len()).any(|w| w == &f[..]))
}

/// What of `bytes` holds the canary, said: the bytes themselves, or a gzip or deflate stream in
/// them, opened (a segment, an archive, a pack's blocks, were one not sealed).
fn found_in(bytes: &[u8], forms: &[Vec<u8>]) -> Option<String> {
    if let Some(i) = holds(bytes, forms) {
        return Some(format!("as it is (form {i})"));
    }
    let mut streams: Vec<(usize, bool)> = bytes.windows(3).enumerate().filter(|(_, w)| *w == [0x1f, 0x8b, 0x08]).map(|(i, _)| (i, true)).collect();
    if bytes.starts_with(b"HOLONPK") {
        streams.push((8, false));
    }
    for (at, gzip) in streams {
        let mut inflated = Vec::new();
        let read = if gzip {
            flate2::read::GzDecoder::new(&bytes[at..]).take(256 << 20).read_to_end(&mut inflated)
        } else {
            flate2::read::DeflateDecoder::new(&bytes[at..]).take(256 << 20).read_to_end(&mut inflated)
        };
        if (read.is_ok() || !inflated.is_empty())
            && let Some(i) = holds(&inflated, forms)
        {
            return Some(format!("in a {} stream at {at} (form {i})", if gzip { "gzip" } else { "deflate" }));
        }
    }
    None
}

/// A mail server that greets, takes a binding's check, and puts off every mail (451): what is
/// mailed stays in the spool, tried again later; but one to a recipient whose name starts with
/// `given-up-` is refused for good (550), and given up. Its port.
fn putting_off_smtp() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut out = stream;
                let _ = out.write_all(b"220 stand-in ESMTP\r\n");
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut reader, &mut line).is_ok_and(|n| n > 0) {
                    let verb = line.get(..4).unwrap_or_default().to_ascii_uppercase();
                    let answer: &[u8] = match verb.as_str() {
                        "EHLO" => b"250-stand-in\r\n250 AUTH PLAIN LOGIN\r\n",
                        "AUTH" => b"235 ok\r\n",
                        "RCPT" if line.contains("given-up-") => b"550 5.1.1 no such user\r\n",
                        "RCPT" => b"451 4.3.0 not now\r\n",
                        "QUIT" => b"221 bye\r\n",
                        _ => b"250 ok\r\n",
                    };
                    if out.write_all(answer).is_err() || verb == "QUIT" {
                        break;
                    }
                    line.clear();
                }
            });
        }
    });
    port
}

/// A queue service (SQS's JSON protocol) that answers a binding's check and puts off every
/// message (500): what is sent stays in the spool, tried again later. Its port.
fn putting_off_sqs() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            // The head, then as many bytes of body as it says.
            let head = loop {
                let Ok(n) = stream.read(&mut buf) else { break String::new() };
                if n == 0 {
                    break String::new();
                }
                got.extend_from_slice(&buf[..n]);
                if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
                    let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                    // The body may come after the head, in reads of its own.
                    while got.len() < end + 4 + len {
                        match stream.read(&mut buf) {
                            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                            _ => break,
                        }
                    }
                    break head;
                }
            };
            let (code, body) = if head.contains("amazonsqs.getqueueattributes") {
                ("200 OK", r#"{"Attributes":{"VisibilityTimeout":"30","MaximumMessageSize":"262144"}}"#)
            } else {
                ("500 Internal Server Error", r#"{"__type":"com.amazonaws.sqs#InternalError","message":"not now"}"#)
            };
            let _ = stream.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: application/x-amz-json-1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            // Closed gently: what the client still sends is read to its end, so the close is no
            // reset that loses the answer.
            let _ = stream.shutdown(std::net::Shutdown::Write);
            // not a bound: past it the stand-in stops reading what the client still sends
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
        }
    });
    port
}

/// The server, its home and its folders: stopped and taken away when dropped.
struct Server {
    child: Child,
    dirs: Vec<PathBuf>,
    port: u16,
    home: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for d in &self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

impl Server {
    /// `holon <args>` as this server's own command line: its home, its port.
    fn holon(&self, args: &[&str]) -> String {
        let at = self.port.to_string();
        let mut all: Vec<&str> = args.to_vec();
        all.extend(["--server", &at]);
        let out = Command::new(HOLON).args(&all).env("HOLON_HOME", &self.home).env_remove("HOLON_DATA").env_remove("HOLON_RUN_DIR").output().expect("holon runs");
        assert!(out.status.success(), "holon {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Stopped as a person stops it: told to (SIGTERM) where a test can, so every line is on disk
    /// and its clean-stop mark is written; on Windows, killed (a console's ctrl+c can't be sent to
    /// it from here), which leaves what a crash leaves.
    fn stop(&mut self) {
        #[cfg(unix)]
        {
            let _ = Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status();
            // not a bound: past it the server is killed, which leaves what a crash leaves, as this stop may
            let by = Instant::now() + EVENTUALLY;
            while self.child.try_wait().unwrap().is_none() && Instant::now() < by {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Guards: no file the server keeps holds what a run was given or the flow's own text, in any
/// form: not a table (the deployments hold the flow's document), a log
/// line or segment, the store's units, values, packs or file texts, a spool, a removed
/// deployment's records, a backup's batch or archive; nor the files kept in clear on purpose
/// (§2.5: the state head, the witness's queue, the policy, the clean-stop mark).
/// Why: each was a writer of its own, sealing with at_rest.rs on its own path; one that stops (a
/// new writer, a change that writes past it) leaves run data in clear for anyone with the folder.
/// If it fails: the file it names, and how the canary is in it, is a writer not sealing; the
/// control at the end failing means the canary never reached the record, and the test proves
/// nothing until it does.
#[test]
fn no_file_the_server_writes_holds_run_data_in_clear() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let canary = format!("canary-{:016x}", stamp as u64 ^ u64::from(std::process::id()).rotate_left(32));
    let base = std::env::temp_dir().join(format!("holon-at-rest-{}-{stamp}", std::process::id()));
    let (home, backup, outside, folder) = (base.join("home"), base.join("backup"), base.join("texts"), base.join("box"));
    for d in [&home, &backup, &outside, &folder] {
        std::fs::create_dir_all(d).unwrap();
    }
    // The file a run reads from a bound folder: its text is kept for the log, past 4 KiB apart
    // from it (folders.rs LOG_INLINE_BYTES, blobs.rs).
    let text: String = (0..400).map(|i| format!("line {i:04} of a file that says {canary}\n")).collect();
    std::fs::write(folder.join("read.txt"), text).unwrap();
    let port = free_port();
    // Mail and a queue bound to servers that take the binding's check and put off every send:
    // what a run sends waits in its spool, tried again later.
    let (smtp, sqs) = (putting_off_smtp(), putting_off_sqs());
    let said = base.join("console.err");
    let child = Command::new(HOLON)
        .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", &format!("file:{}", base.join("root.key").display())])
        .env("HOLON_HOME", &home)
        .env("HOLON_SECRET_OPS_SMTP", format!("smtp://127.0.0.1:{smtp}"))
        .env("HOLON_SECRET_OUT_URL", format!("http://k:s@127.0.0.1:{sqs}/000000000000/out?region=stand-in"))
        .env_remove("HOLON_DATA")
        .env_remove("HOLON_RUN_DIR")
        // What it says on its console too, which a collector (journald, docker logs) keeps in
        // clear: nothing a run was given belongs there.
        .stdout(std::fs::File::create(base.join("console.out")).unwrap())
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .expect("holon serve starts");
    let mut server = Server { child, dirs: vec![base.clone()], port, home: home.clone() };
    let console = || ["console.out", "console.err"].map(|f| std::fs::read(base.join(f)).unwrap_or_default()).concat();
    answering(&mut server.child, port, &said);

    server.holon(&["policy", "--backup", &backup.display().to_string(), "--sweep-every", "1m"]);
    server.holon(&["folder", "add", "box", &folder.display().to_string(), "--read-only"]);
    server.holon(&["mail", "add", "ops", "--smtp", "env:HOLON_SECRET_OPS_SMTP", "--from", "Ops <ops@acme.com>", "--to", "*@acme.com"]);
    server.holon(&["queue", "add", "out", "--url", "env:HOLON_SECRET_OUT_URL"]);

    // One flow through every writer a run reaches: state, a collection, console lines, a run left
    // waiting, a file read, mail and a queue message on their way; runs enough that its log seals
    // its older ones into segments and lets go of the oldest to the backup.
    let (kept_port, gone_port) = (free_port(), free_port());
    let kept = format!(
        r#"import {{ action, event, flow, route }} from "holon"
import state from "state"
import notes from "collection:notes"
import box from "folder:box"
import ops from "mail:ops"
import out from "queue:out"

flow("kept", {{ deployment: {{ port: {kept_port}, keep: {{ runs: 200 }} }} }})

route.post("/note", (req) => {{
  console.log("noted", req.json.text)
  state.last = req.json.text
  notes[req.json.text] = {{ text: req.json.text }}
  const started = waits(req.json)
  return `/done/${{started.waiting.done}}`
}})

route.post("/bump", (req) => {{
  state.n = (state.n ?? 0) + 1
  state.seen = req.json.text
  return state.n
}})

route.post("/read", () => box["read.txt"])

route.post("/send", (req) => {{
  ops.send({{ to: "someone@acme.com", subject: req.json.text, text: req.json.text }})
  ops.send({{ to: `given-up-${{req.json.text}}@acme.com`, subject: req.json.text, text: req.json.text }})
  ops.send({{ to: `${{req.json.text}}@elsewhere.example`, subject: req.json.text, text: req.json.text }})
  out.send({{ data: {{ text: req.json.text }} }})
  return "sent"
}})

export const waits = action(async (note) => {{
  const done = await event("done", {{ expires: "1d" }})
  state.done = {{ text: note.text, how: done.how }}
}})

route.get("/done/:token", () => "done", {{ resumes: "done" }})

// The flow's own text is the owner's too: kept in the deployments table and the store's units.
route.get("/about", () => "{canary}")
"#
    );
    // And one removed: its records kept as an export (deploy.rs keep_records).
    let gone = format!(
        r#"import {{ flow, route }} from "holon"
import state from "state"

flow("gone", {{ deployment: {{ port: {gone_port} }} }})

route.post("/keep", (req) => {{
  state.text = req.json.text
  return "kept"
}})
"#
    );
    // And one keeping few runs, with none left waiting (a waiting run holds its log's runs after
    // it): what its cut-backs let go of goes to the backup, batched, then archived.
    let rolled_port = free_port();
    let rolled = format!(
        r#"import {{ flow, route }} from "holon"
import state from "state"

flow("rolled", {{ deployment: {{ port: {rolled_port}, keep: {{ runs: 20 }} }} }})

route.post("/keep", (req) => {{
  state.text = req.json.text
  return "kept"
}})
"#
    );
    for (name, text) in [("kept", &kept), ("gone", &gone), ("rolled", &rolled)] {
        let file = outside.join(format!("{name}.holon.ts"));
        std::fs::write(&file, text).unwrap();
        server.holon(&["deploy", &file.display().to_string(), "--approve"]);
    }
    let body = format!(r#"{{"text":"{canary}"}}"#);
    until("kept answers", 60, || status(&post(kept_port, "/bump", &body)) == 200);
    until("gone answers", 60, || status(&post(gone_port, "/keep", &body)) == 200);
    until("rolled answers", 60, || status(&post(rolled_port, "/keep", &body)) == 200);
    for _ in 0..100 {
        assert_eq!(status(&post(rolled_port, "/keep", &body)), 200);
    }
    let answered = post(kept_port, "/note", &body);
    assert_eq!(status(&answered), 200, "{answered}");
    let resume = answered.rsplit("\r\n\r\n").next().unwrap().trim_matches('"').to_string();
    assert_eq!(status(&post(kept_port, "/note", &body)), 200, "a run left waiting");
    assert_eq!(status(&get(kept_port, &resume)), 200, "the first run resumed at {resume}");
    let read = post(kept_port, "/read", &body);
    assert!(status(&read) == 200 && read.contains(&canary), "the file read: {read}");
    assert_eq!(status(&post(kept_port, "/send", &body)), 200);
    // One mail refused for good by the mail server, one to a recipient the binding doesn't allow:
    // each given up, and said on the console.
    let given_up = || String::from_utf8_lossy(&console()).matches("gave up a mail").count();
    until("two mails given up, said", 60, || given_up() == 2);
    for _ in 0..300 {
        assert_eq!(status(&post(kept_port, "/bump", &body)), 200);
    }
    server.holon(&["stop", "gone"]);
    server.holon(&["remove", "gone", "--yes"]);

    // The store's values aged past what a sweep spares, so the server's own sweep (each minute)
    // packs the ones still named.
    let values = home.join("data").join("store").join("values");
    let old = SystemTime::now() - Duration::from_secs(3 * 60 * 60);
    for f in std::fs::read_dir(&values).unwrap().flatten().filter(|e| e.path().is_file()) {
        std::fs::File::options().write(true).open(f.path()).and_then(|f| f.set_modified(old)).unwrap();
    }
    let has = |dir: &Path, pred: &dyn Fn(&str) -> bool| {
        let mut all = Vec::new();
        files_under(dir, &mut all);
        all.iter().any(|f| pred(&f.to_string_lossy().replace('\\', "/")))
    };
    until("a pack written", 150, || has(&values, &|f| f.ends_with(".pack")));
    until("a backup archive made", 60, || has(&backup, &|f| f.ends_with(".json.gz")));
    // The control: every kind of file this means to look at, each looked for until it is there,
    // not slept for, and again once the server has stopped. Some are written on their own time:
    // console lines about once a second on a thread of their own (logs.rs), a sealed segment once
    // a cut seals the older runs (recorder.rs).
    let kinds: [Kind; 16] = [
        ("the run log", |f| f.ends_with("deployments.logs/kept.jsonl")),
        ("a sealed segment", |f| f.contains("deployments.logs/kept.sealed/") && f.ends_with(".jsonl.gz")),
        ("console lines", |f| f.ends_with("deployments.logs/kept.console.jsonl")),
        ("events", |f| f.ends_with("deployments.logs/kept.events.jsonl")),
        ("the deployments", |f| f.ends_with("data/deployments.json")),
        ("the activity", |f| f.ends_with("data/deployments.activity.jsonl")),
        ("the state head", |f| f.ends_with("deployments.state/kept")),
        ("the store's units", |f| f.contains("data/store/") && !f.contains("/values/") && !f.contains("/blobs/")),
        ("the store's values", |f| f.contains("data/store/values/") && !f.ends_with(".pack")),
        ("a pack", |f| f.contains("data/store/values/packs/") && f.ends_with(".pack")),
        ("a file's text kept", |f| f.contains("data/store/blobs/chunks/")),
        ("mail on its way", |f| f.contains("/mail-spool/")),
        ("a queue message on its way", |f| f.contains("/queue-spool/")),
        ("a removed deployment's records", |f| f.contains("deployments.logs/removed/gone-runs-")),
        ("a backup's archive", |f| f.contains("/backup/") && f.contains("/holon-archive-") && f.ends_with(".json.gz")),
        ("the policy", |f| f.ends_with("holon.toml")),
    ];
    let listed = || {
        let mut files = Vec::new();
        files_under(&home, &mut files);
        files_under(&backup, &mut files);
        files
    };
    let missing = |files: &[PathBuf]| -> Vec<&str> {
        let seen: Vec<String> = files.iter().map(|f| f.to_string_lossy().replace('\\', "/")).collect();
        kinds.iter().filter(|(_, is)| !seen.iter().any(|f| is(f))).map(|(what, _)| *what).collect()
    };
    let by = Instant::now() + EVENTUALLY;
    while !missing(&listed()).is_empty() {
        assert!(Instant::now() < by, "{:?} not among the files looked at", missing(&listed()));
        std::thread::sleep(Duration::from_millis(200));
    }

    // The control: the canary reached the record, so its absence below means something.
    let export = base.join("export");
    std::fs::create_dir_all(&export).unwrap();
    server.holon(&["export", "kept", "--to", &export.display().to_string()]);
    let mut exported = Vec::new();
    files_under(&export, &mut exported);
    let forms = forms(&canary);
    assert!(exported.iter().any(|f| found_in(&std::fs::read(f).unwrap(), &forms).is_some()), "the export holds the canary: {exported:#?}");
    server.stop();

    // The control again, on what the stopped server left.
    let files = listed();
    let gone = missing(&files);
    assert!(gone.is_empty(), "{gone:?} not among the files looked at: {files:#?}");
    let clear: Vec<String> = files.iter().filter_map(|f| found_in(&std::fs::read(f).unwrap(), &forms).map(|how| format!("{}: {how}", f.display()))).collect();
    assert!(clear.is_empty(), "the canary {canary} in clear, of {} files: {clear:#?}", files.len());
    let said = console();
    assert!(found_in(&said, &forms).is_none(), "the canary {canary} on the server's console: {}", String::from_utf8_lossy(&said));
    // Nor a hash of a state the runs left, which the export carries (`state_after`, in each run's
    // line): the state is small (a counter, the canary), and a plain hash of it lets a guess of it
    // be checked offline.
    let mut hashes = Vec::new();
    for f in exported.iter().filter(|f| f.extension().is_some_and(|e| e == "json")) {
        let text = std::fs::read_to_string(f).unwrap();
        for (at, _) in text.match_indices("state_after") {
            let after = &text[at + "state_after".len()..];
            let from = after.find(|c: char| c.is_ascii_hexdigit()).filter(|n| *n < 8);
            if let Some(hex) = from.map(|n| &after[n..]).and_then(|h| h.get(..64)).filter(|h| h.chars().all(|c| c.is_ascii_hexdigit())) {
                hashes.push(hex.to_ascii_lowercase());
            }
        }
    }
    let hashes: std::collections::HashSet<String> = hashes.into_iter().collect();
    assert!(hashes.len() > 100, "the export's state hashes: {}", hashes.len());
    // Each run of hex digits in a file, each 64 of them in it looked up.
    let hex_hash_in = |bytes: &[u8]| -> Option<String> {
        bytes.split(|b| !b.is_ascii_hexdigit()).filter(|run| run.len() >= 64).find_map(|run| {
            run.windows(64).map(|w| String::from_utf8_lossy(w).to_ascii_lowercase()).find(|w| hashes.contains(w))
        })
    };
    let hashed: Vec<String> = files.iter().filter_map(|f| hex_hash_in(&std::fs::read(f).unwrap()).map(|h| format!("{}: {h}", f.display()))).collect();
    assert!(hashed.is_empty(), "a state's hash in clear: {hashed:#?}");
    no_key_file_is_made_over_any_of(&home.join("data"), &base);
}

/// What a sealed file starts with: whole, in pieces, a sealed line, a run log's line (at_rest.rs).
const SEALED: [&[u8]; 4] = [b"HLA1", b"HLA2", b"a1.", b"r2."];

/// The files of a data folder kept in clear on purpose (§2.5), by their place in it.
const CLEAR: [&str; 5] = ["keys.json", "keys.lock", "holon.toml", "deployments.stopped", "deployments.heads/"];

/// Guards: no key file is made over anything a server left under its keys. Every file of `data`
/// (what the run above left: every kind of file the server writes) is either in clear on purpose
/// (CLEAR) or sealed; and each sealed one, put alone at its place in a new data folder with no
/// `keys.json`, ends a start there with "keys.json is missing", no key file made, and the folder
/// as it was. One file of each folder is tried.
/// Why: a start looked only for some of the server's files before making a new key file; over
/// the others (a flow's logs, a spool) it made one that opens none of them, and went on.
/// If it fails: a kind of file the server keeps under a key sits where a start doesn't look
/// before it makes a key file. Add its place to `persist::Files::sealed` (a name beside the list
/// of flows goes in `persist::BESIDE_DEPLOYMENTS`); or, if it is in clear on purpose, to CLEAR.
fn no_key_file_is_made_over_any_of(data: &Path, base: &Path) {
    let mut left = Vec::new();
    files_under(data, &mut left);
    let place = |f: &Path| f.strip_prefix(data).unwrap().to_string_lossy().replace('\\', "/");
    let mut alone_of: std::collections::BTreeMap<PathBuf, PathBuf> = std::collections::BTreeMap::new();
    let mut unknown = Vec::new();
    for file in &left {
        let (at, bytes) = (place(file), std::fs::read(file).unwrap());
        if CLEAR.iter().any(|clear| at == *clear || (clear.ends_with('/') && at.starts_with(clear))) || bytes.is_empty() {
            continue;
        }
        // A pack is many values, each sealed, behind a header of its own (holon-host's packs.rs).
        match at.ends_with(".pack") || SEALED.iter().any(|magic| bytes.starts_with(magic)) {
            true => drop(alone_of.entry(file.parent().unwrap().to_path_buf()).or_insert_with(|| file.clone())),
            false => unknown.push(at),
        }
    }
    assert!(unknown.is_empty(), "neither sealed nor in clear on purpose: {unknown:#?}");
    assert!(alone_of.len() >= 12, "too few kinds of file to mean anything: {alone_of:#?}");
    let listing = |dir: &Path| {
        let mut all = Vec::new();
        files_under(dir, &mut all);
        all.sort();
        all.into_iter().map(|f| (f.clone(), std::fs::read(&f).unwrap_or_default())).collect::<Vec<_>>()
    };
    let mut made = Vec::new();
    for file in alone_of.values() {
        let at = place(file);
        let home = base.join("alone");
        let _ = std::fs::remove_dir_all(&home);
        let to = home.join("data").join(&at);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(file, &to).unwrap();
        let was = listing(&home);
        let said = base.join("alone.err");
        let mut child = serve(&home, &format!("file:{}", base.join("alone-root.key").display()), free_port(), Stdio::from(std::fs::File::create(&said).unwrap()));
        // A start that is refused ends at once; one that isn't goes on serving.
        let by = Instant::now() + EVENTUALLY;
        while child.try_wait().unwrap().is_none() && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(50));
        }
        let ended = child.try_wait().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let said = std::fs::read_to_string(&said).unwrap_or_default();
        let refused = ended.is_some_and(|status| !status.success()) && said.contains("keys.json is missing");
        if !refused || home.join("data").join("keys.json").exists() || listing(&home) != was {
            made.push(format!("{at}: {}", said.lines().last().unwrap_or("(it said nothing)")));
        }
    }
    assert!(made.is_empty(), "a start with no key file, on a folder holding only this, wasn't refused with the folder left as it was: {made:#?}");
}

/// `holon serve` on `home`, its root where `root` says (`file:…`), at `port`.
fn serve(home: &Path, root: &str, port: u16, stderr: Stdio) -> Child {
    Command::new(HOLON)
        .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", root])
        .env("HOLON_HOME", home)
        .env_remove("HOLON_DATA")
        .env_remove("HOLON_RUN_DIR")
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .expect("holon serve starts")
}

/// `holon <args>` with no server named (the offline commands): whether it went, and what it said.
fn offline(home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(HOLON).args(args).env("HOLON_HOME", home).env_remove("HOLON_DATA").env_remove("HOLON_RUN_DIR").output().expect("holon runs");
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// A stand-in for Vault and for the heads' witness: answers every request with a Vault field, and
/// counts the requests it got.
fn counting_http() -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = std::sync::Arc::clone(&asked);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            // not a bound: past it the stand-in answers what it has read
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let body = r#"{"data":{"data":{"signing":"whsec_from_the_vault_stand_in"}}}"#;
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Write);
            while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
        }
    });
    (port, asked)
}

/// `from` copied to `to`, every folder and file.
fn copied(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (path, there) = (entry.path(), to.join(entry.file_name()));
        if path.is_dir() {
            copied(&path, &there);
        } else {
            std::fs::copy(&path, &there).unwrap();
        }
    }
}

/// Every folder and file under `dir`, each file with what it holds (a folder with none).
fn tree(dir: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = std::collections::BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return found };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.insert(path.clone(), None);
            found.extend(tree(&path));
        } else {
            // One that can't be read (a lock's file, held) is still one that is there.
            found.insert(path.clone(), Some(std::fs::read(&path).unwrap_or_default()));
        }
    }
    found
}

/// Each way `serve` (main.rs) ends a start between the store's opening and the journal's
/// write-back, by a word of its line, with the rows of `a_refused_start_changes_nothing_and_asks_no_one`
/// that meet it on a folder a crash left. A way with no row says where it is held instead.
const AFTER_THE_STORE_OPENS: &[(&str, &[&str])] = &[
    // The store's own refusal: its journal (holon-host's journal.rs), and its rows there.
    ("could not open store at", &["the key file older than the store's journal, after a crash"]),
    ("--flow-cache", &["a flow cache that isn't a size, after a crash"]),
    ("--value-cache", &["a value cache that isn't a size, after a crash"]),
    ("--max-memory", &["a memory cap that isn't a size, after a crash"]),
    (
        "persist::opened(",
        &[
            "the key file older than a secret kept here",
            "another copy's key file, a secret kept here not opening with it",
            "a secret kept here, its key lacking",
            "a record of a secret removed while running, its key lacking",
            "secrets kept here under another copy's keys",
            "a record of a secret removed while running, under another copy's keys",
        ],
    ),
    // A root another start kept meanwhile: no start from outside can be made to meet it; held by
    // at_rest.rs's own row (a second settle refused), which writes nothing either.
    ("Unsettled::Refused", &[]),
];

/// The ways `serve` ends a start between `FileStore::open` and the journal's `write_back()` (a
/// refusal, an exit, a panic), each with its rows from [`AFTER_THE_STORE_OPENS`]: a way found that
/// isn't listed, or one listed that isn't found, fails.
fn after_the_store_opens(main: &str) -> Vec<(&'static str, &'static [&'static str])> {
    let from = main.find("FileStore::open(&store_arg").expect("serve opens the store");
    let to = from + main[from..].find(".write_back()").expect("serve writes the journal back");
    let lines: Vec<&str> = main[from..to].lines().collect();
    let mut found = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !(line.contains("refuse_to_start(") || line.contains("process::exit(") || line.contains("panic!(")) {
            continue;
        }
        // The line, and the one before it (what an exit says is printed just before it).
        let said = format!("{} {line}", lines[i.saturating_sub(1)]);
        match AFTER_THE_STORE_OPENS.iter().find(|(word, _)| said.contains(word)) {
            Some(listed) => found.push(*listed),
            None => panic!("a way a start ends after the store opens, with no row on a folder a crash left: {}", line.trim()),
        }
    }
    for listed in AFTER_THE_STORE_OPENS {
        assert!(found.iter().any(|f| f.0 == listed.0), "{:?} is listed, but serve no longer ends a start so", listed.0);
    }
    found
}

/// Guards, against the real server: a start that is refused has changed nothing and asked no
/// one. Every folder the start was given (its home with the data folder, the storage folder's
/// place, the root key's folder, the backup folder) holds the same folders and files with the
/// same bytes after it, and nothing new; and neither Vault nor the heads' witness got a request.
/// One row per refusal: the key file older than what it must open (the server's files, and a
/// value kept in the secrets file under the secrets' newer key), the key file gone, a storage
/// folder that isn't there, a root key kept in the data folder, a folder another server holds,
/// and a policy file that doesn't parse in a folder no server ran on (no key file made). Each
/// with a secret whose value changed where it is kept (the environment), a secret kept in Vault,
/// and `--export-heads` set; and with what the key file's opening and the heads' sender would
/// write at once: the root key's list of key files without this one, a key file holding a root
/// rotation cut short, and a queue of heads past its bound.
/// From its second row, the folder is as a crash left it: the store's journal holding a run's
/// values, one of them cut short in its own file (the owner, 2026-12-11: the journal is written
/// back only once nothing can refuse the start). Every way `serve` ends a start between the
/// store's opening and that write-back is met so ([`AFTER_THE_STORE_OPENS`], checked against
/// main.rs), and leaves both as they were; the host key's refusal, past the line, has written the
/// journal back and says so; a write-back the disk refuses ends the start as a late write does;
/// and the last start's flow goes on from the crash's run, its cut value read from the journal.
/// A row for a secret kept here that doesn't open with a key the key file has (another copy of
/// the folder's key file, its secrets' key rotated apart), and the way out it names: that secret
/// removed with the server stopped, after which the start works and the other secrets are kept.
/// Two more rows: a start refused after the list of flows loaded, by a host key that can't be
/// written (a flow's log holding what a crashed cut left aside, and the last stop's mark, as
/// they were); and a folder no server ran on, refused after its keys were opened (no key file,
/// root key or list made). And a folder a crash left whose lazy flow's log holds runs whose
/// state isn't on disk, refused past the flows' load: what the start says of those runs (on the
/// flow's timeline) waits until nothing can refuse it, so its timeline is as it was too.
/// The known exceptions, not shown here: a folder that had no `keys.lock` gets one, empty (the
/// lock is taken before the key file is opened; every folder a server ran on has it), and a
/// data folder that isn't there is made, empty. And a start that can't write what it must once
/// the reading is done (the storage folder, the key file, the host key, in that order) stops
/// with what it wrote before the write that failed.
/// Why: the refusals say "nothing was started and nothing was changed", while steps before or
/// inside the reading wrote and sent: a secret's new value had its salt written to the secrets
/// file, Vault was asked, the storage folder was made, the heads' sender started.
/// If it fails: something a start does before `persist::opened` returns writes, creates or
/// sends. It waits until after, where `main` does the rest (the row's name and the file say
/// which).
#[test]
fn a_refused_start_changes_nothing_and_asks_no_one() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-refused-{}-{stamp}", std::process::id()));
    let said_at = std::env::temp_dir().join(format!("holon-refused-{}-{stamp}.err", std::process::id()));
    let (home, backup, texts, roots) = (base.join("home"), base.join("backup"), base.join("texts"), base.join("roots"));
    for d in [&home, &backup, &texts, &roots] {
        std::fs::create_dir_all(d).unwrap();
    }
    let data = home.join("data");
    let root = format!("file:{}", roots.join("root.key").display());
    let (stand_in, asked) = counting_http();
    let witness = format!("http://127.0.0.1:{stand_in}/heads");
    // `holon serve` on `home` with `more` arguments, the secret's value in the environment `pay`.
    let start = |home: &Path, root: &str, more: &[&str], pay: &str, port: u16, stderr: Stdio| {
        Command::new(HOLON)
            .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", root, "--export-heads", &witness])
            .args(more)
            .env("HOLON_HOME", home)
            .env("HOLON_SECRET_PAY", pay)
            .env("VAULT_ADDR", format!("http://127.0.0.1:{stand_in}"))
            .env("VAULT_TOKEN", "t0ken-of-the-stand-in")
            .env_remove("HOLON_DATA")
            .env_remove("HOLON_RUN_DIR")
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .expect("holon serve starts")
    };
    let port = free_port();
    let child = start(&home, &root, &[], "the-first-value-of-pay", port, Stdio::from(std::fs::File::create(&said_at).unwrap()));
    let mut server = Server { child, dirs: vec![base.clone()], port, home: home.clone() };
    answering(&mut server.child, port, &said_at);
    server.holon(&["policy", "--backup", &backup.display().to_string()]);
    let flow_port = free_port();
    let file = texts.join("pay.holon.ts");
    std::fs::write(&file, format!("import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"pay\", {{ deployment: {{ port: {flow_port} }} }})\n\nroute.post(\"/bump\", () => {{\n  state.n = (state.n ?? 0) + 1\n  return state.n\n}})\n")).unwrap();
    server.holon(&["deploy", &file.display().to_string(), "--approve"]);
    server.holon(&["secret", "set", "pay", "api", "--from", "env:HOLON_SECRET_PAY"]);
    server.holon(&["secret", "set", "pay", "signing", "--from", "vault:secret/pay#signing"]);
    until("pay answers", 60, || status(&post(flow_port, "/bump", "{}")) == 200);
    for _ in 0..5 {
        assert_eq!(status(&post(flow_port, "/bump", "{}")), 200);
    }
    // A flow with a lazy handler, and its state head as its first run left it: put back after the
    // stop, its log holds runs whose state isn't on disk, as a crash in a lazy run's last second
    // leaves it, and the start that loads it names them (holon's persist.rs, `judge_lines`).
    let notes_port = free_port();
    let notes = texts.join("notes.holon.ts");
    std::fs::write(&notes, format!("import {{ flow, route }} from \"holon\"\nimport state from \"state\"\n\nflow(\"notes\", {{ deployment: {{ port: {notes_port} }} }})\n\nroute.post(\n  \"/note\",\n  () => {{\n    state.n = (state.n ?? 0) + 1\n    return state.n\n  }},\n  {{ log: \"lazy\" }},\n)\n")).unwrap();
    server.holon(&["deploy", &notes.display().to_string(), "--approve"]);
    until("notes answers", 60, || status(&post(notes_port, "/note", "{}")) == 200);
    let notes_head = data.join("deployments.state").join("notes");
    // A lazy run's head is written within a second.
    std::thread::sleep(Duration::from_secs(3));
    let notes_head_was = std::fs::read(&notes_head).expect("the lazy run's head is written");
    for _ in 0..2 {
        assert_eq!(status(&post(notes_port, "/note", "{}")), 200);
    }
    until("the lazy runs' head is written", 30, || std::fs::read(&notes_head).is_ok_and(|now| now != notes_head_was));
    // The key file as it is now, then the server's key rotated and the accounts written again
    // under the new one: the older key file can't open them.
    let older = std::fs::read(data.join("keys.json")).unwrap();
    server.holon(&["key", "rotate", "server"]);
    server.holon(&["people", "add", "robot", "--agent"]);
    // Then the secrets' key rotated, and a secret kept here set under the new one: the key file
    // from before that has every key but its.
    let before_secrets = std::fs::read(data.join("keys.json")).unwrap();
    server.holon(&["key", "rotate", "secrets"]);
    // And one of the server's own, which the way out removes with another command (`unbind`).
    for (what, value) in [(["set", "pay", "token"].as_slice(), "a-value-kept-here"), (&["set", "pay", "token2"], "a-value-removed-later"), (&["bind", "relay"], "a-value-of-the-servers")] {
        let mut set = Command::new(HOLON)
            .arg("secret")
            .args(what)
            .args(["--server", &port.to_string()])
            .env("HOLON_HOME", &home)
            .env_remove("HOLON_DATA")
            .env_remove("HOLON_RUN_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        set.stdin.take().unwrap().write_all(value.as_bytes()).unwrap();
        assert!(set.wait().unwrap().success(), "a secret kept here is set");
    }
    // One removed while the server runs: the record kept for checking runs against its value
    // stays, sealed under the newer key too.
    server.holon(&["secret", "remove", "pay", "token2"]);
    // What a crash leaves in the store's journal (holon-host's journal.rs): the segment being
    // written as a run's commit left it, taken before the server's two-second settle closes and
    // removes it (tried again until one is taken whole), and the values that run put.
    let values = data.join("store").join("values");
    let journal = values.join("journal");
    let files_of = |dir: &Path| -> std::collections::BTreeSet<PathBuf> { std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect() };
    let (left, bumped, put) = loop {
        let before = files_of(&values);
        let answer = post(flow_port, "/bump", "{}");
        let taken: Vec<(PathBuf, Vec<u8>)> = files_of(&journal).into_iter().filter_map(|p| std::fs::read(&p).ok().map(|b| (p, b))).filter(|(_, b)| b.len() > 8).collect();
        let put: Vec<PathBuf> = files_of(&values).difference(&before).cloned().collect();
        if !taken.is_empty() && !put.is_empty() {
            let n: u64 = answer.rsplit("\r\n\r\n").next().unwrap().trim().parse().unwrap_or_else(|_| panic!("a count: {answer}"));
            break (taken, n, put);
        }
    };
    server.stop();
    // As a clean stop leaves it (on Windows a stop here is a kill): no journal, until a row puts
    // the crash's back.
    for segment in files_of(&journal) {
        std::fs::remove_file(segment).unwrap();
    }
    let right = std::fs::read(data.join("keys.json")).unwrap();
    assert_ne!(older, right, "the key file changed with the rotation");
    // A copy of the folder from before the secrets' rotation (its secrets file left out), run
    // and its secrets' key rotated there: its key file has a version 2 of that key too, another
    // one, so the secret kept here under this folder's version 2 doesn't open with it.
    let copy = base.join("copy");
    copied(&data, &copy.join("data"));
    std::fs::write(copy.join("data").join("keys.json"), &before_secrets).unwrap();
    for f in ["secrets.json", "secrets.audit.jsonl"] {
        let _ = std::fs::remove_file(copy.join("data").join(f));
    }
    {
        let port = free_port();
        let child = serve(&copy, &root, port, Stdio::from(std::fs::File::create(&said_at).unwrap()));
        let mut other = Server { child, dirs: vec![], port, home: copy.clone() };
        answering(&mut other.child, port, &said_at);
        other.holon(&["key", "rotate", "secrets"]);
        other.stop();
    }
    let another_copys = std::fs::read(copy.join("data").join("keys.json")).unwrap();
    // What the key file's opening would write, held until nothing can refuse the start: the list
    // of key files kept beside the root key, made again where this one isn't on it; and a root
    // rotation cut short (staged under a root never kept), undone as the key file opens.
    let listed = roots.join("root.key.keyrings");
    assert!(listed.exists(), "the first start listed its key file beside the root key");
    let list_was = std::fs::read(&listed).unwrap();
    std::fs::remove_file(&listed).unwrap();
    let staged = |bytes: &[u8]| {
        let mut file: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        file["next"] = serde_json::json!({ "root_check": "a-root-never-kept", "scopes": {} });
        serde_json::to_vec(&file).unwrap()
    };
    let right_whole = right.clone();
    let before_secrets_whole = before_secrets.clone();
    let (older, right, before_secrets) = (staged(&older), staged(&right), staged(&before_secrets));
    let another_copys_staged = staged(&another_copys);
    // A queue of heads for the witness past its bound: the sender cuts it as it starts, and
    // writes it again.
    let heads = data.join("deployments.heads");
    std::fs::create_dir_all(&heads).unwrap();
    let queue: String = (0..=10_000u64).map(|seq| format!("{}\n", serde_json::json!({ "deployment": "pay", "kind": "run", "seq": seq, "head": format!("{seq:064x}"), "at_ms": 1 }))).collect();
    std::fs::write(heads.join("pending.jsonl"), queue).unwrap();

    // A start that must be refused: how it ended, what it said, and whether anything changed.
    let mut wrong = Vec::new();
    let mut past_the_line: Vec<String> = Vec::new();
    let mut after_a_crash = std::collections::BTreeSet::new();
    let mut refused = |row: &str, home: &Path, root: &str, more: &[&str], says: &str, watched: &[&Path]| {
        if std::fs::read_dir(home.join("data").join("store").join("values").join("journal")).is_ok_and(|mut d| d.next().is_some()) {
            after_a_crash.insert(row.to_string());
        }
        let was: Vec<_> = watched.iter().map(|d| tree(d)).collect();
        asked.store(0, std::sync::atomic::Ordering::SeqCst);
        let mut child = start(home, root, more, "the-second-value-of-pay", free_port(), Stdio::from(std::fs::File::create(&said_at).unwrap()));
        // A start that is refused ends at once; one that isn't goes on serving.
        let by = Instant::now() + EVENTUALLY;
        while child.try_wait().unwrap().is_none() && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(50));
        }
        let ended = child.try_wait().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let said = std::fs::read_to_string(&said_at).unwrap_or_default();
        if ended.is_none_or(|status| status.success()) || !said.contains(says) {
            wrong.push(format!("{row}: not refused with {says:?}: {said}"));
        }
        for (dir, was) in watched.iter().zip(was) {
            let now = tree(dir);
            let new: Vec<String> = now.keys().filter(|p| !was.contains_key(*p)).map(|p| p.display().to_string()).collect();
            let gone: Vec<String> = was.keys().filter(|p| !now.contains_key(*p)).map(|p| p.display().to_string()).collect();
            let changed: Vec<String> = was.iter().filter(|(p, held)| now.get(*p).is_some_and(|n| n != *held)).map(|(p, _)| p.display().to_string()).collect();
            if !(new.is_empty() && gone.is_empty() && changed.is_empty()) {
                wrong.push(format!("{row}: the start changed what it was given: new {new:?}, gone {gone:?}, rewritten {changed:?}"));
            }
        }
        let requests = asked.load(std::sync::atomic::Ordering::SeqCst);
        if requests != 0 {
            wrong.push(format!("{row}: Vault or the witness got {requests} request(s)"));
        }
    };
    let keys = data.join("keys.json");
    std::fs::write(&keys, &older).unwrap();
    refused("the key file older than the server's files", &home, &root, &[], "The server did not start: it was started with the wrong key file", &[&base]);
    // From here the folder is as a crash left it: the journal holding a run's values, one of
    // them cut short in its own file. Each refusal leaves both as they are (the owner,
    // 2026-12-11: a start writes the journal back only once nothing can refuse it).
    let crashed = || {
        std::fs::create_dir_all(&journal).unwrap();
        for (segment, bytes) in &left {
            std::fs::write(segment, bytes).unwrap();
        }
        let whole = std::fs::read(&put[0]).unwrap();
        std::fs::write(&put[0], &whole[..whole.len() / 2]).unwrap();
        whole
    };
    let cut_whole = crashed();
    refused("the key file older than the store's journal, after a crash", &home, &root, &[], "can't be read with this key file", &[&base]);
    std::fs::write(&keys, &before_secrets).unwrap();
    refused("the key file older than a secret kept here", &home, &root, &[], "What doesn't open:\n  - the secret \"relay\" of the server: its value is under a key this key file doesn't have\n  - the secret \"token\" of the flow \"pay\": its value is under a key this key file doesn't have\n  - the secret \"token2\" of the flow \"pay\": a record kept for checking runs against it is under a key this key file doesn't have", &[&base]);
    std::fs::write(&keys, &another_copys_staged).unwrap();
    refused("another copy's key file, a secret kept here not opening with it", &home, &root, &[], "What doesn't open:\n  - the secret \"relay\" of the server: its value doesn't open with it: it was changed, or sealed by another copy of this folder's keys\n  - the secret \"token\" of the flow \"pay\": its value doesn't open with it: it was changed, or sealed by another copy of this folder's keys\n  - the secret \"token2\" of the flow \"pay\": a record kept for checking runs against it doesn't open with it: it was changed, or sealed by another copy of this folder's keys", &[&base]);
    std::fs::remove_file(&keys).unwrap();
    refused("the key file gone", &home, &root, &[], "keys.json is missing", &[&base]);
    std::fs::write(&keys, &right).unwrap();
    let nowhere = base.join("nowhere").join("store");
    refused("a storage folder that isn't there", &home, &root, &["--store", &nowhere.display().to_string()], "The server did not start: it was started in the wrong storage folder", &[&base]);
    refused("a flow cache that isn't a size, after a crash", &home, &root, &["--flow-cache", "lots"], "--flow-cache", &[&base]);
    refused("a value cache that isn't a size, after a crash", &home, &root, &["--value-cache", "lots"], "--value-cache", &[&base]);
    refused("a memory cap that isn't a size, after a crash", &home, &root, &["--max-memory", "lots"], "--max-memory", &[&base]);
    let inside = format!("file:{}", data.join("root.key").display());
    refused("a root key in the data folder", &home, &inside, &[], "--root-key", &[&base]);
    {
        let lock = std::fs::File::options().read(true).write(true).open(data.join("keys.lock")).unwrap();
        lock.try_lock().expect("the folder's lock is free once its server stopped");
        refused("a folder another server holds", &home, &root, &[], "a server is running", &[&base]);
    }
    // Refused after the list of flows loaded, by one of the writes a start then makes: the host
    // key, there being none where it is to be kept, can't be written. A flow's log, opened as the
    // list loads, holds what a cut that crashed left aside, and the last stop left its mark:
    // both as they were. The key file and the list beside the root as a start found them, so
    // the writes before the host key's have nothing to write (what they wrote would be the
    // stated exception: a start that can't write stops with what it wrote before).
    std::fs::write(&keys, &right_whole).unwrap();
    std::fs::write(&listed, &list_was).unwrap();
    let aside = data.join("deployments.logs").join("pay.sealed").join("00000000000000000000-00000000000000000000.jsonl.gz.cut-1-1");
    std::fs::create_dir_all(aside.parent().unwrap()).unwrap();
    std::fs::write(&aside, "left aside").unwrap();
    std::fs::write(data.join("deployments.stopped"), "stopped with every run's line on disk\n").unwrap();
    let blocked = base.join("not-a-folder");
    std::fs::write(&blocked, "a file where a folder would be").unwrap();
    let host_key = blocked.join("host.key").display().to_string();
    // Past the line: the journal is written back first, and the refusal says so among what it
    // wrote. Watched apart from the store's values, which the write-back changes: the cut value
    // written whole, the journal emptied.
    let was: std::collections::BTreeMap<_, _> = tree(&base).into_iter().filter(|(p, _)| !p.starts_with(&values)).collect();
    refused("the host key can't be written, after the flows loaded", &home, &root, &["--host-key", &host_key], "couldn't write the host key at", &[]);
    let now: std::collections::BTreeMap<_, _> = tree(&base).into_iter().filter(|(p, _)| !p.starts_with(&values)).collect();
    if now != was {
        past_the_line.push("the host key row: the start changed more than the store's values".to_string());
    }
    let said = std::fs::read_to_string(&said_at).unwrap_or_default();
    if !said.contains("Already written, and used by the next start: recently saved data moved from the journal into its own files in the storage folder") {
        past_the_line.push(format!("the host key row: the write-back isn't said among what it wrote: {said}"));
    }
    if files_of(&journal).iter().any(|p| left.iter().any(|(l, _)| l == p)) || std::fs::read(&put[0]).unwrap() != cut_whole {
        past_the_line.push("the host key row: past the line, the journal wasn't written back".into());
    }
    // A folder as a crash left it (no mark of a clean stop), its journal empty, whose lazy flow's
    // log holds runs the start names lost: refused past the flows' load, by the host key, it
    // changed nothing, its timeline included. What a start says of the runs it names waits, with
    // the rest of what it writes of the flows, until nothing can refuse it (`made_ready`).
    std::fs::remove_file(data.join("deployments.stopped")).unwrap();
    std::fs::write(&notes_head, &notes_head_was).unwrap();
    refused("a lazy flow's log naming runs a crash lost, refused past the flows' load", &home, &root, &["--host-key", &host_key], "couldn't write the host key at", &[&base]);
    let said = std::fs::read_to_string(&said_at).unwrap_or_default();
    if !said.contains("\"notes\": 2 run line(s) committed a state that isn't on disk") {
        past_the_line.push(format!("the lazy flow's row: the start didn't name the two lazy runs lost: {said}"));
    }
    crashed();
    // The write-back itself can't write (a folder where the cut value's file is): the start ends
    // as a start that can't write does, and what it wrote before is said (nothing).
    std::fs::remove_file(&put[0]).unwrap();
    std::fs::create_dir(&put[0]).unwrap();
    refused("the journal can't be written back", &home, &root, &[], "couldn't move recently saved data from the journal into its own files in the storage folder", &[&base]);
    eprintln!("the journal can't be written back, as said:\n{}", std::fs::read_to_string(&said_at).unwrap_or_default());
    std::fs::remove_dir(&put[0]).unwrap();
    std::fs::write(&put[0], &cut_whole[..cut_whole.len() / 2]).unwrap();
    // A folder no server ran on, its policy file not one: refused before a key file is made.
    let (new_home, new_roots) = (base.join("new-home"), base.join("new-roots"));
    std::fs::create_dir_all(new_home.join("data")).unwrap();
    std::fs::create_dir_all(&new_roots).unwrap();
    std::fs::write(new_home.join("data").join("holon.toml"), "this is = not [a policy\n").unwrap();
    refused("a policy file that doesn't parse, in a new folder", &new_home, &format!("file:{}", new_roots.join("root.key").display()), &[], "holon.toml", &[&base]);
    // A folder no server ran on, refused after its keys were opened (its env file a folder,
    // which can't be read): no key file, no root key, no list beside it.
    std::fs::remove_file(new_home.join("data").join("holon.toml")).unwrap();
    // Its lock file there already, as in every folder a server ran on: one made in a folder that
    // had none is the known exception above.
    std::fs::write(new_home.join("data").join("keys.lock"), "").unwrap();
    let env_file = base.join("an-env-folder");
    std::fs::create_dir_all(&env_file).unwrap();
    refused("an env file that can't be read, in a new folder", &new_home, &format!("file:{}", new_roots.join("root.key").display()), &["--dotenv", &env_file.display().to_string()], "could not read", &[&base]);

    // The way out a refusal for secrets names: what of each doesn't open removed with the server
    // stopped, one at a time, the refusal naming those left, until the start works. With the key
    // file from before the secrets' key was rotated, on a copy of the folder: the secret's value
    // under a key it lacks, and the record of the one removed while the server ran.
    let lacking = base.join("lacking");
    copied(&home, &lacking);
    let lacking_data = lacking.join("data");
    std::fs::write(lacking_data.join("keys.json"), &before_secrets_whole).unwrap();
    std::fs::write(&listed, &list_was).unwrap();
    // The command the last refusal printed after `which`, run as printed: its root isn't where
    // one is looked for by default, so a command that left out --root-key, or spelled or quoted
    // an option wrongly, fails.
    let printed = |home: &Path, which: &str, says: &str| {
        let refusal = std::fs::read_to_string(&said_at).unwrap();
        let from = refusal.find(which).unwrap_or_else(|| panic!("{which:?} in {refusal}")) + which.len();
        let rest = &refusal[from..];
        let command = &rest[..[". A secret whose", ". For "].iter().filter_map(|end| rest.find(end)).min().unwrap_or_else(|| panic!("the command's end in {rest}"))];
        let (mut words, mut word, mut quoted) = (Vec::new(), String::new(), false);
        for c in command.chars() {
            match c {
                '"' => quoted = !quoted,
                ' ' if !quoted => words.push(std::mem::take(&mut word)),
                c => word.push(c),
            }
        }
        words.push(word);
        assert_eq!(words[0], "holon", "{command}");
        assert!(words.iter().any(|w| w == "--root-key"), "the root's place named: {command}");
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        let (went, said) = offline(home, &args);
        // What went and what is kept, as it prints them (secretcmd.rs holds every form), and
        // that the secrets' change history notes it.
        let said = said.replace("\r\n", "\n");
        assert!(went && said.contains(says) && said.ends_with("\nThis is noted in the secrets' change history.\n"), "{command}: {said}");
        for value in ["a-value-kept-here", "a-value-removed-later", "a-value-of-the-servers"] {
            assert!(!said.contains(value), "{command}: {said}");
        }
    };
    // A folder that isn't a server's, as a mistyped --data names it: refused, and left as it was.
    let mistyped = base.join("mistyped");
    std::fs::create_dir_all(&mistyped).unwrap();
    let (went, said) = offline(&lacking, &["secret", "remove", "pay", "token", "--data", &mistyped.display().to_string(), "--root-key", &root]);
    let left: Vec<_> = std::fs::read_dir(&mistyped).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(!went && said.contains(&format!("holon secret: {} is not a server's data folder: it has no key file (keys.json). Nothing was changed.", mistyped.display())) && left.is_empty(), "a mistyped --data: {said} {left:?}");
    refused("a secret kept here, its key lacking", &lacking, &root, &[], "remove what can't be opened, one secret at a time, with the server stopped. For the first listed below: holon secret unbind relay --data", &[&base]);
    printed(&lacking, "For the first listed below: ", "Its current value could not be opened, so its only version is removed.");
    printed(&lacking, "For a flow's: ", "Its current value could not be opened, so its only version is removed.");
    refused("a record of a secret removed while running, its key lacking", &lacking, &root, &[], "What doesn't open:\n  - the secret \"token2\" of the flow \"pay\": a record kept for checking runs against it is under a key this key file doesn't have", &[&base]);
    printed(&lacking, "For the first listed below: ", "  1 record kept for checking runs against it.\nThe secret itself was removed before. Every other secret is kept.\n");
    {
        let port = free_port();
        let child = start(&lacking, &root, &[], "the-second-value-of-pay", port, Stdio::from(std::fs::File::create(&said_at).unwrap()));
        let mut then = Server { child, dirs: vec![], port, home: lacking.clone() };
        answering(&mut then.child, port, &said_at);
        let listed_now = then.holon(&["secret", "list", "pay"]);
        assert!(listed_now.contains("api") && listed_now.contains("signing") && !listed_now.contains("token"), "{listed_now}");
        assert!(!then.holon(&["secret", "bound"]).contains("relay"), "the server's own removed");
        then.stop();
    }

    // With another copy's key file: the secret's value doesn't open, then the record of the one
    // removed while the server ran; each removed, the start works, the other secrets kept; and
    // the command is refused while a server runs on the folder.
    std::fs::write(&keys, &another_copys).unwrap();
    let data_arg = data.display().to_string();
    refused("secrets kept here under another copy's keys", &home, &root, &[], "For the first listed below: holon secret unbind relay --data", &[&base]);
    printed(&home, "For the first listed below: ", "Its current value could not be opened, so its only version is removed.");
    printed(&home, "For a flow's: ", "Its current value could not be opened, so its only version is removed.");
    refused("a record of a secret removed while running, under another copy's keys", &home, &root, &[], "What doesn't open:\n  - the secret \"token2\" of the flow \"pay\": a record kept for checking runs against it doesn't open with it: it was changed, or sealed by another copy of this folder's keys", &[&base]);
    printed(&home, "For the first listed below: ", "  1 record kept for checking runs against it.\nThe secret itself was removed before. Every other secret is kept.\n");
    // Every way a start can end between the store's opening and the journal's write-back, as
    // main.rs's serve has them, met above on a folder a crash left.
    for (site, rows) in after_the_store_opens(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("main.rs")).unwrap()) {
        for row in rows {
            if !after_a_crash.contains(*row) {
                wrong.push(format!("{site}: its row {row:?} didn't run on a folder a crash left"));
            }
        }
    }
    wrong.append(&mut past_the_line);
    assert!(wrong.is_empty(), "{wrong:#?}");
    let port = free_port();
    let child = start(&home, &root, &[], "the-second-value-of-pay", port, Stdio::from(std::fs::File::create(&said_at).unwrap()));
    let mut after = Server { child, dirs: vec![], port, home: home.clone() };
    answering(&mut after.child, port, &said_at);
    let listed_now = after.holon(&["secret", "list", "pay"]);
    assert!(listed_now.contains("api") && listed_now.contains("signing") && !listed_now.contains("token"), "{listed_now}");
    // The crash's run kept: its value read whole from the journal as the flows loaded, then
    // written back.
    let answer = post(flow_port, "/bump", "{}");
    assert!(answer.trim_end().ends_with(&(bumped + 1).to_string()), "the count goes on from the crash's run ({bumped}): {answer}");
    assert_eq!(std::fs::read(&put[0]).unwrap(), cut_whole, "the value cut short, written back whole");
    let (went, said) = offline(&home, &["secret", "remove", "pay", "api", "--data", &data_arg, "--root-key", &root]);
    assert!(!went && said.contains("a server is running"), "{said}");
    assert!(after.holon(&["secret", "list", "pay"]).contains("api"), "left as it was");
    after.stop();
    let _ = std::fs::remove_file(&said_at);
}

/// Guards, against the real server: a deployment's data key rotated, its chain still checks
/// across the two versions; its keys forgotten with `holon remove --forget`, its kept records say
/// so, and the old root (rotated in place) opens nothing of the folder; the root rotated with
/// the server stopped, and not while it runs, and in place however `--to` spells the file; the
/// root exported from where the running server reads it; a second server on one folder refuses
/// to start.
/// Why: rotation and forgetting are what an operator does when a key may have leaked or a
/// customer leaves (docs/L4s/at-rest-encryption-L4.md §2.4); each is a few writes to keys.json
/// and the root's place, which the unit tests check one by one, and this one through the commands
/// people run.
/// If it fails: the step it names; a hang at "a second server" means the folder lock is gone.
#[test]
fn keys_are_rotated_and_forgotten_on_the_real_server() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-keys-{}-{stamp}", std::process::id()));
    let (home, texts, export) = (base.join("home"), base.join("texts"), base.join("export"));
    for d in [&home, &texts, &export] {
        std::fs::create_dir_all(d).unwrap();
    }
    let root_file = base.join("root.key");
    let root = format!("file:{}", root_file.display());
    let port = free_port();
    let said = base.join("serve.err");
    let mut server = Server { child: serve(&home, &root, port, std::fs::File::create(&said).unwrap().into()), dirs: vec![base.clone()], port, home: home.clone() };
    answering(&mut server.child, port, &said);
    let shop_port = free_port();
    let file = texts.join("shop.holon.ts");
    std::fs::write(
        &file,
        format!(
            r#"import {{ flow, route }} from "holon"
import state from "state"

flow("shop", {{ deployment: {{ port: {shop_port} }} }})

route.post("/bump", () => {{
  state.n = (state.n ?? 0) + 1
  return state.n
}})
"#
        ),
    )
    .unwrap();
    server.holon(&["deploy", &file.display().to_string(), "--approve"]);
    until("shop answers", 60, || status(&post(shop_port, "/bump", "{}")) == 200);
    for _ in 0..3 {
        assert_eq!(status(&post(shop_port, "/bump", "{}")), 200);
    }

    // A new data key for the deployment: what it writes from now on is sealed under version 2,
    // and its chain checks across both.
    let rotated = server.holon(&["key", "rotate", "d:shop"]);
    assert!(rotated.contains("now version 2"), "{rotated}");
    for _ in 0..3 {
        assert_eq!(status(&post(shop_port, "/bump", "{}")), 200);
    }
    let shown = server.holon(&["key", "status"]);
    assert!(shown.contains("d:shop: version 2") && shown.contains("names: version 1, never rotated") && shown.contains("root.key"), "{shown}");
    // The root exported from where the running server reads it: --server and no --root-key.
    // Looking in the default place instead found nothing for a server given --root-key file:…
    let copy = base.join("root.copy");
    let said = server.holon(&["key", "export", "--to", &format!("file:{}", copy.display())]);
    assert!(said.contains("is copied to"), "{said}");
    assert!(std::fs::read(&copy).unwrap() == std::fs::read(&root_file).unwrap(), "the copy isn't the root the server reads");
    server.holon(&["export", "shop", "--to", &export.display().to_string()]);
    let mut exported = Vec::new();
    files_under(&export, &mut exported);
    let json = exported.iter().find(|f| f.extension().is_some_and(|e| e == "json")).unwrap_or_else(|| panic!("an export: {exported:#?}"));
    let (checks, said) = offline(&home, &["verify", &json.display().to_string()]);
    assert!(checks, "the chain across the rotation checks: {said}");

    // A second server on the same folder refuses to start, rather than write keys.json over this
    // one's; and the root isn't rotated under a running server.
    let mut second = serve(&home, &root, free_port(), Stdio::piped());
    let by = Instant::now() + EVENTUALLY;
    while second.try_wait().unwrap().is_none() {
        if Instant::now() > by {
            let _ = second.kill();
            panic!("a second server on the folder started");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut refused = String::new();
    second.stderr.take().unwrap().read_to_string(&mut refused).unwrap();
    assert!(!second.wait().unwrap().success() && refused.contains("a server is running"), "{refused}");
    let new_root = format!("file:{}", base.join("new.key").display());
    let (went, said) = offline(&home, &["key", "rotate", "--root", "--to", &new_root, "--root-key", &root]);
    assert!(!went && said.contains("a server is running"), "{said}");

    // Removed, its keys forgotten, the root rotated where it is kept.
    let old_root = std::fs::read(&root_file).unwrap();
    server.holon(&["stop", "shop"]);
    let forgot = server.holon(&["remove", "shop", "--yes", "--forget"]);
    assert!(forgot.contains("its keys are forgotten") && forgot.contains("the root key is rotated"), "{forgot}");
    assert_ne!(std::fs::read(&root_file).unwrap(), old_root, "the root rotated in place");
    let shown = server.holon(&["key", "status"]);
    assert!(shown.contains("d:shop: forgotten") && !shown.contains("d:shop: version"), "{shown}");
    server.stop();

    // Its records, kept when it was removed, say they were forgotten.
    let mut files = Vec::new();
    files_under(&home, &mut files);
    let records = files.iter().find(|f| f.to_string_lossy().replace('\\', "/").contains("removed/shop-runs-")).unwrap_or_else(|| panic!("its records: {files:#?}"));
    let (opened, said) = offline(&home, &["verify", &records.display().to_string(), "--root-key", &root]);
    assert!(!opened && said.contains("forgotten"), "{said}");
    // The old root, as a copy of it kept elsewhere would be, opens nothing of the folder now.
    let old_file = base.join("old.key");
    std::fs::write(&old_file, &old_root).unwrap();
    let (went, said) = offline(&home, &["key", "rotate", "--root", "--to", &new_root, "--root-key", &format!("file:{}", old_file.display())]);
    assert!(!went && said.contains("different root key"), "{said}");

    // The root rotated with the server stopped, to a new place, the old one forgotten there: the
    // server starts again under the new root, and keeps what it knew.
    let (went, said) = offline(&home, &["key", "rotate", "--root", "--to", &new_root, "--forget-old", "--root-key", &root]);
    assert!(went && said.contains("the old root key is gone"), "{said}");
    assert!(!root_file.exists(), "the old root removed from its file");
    let port = free_port();
    let said = base.join("serve-again.err");
    let mut again = Server { child: serve(&home, &new_root, port, std::fs::File::create(&said).unwrap().into()), dirs: Vec::new(), port, home: home.clone() };
    answering(&mut again.child, port, &said);
    let shown = again.holon(&["key", "status"]);
    assert!(shown.contains("new.key") && shown.contains("d:shop: forgotten"), "{shown}");
    // A root that can't be read any more (a key file on a mount gone): a new deployment is
    // refused at its deploy, saying so, rather than deployed with every run's line lost; and once
    // the root is back, it deploys.
    let new_file = base.join("new.key");
    let away = base.join("new.key.away");
    std::fs::rename(&new_file, &away).unwrap();
    let late = texts.join("late.holon.ts");
    std::fs::write(&late, format!("import {{ flow, route }} from \"holon\"\n\nflow(\"late\", {{ deployment: {{ port: {} }} }})\n\nroute.get(\"/\", () => \"late\")\n", free_port())).unwrap();
    let at = port.to_string();
    let deploy_late = || offline(&home, &["deploy", &late.display().to_string(), "--approve", "--server", &at]);
    let (went, said) = deploy_late();
    assert!(!went && said.contains("keys couldn't be made"), "{said}");
    std::fs::rename(&away, &new_file).unwrap();
    let (went, said) = deploy_late();
    assert!(went, "{said}");
    again.stop();

    // Rotated in place, --to the key file in use spelled another way (and in another case where
    // the disk ignores it): the new key goes in the file as it is spelled where it is kept, and
    // that is what the server is told to start with.
    let other = texts.join("..").join(if cfg!(windows) { "NEW.KEY" } else { "new.key" });
    let (went, said) = offline(&home, &["key", "rotate", "--root", "--to", &format!("file:{}", other.display()), "--root-key", &new_root]);
    assert!(went && said.contains(&format!("start the server with --root-key {new_root}\n")), "{said}");
    let names: Vec<String> = std::fs::read_dir(&base).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n == "new.key") && !names.iter().any(|n| n == "NEW.KEY"), "{names:?}");
}

/// Guards, against the real server: a deployment's run log that couldn't all be read as the
/// server started (its sealed segments' place a file, not a folder) is an error at the commands
/// that read it all, as at the routes under them (src/tests/unread_readers.rs): `holon runs
/// --last`, `holon export` and `holon restore --to-run … --state --dry-run` each end with a code
/// that isn't 0, say the server's fixed words and no place on its disk, and the export writes no
/// file; `holon host` tells the admin to restart once it reads again. Readable again and
/// restarted, each goes as before.
/// Why: a command that took the server's error as none, or said it and ended with 0, shows a
/// person fewer runs as if they were all, and lets a script go on with an export missing runs
/// (release audit R92).
/// If it fails: the command it names takes a failed answer as empty (`cmdline::json`,
/// `local::admin_call`, verify.rs's `export`), or the route under it answers as if whole again.
#[test]
fn a_run_log_that_cant_all_be_read_is_an_error_at_the_commands() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-unread-{}-{stamp}", std::process::id()));
    let (home, texts, export) = (base.join("home"), base.join("texts"), base.join("export"));
    for d in [&home, &texts, &export] {
        std::fs::create_dir_all(d).unwrap();
    }
    let root = format!("file:{}", base.join("root.key").display());
    let start = |name: &str, dirs: Vec<PathBuf>| {
        let port = free_port();
        let said = base.join(format!("{name}.err"));
        let mut server = Server { child: serve(&home, &root, port, std::fs::File::create(&said).unwrap().into()), dirs, port, home: home.clone() };
        answering(&mut server.child, port, &said);
        server
    };
    let mut first = start("first", vec![base.clone()]);
    let shop_port = free_port();
    let file = texts.join("kept.holon.ts");
    std::fs::write(
        &file,
        format!(
            r#"import {{ flow, route }} from "holon"
import state from "state"

flow("kept", {{ deployment: {{ port: {shop_port} }} }})

route.post("/bump", () => {{
  state.n = (state.n ?? 0) + 1
  return state.n
}})
"#
        ),
    )
    .unwrap();
    first.holon(&["deploy", &file.display().to_string(), "--approve"]);
    until("kept answers", 60, || status(&post(shop_port, "/bump", "{}")) == 200);
    for _ in 0..4 {
        assert_eq!(status(&post(shop_port, "/bump", "{}")), 200);
    }
    let exported = export.join("kept-runs.json");
    let commands = |server: &Server| {
        let (at, to) = (server.port.to_string(), export.display().to_string());
        [("holon runs", vec!["runs", "kept", "--last", "200"]), ("holon export", vec!["export", "kept", "--to", &to]), ("holon restore", vec!["restore", "kept", "--to-run", "1", "--state", "--dry-run"])].map(|(name, mut args)| {
            args.extend(["--server", &at]);
            (name, offline(&home, &args))
        })
    };
    for (name, (went, said)) in commands(&first) {
        assert!(went, "{name}, before: {said}");
    }
    assert!(exported.exists(), "the export, before");
    std::fs::remove_file(&exported).unwrap();
    first.stop();

    // Its sealed segments' place a file: as the log opens, it can't be listed.
    let mut files = Vec::new();
    files_under(&home, &mut files);
    let log = files.iter().find(|f| f.file_name().is_some_and(|n| n == "kept.jsonl")).unwrap_or_else(|| panic!("its run log: {files:#?}"));
    let sealed = log.with_extension("sealed");
    assert!(!sealed.exists(), "five runs sealed nothing");
    std::fs::write(&sealed, b"not a folder").unwrap();
    let mut second = start("second", Vec::new());
    for (name, (went, said)) in commands(&second) {
        assert!(!went, "{name} ends with a code that isn't 0: {said}");
        assert!(said.contains("answered 500: \"kept\"'s run log can't all be read now: the server's warnings say why"), "{name} says the server's fixed words: {said}");
        places::names_no_place(name, &said, &[], &[&base.display().to_string(), "kept.sealed"]);
    }
    assert!(!exported.exists(), "an export that fails writes no file");
    let host = second.holon(&["host"]);
    assert!(host.contains("couldn't be read as the server started") && host.contains("restart the server"), "{host}");
    second.stop();

    // Readable again (nothing there, nothing sealed), and restarted.
    std::fs::remove_file(&sealed).unwrap();
    let mut third = start("third", Vec::new());
    for (name, (went, said)) in commands(&third) {
        assert!(went, "{name}, readable again: {said}");
    }
    assert!(exported.exists(), "the export, readable again");
    let host = third.holon(&["host"]);
    assert!(!host.contains("couldn't be read as the server started"), "{host}");
    third.stop();
}

/// Guards: a start that can't write what it writes once nothing can refuse it (the key file's
/// new root, the storage folder, the host key) ends saying what it couldn't write, where and the
/// system's reason; what it had written before, which is what is left on disk and what the next
/// start uses; and what to do, naming the option it was given for that place.
/// Why: these three said a folder, not what was being written, or dropped the reason, or told a
/// person to move aside a file that wasn't there; none said what was already written.
/// If it fails: the row names the case; its lines, or what it left, differ from what it says.
#[test]
fn a_start_that_cant_write_late_says_what_it_wrote() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-late-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    // A file where a folder is wanted: whatever is to be made under it can't be.
    let afile = base.join("afile");
    std::fs::write(&afile, b"a file, not a folder").unwrap();
    let reason = |e: std::io::Error| e.to_string().trim_end_matches('.').to_string();
    let mut wrong = Vec::new();
    // Each case on a new home: `more` arguments, the three lines it must say, then what must be
    // left under the case's folder (with `/`, its lock file and the list beside the root aside:
    // the folder's lock, and the root's own place), and whether the next start, without `more`,
    // uses what is there.
    type Case<'a> = (&'a str, &'a str, Vec<String>, [String; 3], &'a [&'a str], bool);
    let cases: [Case; 3] = [
        (
            "the storage folder",
            "a",
            vec!["--store".into(), afile.join("store").display().to_string()],
            [
                format!("holon: The server did not start: it couldn't make the storage folder {}: {}.", afile.join("store").display(), reason(std::fs::create_dir_all(afile.join("store")).unwrap_err())),
                format!(
                    "holon: Already written, and used by the next start: the key file {} and its root key {} (back that up, as said above).",
                    base.join("a").join("home").join("data").join("keys.json").display(),
                    base.join("a").join("root.key").display()
                ),
                "holon: Make that place writable (or free some space), or start with --store set to another place, and start it again.".into(),
            ],
            &["home/data/keys.json", "root.key"],
            true,
        ),
        (
            "the key file's root",
            "b",
            vec!["--root-key".into(), format!("file:{}", afile.join("root.key").display())],
            [
                format!("holon: The server did not start: it couldn't keep the new root key at {}: {}.", afile.join("root.key").display(), reason(std::fs::create_dir_all(&afile).unwrap_err())),
                "holon: Nothing else was written.".into(),
                "holon: Make that place writable (or free some space), or start with --root-key set to another place, and start it again.".into(),
            ],
            &[],
            false,
        ),
        (
            "the host key",
            "c",
            vec!["--host-key".into(), afile.join("host.key").display().to_string()],
            [
                format!("holon: The server did not start: it couldn't write the host key at {}: {}.", afile.join("host.key").display(), reason(std::fs::File::create(afile.join("host.key")).unwrap_err())),
                format!(
                    "holon: Already written, and used by the next start: the storage folder {}, the key file {} and its root key {} (back that up, as said above).",
                    base.join("c").join("home").join("data").join("store").display(),
                    base.join("c").join("home").join("data").join("keys.json").display(),
                    base.join("c").join("root.key").display()
                ),
                "holon: Make that place writable (or free some space), or start with --host-key set to another place, and start it again.".into(),
            ],
            &["home/data/keys.json", "home/data/store", "root.key"],
            true,
        ),
    ];
    for (row, case, more, says, left, next) in cases {
        let at = base.join(case);
        let home = at.join("home");
        std::fs::create_dir_all(&home).unwrap();
        // The root's place: the case's own, but where `more` says another.
        let root = format!("file:{}", at.join("root.key").display());
        let mut args = vec!["serve".to_string(), "--at".into(), format!("127.0.0.1:{}", free_port())];
        if !more.contains(&"--root-key".to_string()) {
            args.extend(["--root-key".to_string(), root.clone()]);
        }
        args.extend(more.iter().cloned());
        let out = Command::new(HOLON).args(&args).env("HOLON_HOME", &home).env_remove("HOLON_DATA").env_remove("HOLON_RUN_DIR").output().expect("holon runs");
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let lines: Vec<&str> = stderr.lines().filter(|l| l.starts_with("holon: ")).collect();
        if out.status.success() || lines != says.iter().map(String::as_str).collect::<Vec<_>>() {
            wrong.push(format!("{row}: said\n{stderr}\nnot\n{}", says.join("\n")));
        }
        // "as said above": the new root's lines are said before, where one was kept.
        if stdout.contains("a new root key") == left.is_empty() {
            wrong.push(format!("{row}: the new root's lines {}said: {stdout}", if left.is_empty() { "" } else { "not " }));
        }
        let mut files = Vec::new();
        files_under(&at, &mut files);
        let mut found: Vec<String> = files
            .iter()
            .map(|f| f.strip_prefix(&at).unwrap().to_string_lossy().replace('\\', "/"))
            .filter(|f| !f.ends_with("keys.lock") && !f.ends_with("root.key.keyrings"))
            .collect();
        // An empty folder holds no file: the storage folder is looked for as a folder.
        if at.join("home/data/store").is_dir() {
            found.push("home/data/store".into());
        }
        found.sort();
        if found != left {
            wrong.push(format!("{row}: left {found:?}, said {left:?}"));
        }
        if next {
            let keys_was = std::fs::read(home.join("data/keys.json")).unwrap();
            let root_was = std::fs::read(at.join("root.key")).unwrap();
            let port = free_port();
            let said_at = at.join("next.err");
            let child = serve(&home, &root, port, Stdio::from(std::fs::File::create(&said_at).unwrap()));
            let mut server = Server { child, dirs: vec![], port, home: home.clone() };
            answering(&mut server.child, port, &said_at);
            server.stop();
            if std::fs::read(home.join("data/keys.json")).unwrap() != keys_was || std::fs::read(at.join("root.key")).unwrap() != root_was {
                wrong.push(format!("{row}: the next start didn't use the key file and root left"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    let _ = std::fs::remove_dir_all(&base);
}

/// Guards: the activity list at a real start. An unfinished last line (the server stopped while
/// writing it) is removed, said once on the start's output, and the start goes on with every other
/// line as it was. A whole line that can't be read, in the middle, doesn't stop the start, and the
/// start leaves it as it is.
/// Why: a line of a record that can't be read is a thing to say where it is read, not a reason
/// to stop the server; and a line cut short by a stop must not be joined onto the next.
/// If it fails: the row names the step; its output is in the message.
#[test]
fn the_activity_list_at_a_real_start_loses_only_an_unfinished_last_line() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-lines-{}-{stamp}", std::process::id()));
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let root = format!("file:{}", base.join("root.key").display());
    let activity = home.join("data").join("deployments.activity.jsonl");
    let (out_at, err_at) = (base.join("start.out"), base.join("start.err"));
    // A start that goes on: what it printed, once it answers and its first warnings are in the
    // list (written as each starts, just after); then stopped.
    let started = || {
        let port = free_port();
        let child = Command::new(HOLON)
            .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", &root])
            .env("HOLON_HOME", &home)
            .env_remove("HOLON_DATA")
            .env_remove("HOLON_RUN_DIR")
            .stdout(Stdio::from(std::fs::File::create(&out_at).unwrap()))
            .stderr(Stdio::from(std::fs::File::create(&err_at).unwrap()))
            .spawn()
            .unwrap();
        let mut server = Server { child, dirs: vec![], port, home: home.clone() };
        answering(&mut server.child, port, &err_at);
        let by = Instant::now() + EVENTUALLY;
        while !activity.exists() && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(50));
        }
        server.stop();
        std::fs::read_to_string(&out_at).unwrap()
    };
    started();
    let before = std::fs::read(&activity).expect("the first start's warnings are in the activity list");
    assert!(before.ends_with(b"\n"));
    // Cut short: what a stop in the middle of a write leaves.
    let mut cut = before.clone();
    cut.extend_from_slice(b"a1.1.AAAAAAAAAA");
    std::fs::write(&activity, &cut).unwrap();
    let said = started();
    let line = format!("holon: the last line of the activity list ({}) was unfinished: the server stopped while writing it. It was removed, and what it recorded is lost; every other line is kept.", activity.display());
    assert_eq!(said.matches(&line).count(), 1, "the unfinished line said once: {said}");
    let after = std::fs::read(&activity).unwrap();
    assert!(after.starts_with(&before) && !after[before.len()..].starts_with(b"a1.1.AAAAAAAAAA"), "only the unfinished line went");
    // A whole line that can't be read, in the middle: the start goes on, and leaves it there.
    let mut spoiled = b"a1.1.AAAAAAAAAA\n".to_vec();
    spoiled.extend_from_slice(&after);
    std::fs::write(&activity, &spoiled).unwrap();
    let said = started();
    assert!(!said.contains("unfinished"), "{said}");
    assert!(std::fs::read(&activity).unwrap().starts_with(&spoiled), "the line that can't be read is where it was");
    let _ = std::fs::remove_dir_all(&base);
}

/// How many low-level writers `text` (a source file) calls outside its test modules, each left
/// out by its braces wherever it sits (source.rs, R78): the scan cut each file at its first one.
fn writers_in(text: &str) -> usize {
    let mut n = 0;
    for (line, _) in text.lines().map(str::trim).zip(source::in_test_modules(text)).filter(|(l, test)| !test && !l.starts_with("//")) {
        for writer in ["write_private(", "write_aside(", "append_private(", "write_atomically("] {
            let mut rest = line;
            while let Some(at) = rest.find(writer) {
                let before = &rest[..at];
                // A definition, and a call to at_rest's own sealing writer, aren't one of these.
                if !before.ends_with("fn ") && !before.ends_with("at_rest::") && !before.ends_with("_") {
                    n += 1;
                }
                rest = &rest[at + writer.len()..];
            }
        }
        n += line.matches("OpenOptions::new(").count() + line.matches("fs::write(").count();
    }
    n
}

/// Each file under `src` that calls low-level writers outside test code, and how many
/// ([`writers_in`]).
fn writers_under(src: &Path) -> std::collections::BTreeMap<String, usize> {
    counted_under(src, writers_in)
}

/// Each file under `src` with calls `count` counts outside test code, and how many: a tests.rs, a
/// file under a tests folder, and a test module's file of its own (`#[cfg(test)] mod x;`,
/// source.rs's test_files) left out.
fn counted_under(src: &Path, count: fn(&str) -> usize) -> std::collections::BTreeMap<String, usize> {
    let mut files = Vec::new();
    files_under(src, &mut files);
    files.retain(|f| f.extension().is_some_and(|e| e == "rs"));
    let tests = source::test_files(&files);
    let mut found = std::collections::BTreeMap::new();
    for f in files.iter().filter(|f| !tests.contains(*f)) {
        let name = f.strip_prefix(src).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("tests.rs") || name.contains("/tests/") || name.starts_with("tests/") {
            continue;
        }
        let n = count(&std::fs::read_to_string(f).unwrap());
        if n > 0 {
            found.insert(name, n);
        }
    }
    found
}

/// Guards: the writers scan reads all of a file but its test modules (R78): one after a test
/// module, or after `mod name;` declaring one, is counted; one in it, or in a string or comment
/// there, isn't, and a brace in a string doesn't end the module early. A test module's file of
/// its own, and what it declares, are left out; a plain module's file is read.
/// Why: the scan cut each file at its first test module, so main.rs, which declares one near its
/// top, was read only to that, near its top, and a writer added below it went unseen.
/// If it fails: source.rs's test_modules misreads where a test module ends.
#[test]
fn the_writers_scan_reads_past_each_test_module() {
    for (text, n) in [
        ("fn f() {\n    std::fs::write(a, b);\n}\n#[cfg(test)]\nmod tests {\n    fn g() {\n        std::fs::write(a, b);\n    }\n}\nfn h() {\n    std::fs::write(a, b);\n}\n", 2),
        ("#[cfg(test)]\nmod surfaces;\nmod sweep;\nfn main() {\n    std::fs::write(a, b);\n}\n", 1),
        ("#[cfg(test)]\n#[allow(dead_code)]\npub(crate) mod in_test {\n    const C: char = '}';\n    const S: &str = \"}}\";\n    // }\n    fn g() { std::fs::write(a, b); }\n}\nfn h() { std::fs::write(a, b); }\n", 1),
        ("mod a {\n    #[cfg(test)]\n    mod tests {\n        fn g() { std::fs::write(a, b); }\n    }\n    fn h() { std::fs::write(a, b); }\n}\n", 1),
        ("#[cfg(test)]\nfn helper() {\n    std::fs::write(a, b);\n}\n", 1),
    ] {
        assert_eq!(writers_in(text), n, "{text}");
    }
    // A test module in a file of its own leaves the count, and what it declares in turn; a plain
    // module's file stays in it.
    let dir = std::env::temp_dir().join(format!("holon-writers-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("t")).unwrap();
    let writes = "fn f() {\n    std::fs::write(a, b);\n}\n";
    for (file, text) in [("lib.rs", "#[cfg(test)]\nmod t;\nmod p;\n".to_string()), ("t.rs", format!("{writes}mod u;\n")), ("t/u.rs", writes.to_string()), ("p.rs", writes.to_string())] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    assert_eq!(writers_under(&dir), std::collections::BTreeMap::from([("p.rs".to_string(), 1)]), "only the plain module's file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The low-level writers (owner-only, atomic, appending) and the standard library's, outside
/// test code: each file's count of them, and why it may write past at_rest.rs.
const WRITERS: &[(&str, usize, &str)] = &[
    ("at_rest.rs", 9, "where sealing is: it writes what it sealed, keys.lock, empty, and keys.json's copy in the backup folder, by the archiver and as keys.json is written: data keys wrapped under the root; and a line file's unfinished last line cut off (cut_short_line), nothing written but the file's length"),
    ("bindings.rs", 1, "access.versions.jsonl: lines sealed with seal_line just before"),
    ("blobs.rs", 2, "the file texts' chunks and chunk lists, sealed with seal just before"),
    ("events.rs", 1, "the events file opened to append lines sealed by its LineSeal"),
    ("flowcmd.rs", 1, "the command line writing a flow's text where a person asked"),
    ("flowscmd.rs", 1, "the command line writing a saved flow's text where a person asked"),
    ("folders.rs", 2, "a flow's writes into a bound folder: the person's own folder, not the server's"),
    ("heads.rs", 3, "the witness's queue and receipts: heads and batch ids, in clear on purpose (§2.5)"),
    ("local.rs", 2, "the command line's own files: where a server is, its sign-in"),
    ("locks.rs", 1, "a lock file: empty"),
    ("logs.rs", 1, "console lines, sealed by its LineSeal before they are appended"),
    ("mcphosts.rs", 1, "an MCP client's config file, written where a person asked"),
    ("migrate.rs", 1, "holon migrate: key files an older release kept in the config folder, moved as they are"),
    ("recorder.rs", 7, "the run log: its lines and segments sealed (LineSeal) before any of these writes them"),
    ("sealing.rs", 5, "the writers themselves, the root key's own file, and the keys files listed beside it: paths, kept with the root, never in the data folder"),
    ("selfmanage.rs", 1, "holon's own install, edited on update"),
    ("stopping.rs", 1, "the clean-stop mark: a sentence, in clear on purpose (§2.5)"),
    ("storage.rs", 3, "the policy (holon.toml): hand-edited, in clear on purpose (§2.5); and a removed deployment's records moved to the backup, sealed already, byte for byte (R41); and the sealed segments a removal gave up, copied there beside them (R110)"),
    ("verify.rs", 2, "holon export: the plain export a person asked for, where they asked (§6)"),
    ("workbench/app.rs", 1, "the terminal app writing what a person saved"),
    ("workbench/flow.rs", 1, "the terminal app writing a deployment's export where a person asked"),
];

/// Guards: nothing under the data folder is written past at_rest.rs but the writers named, each
/// with its reason.
/// Why: the class test above sees the files one server run leaves; a writer added later, on a
/// path that test doesn't take, would leave run data in clear unseen. A new call to a low-level
/// writer anywhere must say why it may.
/// If it fails: seal what it writes through at_rest.rs (`write_table`, `write_sealed`,
/// `LineSeal`), or, if it writes nothing a run gave (a person's own file, a hash), add it to
/// WRITERS with why.
#[test]
fn no_writer_under_the_data_folder_bypasses_at_rest() {
    let found = writers_under(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    let allowed: std::collections::BTreeMap<String, usize> = WRITERS.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();
    assert_eq!(found, allowed, "a low-level writer added or gone: seal through at_rest.rs, or say in WRITERS why it may write past it");
}

/// The ways into at_rest.rs that don't ask `data_folder` themselves and touch the disk or a key:
/// each goes through the one named, which does or goes on through another that does (R87).
const THROUGH: &[(&str, &str)] = &[
    ("read_sealed", "read"),
    ("write_table", "write_private"),
    ("write_sealed", "write_private"),
    ("write_sealed_with", "write_private_with"),
    ("open_export_reader", "Keyring::open_after"),
    ("Keyring::open_after", "Keyring::version"),
    ("Keyring::make_scope", "Keyring::current"),
    ("Keyring::rotate", "Keyring::add_version"),
    ("Keyring::add_version", "Keyring::persist"),
    ("Keyring::forget", "Keyring::persist"),
    ("Keyring::rotate_root", "Keyring::rotate_root_until"),
    ("Keyring::rotate_root_until", "Keyring::persist"),
    ("Keyring::seal_file", "Keyring::current"),
    ("Keyring::seal_line", "Keyring::current"),
    ("Keyring::seal_body", "Keyring::current"),
    ("Keyring::open_file", "Keyring::open_file_in"),
    ("Keyring::open_file_in", "Keyring::version"),
    ("Keyring::open_line", "Keyring::version"),
    ("Keyring::open_body", "Keyring::version"),
    ("LineSeal::seal", "Keyring::seal_line"),
    ("LineSeal::seal_body", "Keyring::seal_body"),
    ("LineSeal::seal_lines", "LineSeal::seal"),
    ("LineSeal::seal_file", "Keyring::seal_file"),
    ("LineSeal::read", "Keyring::open_line"),
    ("LineSeal::open", "LineSeal::read"),
    ("LineSeal::open_lines", "LineSeal::open"),
    ("LineSeal::open_file", "Keyring::open_file"),
    ("LineSeal::check_file", "each_line"),
    ("LineSeal::each_read", "each_line"),
    ("StoreKeys::seal", "Keyring::seal_file"),
    ("StoreKeys::open", "Keyring::open_file"),
];

/// The ways into at_rest.rs that never run on a request, and why: their errors go to whoever runs
/// the server or the command.
const OUTSIDE: &[(&str, &str)] = &[
    ("install", "the server's keyring, set as it starts"),
    ("lock_folder", "the data folder locked as the server starts, or by holon key rotate --root"),
    ("hold_folder", "the data folder locked as the server starts"),
    ("Keyring::open", "the keyring opened as the server starts, or by a command with no server on the folder"),
    ("Keyring::none_to_make", "the data folder looked at for what a key file sealed, as the server starts"),
    ("Keyring::open_held", "the keyring opened as the server starts"),
    ("Keyring::settle", "what opening the keyring held back, written as the server starts"),
    ("Keyring::open_to_read", "the keyring opened by holon verify, a command"),
    ("Keyring::others_on_root", "holon key rotate --root, a command with no server on the folder"),
    ("Keyring::export_root", "holon key export, a command"),
];

/// The ways into at_rest.rs that touch neither the disk nor a key, so nothing in them can be made
/// to fail, and why. Checked: none of them, nor any function of the file they call, reads or
/// writes a file or fetches a key.
const PURE: &[(&[&str], &str)] = &[
    (&["deployment", "deployment_of", "role::state_head", "role::segment", "role::batch", "role::export"], "a scope's or a role's name, made from a slug or a path"),
    (
        &["seen_held", "key_missing_in", "key_missing_in_store", "Unreadable::fmt", "Unreadable::key_missing", "LineSeal::fmt", "Unread::fmt", "Unread::from", "Unread::about", "Unread::whole", "Unread::under_a_key_missing", "Unread::in_file", "String::from", "Settled::place"],
        "words, or which error one is",
    ),
    (&["StoreKeys::failed"], "a store's error made into what whoever asked may be told (failing::Failed): nothing read or written"),
    (&["note_seen", "seen_forgotten"], "a listener's held record noted in the admin's warnings, or taken back (failing::note_file): nothing read or written"),
    (
        &["Pieces::new", "Pieces::finish", "Pieces::write", "Pieces::flush", "OpenPieces::read", "OpenWhole::read"],
        "seal what they are handed into the writer they are handed, or open what they read from the reader they are handed, under a key fetched before them (write_private_with, Keyring::open_after, which ask): neither the disk nor a key fetched here",
    ),
    (&["is_sealed", "decimal", "rejoin", "Framed::of", "Framed::line", "Framed::text", "LineSeal::number"], "bytes already in hand, looked at or framed"),
    (&["LineSeal::new", "LineSeal::with", "LineSeal::of", "keys", "store", "Keyring::memory"], "a sealer or a keyring made or handed on, nothing sealed or opened yet (memory: random keys, kept nowhere)"),
    (&["Keyring::key_id", "Keyring::source", "Keyring::no_backup", "Keyring::status", "Keyring::file"], "what the keyring was opened with (its file's path among it), held in memory: never a key"),
    (&["Keyring::fingerprint", "Keyring::name", "StoreKeys::name"], "a keyed hash under a key derived as the keyring opened, held in memory: no scope's key fetched"),
];

/// The functions that fetch a key: a scope's (current, version) or the root, read where it is kept.
const KEYS: &[&str] = &["Keyring::current", "Keyring::version", "Keyring::root"];

/// A function of at_rest.rs outside its test modules: its name (`Type::name` in an impl,
/// `module::name` in a module), the text of its body (from the line that opens it), whether it is
/// a way in (`pub(crate)`, or a trait's method), and whether a cfg gates it (the fault's own: the
/// tests' or its stand-in in every other build).
struct AtRestFn {
    name: String,
    body: String,
    way_in: bool,
    gated: bool,
}

/// Each function of at_rest.rs outside its test modules, and the names of its modules.
fn at_rest_fns(text: &str) -> (Vec<AtRestFn>, std::collections::BTreeSet<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let test = source::in_test_modules(text);
    let (mut found, mut mods) = (Vec::new(), std::collections::BTreeSet::new());
    let (mut of, mut trait_impl, mut i) = (None::<String>, false, 0);
    while i < lines.len() {
        let line = lines[i];
        if test[i] {
            i += 1;
            continue;
        }
        if let Some(head) = line.strip_prefix("impl").filter(|h| h.starts_with(' ') || h.starts_with('<')) {
            trait_impl = head.contains(" for ");
            let head = head.split(" for ").last().unwrap_or(head);
            // `impl<W: Write> Pieces<W>`: the type past the impl's own generics.
            let head = if head.starts_with('<') { head.split_once("> ").map_or(head, |(_, h)| h) } else { head };
            of = head.trim().trim_end_matches('{').trim().split('<').next().map(|t| t.trim().to_string());
        } else if let Some(module) = ["pub(crate) mod ", "pub mod ", "mod "].iter().find_map(|p| line.strip_prefix(p)).and_then(|m| m.strip_suffix(" {")) {
            (of, trait_impl) = (Some(module.to_string()), false);
            mods.insert(module.to_string());
        } else if line == "}" {
            (of, trait_impl) = (None, false);
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        // pub(crate) in the server; pub in holon-host, a library.
        let public = trimmed.starts_with("pub(crate) fn ") || trimmed.starts_with("pub fn ");
        if public || trimmed.starts_with("fn ") {
            let name = trimmed.split("fn ").nth(1).unwrap().split(['(', '<']).next().unwrap().to_string();
            let name = match (&of, indent) {
                (Some(of), 4) => format!("{of}::{name}"),
                _ => name,
            };
            let gated = lines[..i].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with("#[") || l.starts_with("///")).any(|l| l.starts_with("#[cfg("));
            // To the line that opens its body: or a body on one line, opened and closed there.
            let one_line = |l: &str| l.contains('{') && l.trim_end().ends_with('}');
            let mut j = i;
            while j + 1 < lines.len() && !lines[j].trim_end().ends_with('{') && !lines[j].trim_end().ends_with(';') && !one_line(lines[j]) {
                j += 1;
            }
            // A trait's declaration, with no body: nothing to read.
            if lines[j].trim_end().ends_with(';') {
                i = j + 1;
                continue;
            }
            let end = format!("{}}}", " ".repeat(indent));
            let close = if one_line(lines[j]) { j } else { (j + 1..lines.len()).find(|&k| lines[k] == end).unwrap_or(lines.len() - 1) };
            found.push(AtRestFn { name, body: lines[j..=close].join("\n"), way_in: public || (trait_impl && indent == 4), gated });
            i = close + 1;
            continue;
        }
        i += 1;
    }
    (found, mods)
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `body` calls the function of at_rest.rs named `name`: a top-level one bare, a module's
/// as `module::f`, a type's method as `.m(`, `Type::m(` or `Self::m(` (any type's `.m(`: more
/// calls than there are, never fewer).
fn calls(body: &str, name: &str, mods: &std::collections::BTreeSet<String>) -> bool {
    let (of, short) = name.rsplit_once("::").map_or((None, name), |(o, s)| (Some(o), s));
    let called = format!("{short}(");
    let as_path = |before: &str, path: &str| before.strip_suffix("::").and_then(|b| b.strip_suffix(path)).is_some_and(|b| !b.ends_with(ident));
    body.match_indices(&called).any(|(at, _)| {
        let (before, after) = (&body[..at], &body[at + called.len()..]);
        // A function's own declaration (a trait's `fn read(`) calls nothing.
        if before.ends_with(ident) || before.ends_with("fn ") {
            return false;
        }
        match of {
            None => !before.ends_with('.') && !before.ends_with("::"),
            Some(module) if mods.contains(module) => as_path(before, module),
            // A lock's read() or write() isn't the method of that name.
            Some(_) if ["read", "write", "lock"].contains(&short) && after.starts_with(')') => false,
            Some(of) => before.ends_with('.') || as_path(before, of) || as_path(before, "Self"),
        }
    })
}

/// Whether `body` touches the disk itself: a file read or written, a root read or kept where it
/// is, or the hook asked.
fn touches_disk(body: &str) -> bool {
    let bare = |what: &str| body.match_indices(what).any(|(at, _)| !body[..at].ends_with(ident));
    bare("fs::")
        || bare("File::")
        || bare("disk::")
        || ["OpenOptions", "crate::sealing::", "data_folder(", "source.read(", "source.create(", "source.keep(", ".keyrings(", ".keep_keyrings("].iter().any(|w| body.contains(w))
}

/// Guards: every way into at_rest.rs, a `pub(crate)` function or a trait's method, Result or not,
/// can be made to fail where it touches the disk or a key: it asks `data_folder` itself (or reads
/// through `disk`, which does), or goes through one that does (THROUGH), or never runs on a
/// request (OUTSIDE, with why), or touches neither (PURE, with why, and checked: nothing it calls
/// in the file does). So the data folder made to fail reaches everything a request does there,
/// and `no_answer_says_where_or_why_the_data_folder_failed` sees what each answer says then
/// (audit R87).
/// Why: answers passed on where a server's file failed and why (R71, R85, R91), each found by
/// reading; the sweep sees only the ways in that ask the fault, and one added that doesn't would
/// hide every answer behind it. A reader that swallows its error (a line log read to its lines)
/// and the store's sealing (a trait's methods) are ways in like the rest.
/// If it fails: a new way into at_rest.rs asks `data_folder(Some(path))` before it touches the
/// disk (`data_folder(None)` for a key), or is named in THROUGH with what it goes through, in
/// OUTSIDE with why it never runs on a request, or in PURE with why it touches neither.
#[test]
fn every_way_into_at_rest_can_be_made_to_fail() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/at_rest.rs")).unwrap();
    let (fns, mods) = at_rest_fns(&text);
    let fns: Vec<&AtRestFn> = fns.iter().filter(|f| !f.gated).collect();
    let named: std::collections::BTreeMap<&str, &str> = fns.iter().map(|f| (f.name.as_str(), f.body.as_str())).collect();
    let asks = |name: &str| named.get(name).is_some_and(|body| body.contains("data_folder(") || body.contains("disk::"));
    let pure: std::collections::BTreeMap<&str, &str> = PURE.iter().flat_map(|(names, why)| names.iter().map(move |n| (*n, *why))).collect();
    let mut wrong = Vec::new();
    for (name, through) in THROUGH {
        let Some(body) = named.get(name) else {
            wrong.push(format!("{name}: in THROUGH, and no function of at_rest.rs"));
            continue;
        };
        if !calls(body, through, &mods) {
            wrong.push(format!("{name}: said to go through {through}, which it doesn't call"));
        }
    }
    // Through, to one that asks: never round in a ring.
    let reaches = |name: &str| {
        let mut at = name.to_string();
        for _ in 0..THROUGH.len() + 1 {
            if asks(&at) {
                return true;
            }
            match THROUGH.iter().find(|(n, _)| *n == at) {
                Some((_, next)) => at = next.to_string(),
                None => return false,
            }
        }
        false
    };
    // What touches the disk or a key: itself, or through any function of the file it calls.
    let mut touch: std::collections::BTreeSet<&str> = fns.iter().filter(|f| touches_disk(&f.body) || KEYS.contains(&f.name.as_str())).map(|f| f.name.as_str()).collect();
    loop {
        let more: Vec<&str> = fns
            .iter()
            .filter(|f| !touch.contains(f.name.as_str()) && touch.iter().any(|t| *t != f.name && calls(&f.body, t, &mods)))
            .map(|f| f.name.as_str())
            .collect();
        if more.is_empty() {
            break;
        }
        touch.extend(more);
    }
    for f in fns.iter().filter(|f| f.way_in) {
        let n = f.name.as_str();
        let classes: Vec<&str> = [
            ("asks", asks(n)),
            ("THROUGH", THROUGH.iter().any(|(t, _)| *t == n)),
            ("OUTSIDE", OUTSIDE.iter().any(|(o, _)| *o == n)),
            ("PURE", pure.contains_key(n)),
        ]
        .into_iter()
        .filter(|(_, is)| *is)
        .map(|(class, _)| class)
        .collect();
        match classes.as_slice() {
            [] => wrong.push(format!("{n}: a way in of no class (touches the disk or a key: {})", touch.contains(n))),
            ["THROUGH"] if !reaches(n) => wrong.push(format!("{n}: goes through no function that asks data_folder")),
            ["PURE"] if touch.contains(n) => {
                let through: Vec<&&str> = touch.iter().filter(|t| **t != n && calls(&f.body, t, &mods)).collect();
                wrong.push(format!("{n}: in PURE, and touches the disk or a key (through {through:?})"));
            }
            [_] => {}
            _ => wrong.push(format!("{n}: in more than one class: {classes:?}")),
        }
    }
    for name in OUTSIDE.iter().map(|(n, _)| *n).chain(pure.keys().copied()) {
        if !named.contains_key(name) {
            wrong.push(format!("{name}: listed, and no function of at_rest.rs"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The scan reads what it should: the ways that ask, the ones that swallow their error, the
    // store's sealing, and the fault's own left out.
    for name in ["Keyring::persist", "Keyring::current", "Keyring::version", "write_private", "read", "read_sealed_in", "LineSeal::append", "Keyring::keep_copy_in", "LineSeal::read_lines", "disk::read_dir"] {
        assert!(asks(name), "{name} asks data_folder: the scan doesn't read it");
    }
    for name in ["StoreKeys::seal", "StoreKeys::open", "LineSeal::open", "LineSeal::read_lines", "disk::open"] {
        assert!(fns.iter().any(|f| f.name == name && f.way_in), "{name} is a way in: the scan doesn't see it");
    }
    assert!(!named.contains_key("fail_folder") && !named.contains_key("failing_folder"), "the fault's own, gated by cfg, are left out");
    assert!(touch.contains("Keyring::open_line") && !touch.contains("Keyring::name"), "{touch:?}");
    assert!(fns.iter().filter(|f| f.way_in).count() > 60, "the scan finds at_rest.rs's ways in");
}

/// Guards: the call scan tells a call from what only looks like one (R87): a lock's `read()`
/// isn't `LineSeal::read`, `Vec::new(` isn't `LineSeal::new`, `KeysFile::` isn't a file, and a
/// longer name holding a short one isn't it; a call made any of the ways Rust makes one is seen.
/// If it fails: `calls` or `touches_disk` misreads a body, and the guard above with it.
#[test]
fn the_at_rest_scan_tells_a_call_from_a_name() {
    let mods: std::collections::BTreeSet<String> = ["disk".to_string()].into();
    for (body, name, called) in [
        ("self.inner.read().unwrap()", "LineSeal::read", false),
        ("self.read(line).ok()", "LineSeal::read", true),
        ("Vec::new()", "LineSeal::new", false),
        ("LineSeal::new(&deployment(slug), role)", "LineSeal::new", true),
        ("Self::open_as(path, None, &[], true)", "Keyring::open_as", true),
        ("crate::paths::canonical(path)", "Keyring::canonical", false),
        ("std::fs::read(path)", "disk::read", false),
        ("disk::read(path)", "disk::read", true),
        ("read_sealed_in(path, scope, role)", "read", false),
        ("keys.read_sealed(path)", "read_sealed", false),
        ("match read(keys, path, role) {", "read", true),
    ] {
        assert_eq!(calls(body, name, &mods), called, "{body} calls {name}");
    }
    for (body, touches) in [("KeysFile::default()", false), ("std::fs::File::open(p)", true), ("let fs_used = 1;", false), ("source.keyrings()?", true), ("inner.source.clone()", false)] {
        assert_eq!(touches_disk(body), touches, "{body}");
    }
}

/// How many low-level reads `text` (a source file) makes outside its test modules: a file read
/// whole, opened, or a folder listed, past at_rest::disk.
fn readers_in(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .zip(source::in_test_modules(text))
        .filter(|(l, test)| !test && !l.starts_with("//"))
        .map(|(line, _)| ["fs::read(", "fs::read_to_string(", "File::open(", "fs::read_dir(", ".read_dir()"].iter().map(|r| line.matches(*r).count()).sum::<usize>())
        .sum()
}

/// The low-level reads left past at_rest::disk, per file, and why each may read past the hook:
/// what it reads isn't the data folder, or no request, run or listener reads it (R87).
const READERS: &[(&str, usize, &str)] = &[
    ("at_rest.rs", 7, "the hook's own readers (disk's four), and the keyring opened as the server starts, keys files beside the root, a table written in clear before sealing: at start or by a rotation"),
    ("bounds.rs", 1, "the container's memory limit, in its cgroup files: not the data folder"),
    ("cmdline.rs", 1, "the command line reading a file a person named"),
    ("deploycmd.rs", 1, "holon deploy reading the flow's text a person named"),
    ("editor.rs", 1, "the editor's own files, from a folder given as the server starts: not the data folder"),
    ("flowcmd.rs", 2, "the command line reading a flow's text, and its types file, where a person named"),
    ("flowscmd.rs", 1, "holon flows save reading the text a person named"),
    ("folders.rs", 3, "a bound folder: the person's own, read by the flow it is bound to, not the server's"),
    ("keys.rs", 1, "holon key export: keys.json's id read by the command"),
    ("local.rs", 3, "the command line's own files: where a server is, its sign-in, runs kept"),
    ("mcphosts.rs", 5, "an MCP client's config file, where a person asked"),
    ("migrate.rs", 4, "holon migrate: key files an older release kept in the config folder"),
    ("pick.rs", 1, "the folder picker listing the server's disk for a folder to bind, at an admin's asking: what it lists is its answer"),
    ("replaycmd.rs", 1, "holon replay reading the flow's text a person named"),
    ("sealing.rs", 3, "the root key's own file and the keys files listed beside it, kept apart from the data folder; an old release's secrets file, at uninstall"),
    ("secret_sources.rs", 1, "the env file an admin points the secrets at: theirs, outside the data folder"),
    ("selfmanage.rs", 3, "holon's own install, read on update and uninstall"),
    ("storage.rs", 1, "the process's own memory (/proc/self/status): not the data folder"),
    ("verify.rs", 4, "holon verify and export: an export, and what a rerun read, where a person named"),
    ("workbench/app.rs", 2, "the terminal app reading a file a person opened"),
    ("workbench/shell.rs", 1, "the machine's name (/etc/hostname)"),
];

/// Guards: nothing under the data folder is read past at_rest.rs's hook but the readers named,
/// each with why (R87): every other read of a file or a listing goes through `at_rest::disk`,
/// which asks `data_folder` first, so the data folder made to fail reaches it.
/// Why: the sweep fails only what asks the hook; a read added later past it, on a request's path,
/// would answer from a disk that never fails in the tests, and what it passes on when a real one
/// does would go unseen.
/// If it fails: read through `crate::at_rest::disk` (the same call, after the check), or, if what
/// it reads isn't the data folder or no request, run or listener reads it, add it to READERS with
/// why.
#[test]
fn no_reader_under_the_data_folder_bypasses_the_hook() {
    let found = counted_under(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), readers_in);
    let allowed: std::collections::BTreeMap<String, usize> = READERS.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();
    assert_eq!(found, allowed, "a low-level reader added or gone: read through at_rest::disk, or say in READERS why it may read past it");
    assert_eq!(readers_in("let a = std::fs::read(p);\nlet b = crate::at_rest::disk::read(p);\n// std::fs::read(q)\nfor e in dir.read_dir()? {}\n"), 2);
}

/// holon-host's functions that read a file or list a folder past the store's hook, and why: the
/// rest ask it (`at_rest.data_folder(path)`) before they read (R87).
const HOST_OUTSIDE: &[(&str, &str, &str)] = &[
    ("lib.rs", "sync_dir", "a folder opened to sync its names to disk after a write: nothing of it read"),
    ("packs.rs", "Packs::open", "the packs listed once, as the store opens (the server's start, or the store sweep's first look): never on a request; failed then, the store would go without its packs for the rest of the process"),
    ("packs.rs", "read_index", "a pack's index, read once as the store opens, with the listing"),
    ("journal.rs", "segments", "the journal's segments listed once, as the store opens, to replay them: never on a request"),
];

/// Guards: holon-host's store asks the data folder's hook (AtRest::data_folder) before each read
/// of a file of its own on a request's path, so the server's tests fail it with the rest (R87):
/// every function there that reads a file or lists a folder asks it, or is named in HOST_OUTSIDE
/// with why.
/// Why: the store is a crate below the server, its reads its own; one added past the hook would
/// read a disk that never fails in the tests.
/// If it fails: ask `self.at_rest.data_folder(&path)` before the read, or name the function in
/// HOST_OUTSIDE with why no request reaches it.
#[test]
fn every_read_of_the_store_asks_the_hook() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../holon-host/src");
    let mut wrong = Vec::new();
    let mut asked = 0;
    for file in ["lib.rs", "packs.rs", "journal.rs"] {
        let (fns, _) = at_rest_fns(&std::fs::read_to_string(src.join(file)).unwrap());
        for f in fns.iter().filter(|f| readers_in(&f.body) > 0) {
            let outside = HOST_OUTSIDE.iter().any(|(at, name, _)| *at == file && *name == f.name);
            if f.body.contains(".data_folder(") {
                asked += 1;
            } else if !outside {
                wrong.push(format!("{file}: {} reads past the store's hook", f.name));
            }
        }
        for (_, name, _) in HOST_OUTSIDE.iter().filter(|(at, _, _)| *at == file) {
            if !fns.iter().any(|f| f.name == *name && readers_in(&f.body) > 0) {
                wrong.push(format!("{file}: {name} is in HOST_OUTSIDE, and reads nothing"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(asked >= 3, "get, get_value and a pack's block ask the hook: the scan finds {asked}");
}

/// The cfg attributes above each definition of `item` in `text` (a fn, const, static, or a
/// `thread_local!` holding it), one string per definition.
fn gates_of(text: &str, item: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let defines = |line: &str| {
        let t = line.trim_start().trim_start_matches("pub(crate) ").trim_start_matches("pub(super) ");
        !t.contains("(&self") && !t.contains("(&mut self") && ["fn ", "const ", "static ", "struct "].iter().any(|k| t.strip_prefix(k).is_some_and(|r| r.strip_prefix(item).is_some_and(|r| r.starts_with(['(', ':', '<', ' ']))))
    };
    (0..lines.len())
        .filter(|&i| defines(lines[i]))
        .map(|i| {
            // A static in a thread_local! is gated where the macro is.
            let at = if lines[i].trim_start().starts_with("static ") && i > 0 && lines[..i].iter().rev().find(|l| !l.trim().starts_with("///")).is_some_and(|l| l.trim() == "thread_local! {") {
                lines[..i].iter().rposition(|l| l.trim() == "thread_local! {").unwrap()
            } else {
                i
            };
            lines[..at].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with("#[") || l.starts_with("///")).filter(|l| l.starts_with("#[cfg")).collect::<Vec<_>>().join(" ")
        })
        .collect()
}

/// The body of the definition of fn `item` in `text` gated by `gate`, on one line, trimmed.
fn body_under(text: &str, item: &str, gate: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let at = (0..lines.len())
        .find(|&i| {
            let t = lines[i].trim_start().trim_start_matches("pub(crate) ").trim_start_matches("pub(super) ");
            t.strip_prefix("fn ").is_some_and(|r| r.strip_prefix(item).is_some_and(|r| r.starts_with('(')))
                && lines[..i].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with("#[") || l.starts_with("///")).any(|l| l == gate)
        })
        .unwrap_or_else(|| panic!("{item} under {gate}: no such definition"));
    let indent = lines[at].len() - lines[at].trim_start().len();
    let end = format!("{}}}", " ".repeat(indent));
    let close = (at + 1..lines.len()).find(|&k| lines[k] == end).unwrap();
    lines[at + 1..close].iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ")
}

/// Guards: the data folder fails in the tests alone (R87). What makes it fail (the folders made
/// to fail, the error and its words, the per-thread faults, the keyring's writes made to fail) is
/// `#[cfg(test)]`, gated by no other cfg or feature; outside the tests `data_folder` is `Ok(())`,
/// crate::faults' `failing` is `None` and the keyring's `write` is `Ok(())`, each inlined. So a
/// server built for anything but its tests has nothing to set, no error to make and no text saying
/// one; the e2e setup holds the built binary to not holding the words.
/// Why: the hook sits in every read and write of the data folder; a fault reachable outside the
/// tests would be a way to fail a real server's disk.
/// If it fails: gate the item named by `#[cfg(test)]` alone, with its stand-in under
/// `#[cfg(not(test))]` doing nothing that fails.
#[test]
fn the_data_folder_fails_in_tests_alone() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let at_rest = std::fs::read_to_string(src.join("at_rest.rs")).unwrap();
    let faults = std::fs::read_to_string(src.join("faults.rs")).unwrap();
    let test = "#[cfg(test)]";
    let mut wrong = Vec::new();
    for (file, text, items) in [
        ("at_rest.rs", &at_rest, &["FAILING", "MADE_TO_FAIL", "FAILING_FOLDERS", "fail_folder", "heal_folder", "failing_folder", "FAILING_SITES", "fail_sites", "heal_sites", "Fired", "FIRED", "fired", "fail_at", "AT"][..]),
        ("faults.rs", &faults, &["FAILING", "fail", "heal"][..]),
    ] {
        for item in items {
            let gates = gates_of(text, item);
            if gates.is_empty() || gates.iter().any(|g| g != test) {
                wrong.push(format!("{file}: {item} is gated by {gates:?}, not #[cfg(test)] alone"));
            }
        }
    }
    for (file, text, item, stand_in) in [("at_rest.rs", &at_rest, "data_folder", "Ok(())"), ("at_rest.rs", &at_rest, "write", "Ok(())"), ("faults.rs", &faults, "failing", "None")] {
        let gates = gates_of(text, item);
        if gates != [test, "#[cfg(not(test))]"] {
            wrong.push(format!("{file}: {item} is gated by {gates:?}, not once by #[cfg(test)] and once by #[cfg(not(test))]"));
        } else if body_under(text, item, "#[cfg(not(test))]") != stand_in {
            wrong.push(format!("{file}: {item} outside the tests does more than {stand_in}"));
        }
    }
    for file in ["at_rest.rs", "faults.rs"] {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        if text.contains("cfg(feature") || text.contains("cfg(debug_assertions") {
            wrong.push(format!("{file}: a cfg other than test gates something in it"));
        }
    }
    // The store's hook (holon-host's AtRest::data_folder) is defined twice outside the tests: its
    // default, which never fails, and StoreKeys's, which asks the one above.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut defined = Vec::new();
    for krate in ["holon", "holon-host", "holon-core", "holon-author", "holon-module", "holon-wasm"] {
        let src = crates.join(krate).join("src");
        let mut files = Vec::new();
        files_under(&src, &mut files);
        files.retain(|f| f.extension().is_some_and(|e| e == "rs"));
        let tests = source::test_files(&files);
        for f in files.iter().filter(|f| !tests.contains(*f)) {
            let name = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
            if name.ends_with("tests.rs") || name.starts_with("tests/") || name.contains("/tests/") {
                continue;
            }
            let text = std::fs::read_to_string(f).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, test) in source::in_test_modules(&text).into_iter().enumerate() {
                if !test && lines[i].trim_start().starts_with("fn data_folder(&self") {
                    defined.push(format!("{krate}/{name}: {}", lines.get(i + 1).map_or("", |l| l.trim())));
                }
            }
        }
    }
    if defined != ["holon/at_rest.rs: data_folder(Some(path))", "holon-host/lib.rs: Ok(())"] {
        wrong.push(format!("the store's hook is defined other than by its default (Ok(())) and StoreKeys's (at_rest's data_folder): {defined:?}"));
    }
    // No feature of the workspace names the faults: none can turn one on.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut manifests = vec![root.join("Cargo.toml")];
    manifests.extend(std::fs::read_dir(root.join("crates")).unwrap().flatten().map(|e| e.path().join("Cargo.toml")).filter(|p| p.exists()));
    for manifest in manifests {
        let text = std::fs::read_to_string(&manifest).unwrap();
        let features = text.split("\n[").find(|s| s.starts_with("features]")).unwrap_or_default();
        if features.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| l.to_lowercase().contains("fault") || l.to_lowercase().contains("fail")) {
            wrong.push(format!("{}: a feature names the faults", manifest.display()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The functions of the server that read why one of its files failed (`Failed::for_the_admin`:
/// where it is on the server's disk and the error's own text), each with where it sends it: none
/// builds an answer with it (audit R87).
const FOR_THE_ADMIN: &[(&str, &str)] = &[
    ("main.rs: serve", "the policy file that doesn't load as the server starts: refuse_to_start says why on stderr, and nothing answers"),
    ("at_rest.rs: read_seen", "disk's own error (a Failed already) made the why of the Failed it gives, whose Display says only what to do"),
    ("at_rest.rs: note_seen", "the admin's warnings (failing::note_file), the record's path the warning's place"),
    ("recorder.rs: noted", "the admin's warnings (failing::note_file, RUNS_UNREAD), the run log's path the warning's place; whoever read it is answered recorder::runs_unread's fixed words"),
    ("recorder.rs: LogCell::kept_runs", "a spooled mail's or message's warning as the server starts (spools.rs: the admin's warnings, and stderr), told and why as the log's own warnings say them; no answer is built from it"),
];

/// Guards: why a file of the server's failed (`Failed::for_the_admin`) is read only where
/// FOR_THE_ADMIN says: every call of it in the server's sources, outside the tests, is in a
/// function it lists (by file and function, source.rs's `fn_spans`), and each it lists still calls
/// it (audit R87).
/// Why: a Failed's Display and Debug say only what whoever asked is told, so a route that formats
/// one can't pass where or why on; one that read why by name could, and only reading would find it.
/// If it fails: send why to stderr or the admin's warnings (`Failed::said`, `failing::note_file`)
/// and answer with what Display says; a function that only does so goes in FOR_THE_ADMIN, saying
/// where it sends it.
#[test]
fn only_what_is_for_the_admin_reads_why_a_file_failed() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    files_under(&src, &mut files);
    files.retain(|f| f.extension().is_some_and(|e| e == "rs"));
    let tests = source::test_files(&files);
    let mut found = std::collections::BTreeSet::new();
    for f in files.iter().filter(|f| !tests.contains(*f)) {
        let name = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("tests.rs") || name.contains("/tests/") || name.starts_with("tests/") {
            continue;
        }
        let code = source::inert(&std::fs::read_to_string(f).unwrap());
        let spans = source::fn_spans(&code);
        for (n, (line, test)) in code.lines().zip(source::test_modules(&code)).enumerate() {
            if !test && line.contains("for_the_admin(") && !line.contains("fn for_the_admin(") {
                found.insert(format!("{name}: {}", source::fn_at(&spans, n).unwrap_or("(no function)")));
            }
        }
    }
    let listed: std::collections::BTreeSet<String> = FOR_THE_ADMIN.iter().map(|(f, _)| f.to_string()).collect();
    assert_eq!(found, listed, "why a file failed read where FOR_THE_ADMIN doesn't say, or listed and read no more");
    // The scan names a call by the function it is in, a method by its type.
    let code = "impl Failed {\n    fn why(&self) -> &str {\n        self.for_the_admin()\n    }\n}\nfn f() {}\n";
    let spans = source::fn_spans(code);
    assert_eq!((source::fn_at(&spans, 2), source::fn_at(&spans, 5)), (Some("Failed::why"), Some("f")));
}

/// Guards, against the real server: a new server says, as it starts, beside its setup code, that
/// no one has chosen where the runs its logs let go of go, and what to do; `holon host` (its
/// warning and its line) and `holon policy` say "not chosen"; another setting written keeps it
/// so; `holon policy --backup none` ends the warning (said in its log at the next look), and a
/// folder after it keeps it ended; the line taken out by hand and the policy reloaded, it is not
/// chosen again; started again, the server reads the choice from its file, and doesn't warn.
/// Why: a new server deleted the runs its logs let go of for good without asking anyone, and an
/// absent `backup` read as `none` (R123).
/// If it fails: permissions.rs `Backup`, storage.rs `warnings` or `set_storage`, or the commands'
/// lines (storage.rs `host_lines`, grantcmd.rs `policy_lines`) tell a state as another.
#[test]
fn a_new_server_warns_until_an_admin_chooses_where_runs_go() {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("holon-backup-choice-{}-{stamp}", std::process::id()));
    let (home, backup) = (base.join("home"), base.join("backup"));
    std::fs::create_dir_all(&home).unwrap();
    let root = format!("file:{}", base.join("root.key").display());
    let start = |port: u16, n: u32| {
        Command::new(HOLON)
            .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", &root])
            .env("HOLON_HOME", &home)
            .env_remove("HOLON_DATA")
            .env_remove("HOLON_RUN_DIR")
            .stdout(std::fs::File::create(base.join(format!("console{n}.out"))).unwrap())
            .stderr(std::fs::File::create(base.join(format!("console{n}.err"))).unwrap())
            .spawn()
            .expect("holon serve starts")
    };
    let console = |n: u32| ["out", "err"].map(|f| std::fs::read_to_string(base.join(format!("console{n}.{f}"))).unwrap_or_default()).concat();
    let until = |n: u32, words: &str| {
        let by = Instant::now() + EVENTUALLY;
        while !console(n).contains(words) {
            assert!(Instant::now() < by, "{words:?} in the server's log: {}", console(n));
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    const WARNED: &str = "holon: warning: no backup folder is chosen: the runs each flow's log lets go of (past its keep, or its age) are deleted for good; choose a folder";
    let port = free_port();
    let mut server = Server { child: start(port, 1), dirs: vec![base.clone()], port, home: home.clone() };
    answering(&mut server.child, port, &base.join("console1.err"));
    until(1, WARNED);
    let said = console(1);
    assert!(said.contains("no accounts yet. Open the editor and set up the first admin with this code"), "beside its setup code: {said}");
    assert_eq!(said.matches(WARNED).count(), 1, "said once: {said}");

    let line = |server: &Server, args: &[&str]| server.holon(args).lines().find(|l| l.starts_with("backup ")).map(String::from).unwrap_or_default();
    let warns = |server: &Server| server.holon(&["host"]).contains("! no backup folder is chosen");
    assert!(warns(&server), "holon host shows the warning first");
    assert!(line(&server, &["host"]).contains("not chosen: the runs a log lets go of are deleted for good"), "{}", line(&server, &["host"]));
    assert!(line(&server, &["policy"]).contains("not chosen"), "{}", line(&server, &["policy"]));

    // Another setting written: still not chosen, and no backup line in the file.
    server.holon(&["policy", "--sweep-every", "1h"]);
    let mut files = Vec::new();
    files_under(&home, &mut files);
    let policy = files.into_iter().find(|f| f.file_name().is_some_and(|n| n == "holon.toml")).expect("the policy file, written");
    assert!(!std::fs::read_to_string(&policy).unwrap().contains("backup"), "no backup line written");
    assert!(warns(&server) && line(&server, &["host"]).contains("not chosen"), "another setting keeps it not chosen");

    // None, on purpose: no longer warned of, and the log says so at the next look.
    server.holon(&["policy", "--backup", "none"]);
    assert!(!warns(&server), "chosen none: no warning");
    assert!(line(&server, &["host"]).contains("none, chosen"), "{}", line(&server, &["host"]));
    until(1, "holon: no longer warning of backup-choice");
    // A folder: chosen too.
    server.holon(&["policy", "--backup", &backup.display().to_string()]);
    assert!(!warns(&server) && line(&server, &["policy"]).contains(&backup.display().to_string()), "{}", line(&server, &["policy"]));

    // The line taken out by hand, the policy reloaded: not chosen again.
    let text: String = std::fs::read_to_string(&policy).unwrap().lines().filter(|l| !l.trim_start().starts_with("backup")).map(|l| format!("{l}\n")).collect();
    std::fs::write(&policy, text).unwrap();
    server.holon(&["policy", "--reload"]);
    assert!(warns(&server) && line(&server, &["host"]).contains("not chosen"), "taken out by hand: not chosen again");

    // Chosen, and started again: read from its file, and no warning.
    server.holon(&["policy", "--backup", "none"]);
    server.stop();
    let port = free_port();
    let mut again = Server { child: start(port, 2), dirs: Vec::new(), port, home: home.clone() };
    answering(&mut again.child, port, &base.join("console2.err"));
    assert!(!warns(&again) && line(&again, &["host"]).contains("none, chosen"), "started again: {}", line(&again, &["host"]));
    again.stop();
    assert!(!console(2).contains("no backup folder is chosen"), "nothing said of it as it started again: {}", console(2));
}
