//! The commands that look after this installation rather than serve: `version`, `update` and
//! `uninstall`. They match what the release installers (cargo-dist, dist-workspace.toml) do:
//! the binary in `~/.holon/bin`, that folder on PATH, and an install receipt
//! (`holon-receipt.json`) recording where it went. Releases before 0.1.0-rc.4 installed it as
//! `holon-server`, with a `holon-server-receipt.json`: updating from one of those runs this
//! release's installer (published under the old name too), and what's left of the old install
//! (its receipt) goes on the next update or uninstall.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use axoupdater::{AxoUpdater, ReleaseSource, ReleaseSourceType, UpdateRequest, Version};

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP: &str = "holon";
/// The name releases before 0.1.0-rc.4 installed, now an alias (src/bin/holon-server.rs).
const LEGACY_APP: &str = "holon-server";
const OWNER: &str = "bekirmfr";
const REPO: &str = "holon";


/// The exit code, when `args` (after the program name) is one of these commands.
const VERSION_USAGE: &str = "usage: holon version [--steps]

  Prints this build's version (holon --version and holon -V too).

  --steps                  print instead the shape of each kind of step this build runs: one
                           line a kind, its name, a fingerprint and its shape (its inputs and
                           outputs, and the rest the check of a deployed flow's steps holds a step
                           of it to), made from the build's own catalog. Two builds that print a
                           kind alike run its steps alike; one whose line differs may not run a
                           flow's steps of that kind built before it, and pauses that flow. Not
                           every reason a flow pauses is a kind's shape: the list shows some, not all.";

const UPDATE_USAGE: &str = "usage: holon update [--check] [--pre] [--to VERSION]

  Installs the newest release in place of this one, from the project's GitHub releases. A
  pre-release build follows pre-releases; a full release, only full releases. A running holon
  serve goes on running this one until it is started again.

  --check                  only say whether there is a newer release, installing nothing; when
                           there is, what it changes (its notes' titles, and its page), and
                           which flows on the server your commands talk to it would pause, at
                           which kinds of step, from the list of step shapes published with it
                           (holon version --steps). That list shows some pauses, not all: the
                           new release's own check, when the server starts on it, is the whole
                           answer
  --pre                    follow pre-releases too
  --to VERSION             install that release instead (0.1.0-rc.32)

  HOLON_GITHUB_TOKEN, if set, signs its requests to GitHub, past the limit on unsigned ones.

examples:
  holon update --check
  holon update
  holon update --to 0.1.0-rc.31";

const UNINSTALL_USAGE: &str = "usage: holon uninstall [--purge [--data DIR]] [--yes]

  Removes holon: this program, and the installer's alias and receipt beside it. Your data stays,
  unless --purge. It says what it will remove, and asks first.

  --purge                  remove your data too, and the rest of ~/.holon: keys, run files,
                           tokens, the MCP host list; and the root key the server kept in the
                           OS key store (or the secrets key an older release kept there)
  --data DIR               the data folder --purge removes, if not ~/.holon/data [HOLON_DATA]
  --yes                    go ahead without asking (also -y)

examples:
  holon uninstall
  holon uninstall --purge --yes";

pub(crate) fn dispatch(args: &[String]) -> Option<i32> {
    let help = |text: &str| {
        println!("{text}");
        Some(0)
    };
    if args.get(1..).unwrap_or_default().iter().any(|a| a == "--help" || a == "-h") {
        match args.first().map(String::as_str) {
            Some("version") => return help(VERSION_USAGE),
            Some("update") => return help(UPDATE_USAGE),
            Some("uninstall") => return help(UNINSTALL_USAGE),
            _ => {}
        }
    }
    let result = match args.first().map(String::as_str) {
        Some("version" | "--version" | "-V") => match args.get(1..).unwrap_or_default() {
            [] => {
                println!("holon {VERSION}");
                Ok(())
            }
            [steps] if steps == "--steps" => {
                print!("{}", holon_core::step_shapes());
                Ok(())
            }
            [other, ..] => Err(format!("version takes --steps or nothing, not {other:?}\n\n{VERSION_USAGE}")),
        },
        Some("update") => update(&args[1..]),
        Some("uninstall") => uninstall(&args[1..]),
        _ => return None,
    };
    Some(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("holon: {e}");
            1
        }
    })
}

// ---- update ----

