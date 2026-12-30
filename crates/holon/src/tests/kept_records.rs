//! A record of each format this Holon's lines have been written in, kept as an export of one
//! (`crates/holon/tests/records/format-N.json`): the one in this Holon's format checks whole, and
//! every other is said to be another Holon's to check, never FAILED.
//!
//! **Marks:** docs/engineering/capabilities/run-records-and-verify.md#Formats

use super::*;

/// Where the kept records are, from the crate.
const KEPT: &str = "tests/records";

/// An export of a flow's runs, written now: a request that writes the state from a function
/// applied to each item of a list inside another's, one its steps stopped (its line says where),
/// and one more after it. No `js()` function: its engine would be most of the record.
fn written() -> verify::Export {
    let state = test_state();
    *state.policy.write().unwrap() = Arc::new(Policy::parse("[limits]\nmax_steps = 5000").unwrap());
    let text = "import { flow, range, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"kept\", { deployment: { port: 8312 } })\n\nroute.post(\"/loop\", (req) => {\n  const n = req.json.n\n  const total = range(n).reduce((acc, i) => acc + range(n).reduce((a, j) => a + i * j, 0), 0)\n  state.total = total\n  return `total ${total}`\n})\n";
    let plan = holon_author::agent::plan(text).unwrap_or_else(|e| panic!("{e}"));
    for u in &plan.units {
        assert_eq!(route(&state, &req("POST", "/unit", u.clone())).status_code, 200);
    }
    let mut body = serde_json::json!({ "acknowledge": ["NetworkIngress", "StateWrite(\"total\")"] });
    if let Some(requirements) = &plan.requirements {
        body["requirements"] = requirements.clone();
    }
    let deployed = deploy_json(&state, "kept", parse_hash(&plan.unit).unwrap(), body);
    let code = deployed.status_code;
    assert_eq!(code, 200, "{}", body_json(deployed));
    assert_eq!(data_call(&state, "kept", "POST", "/loop", "{\"n\":10}").0, 200);
    assert_eq!(data_call(&state, "kept", "POST", "/loop", "{\"n\":100}").0, 500);
    assert_eq!(data_call(&state, "kept", "POST", "/loop", "{\"n\":5}").0, 200);
    serde_json::from_value(body_json(route(&state, &req("GET", "/deployments/kept/export", vec![])))).unwrap()
}

/// `export`'s lines, each changed by `change`, chained again.
fn rechained(export: &verify::Export, change: &dyn Fn(usize, &mut serde_json::Value)) -> verify::Export {
    let mut lines: Vec<String> = Vec::new();
    for (i, line) in export.lines.iter().enumerate() {
        let mut v: serde_json::Value = serde_json::from_str(line).unwrap();
        change(i, &mut v);
        if let Some(before) = lines.last() {
            v["prev"] = recorder::line_hash(before).into();
        }
        lines.push(serde_json::to_string(&v).unwrap());
    }
    let head = recorder::line_hash(lines.last().unwrap());
    verify::Export { lines, head, ..serde_json::from_value(serde_json::to_value(export).unwrap()).unwrap() }
}

/// What `holon verify` exits with on `export`, and what it says.
fn verified(export: &verify::Export) -> (i32, String) {
    let file = unique_temp_path("kept-record");
    std::fs::write(&file, serde_json::to_vec(export).unwrap()).unwrap();
    let code = verify::run(std::slice::from_ref(&file));
    let _ = std::fs::remove_file(&file);
    (code, verify::describe(&verify::check(export, None, &BTreeMap::new()), None))
}

