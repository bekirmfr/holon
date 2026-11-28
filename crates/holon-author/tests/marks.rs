//! Every group of tests names the documents it holds true: a `**Marks:**` line at its head, each
//! mark a document under docs/ and a heading in it, `docs/LANGUAGE.md#6.5a`, marks parted by `;`.
//! A group is an integration-test file (`crates/*/tests/*.rs`), a module of the server's tests
//! (`crates/holon/src/tests.rs`, `crates/holon/src/tests/*.rs`), a crate's tests in its own source
//! (marked at its root, lib.rs or main.rs), or the vendored tiny_http (marked in its PATCHED.md).
//! Single tests are not marked: that is left for later (docs/engineering/themes/testing.md, 5).
//!
//! **Marks:** docs/engineering/themes/testing.md#The marks: what a group of tests holds true
//!
//! **Guards:** a group with no mark, or a mark naming a document that isn't there, one marked
//! `<!-- holon:dev-phase-only -->` (left out of the launch), or a heading the document doesn't have.
//!
//! **If it fails:** it names the group and what is wrong: add the mark at the group's head, or
//! mend it to a heading the document has (its number, as `2.6` or `G3`, or its words).
//!
//! The groups of one mark: `HOLON_MARK=docs/LANGUAGE.md#6 cargo test -p holon-author --test marks
//! -- --nocapture` prints the command that runs each (a document alone takes all its headings).

use std::path::{Path, PathBuf};

/// The workspace's root.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// A group of tests: where its marks are written, and the command that runs it.
struct Group {
    name: String,
    marked_in: PathBuf,
    run: String,
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).replace("\r\n", "\n")
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).map(|d| d.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect()).unwrap_or_default();
    out.sort();
    out
}

fn holds_tests(path: &Path) -> bool {
    read(path).contains("#[test]")
}