fn update(args: &[String]) -> Result<(), String> {
    let (mut check, mut pre, mut to) = (false, false, None);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--check" => check = true,
            "--pre" => pre = true,
            "--to" => to = Some(args.next().ok_or("--to needs a version, e.g. 0.1.0")?.trim_start_matches('v').to_string()),
            other => return Err(format!("update: no option {other:?} (holon update --help says how)")),
        }
    }
    let current = Version::parse(VERSION).map_err(|e| format!("this build's version {VERSION:?}: {e}"))?;
    let request = match to {
        Some(v) => UpdateRequest::SpecificVersion(v),
        // A pre-release build follows pre-releases; a full release, only full releases.
        None if pre || !current.pre.is_empty() => UpdateRequest::LatestMaybePrerelease,
        None => UpdateRequest::Latest,
    };
    let mut updater = AxoUpdater::new_for(APP);
    updater.set_release_source(ReleaseSource {
        release_type: ReleaseSourceType::GitHub,
        owner: OWNER.into(),
        name: REPO.into(),
        app_name: APP.into(),
    });
    if let Ok(token) = std::env::var("HOLON_GITHUB_TOKEN").or_else(|_| std::env::var("HOLON_SERVER_GITHUB_TOKEN")) {
        updater.set_github_token(&token);
    }

    if check {
        updater.configure_version_specifier(request);
        let newest = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(updater.query_new_version())
            .map_err(|e| format!("could not look up the releases: {e}"))?
            .cloned()
            .ok_or("no release found")?;
        if newest <= current {
            println!("holon {VERSION} is up to date");
            return Ok(());
        }
        println!("holon {VERSION}: {newest} is available (holon update installs it)");
        // What it would pause, before it is installed: its list of step shapes, published beside
        // it, against the flows on the server this user's commands talk to.
        let newest = newest.to_string();
        for line in check_lines(&newest, &release_page(&newest), &fetch_shapes(&newest), &server_flows()) {
            println!("{line}");
        }
        return Ok(());
    }

    // Updating runs the release's installer into the folder this copy was installed to, which
    // only the receipt knows: a copy unpacked by hand is updated by hand.
    let exe = this_exe()?;
    let receipt = Receipt::find(APP).ok_or_else(|| {
        format!(
            "{} wasn't installed by the holon installer (there's no install receipt), so it can't update itself: download the new release from https://github.com/{OWNER}/{REPO}/releases",
            exe.display()
        )
    })?;
    if !receipt.covers(&exe) {
        return Err(format!(
            "{} isn't the installed copy (that's in {}): run that one's update, or replace this one by hand",
            exe.display(),
            receipt.install_prefix.display()
        ));
    }
    forget_legacy(&exe);
    updater.load_receipt().map_err(|e| format!("the install receipt: {e}"))?;
    updater.set_current_version(current).map_err(|e| e.to_string())?;
    updater.configure_version_specifier(request);
    match updater.run_sync().map_err(|e| format!("the update failed: {e}"))? {
        Some(done) => println!(
            "holon: updated {} to {} in {} (restart `holon serve` to run it)",
            done.old_version.map(|v| v.to_string()).unwrap_or_else(|| VERSION.into()),
            done.new_version,
            done.install_prefix
        ),
        None => println!("holon {VERSION} is up to date"),
    }
    Ok(())
}

// ---- what an update would pause ----

/// The release asset holding a release's `holon version --steps` and the titles of its changes
/// ([`section`]), uploaded beside it by the release workflow
/// (.github/workflows/legacy-installers.yml). 0.1.0-rc.38 and the releases before it have none.
const SHAPES_ASSET: &str = "holon-update-check.txt";

/// The most of a release's file `update --check` reads (today's is about 20 KB of shapes, and
/// at most about 10 KB of titles).
const MAX_SHAPES: u64 = 1 << 20;

/// Where releases are downloaded from: github.com, or the mirror the installers and axoupdater
/// are pointed at by the same settings (`HOLON_INSTALLER_GITHUB_BASE_URL`, or a GitHub
/// Enterprise's `HOLON_INSTALLER_GHE_BASE_URL`), so the version looked up and the list fetched
/// come from one place.
fn release_site() -> String {
    ["HOLON_INSTALLER_GITHUB_BASE_URL", "HOLON_INSTALLER_GHE_BASE_URL"]
        .iter()
        .find_map(|var| std::env::var(var).ok().map(|v| v.trim().trim_end_matches('/').to_string()).filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "https://github.com".into())
}

/// A release's page: what it changes, and its notes.
fn release_page(version: &str) -> String {
    format!("{}/{OWNER}/{REPO}/releases/tag/v{version}", release_site())
}

/// `version`'s list of step shapes, as published beside it; or why there is none to read.
fn fetch_shapes(version: &str) -> Result<String, String> {
    let url = format!("{}/{OWNER}/{REPO}/releases/download/v{version}/{SHAPES_ASSET}", release_site());
    match ureq::get(&url).timeout(std::time::Duration::from_secs(30)).call() {
        Ok(r) => crate::local::read_answer(r.into_reader(), MAX_SHAPES).map_err(|why| format!("{version}'s list of step shapes couldn't be read: {why}")),
        Err(ureq::Error::Status(404, _)) => Err(format!(
            "{version} has no list of step shapes beside it (a release from before they were published with each release, or one still being published)"
        )),
        Err(e) => Err(format!("{version}'s list of step shapes couldn't be fetched: {}", crate::outbound::said(&e))),
    }
}

/// The section of a release's file named `name`: its header line (`holon-<name> <format>`) and
/// the lines under it. The file is sections, each opened by a line beginning `holon-`, which no
/// other line of any section does (a kind's name has no `-`; a title's line begins `- `): the
/// first is `holon version --steps` as it prints it, `holon-changes` the release's titles
/// (.github/release-changes.py). A section this holon doesn't know is passed over.
fn section<'a>(text: &'a str, name: &str) -> Option<(&'a str, Vec<&'a str>)> {
    let mut lines = text.lines().skip_while(|l| !(l.starts_with("holon-") && l.split(' ').next() == Some(name)));
    let header = lines.next()?.trim_end();
    Some((header, lines.take_while(|l| !l.starts_with("holon-")).collect()))
}

