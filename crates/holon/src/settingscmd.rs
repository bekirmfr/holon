//! A deployment's settings (docs/L4s/one-deploy-plan.md): its limits, what agents may run and read,
//! what it can run without, the web pages it answers, and the port its routes answer on. A flow is a class, a deployment its
//! instance: these are the deployment's, kept by every deploy, and changed here as a deploy of the
//! version it runs would ask them (`POST /deployments/{slug}/settings`), so what needs approving is
//! approved by a person, or waits for one as a proposal. What its code needs (plain HTTP to a host
//! written `http://`, private addresses) is inferred from the code, never set here. `holon settings`,
//! the agents' `settings` tool (mcp.rs) and the terminal's Settings page all go through [`change`].

use serde_json::{json, Map, Value};

use holon_author::{agent, LIMIT_NAMES};

use crate::cmdline::{self, SIGN_IN};
use crate::deploycmd::{self, Person};
use crate::local;
use crate::mcp::{seg, Api, Body};

/// A deployment's settings: what it may do beyond its code, as the server keeps it (permissions.rs
/// `Requirements`, passed through whole), the web pages it answers, and the port its routes answer
/// on (none while it has none).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) requirements: Map<String, Value>,
    pub(crate) browsers: Vec<String>,
    pub(crate) port: Option<u16>,
    /// The actions of the version it runs (`action reset`'s `reset`): what "all" is, and what the
    /// agents lines are said against. Not a setting: read from the version, never sent.
    pub(crate) actions: Vec<String>,
    /// Its slug, for what a refusal says.
    pub(crate) slug: String,
}

/// One change to a deployment's settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    /// A limit set to a number, or back to the host's default (`None`).
    Limit(String, Option<u64>),
    /// Whether agents may run its action.
    Agent(String, bool),
    /// Whether agents may run all of its actions: those of the version it runs now, written in as
    /// if each were named (a later version's new action stays off), or none. Made before the
    /// single `Agent` ops, so "all, but not refund" is all of them but refund.
    AgentsAll(bool),
    /// Whether agents may read its log lines.
    AgentLogs(bool),
    /// Whether it can run without an item (`SecretRead("k")`): optional, or required again.
    Optional(String, bool),
    /// The web pages it answers, all of them (`*`: any site; none: no page).
    Browsers(Vec<String>),
    /// The port its routes answer on.
    Port(u16),
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

impl Settings {
    /// A deployment's, as `GET /deployments` lists it.
    pub(crate) fn of(entry: &Value) -> Settings {
        Settings {
            requirements: entry["requirements"].as_object().cloned().unwrap_or_default(),
            browsers: strings(&entry["browsers"]),
            port: entry["port"].as_u64().and_then(|p| u16::try_from(p).ok()),
            actions: strings(&entry["triggers"]).iter().filter_map(|t| t.strip_prefix("action ")).map(str::to_string).collect(),
            slug: entry["slug"].as_str().unwrap_or_default().to_string(),
        }
    }

    fn set(&self, key: &str) -> Vec<String> {
        strings(&self.requirements.get(key).cloned().unwrap_or(Value::Null))
    }

    fn limits(&self) -> Map<String, Value> {
        self.requirements.get("limits").and_then(Value::as_object).cloned().unwrap_or_default()
    }

    fn agent_logs(&self) -> bool {
        self.requirements.get("agent_logs") == Some(&Value::Bool(true))
    }