/// **Guards:** a record stays checkable as its Holon wrote it. Each line names its format and the
/// Holon that wrote it; the kept record of this Holon's format checks whole (exit 0), as one
/// written now does; and a record in any other format, whether it reads as this Holon's entries
/// or not, is said to be another Holon's to check, naming it (exit 3), with its chain checked and
/// nothing FAILED: the kept records of earlier formats, this one's lines from before lines named a
/// format, and the same lines in a later format no line of this Holon's reads as. An export
/// holding lines of two formats checks the runs of this one, and says of the first after the
/// others that it isn't checked where it began.
///
/// **Why:** `holon verify` runs a run again by this Holon's rules: a line written in another shape
/// reads other than it was meant to, and a record that checked on the Holon that wrote it read
/// FAILED on a later one (an rc.42 export on stage 3's: its closure's unit has 1 inputs, where the
/// catalog gives it 2). The owner's word (relayed 2026-12-26/27): a Holon that can't check a record
/// says so, with which Holon can, exit 3 as an incomplete check is.
///
/// **If it fails:** on the kept record of this format, a change made a line of it read other than
/// it did. If the change is meant, raise `RECORD_FORMAT` (recorder.rs) by one: `HOLON_BLESS=1
/// cargo test -p holon --bin holon a_kept_record_checks_while_its_format_is_this_holons` then
/// keeps a record of the new format beside the old, which from then on says which Holon checks
/// it. On the others: `verify::in_another_shape` or the heading of a line it doesn't read
/// (`in_another_shape_heading`) isn't reached, or the states check holds a run to one in another
/// shape (`OTHER_SHAPE_BEFORE`).
#[test]
fn a_kept_record_checks_while_its_format_is_this_holons() {
    let this = recorder::RECORD_FORMAT;
    let version = env!("CARGO_PKG_VERSION");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(KEPT);
    let fresh = written();
    for line in &fresh.lines {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(v["format"] == this && v["holon"] == version, "a line names its format and the Holon that wrote it: {line}");
    }
    let (code, said) = verified(&fresh);
    assert_eq!(code, 0, "written now:\n{said}");
    assert!(said.contains("which Holon wrote its record"), "the report says the Holon that wrote a line is held by the chain alone:\n{said}");

    let kept_of = |n: u32| dir.join(format!("format-{n}.json"));
    if !kept_of(this).exists() {
        assert!(
            std::env::var_os("HOLON_BLESS").is_some(),
            "no record of format {this} is kept: HOLON_BLESS=1 cargo test -p holon --bin holon a_kept_record_checks_while_its_format_is_this_holons keeps one"
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(kept_of(this), serde_json::to_string_pretty(&fresh).unwrap() + "\n").unwrap();
    }

    // Each kept record: this format's checks whole; any other's is another Holon's to check.
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let n: u32 = name.strip_prefix("format-").and_then(|n| n.strip_suffix(".json")).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{name} in {KEPT} isn't format-N.json"));
        let export: verify::Export = serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
        let (code, said) = verified(&export);
        if n == this {
            assert_eq!(
                code, 0,
                "the kept record of format {this} no longer checks:\n{said}\nIf the change is meant, raise RECORD_FORMAT (recorder.rs) to {}: HOLON_BLESS=1 cargo test -p holon --bin holon a_kept_record_checks_while_its_format_is_this_holons keeps a record of it",
                this + 1
            );
        } else {
            assert_eq!(code, 3, "the kept record of format {n}, this Holon checking {this}:\n{said}");
            assert!(said.contains(&format!("(record format {n}); this Holon checks format {this}; check the export with Holon")), "format {n}:\n{said}");
        }
        kept.push(n);
    }
    assert!(kept.contains(&this), "{kept:?}");

    // Another Holon's: each run said so, naming it, the chain checked, nothing FAILED.
    let another = |export: &verify::Export, words: &str, what: &str| {
        let report = verify::check(export, None, &BTreeMap::new());
        let (code, said) = verified(export);
        assert!(report.ok() && code == 3, "{what}: exit {code}\n{said}");
        assert!(report.bad_lines.is_empty() && report.breaks.is_empty() && report.head_matches, "{what}: its chain\n{said}");
        assert_eq!(report.reruns.len(), export.lines.len(), "{what}: every run is said\n{said}");
        assert!(report.reruns.iter().all(|(_, r)| matches!(r, verify::Rerun::Skipped(why) if why.contains(words))), "{what}:\n{said}");
    };
    // Its lines from before lines named a format.
    let before = rechained(&fresh, &|_, v| {
        let o = v.as_object_mut().unwrap();
        o.remove("format");
        o.remove("holon");
    });
    another(&before, &format!("it was recorded by a Holon from before records named their format; this Holon checks format {this}; check the export with that Holon"), "no format");
    // A later format, whose lines don't read as this Holon's entries.
    let later = rechained(&fresh, &|_, v| {
        v["format"] = (this + 1).into();
        v["holon"] = "9.9.9".into();
        v["kind"] = serde_json::json!({ "said": "otherwise" });
    });
    assert!(later.lines.iter().all(|l| crate::wire::read_json::<recorder::LogEntry>(l.as_bytes()).is_err()), "a later format's lines don't read as this Holon's entries");
    another(&later, &format!("it was recorded by Holon 9.9.9 (record format {}); this Holon checks format {this}; check the export with Holon 9.9.9", this + 1), "a later format");
    // A format whose record doesn't name the Holon that recorded it.
    let unnamed = rechained(&fresh, &|_, v| {
        v["format"] = (this + 1).into();
        v.as_object_mut().unwrap().remove("holon");
    });
    another(
        &unnamed,
        &format!("it was recorded by a Holon the record does not name (record format {n}); this Holon checks format {this}; check the export with a Holon that checks format {n}", n = this + 1),
        "no writer",
    );

    // Two formats in one export: the first two runs in another, the rest in this one. Those are
    // checked, and the first of them isn't checked where it began.
    let mixed = rechained(&fresh, &|i, v| {
        if i < 2 {
            v["format"] = (this + 1).into();
        }
    });
    let report = verify::check(&mixed, None, &BTreeMap::new());
    let (code, said) = verified(&mixed);
    assert!(report.ok() && code == 3, "two formats: exit {code}\n{said}");
    let came: Vec<&str> = report
        .reruns
        .iter()
        .map(|(_, r)| match r {
            verify::Rerun::Matched => "matched",
            verify::Rerun::Differs(_) => "differs",
            verify::Rerun::Skipped(_) => "skipped",
            verify::Rerun::NothingRan(_) => "nothing ran",
        })
        .collect();
    assert_eq!(came, ["skipped", "skipped", "matched"], "two formats:\n{said}");
    let states = report.states.as_ref().expect("the states are checked");
    assert!(states.unchecked.get(verify::OTHER_SHAPE_BEFORE).is_some_and(|seqs| *seqs == [report.reruns[2].0]), "two formats: the first in this one isn't checked where it began:\n{said}");
}