/// The most of a release's titles `update --check` prints: a release can have a hundred (105 is
/// the most one has had); the rest are on its page.
const MAX_TITLES: usize = 15;

/// The titles of a release's changes, from its file's `holon-changes` section: `None` without
/// one this holon reads.
fn read_changes(text: &str) -> Option<Vec<String>> {
    let (header, lines) = section(text, "holon-changes")?;
    (header == "holon-changes 1").then(|| lines.iter().filter_map(|l| l.strip_prefix("- ")).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect())
}

/// What `update --check` says first: what `newest` changes, by its titles when its file names
/// them (at most [`MAX_TITLES`]), and where its notes are, whole.
fn change_lines(newest: &str, page: &str, changes: Option<&[String]>) -> Vec<String> {
    match changes {
        None => vec![format!("what it changes, and what to know before updating: {page}")],
        Some([]) => vec![format!("what it changes: its file names no changes; its notes: {page}")],
        Some(titles) => {
            let mut out = vec![format!("what {newest} changes, by the titles in its notes (the whole text, and what to know before updating: {page}):")];
            out.extend(titles.iter().take(MAX_TITLES).map(|t| format!("  - {t}")));
            if titles.len() > MAX_TITLES {
                out.push(format!("  and {} more, on its page", titles.len() - MAX_TITLES));
            }
            out
        }
    }
}

/// A list of step shapes (`holon version --steps`, or a release's file's first section), read:
/// each kind's fingerprint.
fn read_shapes(text: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let format = format!("holon-step-shapes {}", holon_core::SHAPES_FORMAT);
    let lines = match section(text, "holon-step-shapes") {
        Some((header, lines)) if header == format => lines,
        Some((header, _)) => {
            return Err(format!("its list of step shapes is written as {header:?}, which this holon doesn't read (it reads {format:?})"));
        }
        None => return Err("what it has as its list of step shapes isn't one".into()),
    };
    lines
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut words = l.split(' ');
            match (words.next(), words.next()) {
                (Some(kind), Some(print)) if !kind.is_empty() && !print.is_empty() => Ok((kind.to_string(), print.to_string())),
                _ => Err(format!("its list of step shapes has a line that isn't a kind's: {l:?}")),
            }
        })
        .collect()
}

/// A deployed flow, as the server lists it: its kinds of step, and whether it waits to be
/// deployed again (its `attention`: this server doesn't run its unit, or its grant no longer
/// covers what it does).
#[derive(Debug, Clone, PartialEq)]
struct Listed {
    slug: String,
    /// `None` when the server didn't say.
    steps: Option<Vec<String>>,
    held: bool,
}

/// The server's flows, for `update --check`: its address, the Holon it runs, its flows this user
/// may see.
#[derive(Debug, Clone, PartialEq)]
struct Flows {
    server: String,
    runs: String,
    flows: Vec<Listed>,
}

/// The flows on the server this user's commands talk to (`HOLON_SERVER`, the one they run here,
/// the one they signed in to), or why they couldn't be looked at.
fn server_flows() -> Result<Flows, String> {
    let target = crate::local::target(None)?;
    let get = |path: &str| -> Result<String, String> {
        let (status, r) = crate::local::request(&target, "GET", path, None, std::time::Duration::from_secs(15))?;
        let body = crate::local::read_answer(r.into_reader(), crate::local::MAX_ANSWER).map_err(|why| format!("{} answered {path}, and it couldn't be read: {why}", target.server))?;
        if !(200..300).contains(&status) {
            let answer = crate::local::Answer { server: target.server.clone(), status, body, from: target.from };
            return Err(answer.said());
        }
        Ok(body)
    };
    let runs = get("/version")?.trim().to_string();
    let listed: serde_json::Value = serde_json::from_str(&get("/deployments")?).map_err(|e| format!("{}'s list of deployments couldn't be read: {e}", target.server))?;
    let flows = listed["deployments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| Listed {
            slug: d["slug"].as_str().unwrap_or_default().to_string(),
            steps: d["steps"].as_array().map(|s| s.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()),
            held: d["attention"].is_string(),
        })
        .collect();
    Ok(Flows { server: target.server, runs, flows })
}

/// What a release's list says of one flow.
#[derive(Debug, PartialEq)]
enum Outlook {
    /// Its kinds of step whose shape differs, or the new release doesn't have.
    Pauses(Vec<String>),
    /// None of its kinds differs.
    Shown,
    /// It waits to be deployed again on this server already: its steps passed no check here to
    /// compare from.
    Held,
    /// The server didn't say its kinds.
    Untold,
}

/// The kinds of step of `flow` whose line differs between `ours` and `theirs`: a module's isn't
/// on either list (its own check is the new release's). Whoever built a running flow, it passed
/// this server's check, so this server's list is the one to compare from.
fn outlook(ours: &std::collections::BTreeMap<String, String>, theirs: &std::collections::BTreeMap<String, String>, flow: &Listed) -> Outlook {
    if flow.held {
        return Outlook::Held;
    }
    let Some(steps) = &flow.steps else { return Outlook::Untold };
    let differ: Vec<String> = steps.iter().filter(|k| k.as_str() != "module" && ours.get(*k) != theirs.get(*k)).cloned().collect();
    if differ.is_empty() { Outlook::Shown } else { Outlook::Pauses(differ) }
}