    /// These settings with `ops` made, or why one can't be.
    pub(crate) fn with(&self, ops: &[Op]) -> Result<Settings, String> {
        let mut now = self.clone();
        // All, or none, first; then the actions named one by one. An action left out of all that
        // it doesn't have is refused: a slip there would let agents run the one meant to stay off.
        let all = ops.iter().any(|o| matches!(o, Op::AgentsAll(_)));
        if all && let Some(Op::Agent(name, _)) = ops.iter().find(|o| matches!(o, Op::Agent(n, false) if !self.actions.contains(n))) {
            return Err(format!("{} has no action {name:?} to leave out; `holon settings {}` lists its actions", self.slug, self.slug));
        }
        let ops: Vec<&Op> = ops.iter().filter(|o| matches!(o, Op::AgentsAll(_))).chain(ops.iter().filter(|o| !matches!(o, Op::AgentsAll(_)))).collect();
        let r = &mut now.requirements;
        let toggle = |r: &mut Map<String, Value>, key: &str, item: &str, on: bool| {
            let mut set: Vec<String> = strings(r.get(key).unwrap_or(&Value::Null));
            set.retain(|s| s != item);
            if on {
                set.push(item.to_string());
            }
            set.sort();
            if set.is_empty() {
                r.remove(key);
            } else {
                r.insert(key.into(), json!(set));
            }
        };
        for op in ops {
            match op {
                Op::AgentsAll(on) => {
                    if *on && !self.actions.is_empty() {
                        r.insert("agents".into(), json!(self.actions.iter().cloned().collect::<std::collections::BTreeSet<_>>()));
                    } else {
                        r.remove("agents");
                    }
                }
                Op::Limit(name, n) => {
                    if !LIMIT_NAMES.contains(&name.as_str()) {
                        return Err(format!("there is no limit {name:?}; the limits are {}", LIMIT_NAMES.join(", ")));
                    }
                    let mut limits = r.get("limits").and_then(Value::as_object).cloned().unwrap_or_default();
                    match n {
                        Some(n) => _ = limits.insert(name.clone(), json!(n)),
                        None => _ = limits.remove(name),
                    }
                    if limits.is_empty() {
                        r.remove("limits");
                    } else {
                        r.insert("limits".into(), Value::Object(limits));
                    }
                }
                Op::Agent(action, on) => toggle(r, "agents", action, *on),
                Op::Optional(item, on) => toggle(r, "optional", item, *on),
                Op::AgentLogs(on) => {
                    if *on {
                        r.insert("agent_logs".into(), json!(true));
                    } else {
                        r.remove("agent_logs");
                    }
                }
                Op::Browsers(b) => {
                    let mut b: Vec<String> = b.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    b.sort();
                    b.dedup();
                    now.browsers = b;
                }
                Op::Port(p) => now.port = Some(*p),
            }
        }
        Ok(now)
    }
}

pub(crate) fn pages(b: &[String]) -> String {
    if b.iter().any(|s| s == "*") {
        "any site".into()
    } else if b.is_empty() {
        "none".into()
    } else {
        b.join(", ")
    }
}

/// What changes from `was` to `now`, line by line in words: none when nothing does.
pub(crate) fn changes(was: &Settings, now: &Settings) -> Vec<String> {
    let mut out = vec![];
    let (a, b) = (was.limits(), now.limits());
    let mut names: Vec<&String> = a.keys().chain(b.keys()).collect();
    names.sort();
    names.dedup();
    for name in names {
        if a.get(name) != b.get(name) {
            out.push(holon_author::describe::limit_changed(name, a.get(name).and_then(Value::as_u64), b.get(name).and_then(Value::as_u64)));
        }
    }
    let diff = |key: &str, on: &dyn Fn(&str) -> String, off: &dyn Fn(&str) -> String, out: &mut Vec<String>| {
        let (a, b) = (was.set(key), now.set(key));
        out.extend(b.iter().filter(|x| !a.contains(x)).map(|x| on(x)));
        out.extend(a.iter().filter(|x| !b.contains(x)).map(|x| off(x)));
    };
    out.extend(holon_author::describe::agents_changed(&was.set("agents"), &now.set("agents"), &now.actions));
    if was.agent_logs() != now.agent_logs() {
        out.push(if now.agent_logs() { "agents may read its log lines" } else { "agents may no longer read its log lines" }.into());
    }
    diff(
        "optional",
        &|x| format!("it can run without this: {}", holon_author::describe::describe_item(x)),
        &|x| format!("it requires this again: {}", holon_author::describe::describe_item(x)),
        &mut out,
    );
    if was.browsers != now.browsers {
        out.push(format!("web pages it answers: {} → {}", pages(&was.browsers), pages(&now.browsers)));
    }
    if was.port != now.port {
        let port = |p: Option<u16>| p.map_or("none".to_string(), |p| p.to_string());
        out.push(format!("port: {} → {}", port(was.port), port(now.port)));
    }
    out
}