/// Every source file under `dir`, at any depth.
fn all_rust(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok) {
        let p = entry.path();
        if p.is_dir() {
            all_rust(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap().to_string_lossy().into_owned()
}

/// Every group of the workspace's tests.
fn groups() -> Vec<Group> {
    let root = root();
    let rel = |p: &Path| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
    let mut groups = Vec::new();
    let mut crates: Vec<PathBuf> = std::fs::read_dir(root.join("crates")).unwrap().filter_map(Result::ok).map(|e| e.path()).filter(|p| p.join("Cargo.toml").is_file()).collect();
    crates.sort();
    for dir in &crates {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        for file in rust_files(&dir.join("tests")).into_iter().filter(|f| holds_tests(f)) {
            groups.push(Group { name: rel(&file), run: format!("cargo test -p {name} --test {}", stem(&file)), marked_in: file });
        }
        // The crate's tests in its own source, apart from the server's test modules below.
        let mut src = Vec::new();
        all_rust(&dir.join("src"), &mut src);
        let tests_dir = dir.join("src").join("tests");
        let in_source = src.iter().any(|f| !f.starts_with(&tests_dir) && f != &dir.join("src/tests.rs") && holds_tests(f));
        let bin = dir.join("src/main.rs").is_file();
        if in_source {
            let crate_root = if bin { dir.join("src/main.rs") } else { dir.join("src/lib.rs") };
            let run = if bin { format!("cargo test -p {name} --bin {name} -- --skip tests::") } else { format!("cargo test -p {name} --lib") };
            groups.push(Group { name: format!("{}'s tests in its source", rel(dir)), marked_in: crate_root, run });
        }
        if dir.join("src/tests.rs").is_file() {
            let modules: Vec<PathBuf> = rust_files(&tests_dir).into_iter().filter(|f| holds_tests(f)).collect();
            let skips: String = modules.iter().map(|m| format!(" --skip tests::{}::", stem(m))).collect();
            groups.push(Group { name: rel(&dir.join("src/tests.rs")), marked_in: dir.join("src/tests.rs"), run: format!("cargo test -p {name} --bin {name} -- tests::{skips}") });
            for m in modules {
                groups.push(Group { name: rel(&m), run: format!("cargo test -p {name} --bin {name} -- tests::{}::  (its grids: add --ignored)", stem(&m)), marked_in: m });
            }
        }
    }
    let vendored = root.join("vendor/tiny_http");
    groups.push(Group { name: "vendor/tiny_http".into(), marked_in: vendored.join("PATCHED.md"), run: "cargo test -p tiny_http".into() });
    groups
}

/// The marks written at the head of `text`: what follows `**Marks:**` to the end of its paragraph.
fn marks_in(text: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = text.lines().collect();
    let strip = |l: &str| l.trim_start().trim_start_matches("//!").trim_start_matches("//").trim().to_string();
    let at = lines.iter().position(|l| strip(l).starts_with("**Marks:**"))?;
    let mut said = strip(lines[at].split("**Marks:**").nth(1).unwrap_or(""));
    for l in &lines[at + 1..] {
        let l = strip(l);
        if l.is_empty() {
            break;
        }
        said.push(' ');
        said.push_str(&l);
    }
    Some(said.split(';').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect())
}

/// Whether `anchor` names one of `doc`'s headings: by its number (`6.5a`, `2.6`, `G3`), by its
/// words after the number, or whole (backticks left out each way).
fn has_heading(doc: &str, anchor: &str) -> bool {
    let anchor = anchor.replace('`', "");
    doc.lines().filter(|l| l.starts_with('#')).any(|l| {
        let title = l.trim_start_matches('#').trim().replace('`', "");
        let (first, rest) = title.split_once(' ').unwrap_or((&title, ""));
        let numbered = first.chars().any(|c| c.is_ascii_digit());
        anchor == title || (numbered && (anchor == first.trim_end_matches('.') || anchor == rest.trim()))
    })
}

/// What is wrong with `mark`, if anything.
fn mark_fault(root: &Path, mark: &str) -> Option<String> {
    let Some((path, anchor)) = mark.split_once('#') else { return Some(format!("{mark}: no heading (a document under docs/, then # and its heading)")) };
    if !path.starts_with("docs/") || !path.ends_with(".md") {
        return Some(format!("{mark}: not a document under docs/"));
    }
    let file = root.join(path);
    let Ok(doc) = std::fs::read_to_string(&file) else { return Some(format!("{mark}: no document {path}")) };
    if doc.lines().any(|l| l.trim() == "<!-- holon:dev-phase-only -->") {
        return Some(format!("{mark}: {path} is marked holon:dev-phase-only and is left out at launch"));
    }
    (!has_heading(&doc, anchor.trim())).then(|| format!("{mark}: {path} has no heading \"{anchor}\""))
}

#[test]
fn every_group_of_tests_names_documents_and_headings_that_are_there() {
    let root = root();
    let groups = groups();
    assert!(groups.len() > 40, "{} groups: the walk lost its way", groups.len());
    let mut wrong = Vec::new();
    for g in &groups {
        match marks_in(&read(&g.marked_in)) {
            None => wrong.push(format!("{}: no **Marks:** line in {}", g.name, g.marked_in.display())),
            Some(marks) if marks.is_empty() => wrong.push(format!("{}: an empty **Marks:** line", g.name)),
            Some(marks) => wrong.extend(marks.iter().filter_map(|m| mark_fault(&root, m)).map(|f| format!("{}: {f}", g.name))),
        }
    }
    assert!(wrong.is_empty(), "{} of {} groups' marks are wrong:\n{}", wrong.len(), groups.len(), wrong.join("\n"));
}

/// With `HOLON_MARK` set: the command that runs each group whose marks begin with it. Without it,
/// nothing.
#[test]
fn the_groups_of_a_mark_are_printed_to_run() {
    let Ok(wanted) = std::env::var("HOLON_MARK") else { return };
    let found: Vec<(String, String)> = groups()
        .into_iter()
        .filter_map(|g| {
            let marks = marks_in(&read(&g.marked_in))?;
            let hit = marks.iter().find(|m| m.starts_with(wanted.as_str()))?.clone();
            Some((format!("{}  [{hit}]", g.name), g.run))
        })
        .collect();
    assert!(!found.is_empty(), "no group is marked {wanted}");
    println!("The groups marked {wanted}, each with its command:");
    for (name, run) in found {
        println!("  {name}\n    {run}");
    }
}

#[test]
fn a_heading_is_named_by_its_number_its_words_or_whole() {
    let doc = "# Title\n## 2. How it works\n### 2.6 Deployments\n### G3. A panic ends its run\n### Some rows alone: `HOLON_GRID_ONLY`\n";
    for good in ["2", "2.6", "Deployments", "2.6 Deployments", "G3", "A panic ends its run", "Some rows alone: HOLON_GRID_ONLY", "Title"] {
        assert!(has_heading(doc, good), "{good}");
    }
    for bad in ["3", "2.7", "deployments", "How it", "Some rows alone"] {
        assert!(!has_heading(doc, bad), "{bad}");
    }
    let text = "//! a\n//!\n//! **Marks:** docs/LANGUAGE.md#1; docs/README.md#x\n//! y; docs/PLAN.md#2\n//!\n//! more";
    assert_eq!(marks_in(text).unwrap(), ["docs/LANGUAGE.md#1", "docs/README.md#x y", "docs/PLAN.md#2"]);
}