/// What `update --check` says, once a newer release `newest` is found: where to read what it
/// changes, then which flows it would pause, by their kinds of step, as far as its list shows;
/// or why that can't be told.
fn check_lines(newest: &str, page: &str, theirs: &Result<String, String>, flows: &Result<Flows, String>) -> Vec<String> {
    let mut out = change_lines(newest, page, theirs.as_ref().ok().and_then(|t| read_changes(t)).as_deref());
    let ours = holon_core::step_shapes();
    let ours = read_shapes(&ours).expect("this build reads its own list");
    let theirs = theirs.as_ref().map_err(String::clone).and_then(|t| read_shapes(t).map_err(|why| format!("{newest}: {why}")));
    let flows = match (flows, theirs) {
        (Err(why), theirs) => {
            out.push(format!("which flows it would pause: couldn't look at the flows on a server: {why}"));
            if let Err(why) = theirs {
                out.push(format!("and {why}"));
            }
            return out;
        }
        (Ok(_), Err(why)) => {
            out.push(format!("which flows it would pause can't be told before installing it: {why}"));
            return out;
        }
        (Ok(f), Ok(theirs)) if f.runs == VERSION => (f, theirs),
        (Ok(f), Ok(_)) => {
            out.push(format!(
                "which flows it would pause can't be told here: {} runs Holon {}, and this holon is {VERSION}, whose list it would compare against: run holon update --check with the holon that server runs",
                f.server, f.runs
            ));
            return out;
        }
    };
    let (f, theirs) = flows;
    if f.flows.is_empty() {
        out.push(format!("no flow you may see is deployed on {}", f.server));
        return out;
    }
    let (mut pauses, mut shown, mut held, mut untold) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for flow in &f.flows {
        match outlook(&ours, &theirs, flow) {
            Outlook::Pauses(kinds) => pauses.push(format!("  {}: at {}", flow.slug, kinds.join(", "))),
            Outlook::Shown => shown.push(flow.slug.as_str()),
            Outlook::Held => held.push(flow.slug.as_str()),
            Outlook::Untold => untold.push(flow.slug.as_str()),
        }
    }
    if !pauses.is_empty() {
        out.push(format!("on {}, {newest} would pause these flows, at the kinds of step it changes:", f.server));
        out.extend(pauses);
        if !shown.is_empty() {
            out.push(format!("no kind of step it changes is in: {}", shown.join(", ")));
        }
    } else if !shown.is_empty() {
        out.push(format!("of the flows that run on {} and you may see, none holds a kind of step {newest} changes", f.server));
    }
    if !held.is_empty() {
        out.push(format!("already paused there, until deployed again (holon deployments SLUG says why): {}", held.join(", ")));
    }
    if !untold.is_empty() {
        out.push(format!("can't tell for: {} (the server didn't list their kinds of step)", untold.join(", ")));
    }
    out.push(format!(
        "this list shows some pauses, not all: a flow can pause for a reason no kind of step's shape shows. {newest}'s own check, when the server starts on it, is the whole answer, and says why"
    ));
    out
}

// ---- uninstall ----