/// What a settings change came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    /// Nothing to change: the settings are as asked already.
    Same,
    /// Changed; with what it approved, as whoever asked, and when it holds (`settings_hold`).
    Changed { lines: Vec<String>, approved: Vec<String>, holds: String },
    /// What it asks needs approving, and whoever asked approves it but didn't say so: nothing
    /// changed. When it would hold.
    NeedsApproval { lines: Vec<String>, needs: Vec<String>, holds: String },
    /// Kept for a person, as a proposal (an agent's, or one by someone who doesn't approve its
    /// deploys): nothing changed yet.
    Proposed { lines: Vec<String>, needs: Vec<String>, proposal: Value },
}

/// `slug`'s deployment, as `GET /deployments` lists it.
pub(crate) fn entry(api: &dyn Api, slug: &str) -> Result<Value, String> {
    let all = deploycmd::call(api, "GET", "/deployments", None)?;
    all["deployments"].as_array().into_iter().flatten().find(|d| d["slug"] == slug).cloned().ok_or_else(|| format!("nothing is deployed as {slug:?} on {}", api.server()))
}

/// Change `slug`'s settings by `ops`, as a deploy of the version it runs would ask them: approving
/// what that needs if `approve` (and whoever asks approves it), with `why` for the person who
/// reviews a proposal.
pub(crate) fn change(api: &dyn Api, slug: &str, ops: &[Op], approve: bool, why: Option<&str>) -> Result<Outcome, String> {
    let entry = entry(api, slug)?;
    let was = Settings::of(&entry);
    let now = was.with(ops)?;
    let lines = changes(&was, &now);
    if lines.is_empty() {
        return Ok(Outcome::Same);
    }
    // When it holds: a port at once, the rest from its next run.
    let moved = if now.port != was.port { now.port } else { None };
    let holds = holon_author::describe::settings_hold(moved, lines.len() > usize::from(moved.is_some()));
    let mut asked = json!({ "requirements": now.requirements, "browsers": now.browsers });
    // Its port only where it moves: a change of anything else leaves it as the deployment has it.
    if now.port != was.port {
        asked["port"] = json!(now.port);
    }
    let mut preview_body = json!({ "slug": slug, "unit": entry["unit"] });
    preview_body["requirements"] = asked["requirements"].clone();
    preview_body["browsers"] = asked["browsers"].clone();
    if let Some(port) = asked.get("port") {
        preview_body["port"] = port.clone();
    }
    let preview = deploycmd::call(api, "POST", "/deploy/preview", Some(Body::Json(preview_body)))?;
    if let Some(why) = preview.get("refused").and_then(Value::as_str) {
        return Err(format!("this server won't run {slug:?} so: {why}"));
    }
    let needs = strings(&preview["needs_approval"]);
    // Where the deployment then differs from its flow's defaults goes ahead, said with the change
    // as the server says it (floors.rs).
    let mut lines = lines;
    lines.extend(crate::floors::said_in(&preview));
    let approves = preview.get("approves").and_then(Value::as_bool).unwrap_or(true);
    if approves && !needs.is_empty() && !approve {
        return Ok(Outcome::NeedsApproval { lines, needs, holds });
    }
    let mut body = asked;
    body["acknowledge"] = json!(if approves { needs.clone() } else { vec![] });
    if let Some(w) = why.map(str::trim).filter(|w| !w.is_empty()) {
        body["why"] = json!(w);
    }
    let answer = deploycmd::call(api, "POST", &format!("/deployments/{}/settings", seg(slug)), Some(Body::Json(body)))?;
    Ok(match answer.get("proposal") {
        Some(p) => Outcome::Proposed { lines, needs, proposal: p.clone() },
        None => Outcome::Changed { lines, approved: if approves { needs } else { vec![] }, holds },
    })
}

