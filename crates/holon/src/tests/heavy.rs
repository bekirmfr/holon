//! The heavy tests and the file rules that decide what a change runs (CLAUDE.md, "Heavy tests"):
//! the tests marked heavy are the ones .github/workflows/heavy.yml runs, every path
//! .github/file-rules.txt names is there, and what Rust reads from docs/ and editor/ is code
//! under those rules.
//!
//! **Marks:** docs/engineering/themes/testing.md#1

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The start of the mark a heavy test carries, as `#[ignore = "heavy: why"]`.
const MARK: &str = "#[ignore = \"heavy:";

/// Folders under editor/ a build writes, never committed.
const GENERATED: &[&str] = &["editor/dist", "editor/wasm", "editor/node_modules"];

pub(super) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.rs` file under `dir`, past what a build writes.
pub(super) fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_none_or(|n| n != "target") {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The path from the root, with forward slashes.
fn shown(path: &Path) -> String {
    path.strip_prefix(root()).unwrap_or(path).display().to_string().replace('\\', "/")
}

/// The sections of .github/file-rules.txt, each with its entries in order.
fn file_rules() -> BTreeMap<String, Vec<String>> {
    let text = std::fs::read_to_string(root().join(".github/file-rules.txt")).unwrap();
    let mut rules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
            rules.entry(section.clone()).or_default();
        } else {
            rules.entry(section.clone()).or_default().push(line.to_string());
        }
    }
    rules
}

/// Whether `path` is in `group` as what-changed.sh decides it: the longest entry holding it is
/// the group's, not its -not section's. An entry ending in / holds everything under it.
fn within(rules: &BTreeMap<String, Vec<String>>, group: &str, path: &str) -> bool {
    let best = |section: &str| {
        rules.get(section).into_iter().flatten().filter(|e| if e.ends_with('/') { path.starts_with(e.as_str()) } else { path == e.as_str() }).map(String::len).max().unwrap_or(0)
    };
    best(group) > best(&format!("{group}-not"))
}

/// **Guards:** what a Rust test or build reads from docs/ or editor/ is code under the file
/// rules: a pull request changing it runs the Rust tests, not the shortcut of a change to
/// documents alone or to the editor alone. Read: a path a Rust source names in a string, reached
/// by `../` or from the root (`include_str!("../../../docs/…")`, `.join("../../editor/src/…")`,
/// `"docs/manual/…"`), that is there.
///
/// **Why:** a pull request touching only documents runs nothing, and one touching only the
/// editor runs no Rust tests but one (CLAUDE.md, "Heavy tests"). A page or a fixture a Rust test
/// reads, left in [inert] or [editor], would let a change that breaks that test through green.
///
/// **If it fails:** it names the file and the path it reads: put the path in [inert-not] or
/// [editor-not] in .github/file-rules.txt.
#[test]
fn what_rust_reads_from_the_docs_or_the_editor_is_code() {
    let root = root();
    let rules = file_rules();
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    let mut wrong = Vec::new();
    let mut reads = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        // Every string between quotes; a stray quote only shifts which pieces are looked at,
        // and a piece counts only if, once its leading `$CARGO_MANIFEST_DIR/` and `../` are
        // taken off, it names a path under docs/ or editor/ that is there.
        for piece in text.split('"').skip(1).step_by(2) {
            let mut path = piece.trim_start_matches("$CARGO_MANIFEST_DIR/");
            while let Some(rest) = path.strip_prefix("../") {
                path = rest;
            }
            // The folders themselves, bare, are where a scan starts looking, not a path read.
            let named = path.trim_end_matches('/');
            if !(path.starts_with("docs/") || path.starts_with("editor/")) || named == "docs" || named == "editor" || path.contains(char::is_whitespace) {
                continue;
            }
            // What a build writes there is never in a change (the built editor the server
            // embeds is built in the editor's own job, which every change but documents runs).
            if GENERATED.iter().any(|g| path.trim_end_matches('/') == *g || path.starts_with(&format!("{g}/"))) {
                continue;
            }
            let on_disk = root.join(path);
            let path = if on_disk.is_dir() { format!("{}/", path.trim_end_matches('/')) } else if on_disk.is_file() { path.to_string() } else { continue };
            reads += 1;
            // A folder is read whole: any file under it is code.
            let probe = if path.ends_with('/') { format!("{path}any.md") } else { path.clone() };
            if within(&rules, "inert", &probe) || within(&rules, "editor", &probe) {
                wrong.push(format!("{} reads {path}, which .github/file-rules.txt counts as not code", shown(file)));
            }
        }
    }
    assert!(reads >= 8, "only {reads} reads of docs/ or editor/ found: is the scan reading the sources?");
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// **Guards:** the tests marked heavy (`#[ignore = "heavy: …"]`, which every change's run skips)
/// are exactly the tests .github/workflows/heavy.yml runs, each by its full name; and every path
/// .github/file-rules.txt names is there, in a section what-changed.sh reads, never in a group
/// and its -not section both; and the grids' sizes what-changed.sh writes (`size=`) are the ones
/// the grids know (`GRID_SIZES`), handed to them as `HOLON_GRIDS`.
///
/// **Why:** a heavy test is run only where the workflow names it. A test marked heavy and not
/// named there, or renamed, runs nowhere, and nothing says so; a test named there and no longer
/// marked runs in every change's run too, and `--exact` passes a name that matches nothing. A
/// rule naming a path that was moved stops deciding anything, as quietly. A size the grids don't
/// know fails them on every change; one never handed to them leaves them at the full set.
///
/// **If it fails:** it names the test, the path or the size. Mark the test, or name it in the
/// workflow's `GRIDS` or `RECORDS`, or take it out of both; fix the path in file-rules.txt; make
/// what-changed.sh write the sizes of `GRID_SIZES`, and the grids' step give it as `HOLON_GRIDS`.
#[test]
fn the_heavy_tests_and_the_file_rules_name_what_is_there() {
    let root = root();
    let mut wrong = Vec::new();

    // The tests marked heavy, by their full name in the `holon` binary the workflow runs.
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    let src = root.join("crates/holon/src");
    let mut marked = BTreeSet::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with(MARK) {
                continue;
            }
            let Some(name) = lines[i + 1..].iter().find_map(|l| l.trim_start().strip_prefix("fn ").and_then(|f| f.split('(').next())) else {
                wrong.push(format!("{}:{}: a heavy mark on no function", shown(file), i + 1));
                continue;
            };
            // The workflow runs `cargo test -p holon --bin holon`: a heavy test lives in that
            // binary, at the top of its file's module, so its name follows from its file's path.
            let Ok(rel) = file.strip_prefix(&src) else {
                wrong.push(format!("{}: `{name}` is marked heavy outside crates/holon/src, which the heavy run doesn't build", shown(file)));
                continue;
            };
            if line.starts_with(char::is_whitespace) {
                wrong.push(format!("{}: `{name}` is marked heavy inside a module of its file: put it at the top of a file, as the heavy run names it by its file", shown(file)));
                continue;
            }
            let module = rel.with_extension("").display().to_string().replace('\\', "/");
            let module: Vec<&str> = module.split('/').filter(|p| *p != "mod" && *p != "main").collect();
            marked.insert(module.into_iter().chain([name]).collect::<Vec<_>>().join("::"));
        }
    }
    assert!(marked.len() >= 5, "only {} tests found marked heavy: is the scan reading the sources?", marked.len());

    // The tests the workflow names: every `a::b` path in it.
    let workflow = std::fs::read_to_string(root.join(".github/workflows/heavy.yml")).unwrap();
    let named: BTreeSet<String> = workflow
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .filter(|w| w.contains("::") && !w.starts_with(':') && !w.ends_with(':'))
        .map(str::to_string)
        .collect();
    for test in marked.difference(&named) {
        wrong.push(format!("{test} is marked heavy and .github/workflows/heavy.yml doesn't run it"));
    }
    for test in named.difference(&marked) {
        wrong.push(format!(".github/workflows/heavy.yml runs {test}, which no test marked heavy is"));
    }

    // The file rules: every entry there, every section one what-changed.sh reads.
    let rules = file_rules();
    let script = std::fs::read_to_string(root.join(".github/what-changed.sh")).unwrap();

    // The grids' sizes: each word what-changed.sh writes after `size=` is one the grids know, and
    // each they know is written (its comments aside); the grids' step hands it to them.
    let written: BTreeSet<&str> = script
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(|l| l.match_indices("size=").map(move |(i, _)| l[i + "size=".len()..].split(|c: char| !c.is_ascii_lowercase()).next().unwrap()))
        .filter(|w| !w.is_empty())
        .collect();
    let known: BTreeSet<&str> = super::semantics::GRID_SIZES.iter().map(|(name, _)| *name).collect();
    for size in written.difference(&known) {
        wrong.push(format!(".github/what-changed.sh writes size={size}, which the grids don't know (GRID_SIZES)"));
    }
    for size in known.difference(&written) {
        wrong.push(format!(".github/what-changed.sh never writes size={size}, a size the grids know (GRID_SIZES)"));
    }
    if !workflow.contains("HOLON_GRIDS: ${{ steps.changed.outputs.size }}") {
        wrong.push(".github/workflows/heavy.yml doesn't give the grids what-changed.sh's size as HOLON_GRIDS".to_string());
    }
    for (section, entries) in &rules {
        let group = section.strip_suffix("-not").unwrap_or(section);
        if !script.contains(&format!("\"{group}\"")) {
            wrong.push(format!(".github/file-rules.txt has a section [{section}], which what-changed.sh doesn't read"));
        }
        for entry in entries {
            let path = root.join(entry.trim_end_matches('/'));
            let there = if entry.ends_with('/') { path.is_dir() } else { path.is_file() };
            if !there {
                wrong.push(format!(".github/file-rules.txt, [{section}]: {entry} isn't there"));
            }
            if section.ends_with("-not") && rules.get(group).is_some_and(|g| g.contains(entry)) {
                wrong.push(format!(".github/file-rules.txt: {entry} is in [{group}] and [{section}] both"));
            }
        }
    }

    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