fn uninstall(args: &[String]) -> Result<(), String> {
    let (mut yes, mut purge) = (false, false);
    let mut data_dir: Option<PathBuf> = std::env::var_os("HOLON_DATA").filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--yes" | "-y" => yes = true,
            "--purge" => purge = true,
            "--data" => data_dir = Some(PathBuf::from(args.next().ok_or("--data needs a folder")?)),
            other => return Err(format!("uninstall: no option {other:?} (holon uninstall --help says how)")),
        }
    }
    let home = home_dir();
    let holon_home = crate::local::holon_home();
    let data_dir = data_dir.or_else(|| holon_home.as_ref().map(|h| h.join("data")));
    // With --purge, the rest of ~/.holon goes too: keys, run files, tokens, the MCP host list.
    let rest: Vec<PathBuf> = holon_home
        .iter()
        .flat_map(|h| ["keys", "run", "tokens.json", "mcp-hosts.toml"].map(|n| h.join(n)))
        .filter(|p| p.exists())
        .collect();

    let exe = this_exe()?;
    let bin = exe.parent().ok_or("this executable has no folder")?.to_path_buf();
    let receipt = Receipt::find(APP).filter(|r| r.covers(&exe));
    // The `holon-server` alias the installer put beside it.
    let alias = bin.join(if cfg!(windows) { "holon-server.exe" } else { "holon-server" });

    // Say what goes before anything does.
    let mut plan = vec![format!("the program {}", exe.display())];
    if alias.is_file() {
        plan.push(format!("its alias {}", alias.display()));
    }
    if let Some(r) = &receipt {
        if r.modify_path {
            plan.push(format!("{} from your PATH", bin.display()));
        }
        plan.push(format!("the install receipt {}", r.path.display()));
    }
    let data = data_dir.filter(|d| d.is_dir());
    if purge {
        match &data {
            Some(d) => plan.push(format!("ALL of holon's data in {} (flows, deployments, runs, secrets, accounts) and its secrets key", d.display())),
            None => return Err("--purge: no data folder found; name it with --data DIR".into()),
        }
        for p in &rest {
            plan.push(format!("{}", p.display()));
        }
    }
    println!("holon uninstall will remove:");
    for line in &plan {
        println!("  - {line}");
    }
    if let (false, Some(d)) = (purge, &data) {
        println!("and keep your data in {} (add --purge to remove it too)", d.display());
    }
    if !yes && !confirm(purge)? {
        println!("nothing removed");
        return Ok(());
    }

    if let Some(r) = &receipt {
        if r.modify_path {
            path_env::remove(&bin, home.as_deref())?;
        }
        remove_file_if_there(&r.path)?;
        if let Some(dir) = r.path.parent() {
            let _ = std::fs::remove_dir(dir); // only if empty
        }
    }
    forget_legacy(&exe);
    remove_file_if_there(&alias)?;
    if let (true, Some(d)) = (purge, &data) {
        // The root key, kept where the server keeps it by default, under the id its keys.json
        // records: one kept elsewhere (--root-key env: or file:) is the operator's to remove.
        let id = std::fs::read(d.join("keys.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("key_id")?.as_str().map(str::to_string))
            .filter(|id| !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_hexdigit()));
        if let Some(id) = id {
            match crate::sealing::KeySource::parse(None, &id).and_then(|k| k.forget().map(|gone| (k, gone))) {
                Ok((key, true)) => println!("removed the root key from {key}"),
                Ok(_) => {}
                Err(e) => eprintln!("holon: the root key: {e} (remove it by hand)"),
            }
        }
        // A folder an older release wrote (0.1.0-rc.35 or earlier): the key it kept its secrets
        // under, which nothing else removes.
        if let Some(key) = crate::sealing::old_secrets_key(&d.join("secrets.json")) {
            match key.forget() {
                Ok(true) => println!("removed an older release's secrets key from {key}"),
                Ok(false) => {}
                Err(e) => eprintln!("holon: an older release's secrets key: {e} (remove it by hand)"),
            }
        }
        std::fs::remove_dir_all(d).map_err(|e| format!("could not remove {}: {e}", d.display()))?;
        println!("removed {}", d.display());
        for p in &rest {
            let gone = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
            gone.map_err(|e| format!("could not remove {}: {e}", p.display()))?;
            println!("removed {}", p.display());
        }
        println!("agent hosts set up with `holon mcp setup` keep their entry for it; `holon mcp setup --all --remove` (before this) removes them");
    }
    self_replace::self_delete().map_err(|e| format!("could not remove {}: {e}", exe.display()))?;
    // The folders the installer made, if nothing else is left in them. (On Windows the program
    // itself goes once it exits, so its folder stays.)
    if let (Ok(()), Some(parent)) = (std::fs::remove_dir(&bin), bin.parent()) {
        let _ = std::fs::remove_dir(parent);
    }
    println!("holon is uninstalled{}", if receipt.as_ref().is_some_and(|r| r.modify_path) { " (open a new terminal for the PATH change)" } else { "" });
    Ok(())
}

/// The receipt a `holon-server` install left (releases before 0.1.0-rc.4), when it was for this
/// folder: `holon`'s own receipt records the install now.
fn forget_legacy(exe: &Path) {
    if let Some(old) = Receipt::find(LEGACY_APP).filter(|r| r.covers(exe))
        && std::fs::remove_file(&old.path).is_ok()
        && let Some(dir) = old.path.parent()
    {
        let _ = std::fs::remove_dir(dir); // only if empty
    }
}

fn confirm(purge: bool) -> Result<bool, String> {
    if !std::io::stdin().is_terminal() {
        return Err("not a terminal to ask in: pass --yes to go ahead".into());
    }
    let word = if purge { "purge" } else { "yes" };
    print!("type {word} to go ahead: ");
    std::io::stdout().flush().ok();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|e| e.to_string())?;
    Ok(answer.trim().eq_ignore_ascii_case(word) || (!purge && answer.trim().eq_ignore_ascii_case("y")))
}

fn remove_file_if_there(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not remove {}: {e}", path.display())),
    }
}

fn this_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("where is this program? {e}"))
}

fn home_dir() -> Option<PathBuf> {
    crate::local::home()
}

/// What the installer recorded: where it put the program and whether it changed PATH.
struct Receipt {
    path: PathBuf,
    install_prefix: PathBuf,
    modify_path: bool,
}

impl Receipt {
    /// Where the installers write it (axoupdater reads the same places).
    fn find(app: &str) -> Option<Receipt> {
        let name = format!("{app}-receipt.json");
        let mut dirs = Vec::new();
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(x).join(app));
        }
        if cfg!(windows) {
            dirs.extend(std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(app)));
        } else {
            dirs.extend(home_dir().map(|h| h.join(".config").join(app)));
        }
        dirs.into_iter().find_map(|dir| {
            let path = dir.join(&name);
            let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
            Some(Receipt {
                install_prefix: PathBuf::from(json.get("install_prefix")?.as_str()?),
                modify_path: json.get("modify_path").and_then(|v| v.as_bool()).unwrap_or(false),
                path,
            })
        })
    }

    /// Whether `exe` is the copy this receipt installed: in the prefix, or its `bin`.
    fn covers(&self, exe: &Path) -> bool {
        let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
        let Some(dir) = exe.parent() else { return false };
        let prefix = self.install_prefix.canonicalize().unwrap_or_else(|_| self.install_prefix.clone());
        dir == prefix || (dir.file_name().is_some_and(|n| n == "bin") && dir.parent() == Some(prefix.as_path()))
    }
}