/// `slug`'s settings as a person reads them, line by line.
pub(crate) fn shown(slug: &str, server: &str, entry: &Value) -> Vec<String> {
    let s = Settings::of(entry);
    let mut out = vec![format!("{slug:?} on {server}: its deployment's settings (every deploy keeps them)")];
    let limits = s.limits();
    if limits.is_empty() {
        out.push("  limits: this server's defaults".into());
    } else {
        out.push("  limits:".into());
        // By its plain label, and the name `--limit` takes it by.
        out.extend(limits.iter().map(|(k, v)| format!("    {} ({k}): {}{}", holon_author::deployment::label(k), limit_value(k, v), flow_says(entry, k))));
    }
    // What its flow says of a limit it leaves to this server's defaults.
    let unset: Vec<String> = flow_limits(entry).into_iter().filter(|k| !limits.iter().any(|(l, _)| l == k)).collect();
    if !unset.is_empty() {
        out.push("  limits its flow says, left to this server's defaults:".into());
        out.extend(unset.iter().map(|k| format!("    {} ({k}){}", holon_author::deployment::label(k), flow_says(entry, k))));
    }
    out.push(format!("  agents may run: {}", holon_author::describe::agents_may_run(&s.set("agents"), &s.actions)));
    out.push(format!("  agents may read its log lines: {}", if s.agent_logs() { "yes" } else { "no" }));
    let optional = s.set("optional");
    if !optional.is_empty() {
        out.push("  it can run without:".into());
        out.extend(optional.iter().map(|o| format!("    {}", holon_author::describe::describe_item(o))));
    }
    out.push(format!("  web pages it answers: {}", pages(&s.browsers)));
    if let Some(port) = s.port {
        out.push(format!("  port: {port}"));
    }
    // Where it differs from what its flow says, as the server says it (floors.rs).
    let differs = crate::floors::said_in(entry);
    if !differs.is_empty() {
        out.push("  where it differs from what its flow says:".into());
        out.extend(differs.iter().map(|d| format!("    {d}")));
    }
    let plain = s.set("plain_http");
    let private = s.requirements.get("private_addresses") == Some(&Value::Bool(true));
    if !plain.is_empty() || private {
        out.push("  what its code needs (read from its code, not set here):".into());
        out.extend(plain.iter().map(|h| format!("    plain HTTP to {h}")));
        if private {
            out.push("    private addresses".into());
        }
    }
    out
}

/// A limit's value as a person reads it, in the largest unit it is whole in: `45 s`, `5 MiB`, `500`.
fn limit_value(limit: &str, v: &Value) -> String {
    match v.as_u64() {
        Some(n) => holon_author::deployment::show(limit, holon_author::deployment::fitting_unit(limit, n), n),
        None => v.to_string(),
    }
}

/// The limits the flow of `entry`'s version says something of (floors.rs), by the host's names.
fn flow_limits(entry: &Value) -> Vec<String> {
    deployment_of(entry).map(|d| d.settings().map(|(k, _)| k).collect()).unwrap_or_default()
}

fn deployment_of(entry: &Value) -> Option<holon_author::deployment::Deployment> {
    entry.get("flow_deployment").and_then(|d| serde_json::from_value(d.clone()).ok())
}

/// What the flow of `entry`'s version says of `limit`, after its value: ` (the flow: default 45 s,
/// at least 30 s: "the bank answers in up to 25 s")`; nothing where it says nothing.
pub(crate) fn flow_says(entry: &Value, limit: &str) -> String {
    deployment_of(entry).and_then(|d| d.says(limit)).map(|s| format!(" (the flow: {s})")).unwrap_or_default()
}

/// What an outcome says, line by line, for `slug` on `server`.
pub(crate) fn said(slug: &str, server: &str, outcome: &Outcome) -> Vec<String> {
    let listed = |lines: &[String]| lines.iter().map(|l| format!("  - {l}")).collect::<Vec<_>>();
    let asks = |needs: &[String]| holon_author::describe::asks_grouped(needs, |n| agent::describe_sending(n, &Default::default())).into_iter().map(|l| format!("    - {l}")).collect::<Vec<_>>();
    match outcome {
        Outcome::Same => vec![format!("{slug:?}'s settings are already so: nothing changed")],
        Outcome::Changed { lines, approved, holds } => {
            let mut out = vec![format!("changed {slug:?}'s settings on {server}. {holds}")];
            out.extend(listed(lines));
            if !approved.is_empty() {
                out.push("  approved, as you:".into());
                out.extend(asks(approved));
            }
            out
        }
        Outcome::NeedsApproval { lines, needs, .. } => {
            let mut out = vec![format!("{slug:?}'s settings would change so:")];
            out.extend(listed(lines));
            out.push("  which asks for:".into());
            out.extend(asks(needs));
            out.push("Nothing changed. Approve it here with --approve, or in the editor, in the flow's Settings.".into());
            out
        }
        Outcome::Proposed { lines, needs, proposal } => {
            let id = proposal.get("id").and_then(Value::as_u64).unwrap_or(0);
            let mut out = vec![format!("proposed a change to {slug:?}'s settings on {server} (proposal {id}): it waits for a person to approve it")];
            out.extend(listed(lines));
            if !needs.is_empty() {
                out.push("  it asks for:".into());
                out.extend(asks(needs));
            }
            out.push("  they approve it in the editor's Approvals, which changes them, or decline it with a reason".into());
            out.push(format!("  holon wait {slug} --server {server} ends when they decide"));
            out
        }
    }
}