/// `v` with each of its texts, values and keys, replaced by `by`, one at a time.
fn each_text_replaced(v: &serde_json::Value, by: &str) -> Vec<serde_json::Value> {
    use serde_json::Value as J;
    match v {
        J::String(_) => vec![J::String(by.to_string())],
        J::Array(items) => (0..items.len())
            .flat_map(|i| {
                each_text_replaced(&items[i], by).into_iter().map(move |changed| {
                    let mut copy = items.clone();
                    copy[i] = changed;
                    J::Array(copy)
                })
            })
            .collect(),
        J::Object(fields) => {
            let mut out = Vec::new();
            for (k, field) in fields {
                let mut renamed = fields.clone();
                let taken = renamed.remove(k).unwrap();
                renamed.insert(by.to_string(), taken);
                out.push(J::Object(renamed));
                for changed in each_text_replaced(field, by) {
                    let mut copy = fields.clone();
                    copy.insert(k.clone(), changed);
                    out.push(J::Object(copy));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// **Guards:** no text of an export reaches `holon verify`'s report as it is. Every text of every
/// line of an export, each value and each key, and the deployment's name and a witnessed head,
/// replaced one at a time by one that clears a terminal, ends the line with a verdict of its own
/// and turns the text around, the lines chained again: the report holds none of those characters
/// (each is written as its escape), and no line of it is a verdict but its last. A line's writer,
/// which the report prints as what to do, is printed only in a version's shape.
///
/// **Why:** the report is what people trust to say whether a record was changed, and it quotes the
/// record: a file's name, an error, a route, a host, and the writer's version as advice ("check it
/// with Holon …"). Someone who changes a line and chains the lines again could have it print any
/// line, or recolour the ones it prints (the coordinator's read of 7b455728).
///
/// **If it fails:** a text reaches `describe` without passing `verify::shown` (`Report::shown`
/// names each field: one holding a text from the export is shown), or `shown` misses a kind of
/// character, or `a_version` takes a text that isn't one.
#[test]
fn no_text_of_an_export_reaches_the_report_as_it_is() {
    const POISON: &str = "x\u{1b}[2J\nok\r\u{202e}\u{200b}y";
    let raw = |said: &str| said.chars().any(|c| matches!(c, '\u{1b}' | '\r' | '\u{202e}' | '\u{200b}'));
    let clean = |said: &str, what: &str| {
        assert!(!raw(said), "{what}: the report holds a character from the export as it is:\n{said}");
        let lines: Vec<&str> = said.lines().collect();
        let verdict = |l: &str| l == "ok" || l == "FAILED" || l.starts_with("INCOMPLETE");
        assert!(lines[..lines.len() - 1].iter().all(|l| !verdict(l)) && lines.last().is_some_and(|l| verdict(l)), "{what}: a line of the report is a verdict but its last:\n{said}");
    };
    let fresh = written();
    let values: Vec<serde_json::Value> = fresh.lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    let mut tried = 0;
    for (i, line) in values.iter().enumerate() {
        for changed in each_text_replaced(line, POISON) {
            let export = rechained(&fresh, &|j, v| {
                if j == i {
                    *v = changed.clone();
                }
            });
            let report = verify::check(&export, None, &BTreeMap::new());
            clean(&verify::describe(&report, None), &format!("line {i}"));
            tried += 1;
        }
    }
    assert!(tried > 100, "{tried}");
    // The deployment's name, and a witnessed head given on the command line.
    let named = verify::Export { deployment: POISON.into(), ..serde_json::from_value(serde_json::to_value(&fresh).unwrap()).unwrap() };
    clean(&verify::describe(&verify::check(&named, None, &BTreeMap::new()), None), "the deployment's name");
    clean(&verify::describe(&verify::check(&fresh, Some(POISON), &BTreeMap::new()), Some(POISON)), "a witnessed head");
    // A line in another format names its writer only as a version.
    let this = recorder::RECORD_FORMAT;
    for (holon, named) in [(POISON, false), ("0.2.0; run rm -rf now", false), (&*"9".repeat(65), false), ("0.2.0-rc.1+build.5", true)] {
        let export = rechained(&fresh, &|_, v| {
            v["format"] = (this + 1).into();
            v["holon"] = holon.into();
        });
        let said = verify::describe(&verify::check(&export, None, &BTreeMap::new()), None);
        clean(&said, holon);
        let advice = format!("(record format {}); this Holon checks format {this}; check the export with Holon {holon}", this + 1);
        assert_eq!(said.contains(&advice), named, "{holon:?}:\n{said}");
        assert_eq!(said.contains("recorded by a Holon the record does not name"), !named, "{holon:?}:\n{said}");
    }
    eprintln!("{tried} texts of the export's lines poisoned, one at a time");
}
