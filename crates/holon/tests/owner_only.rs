//! What the server writes is its owner's alone, against the real server: `holon serve` started as
//! it is installed, a flow deployed with `holon deploy` that leaves something in every kind of
//! file a run leaves, requests sent over sockets, then every file under its home looked at
//! (docs/L4s/at-rest-encryption-L4.md §1.2, step 0), and what it keeps sealed: every table
//! (step 2), every line log (step 3) and the content store (step 4). A test binary of its own, as
//! data_plane.rs.
//!
//! **Marks:** docs/engineering/themes/security.md#2.8

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod common;
use common::{answering, free_port, raw_http, status, EVENTUALLY};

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
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The server's home: stopped and taken away when dropped.
struct Server {
    child: Child,
    home: PathBuf,
    outside: PathBuf,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
        let _ = std::fs::remove_dir_all(&self.outside);
        let _ = std::fs::remove_file(self.home.with_extension("err"));
    }
}

impl Server {
    /// `holon <args>` as this server's own command line: its home, its port.
    fn holon(&self, args: &[&str]) {
        let out = Command::new(HOLON).args(args).env("HOLON_HOME", &self.home).env_remove("HOLON_DATA").env_remove("HOLON_RUN_DIR").output().expect("holon runs");
        assert!(out.status.success(), "holon {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}

/// Guards: every file the server writes under its home (the data folder, its keys, the command
/// line's own files) is readable by its owner only: `0o600`, or on Windows a protected DACL
/// granting its owner and SYSTEM, nothing inherited from the folder.
/// Why: the folder's own permissions are the user's (a home folder others may list, a share);
/// on Windows a file made with plain `OpenOptions` or `fs::write` takes the folder's ACL, so one
/// writer that forgets leaves what it writes readable by whoever may read the folder.
/// If it fails: the file it names was written past `sealing::write_private`, `write_aside`,
/// `append_private` or `holon_host::write_atomically`, or one of those stopped restricting it.
#[test]
fn every_file_the_server_writes_is_its_owners_alone() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let home = std::env::temp_dir().join(format!("holon-owner-only-{}-{stamp}", std::process::id()));
    // The test's own files (the flow's text) beside it, not in it: they are not the server's.
    let outside = std::env::temp_dir().join(format!("holon-owner-only-texts-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let port = free_port();
    let said = home.with_extension("err");
    let child = Command::new(HOLON)
        .args(["serve", "--at", &format!("127.0.0.1:{port}"), "--root-key", &format!("file:{}", home.join("root.key").display())])
        .env("HOLON_HOME", &home)
        .env_remove("HOLON_DATA")
        .env_remove("HOLON_RUN_DIR")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .expect("holon serve starts");
    let mut server = Server { child, home: home.clone(), outside: outside.clone(), port };
    answering(&mut server.child, port, &said);

    // State, a collection, console lines, a waiting run and its event; runs enough that the log
    // seals its older ones into a segment.
    let flow_port = free_port();
    let text = format!(
        r#"import {{ action, event, flow, route }} from "holon"
import state from "state"
import notes from "collection:notes"

flow("kept", {{ deployment: {{ port: {flow_port} }} }})

route.post("/note", (req) => {{
  console.log("noted", req.json.text)
  state.last = req.json.text
  notes[req.json.text] = {{ text: req.json.text }}
  const started = waits(req.json)
  return `/done/${{started.waiting.done}}`
}})

route.post("/bump", () => {{
  state.n = (state.n ?? 0) + 1
  return state.n
}})

export const waits = action(async (note) => {{
  const done = await event("done", {{ expires: "1d" }})
  state.done = {{ text: note.text, how: done.how }}
}})

route.get("/done/:token", () => "done", {{ resumes: "done" }})
"#
    );
    let file = outside.join("kept.holon.ts");
    std::fs::write(&file, &text).unwrap();
    let file = file.display().to_string();
    let at = server.port.to_string();
    server.holon(&["deploy", &file, "--server", &at, "--approve"]);
    server.holon(&["flows", "save", &file, "--name", "kept-copy", "--server", &at]);
    let until = Instant::now() + EVENTUALLY;
    while status(&post(flow_port, "/bump", "{}")) != 200 {
        assert!(Instant::now() < until, "kept answers on {flow_port}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let answered = post(flow_port, "/note", r#"{"text":"first"}"#);
    assert_eq!(status(&answered), 200, "{answered}");
    let resume = answered.rsplit("\r\n\r\n").next().unwrap().trim_matches('"').to_string();
    let waiting = post(flow_port, "/note", r#"{"text":"second"}"#);
    assert_eq!(status(&waiting), 200, "a run left waiting: {waiting}");
    let done = get(flow_port, &resume);
    assert_eq!(status(&done), 200, "the first run resumed at {resume}: {done}");
    // Past twice the 128 the hot file keeps (recorder.rs `HOT`): a cut seals the older ones.
    for _ in 0..300 {
        assert_eq!(status(&post(flow_port, "/bump", "{}")), 200);
    }
    // The control: the kinds of file this means to look at, each looked for until it is there, not
    // slept for. Some are written on their own time: console lines about once a second on a thread
    // of their own (logs.rs), a sealed segment once a cut seals the older runs (recorder.rs). And
    // every file listed is read below, so it waits too for what a sleep let finish: no file
    // written aside (`.tmp-`, `.cut-`, sealing.rs), renamed in or gone a moment later (a cut
    // renames its segment in, then the file it leaves); no line log only just made, which is
    // made, then restricted to its owner, then written (sealing.rs `append_private`).
    let data = home.join("data");
    let logs = data.join("deployments.logs");
    let line_log = |f: &Path| f.extension().is_some_and(|e| e == "jsonl") && (f.parent() == Some(logs.as_path()) || f.parent() == Some(data.as_path()));
    let aside = |f: &Path| f.file_name().is_some_and(|n| n.to_string_lossy().contains(".tmp-") || n.to_string_lossy().contains(".cut-"));
    let kinds: [Kind; 9] = [
        ("the run log", |f| f.ends_with("deployments.logs/kept.jsonl")),
        ("a sealed segment", |f| f.contains("deployments.logs/kept.sealed/") && f.ends_with(".jsonl.gz")),
        ("console lines", |f| f.ends_with("deployments.logs/kept.console.jsonl")),
        ("events", |f| f.ends_with("deployments.logs/kept.events.jsonl")),
        ("the deployments", |f| f.ends_with("/deployments.json")),
        ("saved flows", |f| f.ends_with("/flows.json")),
        ("the store's values", |f| f.contains("/store/values/")),
        ("the state head", |f| f.ends_with("deployments.state/kept")),
        ("the activity", |f| f.ends_with("/deployments.activity.jsonl")),
    ];
    let until = Instant::now() + EVENTUALLY;
    let mut files = Vec::new();
    loop {
        files.clear();
        files_under(&home, &mut files);
        let seen: Vec<String> = files.iter().map(|f| f.to_string_lossy().replace('\\', "/")).collect();
        let missing: Vec<&str> = kinds.iter().filter(|(_, is)| !seen.iter().any(|f| is(f))).map(|(what, _)| *what).collect();
        let under_way: Vec<&PathBuf> = files.iter().filter(|f| aside(f) || (line_log(f) && std::fs::metadata(f).map_or(true, |m| m.len() == 0))).collect();
        if missing.is_empty() && under_way.is_empty() {
            break;
        }
        assert!(Instant::now() < until, "{missing:?} not among the files looked at, {under_way:#?} still being written: {files:#?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    // Only a journal segment may go between the listing and its reading (`settled`); each kind of
    // file is still read at least once, so a skip can't empty the test.
    let journal = data.join("store").join("values").join("journal");
    let looked: Vec<(&PathBuf, bool)> = files.iter().filter_map(|f| settled(f, &journal, holon_host::is_owners_alone(f)).map(|alone| (f, alone))).collect();
    let read: Vec<String> = looked.iter().map(|(f, _)| f.to_string_lossy().replace('\\', "/")).collect();
    let unread: Vec<&str> = kinds.iter().filter(|(_, is)| !read.iter().any(|f| is(f))).map(|(what, _)| *what).collect();
    assert!(unread.is_empty(), "{unread:?} listed, but none of them read: {files:#?}");
    let open: Vec<&PathBuf> = looked.iter().filter(|(_, alone)| !alone).map(|(f, _)| *f).collect();
    // Said by folder, with an example each: a writer leaves many files alike (the store's values).
    let mut by_folder = std::collections::BTreeMap::<String, (usize, String)>::new();
    for f in &open {
        let folder = f.parent().unwrap().strip_prefix(&home).unwrap().display().to_string();
        let e = by_folder.entry(folder).or_insert((0, f.file_name().unwrap().to_string_lossy().into_owned()));
        e.0 += 1;
    }
    assert!(open.is_empty(), "readable by more than its owner, of {} files (folder: how many, one of them): {by_folder:#?}", files.len());

    // And every table in the data folder is sealed (at_rest.rs, step 2): only the keyring itself,
    // its keys wrapped, is kept as it is.
    let tables: Vec<&PathBuf> = files.iter().filter(|f| f.parent() == Some(data.as_path()) && f.extension().is_some_and(|e| e == "json")).collect();
    assert!(tables.iter().any(|f| f.ends_with("deployments.json")) && tables.iter().any(|f| f.ends_with("keys.json")), "{tables:#?}");
    let plain: Vec<&&PathBuf> = tables.iter().filter(|f| !f.ends_with("keys.json") && !std::fs::read(f).unwrap().starts_with(b"HLA1")).collect();
    assert!(plain.is_empty(), "tables not sealed: {plain:#?}");

    // And every line log a line at a time (step 3): the run log, events, console lines, the
    // activity, the access history; a run log's segments whole. The witness's queue and receipts
    // (deployments.heads/) hold only hashes, and stay as they are (§2.5).
    let line_logs: Vec<&PathBuf> = files.iter().filter(|f| line_log(f)).collect();
    for want in ["kept.jsonl", "kept.events.jsonl", "kept.console.jsonl", "deployments.activity.jsonl"] {
        assert!(line_logs.iter().any(|f| f.ends_with(want)), "{want} is among the line logs looked at: {line_logs:#?}");
    }
    for f in &line_logs {
        let text = std::fs::read_to_string(f).unwrap();
        assert!(!text.is_empty() && text.lines().all(|l| l.starts_with("a1.") || l.starts_with("r2.")), "{} holds a line not sealed", f.display());
    }
    let segments: Vec<&PathBuf> = files.iter().filter(|f| f.to_string_lossy().ends_with(".jsonl.gz")).collect();
    assert!(!segments.is_empty() && segments.iter().all(|f| std::fs::read(f).unwrap().starts_with(b"HLA1")), "segments sealed whole: {segments:#?}");

    // And the content store (step 4): its units, values and file texts each sealed whole, its
    // packs' blocks and index (a pack begins HOLONPK2); each named by 64 hex, a keyed hash.
    let store = data.join("store");
    let in_store: Vec<&PathBuf> = files.iter().filter(|f| f.starts_with(&store)).collect();
    assert!(in_store.iter().any(|f| f.parent() == Some(store.as_path())) && in_store.iter().any(|f| f.parent() == Some(store.join("values").as_path())), "units and values: {in_store:#?}");
    for f in &in_store {
        let Some(bytes) = settled(f, &journal, std::fs::read(f)) else { continue };
        let name = f.file_name().unwrap().to_string_lossy();
        if f.extension().is_some_and(|e| e == "pack") {
            assert!(bytes.starts_with(b"HOLONPK2"), "{} not a sealed pack", f.display());
        } else if f.extension().is_some_and(|e| e == "journal") {
            // The values runs put lately (holon-host's journal.rs): each record sealed whole.
            assert!(bytes.starts_with(b"HOLONJ1\n"), "{} not a journal", f.display());
            let records = holon_host::journal::records(&bytes[8..]);
            assert!(!records.is_empty() && records.iter().all(|r| r.starts_with(b"HLA1")), "{} holds a record not sealed", f.display());
        } else {
            assert!(name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()), "{} not named by a keyed hash", f.display());
            assert!(bytes.starts_with(b"HLA1"), "{} not sealed", f.display());
        }
    }
}

/// What reading `f` gave, or none if it is a journal segment (under `journal`) gone since it was
/// listed: a strict run's commit opens a segment, and the store settles its journal every two
/// seconds and removes each segment settled, so the last runs' segment may go as the files are
/// looked at. Any other file gone, or any other error, fails.
fn settled<T>(f: &Path, journal: &Path, read: std::io::Result<T>) -> Option<T> {
    match read {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && f.parent() == Some(journal) => None,
        Err(e) => panic!("{}: {e}", f.display()),
    }
}