const USAGE: &str = "usage: holon settings <slug> [options]

  Prints a deployment's settings: its limits, what agents may run and read, what it can run
  without, the web pages it answers, and the port its routes answer on. They are the deployment's,
  not the flow's: every deploy keeps them. The options change them, on the version it runs (no new version), as a deploy
  would ask it: what needs approving waits for --approve, or, for whoever doesn't approve its
  deploys (an agent), for a person, as a proposal. What its code needs (plain HTTP to a host
  written http://, private addresses) is read from its code, not set here.

  --limit NAME=N           set a limit (run_budget_ms=3000, keep_runs=500) (repeatable)
  --limit NAME=default     back to this server's default
  --agent ACTION           let agents run its action ACTION (repeatable)
  --no-agent ACTION        no longer (repeatable)
  --agents all             let agents run all its actions: those of the version it runs now (an
                           action a later version adds stays off until let)
  --agents none            no longer any of them
  --agents all-except A,B  all its actions but A and B (an action it doesn't have is refused)
  --agent-logs on|off      whether agents may read its log lines
  --optional ITEM          it can run without ITEM, named as holon grant prints it (repeatable)
  --required ITEM          it requires ITEM again (repeatable)
  --browsers SITES         the web pages it answers, all of them: origins separated by spaces,
                           * for any site, none for no page
  --port N                 the port its routes answer on, from 1 to 65535
  --approve                approve, as you, what the change asks for, and say what that was
  --why TEXT               what the change is for, kept with it (on a proposal, for its reviewer)
  --json                   print the settings, or the outcome, as JSON
  --server PORT|URL        which holon server to ask (see below)

examples:
  holon settings shop
  holon settings shop --limit run_budget_ms=3000 --approve
  holon settings shop --agent reset --agent-logs on --why \"so the on-call agent can reset it\"
  holon settings shop --agents all-except refund,void
  holon settings shop --browsers \"https://shop.example https://admin.example\"
  holon settings shop --port 8081
";

const VALUED: &[&str] = &["--limit", "--agent", "--agents", "--no-agent", "--agent-logs", "--optional", "--required", "--browsers", "--port", "--why"];
const FLAGS: &[&str] = &["--approve", "--json"];

/// The changes `holon settings` with `args` asks for, as it reads them.
#[cfg(test)]
pub(crate) fn ops_of_line(args: &[&str]) -> Result<Vec<Op>, String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    ops_of(&cmdline::Args::parse(&args, VALUED, FLAGS)?)
}

/// The options' changes, in order, or why one can't be read.
fn ops_of(args: &cmdline::Args) -> Result<Vec<Op>, String> {
    let mut ops = vec![];
    for l in args.all("--limit") {
        let (name, n) = l.split_once('=').ok_or_else(|| format!("--limit is NAME=N or NAME=default (run_budget_ms=3000), not {l:?}"))?;
        let n = match n.trim() {
            "default" => None,
            n => Some(n.parse::<u64>().map_err(|_| format!("--limit {name}: {n:?} isn't a whole number"))?),
        };
        ops.push(Op::Limit(name.trim().to_string(), n));
    }
    // All, none, or all but some, before the single actions (Settings::with makes it first).
    for v in args.all("--agents") {
        match v.trim() {
            "all" => ops.push(Op::AgentsAll(true)),
            "none" => ops.push(Op::AgentsAll(false)),
            v if v.starts_with("all-except") => {
                // `--agents all-except refund,void`: the list is the word after it, or in the same quotes.
                let rest = v["all-except".len()..].trim();
                let list = if rest.is_empty() { args.word(1).unwrap_or_default() } else { rest };
                let left: Vec<&str> = list.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
                if left.is_empty() {
                    return Err("--agents all-except names the actions left out: --agents all-except refund,void".into());
                }
                ops.push(Op::AgentsAll(true));
                ops.extend(left.into_iter().map(|n| Op::Agent(n.to_string(), false)));
            }
            other => return Err(format!("--agents is all, none or all-except ACTION,ACTION, not {other:?}")),
        }
    }
    ops.extend(args.all("--agent").into_iter().map(|a| Op::Agent(a.to_string(), true)));
    ops.extend(args.all("--no-agent").into_iter().map(|a| Op::Agent(a.to_string(), false)));
    if let Some(v) = args.value("--agent-logs") {
        ops.push(Op::AgentLogs(match v {
            "on" | "yes" | "true" => true,
            "off" | "no" | "false" => false,
            v => return Err(format!("--agent-logs is on or off, not {v:?}")),
        }));
    }
    ops.extend(args.all("--optional").into_iter().map(|i| Op::Optional(i.to_string(), true)));
    ops.extend(args.all("--required").into_iter().map(|i| Op::Optional(i.to_string(), false)));
    if let Some(b) = args.value("--browsers") {
        ops.push(Op::Browsers(if b.trim() == "none" { vec![] } else { b.split_whitespace().map(str::to_string).collect() }));
    }
    if let Some(p) = args.value("--port") {
        ops.push(Op::Port(p.trim().parse::<u16>().ok().filter(|&p| p >= 1).ok_or_else(|| format!("--port is a port from 1 to 65535, not {p:?}"))?));
    }
    Ok(ops)
}

/// `holon settings`.
pub(crate) fn run(args: &[String]) -> i32 {
    const WHO: &str = "holon settings";
    let usage = format!("{USAGE}\n{SIGN_IN}");
    let args = match cmdline::parse(WHO, &usage, args, VALUED, FLAGS) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let Some(slug) = args.word(0) else {
        eprintln!("{usage}");
        return 2;
    };
    let ops = match ops_of(&args) {
        Ok(o) => o,
        Err(why) => {
            eprintln!("{WHO}: {why}");
            return 2;
        }
    };
    let target = match local::target(args.server()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{WHO}: {e}");
            return 1;
        }
    };
    let server = target.server.clone();
    let api = Person(target);
    if ops.is_empty() {
        let entry = match entry(&api, slug) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("{WHO}: {e}");
                return 1;
            }
        };
        if args.flag("--json") {
            let s = Settings::of(&entry);
            cmdline::print_json(&json!({ "slug": slug, "requirements": s.requirements, "browsers": s.browsers, "port": s.port }));
        } else {
            shown(slug, &server, &entry).iter().for_each(|l| println!("{l}"));
        }
        return 0;
    }
    let outcome = match change(&api, slug, &ops, args.flag("--approve"), args.value("--why")) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{WHO}: {e}");
            return 1;
        }
    };
    if args.flag("--json") {
        let (what, lines, needs, proposal) = match &outcome {
            Outcome::Same => ("same", &vec![], &vec![], None),
            Outcome::Changed { lines, approved, .. } => ("changed", lines, approved, None),
            Outcome::NeedsApproval { lines, needs, .. } => ("needs_approval", lines, needs, None),
            Outcome::Proposed { lines, needs, proposal } => ("proposed", lines, needs, Some(proposal)),
        };
        cmdline::print_json(&json!({ "outcome": what, "changes": lines, "needs": needs, "proposal": proposal }));
    } else {
        let lines = said(slug, &server, &outcome);
        if matches!(outcome, Outcome::NeedsApproval { .. }) {
            lines.iter().for_each(|l| eprintln!("{l}"));
        } else {
            lines.iter().for_each(|l| println!("{l}"));
        }
    }
    i32::from(matches!(outcome, Outcome::NeedsApproval { .. }))
}