/// Undoing the installer's PATH change.
mod path_env {
    use std::path::Path;

    /// The user `Path` (in the registry) without `bin`, keeping its other entries as written
    /// (unexpanded), then a broadcast so new terminals see it.
    #[cfg(windows)]
    pub(super) fn remove(bin: &Path, _home: Option<&Path>) -> Result<(), String> {
        let dir = bin.to_string_lossy().replace('\'', "''");
        let script = format!(
            r#"$ErrorActionPreference = 'Stop'
$dir = '{dir}'.TrimEnd('\')
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$old = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
if ($old) {{
  $kind = $key.GetValueKind('Path')
  $new = ($old -split ';' | Where-Object {{ $_ -and ([Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -ne $dir) }}) -join ';'
  if ($new -ne $old) {{
    $key.SetValue('Path', $new, $kind)
    [Environment]::SetEnvironmentVariable('HOLON_UNINSTALL', '1', 'User')
    [Environment]::SetEnvironmentVariable('HOLON_UNINSTALL', [NullString]::Value, 'User')
    'removed'
  }}
}}"#
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| format!("could not run PowerShell to change PATH: {e}"))?;
        if !out.status.success() {
            return Err(format!("could not remove {} from PATH: {}", bin.display(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        if String::from_utf8_lossy(&out.stdout).contains("removed") {
            println!("removed {} from your PATH", bin.display());
        }
        Ok(())
    }

    /// The `. "<bin>/env"` lines the installer added to the shell startup files, its fish
    /// config, and the env scripts those lines ran.
    #[cfg(not(windows))]
    pub(super) fn remove(bin: &Path, home: Option<&Path>) -> Result<(), String> {
        let Some(home) = home else { return Ok(()) };
        let exprs = super::env_exprs(bin, home);
        let mut homes = vec![home.to_path_buf()];
        homes.extend(std::env::var_os("ZDOTDIR").filter(|v| !v.is_empty()).map(std::path::PathBuf::from));
        for dir in &homes {
            for rc in [".profile", ".bashrc", ".bash_profile", ".bash_login", ".zshrc", ".zshenv"] {
                let path = dir.join(rc);
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                if let Some(stripped) = super::strip_rc(&text, &exprs) {
                    std::fs::write(&path, stripped).map_err(|e| format!("could not edit {}: {e}", path.display()))?;
                    println!("removed holon's PATH line from {}", path.display());
                }
            }
        }
        for app in [super::APP, super::LEGACY_APP] {
            super::remove_file_if_there(&home.join(".config/fish/conf.d").join(format!("{app}.env.fish")))?;
        }
        super::remove_file_if_there(&bin.join("env"))?;
        super::remove_file_if_there(&bin.join("env.fish"))?;
        Ok(())
    }
}

/// How the installer may have written `bin` in a startup file: as is, or under `$HOME`.
#[cfg_attr(windows, allow(dead_code))]
fn env_exprs(bin: &Path, home: &Path) -> Vec<String> {
    let mut exprs = vec![bin.to_string_lossy().into_owned()];
    if let Ok(rest) = bin.strip_prefix(home) {
        exprs.push(format!("$HOME/{}", rest.to_string_lossy()));
    }
    exprs
}

/// `text` without the lines sourcing `<expr>/env` (or `env.fish`), each with the blank line
/// the installer put before it; `None` when there were none.
#[cfg_attr(windows, allow(dead_code))]
fn strip_rc(text: &str, exprs: &[String]) -> Option<String> {
    let ours = |line: &str| {
        let line = line.trim();
        exprs.iter().any(|e| {
            [format!(". \"{e}/env\""), format!("source \"{e}/env\""), format!("source \"{e}/env.fish\"")].iter().any(|l| l == line)
        })
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if !lines.iter().any(|l| ours(l)) {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    for line in lines {
        if ours(line) {
            if kept.last().is_some_and(|l| l.trim().is_empty()) {
                kept.pop();
            }
        } else {
            kept.push(line);
        }
    }
    Some(kept.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOME_NOT_ALL: &str = "this list shows some pauses, not all";

    fn listed(slug: &str, steps: &[&str]) -> Listed {
        Listed { slug: slug.into(), steps: Some(steps.iter().map(|s| s.to_string()).collect()), held: false }
    }

    fn on_server(flows: Vec<Listed>) -> Result<Flows, String> {
        Ok(Flows { server: "http://localhost:7420".into(), runs: VERSION.into(), flows })
    }

    /// For every kind of step this build runs, a newer release whose list changes that kind's line,
    /// or drops it: `update --check` names each running flow holding it, at it, and no other flow;
    /// one already paused until deployed again is said so, whatever it holds, and one whose kinds
    /// the server didn't list is said as can't tell; and it says the list shows some pauses, not
    /// all.
    #[test]
    fn a_release_that_changes_a_kinds_shape_names_every_flow_holding_it_and_no_other() {
        let ours = holon_core::step_shapes();
        let kinds: Vec<String> = read_shapes(&ours).unwrap().into_keys().collect();
        assert!(kinds.len() > 100, "{} kinds", kinds.len());
        // A section opens on a line beginning `holon-`: no kind's line does.
        assert!(kinds.iter().all(|k| !k.contains('-')), "{kinds:?}");
        let all: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let mut checked = 0;
        for (i, kind) in kinds.iter().enumerate() {
            // Its file names a number of changes that grows with the kind, from none to past what
            // is printed, or has no section of them (every 41st).
            let titles: Option<Vec<String>> = (i % 41 != 40).then(|| (0..i % 41).map(|n| format!("Change {n}: `holon-step-shapes 2` in a title is a title")).collect());
            let changes: String = titles.iter().map(|t| format!("holon-changes 1\n{}", t.iter().map(|t| format!("- {t}\n")).collect::<String>())).collect();
            let mut flows: Vec<Listed> = kinds.iter().map(|k| listed(&format!("only-{k}"), &[k])).collect();
            flows.push(listed("all", &all));
            flows.push(listed("module", &["module"]));
            flows.push(Listed { held: true, ..listed("held-all", &all) });
            flows.push(Listed { steps: None, ..listed("untold", &[]) });
            for how in ["changed", "dropped"] {
                let theirs: String = ours
                    .lines()
                    .filter_map(|l| match (l.split(' ').next() == Some(kind.as_str()), how) {
                        (false, _) => Some(format!("{l}\n")),
                        (true, "changed") => Some(format!("{kind} 0000000000000000 in(x:Any) out(out:Any)\n")),
                        (true, _) => None,
                    })
                    .chain(std::iter::once(changes.clone()))
                    .collect();
                let said = check_lines("9.9.9", "page", &Ok(theirs), &on_server(flows.clone()));
                let printed = titles.as_ref().map_or(0, |t| t.len().min(MAX_TITLES));
                match &titles {
                    None => assert_eq!(said[0], "what it changes, and what to know before updating: page"),
                    Some(t) if t.is_empty() => assert_eq!(said[0], "what it changes: its file names no changes; its notes: page"),
                    Some(t) => {
                        assert_eq!(said[0], "what 9.9.9 changes, by the titles in its notes (the whole text, and what to know before updating: page):");
                        let shown: Vec<String> = t.iter().take(MAX_TITLES).map(|t| format!("  - {t}")).collect();
                        assert_eq!(said[1..=printed], shown, "{kind} {how}");
                        let more = (t.len() > MAX_TITLES).then(|| format!("  and {} more, on its page", t.len() - MAX_TITLES));
                        assert_eq!(said.get(printed + 1).filter(|l| l.starts_with("  and ")), more.as_ref(), "{kind} {how}");
                    }
                }
                let mut pausing: Vec<&str> = said.iter().filter(|l| l.starts_with("  ") && !l.starts_with("  - ") && !l.starts_with("  and ")).map(String::as_str).collect();
                pausing.sort();
                let at = |slug: &str| format!("  {slug}: at {kind}");
                assert_eq!(pausing, [at("all"), at(&format!("only-{kind}"))], "{kind} {how}");
                let shown = said.iter().find_map(|l| l.strip_prefix("no kind of step it changes is in: ")).unwrap_or_else(|| panic!("{kind} {how}: {said:#?}"));
                assert!(!shown.split(", ").any(|s| ["all", "held-all", "untold"].contains(&s) || s == format!("only-{kind}")), "{kind} {how}: {shown}");
                assert_eq!(shown.split(", ").count(), kinds.len(), "{kind} {how}: every other running flow, and the module's");
                assert!(said.contains(&HELD.to_string()), "{kind} {how}: {said:#?}");
                assert!(said.contains(&UNTOLD.to_string()), "{kind} {how}: {said:#?}");
                assert!(said.last().unwrap().starts_with(SOME_NOT_ALL), "{kind} {how}");
                checked += 1;
            }
        }
        assert_eq!(checked, 2 * kinds.len());
        assert!(kinds.len() > 41 && 39 > MAX_TITLES, "every count of changes, past what is printed, and none");

        // A release whose list is this one's: no running flow holds a kind it changes; the paused
        // one and the untold one are said as they are, not among them.
        let flows = vec![listed("a", &["add"]), Listed { held: true, ..listed("held-all", &["add"]) }, Listed { steps: None, ..listed("untold", &[]) }];
        let said = check_lines("9.9.9", "page", &Ok(ours.clone()), &on_server(flows));
        assert_eq!(said[1..], [
            "of the flows that run on http://localhost:7420 and you may see, none holds a kind of step 9.9.9 changes".to_string(),
            HELD.into(),
            UNTOLD.into(),
            format!("{SOME_NOT_ALL}: a flow can pause for a reason no kind of step's shape shows. 9.9.9's own check, when the server starts on it, is the whole answer, and says why"),
        ]);
    }

    const HELD: &str = "already paused there, until deployed again (holon deployments SLUG says why): held-all";
    const UNTOLD: &str = "can't tell for: untold (the server didn't list their kinds of step)";

    /// Wherever the list or the flows can't be had, it says so and why, and never that nothing
    /// would pause.
    #[test]
    fn what_cant_be_told_is_said_as_such() {
        let ours = holon_core::step_shapes();
        let flows = on_server(vec![listed("a", &["add"])]);
        let other_server = Ok(Flows { runs: "0.0.1".into(), ..flows.clone().unwrap() });
        let none = "9.9.9 has no list of step shapes beside it (…)".to_string();
        type Case<'a> = (&'a str, Result<String, String>, Result<Flows, String>, &'a str);
        let cases: [Case; 6] = [
            ("no list", Err(none.clone()), flows.clone(), "which flows it would pause can't be told before installing it: 9.9.9 has no list"),
            ("another format", Ok(ours.replacen("holon-step-shapes 1", "holon-step-shapes 2", 1)), flows.clone(), "which flows it would pause can't be told before installing it: 9.9.9: its list of step shapes is written as \"holon-step-shapes 2\""),
            ("not a list", Ok("<html>".into()), flows.clone(), "which flows it would pause can't be told before installing it: 9.9.9: what it has as its list of step shapes isn't one"),
            ("no server", Ok(ours.clone()), Err("can't reach http://localhost:7420: refused".into()), "which flows it would pause: couldn't look at the flows on a server: can't reach"),
            ("no server, no list", Err(none), Err("no server".into()), "which flows it would pause: couldn't look at the flows on a server: no server"),
            ("another release's server", Ok(ours.clone()), other_server, "which flows it would pause can't be told here: http://localhost:7420 runs Holon 0.0.1"),
        ];
        for (what, list, flows, says) in cases {
            let said = check_lines("9.9.9", "https://example/releases/tag/v9.9.9", &list, &flows);
            assert_eq!(said[0], "what it changes, and what to know before updating: https://example/releases/tag/v9.9.9", "{what}");
            assert!(said[1].starts_with(says), "{what}: {said:#?}");
            assert!(!said.iter().any(|l| l.contains("none holds") || l.contains("would pause these")), "{what}: {said:#?}");
        }
        assert_eq!(check_lines("9.9.9", "p", &Ok(ours), &on_server(vec![]))[1], "no flow you may see is deployed on http://localhost:7420");
    }

    #[test]
    fn the_installers_path_lines_come_out_and_nothing_else() {
        let exprs = env_exprs(Path::new("/home/ada/.holon/bin"), Path::new("/home/ada"));
        assert_eq!(exprs, ["/home/ada/.holon/bin", "$HOME/.holon/bin"]);
        let rc = "export EDITOR=vim\n\n. \"$HOME/.holon/bin/env\"\nalias ll='ls -l'\n\nsource \"/home/ada/.holon/bin/env\"\n";
        assert_eq!(strip_rc(rc, &exprs).unwrap(), "export EDITOR=vim\nalias ll='ls -l'\n");
        // Someone else's env script, or a line that only mentions ours, stays.
        let other = "\n. \"$HOME/.cargo/env\"\n# . \"$HOME/.holon/bin/env\"\n";
        assert_eq!(strip_rc(other, &exprs), None);
    }

    #[test]
    fn a_receipt_covers_the_copy_in_its_prefix_or_its_bin() {
        let dir = std::env::temp_dir().join(format!("holon-receipt-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let dir = dir.canonicalize().unwrap();
        let receipt = |prefix: &Path| Receipt { path: PathBuf::new(), install_prefix: prefix.to_path_buf(), modify_path: true };
        let exe = dir.join("bin").join("holon");
        assert!(receipt(&dir).covers(&exe));
        assert!(receipt(&dir.join("bin")).covers(&exe));
        assert!(!receipt(&dir.join("elsewhere")).covers(&exe));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The install commands the docs give name this release, the one a person following them
    /// gets: GitHub's `latest` skips pre-releases, so until 0.1.0 a `latest` URL finds nothing,
    /// and a version left behind installs an old release. A release commit updates them with
    /// the version (README.md, the manual's getting started and its command line reference).
    #[test]
    fn the_docs_install_this_release() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let tag = format!("v{VERSION}");
        let prerelease = VERSION.contains('-');
        for doc in ["README.md", "docs/manual/getting-started.md", "docs/manual/reference/cli.md"] {
            let text = std::fs::read_to_string(root.join(doc)).unwrap();
            for script in ["holon-installer.sh", "holon-installer.ps1"] {
                let ours = format!("releases/download/{tag}/{script}");
                assert!(text.contains(&ours), "{doc} doesn't install {tag} with {script}: update its install URLs to {ours}");
                // Every installer URL in it names this release.
                for (at, _) in text.match_indices(&format!("/{script}")) {
                    let url = &text[text[..at].rfind("releases/").unwrap_or(0)..at];
                    assert!(
                        url == format!("releases/download/{tag}") || (!prerelease && url == "releases/latest/download"),
                        "{doc} installs from {url}/{script}, not {tag}"
                    );
                }
            }
            // Windows: the script downloaded, then run, never piped into iex.
            assert!(!text.contains("holon-installer.ps1 | iex"), "{doc} pipes the installer into iex");
        }
    }
}