/// The agents' `settings` tool (mcp.rs): `slug`'s settings, or, with changes asked, the change,
/// which an agent proposes for a person.
pub(crate) fn tool(api: &dyn Api, args: &Value) -> Result<String, String> {
    let slug = args.get("slug").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("`slug` is missing")?;
    let mut ops = vec![];
    for (name, n) in args.get("limits").and_then(Value::as_object).into_iter().flatten() {
        ops.push(Op::Limit(name.clone(), match n {
            Value::Null => None,
            n => Some(n.as_u64().ok_or_else(|| format!("limits.{name}: a whole number, or null for this server's default"))?),
        }));
    }
    if let Some(on) = args.get("agents_all") {
        ops.push(Op::AgentsAll(on.as_bool().ok_or("agents_all: true or false")?));
    }
    for (action, on) in args.get("agents").and_then(Value::as_object).into_iter().flatten() {
        ops.push(Op::Agent(action.clone(), on.as_bool().ok_or_else(|| format!("agents.{action}: true or false"))?));
    }
    if let Some(on) = args.get("agent_logs") {
        ops.push(Op::AgentLogs(on.as_bool().ok_or("agent_logs: true or false")?));
    }
    for (item, on) in args.get("optional").and_then(Value::as_object).into_iter().flatten() {
        ops.push(Op::Optional(item.clone(), on.as_bool().ok_or_else(|| format!("optional.{item}: true or false"))?));
    }
    if let Some(b) = args.get("browsers") {
        ops.push(Op::Browsers(b.as_array().ok_or("browsers: a list of origins")?.iter().filter_map(Value::as_str).map(str::to_string).collect()));
    }
    if let Some(p) = args.get("port") {
        ops.push(Op::Port(p.as_u64().and_then(|p| u16::try_from(p).ok()).filter(|&p| p >= 1).ok_or("port: a port from 1 to 65535")?));
    }
    let server = api.server();
    if ops.is_empty() {
        return Ok(shown(slug, &server, &entry(api, slug)?).join("\n"));
    }
    let why = args.get("why").and_then(Value::as_str);
    Ok(said(slug, &server, &change(api, slug, &ops, false, why)?).join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(r: Value, b: &[&str]) -> Settings {
        Settings { requirements: r.as_object().cloned().unwrap(), actions: vec![], slug: "knob".into(), browsers: b.iter().map(|s| s.to_string()).collect(), port: Some(8080) }
    }

    #[test]
    fn each_change_is_made_and_said_and_the_rest_kept() {
        let was = settings(json!({ "limits": { "run_budget_ms": 2000 }, "agents": ["reset"], "plain_http": ["10.0.0.5"] }), &[]);
        let table: Vec<(Op, &str)> = vec![
            (Op::Limit("run_budget_ms".into(), Some(3000)), "run budget: 2 s → 3 s"),
            (Op::Limit("run_budget_ms".into(), None), "run budget: 2 s → this server's default"),
            (Op::Limit("keep_runs".into(), Some(500)), "newest runs kept: this server's default → 500"),
            (Op::Agent("pay".into(), true), "agents may run pay"),
            (Op::Agent("reset".into(), false), "agents may no longer run reset"),
            (Op::AgentLogs(true), "agents may read its log lines"),
            (Op::Optional("SecretRead(\"k\")".into(), true), "it can run without this: "),
            (Op::Browsers(vec!["*".into()]), "web pages it answers: none → any site"),
            (Op::Port(8081), "port: 8080 → 8081"),
        ];
        for (op, line) in table {
            let now = was.with(std::slice::from_ref(&op)).unwrap();
            let said = changes(&was, &now);
            assert_eq!(said.len(), 1, "{op:?}: {said:?}");
            assert!(said[0].starts_with(line), "{op:?}: {said:?}");
            // What the code needs is never touched by a change here.
            assert_eq!(now.requirements["plain_http"], json!(["10.0.0.5"]), "{op:?}");
            // Undone, it says nothing changed.
            let back = Settings { requirements: was.requirements.clone(), browsers: was.browsers.clone(), port: was.port, actions: was.actions.clone(), slug: was.slug.clone() };
            assert!(changes(&back, &was).is_empty());
        }
        assert!(was.with(&[Op::Limit("nonsense".into(), Some(1))]).unwrap_err().contains("no limit"));
        // Asking what it has changes nothing.
        assert!(changes(&was, &was.with(&[Op::Agent("reset".into(), true), Op::Limit("run_budget_ms".into(), Some(2000))]).unwrap()).is_empty());
    }
}
