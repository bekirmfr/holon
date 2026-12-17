<!-- holon:dev-phase-only -->
*A dev-phase document: a plan for this repository's development, not for the launch repository.*

# Flows and their deployments: one deploy, whatever sends it

The owner, 2026-11-18:

- "both deployments need to be exactly the same": a flow deployed from the web console and the
  same flow deployed from `holon editor`, `holon deploy` or an agent (`holon mcp`) must be granted
  the same things, and a redeploy from one must not undo what the other set.
- "the deploy settings should stay with the host": a flow from a marketplace that says how it is
  deployed clashes with each host's policy.
- "a deployment is like an instance of a class. saved flows are classes, and deployed ones are
  their instances."
- Going back to an old version keeps today's settings, "as long as we surface what changes and
  what is kept on the diff."
- What a flow needs is inferred from its code, "like permissions", rather than declared.
- The flow line conveys *recommended* deployment settings, each with a reason, grouped under their
  own key.

This replaces the plan's first version (b10b4654, every setting in the flow's text). Every file
and line named here was read on `origin/main` at `b65296cd` (2026-11-18).

## 1. Where it stands

**A deploy carries its settings beside the flow.** Every path sends `POST /unit`,
`POST /deploy/preview`, `POST /deploy` with one body, `DeployRequestBody`
(`crates/holon/src/wire.rs:240-264`): `slug`, `unit`, `acknowledge`, `document`, `requirements`,
`uses`, `browsers`, `why`, `note`. The manifest is the unit's capabilities plus the body's
`requirements` (`deploy.rs:461`); each version keeps the `requirements`, `uses` and `browsers` its
own deploy sent (`VersionRequest`, `deploy.rs:664-667`, `wire.rs:529`), and a restore deploys an
old version with the requirements it was deployed with (`deploy.rs:2320-2338`).

**Some settings already live on the deployment.** Agents may propose, agent versions deploy at
once, and limits lowered are changed by `POST /deployments/{slug}/settings`
(`proposals.rs:294` `SettingsBody`, `:317`; asks `flow.deploy`, `can.rs:700`) and carried from
version to version (`deploy.rs:537`, `Grant::lowered`, `permissions.rs:942`). Grants taken back or
given back go through `ChangeRequest` (`permissions.rs:970`).

**Some needs are already inferred from the code.** A host a flow calls is imported by name,
`import api from "host:api.example.com"` (`holon-author/src/lang/ts.rs`, the import sources),
each call kept with its host as a frozen param, and named exactly: `HttpRequest("api.example.com")`
(`holon-core/src/kind.rs:417`, `http_host` at `:545`). A flow calls another by name:
`RunsAction("billing/charge")` (`kind.rs:424`). The code never says `http` or `https`: the server
sends HTTPS unless the deployment was granted plain HTTP to that host (`outbound.rs` `wire_url`), so
plain HTTP can't be inferred today.

**The text says some settings, the browser's panel the rest.** The flow line takes `port`,
`browsers`, `keep` (`{ runs, days }`), `limits`, `taint`, `never_keep` and `tags`
(`holon-author/src/lang/ts.rs:785`, `:789`, `:849`, `:870`); port, taint, never_keep and tags are
frozen params of the server unit (`holon-author/src/routes.rs:842` `server_unit`). Plain HTTP,
private addresses, agents may run an action, agents may read its logs, and optional on anything but
a secret are only in the browser's panel (`editor/src/DeploySettings.tsx:32-47` `FlowSettings`),
which is kept inside the saved flow's document.

**A saved flow and a deployment are joined by their name, and nothing else.** A saved flow is one
record per name, with no versions (`FlowRecord`, `wire.rs:179`); a deployment has its versions
(`DeploymentRecord`, `wire.rs:315`). Saving asks whether a deployment has the same name, to decide
who may edit it (`flows.rs:43` `may`, `:54` `deployed`). The Flows page shows one row per name
(`editor/src/FlowsPage.tsx:28`). A deploy names the deployment only.

## 2. What goes wrong today

- **D1. The terminal, `holon deploy` and agents can't ask for four settings:** plain HTTP to a host,
  private addresses, agents may run an action, agents may read its logs; only a secret can be
  optional in the text. *Example:* a flow calling `192.168.1.20:8080`, deployed from the terminal,
  has every call stopped; from the browser, a ticked box makes it work.
- **D2. A redeploy from one path undoes the other's settings.** Each version is granted only what
  its own deploy sent. *Example:* Ada lets agents run `reset` in the browser; Bob fixes a typo in
  the terminal and deploys; agents can no longer run `reset`, and no one is told.
- **D3. The browser keeps limits its text no longer says** (`editor/src/tabs.ts:127`
  `settingsSaid`, a stale `TEXT_LIMITS` at `:110`).
- **D4. The two paths acknowledge different lists.** The browser acknowledges what the preview
  says needs approval; the terminal also everything the flow may do, its modules' limits included
  (`holon-author/src/agent.rs` `plan.may`), and a lowered limit stays lowered only while a deploy
  doesn't acknowledge it again (`deploy.rs:537`). As the code reads, a module limit an admin
  lowered comes back after a terminal redeploy. Checked in step 2: it doesn't happen. A limit the
  flow asks for, lowered below that, takes its item back, so a redeploy needs it approved on
  either path; one it doesn't ask for isn't in `plan.may`. The rule is made exact anyway: only an
  acknowledged item the deploy needed approves anything (and lifts a lowered limit), and the
  terminal acknowledges the preview's list, as the browser does
  (`a_limit_can_be_lowered_without_a_redeploy_but_not_raised`).
- **D5. A flow can't be deployed twice on one host.** Two customers of one marketplace flow need
  two copies under two names; a fix reaches one of them.
- **D6. Which saved flows a flow places** (`uses`) is sent by the browser only.

Who is affected: anyone who deploys from the terminal, `holon deploy` or an agent a flow that needs
one of D1's settings; any team where people use different paths on one flow (D2, D4); anyone who
edits the text in the browser (D3). Someone using one path and none of those settings is not.

## 3. The model

**A flow is the class; a deployment is an instance of it.** What a flow says comes in three kinds,
each with its own rule:

| | Where it comes from | Binding? | Example |
|---|---|---|---|
| **Needs** | inferred from the code, as permissions are | yes: an unmet need is named, asked for or refused, at every deploy | calls `http://192.168.1.20:8080`: plain HTTP to it, private addresses |
| **Recommendations** | the flow line's `recommends`, each value with an optional reason | no: a starting value a person keeps or changes | port 8080; run budget 1m, "it runs long computations" |
| **The flow's rules** | the flow line | yes, part of what it is | `taint`, `never_keep`, `tags` |

**The deployment holds every value:** its name, port, how long runs are kept, limits, plain HTTP,
private addresses, which actions agents may run, whether agents read its logs, which permissions
are optional, the web pages that may call it, agents may propose, deploys at once; and its grants,
secrets, state and runs.

**One rule:** the code says what the flow does; the server infers what that needs, on every path
alike; the deployment holds the values; a deploy compares the two and names each need not met. A
deploy sends the flow and nothing else that grants. The server already works this way for tags and
for handlers that keep no record (`with_declared`, `permissions.rs:373`: "what the unit says is
what is asked").

### 3.1 Needs, inferred

- **Hosts, flows called, secrets, state:** inferred today; unchanged.
- **Plain HTTP:** the host import may carry its scheme, `import meter from
  "host:http://192.168.1.20:8080"`. Written `http://`, its calls are plain and the flow needs
  `PlainHttp("192.168.1.20:8080")`; written bare or `https://`, they are HTTPS. Lowered as a frozen
  `scheme` param on each call to it, empty for HTTPS and `http` for plain. *As built (step 4):*
  every request leaf has it, empty by default, so every flow that calls a host hashes anew (the
  builder writes every catalog param; dev phase).
- **Private addresses:** a host written as `localhost` or a private or loopback IP needs
  `PrivateAddresses`, from the code. A name (`db.internal`) is private on one network and public on
  another: the deploy's preview looks it up on the host deploying it and says so ("db.internal is
  on this machine's network"). The check on each call stays (a name can change where it points).
- **Limits:** not inferable from the code. On a new version, the replay the server runs on recent
  runs reports what they used ("its last 200 runs took up to 45s; this deployment allows 10s"); on
  a first deploy, the recommendation and the host's defaults apply, and a run that hits a limit
  says which.
- **Optional:** whoever sets up the deployment decides (the owner, 2026-11-18), for any permission
  that doesn't start runs, on every path alike. The text's `with { optional: "true" }` on a secret
  import goes (dev phase). Inferring it (every use of a host handles that call failing) is a later
  question (§8).
- **The port:** nothing in the code says where a flow listens, and inside Holon flows call each
  other by name: it is the deployment's, recommended by the flow.

### 3.2 Recommendations, with reasons

```ts
flow("meter", {
  recommends: {
    port: 8080,
    keep: { runs: 500, days: { value: 90, reason: "invoices are checked for three months" } },
    limits: { run_budget_ms: { value: "1m", reason: "it runs long computations" } },
    browsers: "*",
  },
  taint: ["x-api-key"],
});
```

- **What can be recommended:** operating values only: `port`, `keep`, `limits`, `browsers`. Not
  what a flow may do: plain HTTP and private addresses are inferred, and what agents may run or
  read is the host's governance. A reason is persuasive text shown to the person approving; a
  marketplace flow must not be able to put "let agents run everything, it is needed" there.
- **One shape for a reason:** wherever a single value goes, `{ value, reason }` may stand for it.
  A reason is one line of at most 200 characters, shown quoted, as the author's.
- **Never applied without a person.** A first deploy in the browser or the terminal fills each
  recommended value in, with its reason, for the person to keep or change; `holon deploy` and an
  agent's deploy list them and apply none (an agent's settings change waits for a person, §8).
- **A changed recommendation changes no deployment.** The review says "the flow now recommends 2m
  (its reason); this deployment gives 1m"; the value stays until someone changes it.
- **Policy decides.** A recommendation above what the host ever grants is shown as "can't be
  granted here"; the deploy doesn't fail over it.
- **Kept in the unit** as one frozen `recommends` param (its canonical JSON, written only when
  set), read back by core's `Server`, so every path reads them from one place. A version that
  changes only a reason is a new version, and its review says so. The server unit's `port` param
  goes into it.

### 3.3 Versions and moves

**Going back to an old version** deploys its code under today's settings. Its review, like every
deploy's, has two parts (§7): what this version changes (the code, what it needs, its
recommendations and rules) and what stays as set on the deployment.

**Moving a flow to another host** is deploying the flow there and choosing that host's values,
starting from its recommendations. Moving a deployment as it is (its settings, secrets' names and
state) is a deployment's export, a separate thing.

## 4. Part 1: needs inferred, recommendations in the flow, values on the deployment

The fix for D1-D4 and D6, useful on its own; the name still joins a flow and its deployment.

1. **One settings record on the deployment.** `DeploymentRecord` holds one `DeploySettings`: port,
   keep, limits, plain HTTP, private addresses, agents, agent logs, optional, browsers, agents
   propose, deploy at once (the last two moved from the record's own fields). One function applies
   a change, checked against the host's policy (`Policy::refuses`) and recorded as an event; it is
   what `POST /deployments/{slug}/settings` takes, its body grown to every field.
2. **The deploy body loses `requirements` and `browsers`** (dev phase: no compatibility). It may
   carry `settings`, a change applied by that same function, so a first deploy is set up in one
   step; a deploy that carries none keeps every value. The manifest is what the unit needs
   (capabilities, plain HTTP and private addresses inferred, its rules) plus the deployment's
   values. `VersionRequest` goes; restore deploys a version's unit under today's settings.
3. **Needs inferred** (§3.1): the `scheme` param and `PlainHttp` from it; `PrivateAddresses` from a
   literal host; the preview's lookup of a named host; the replay's report of what recent runs used.
   *As built:* the scheme and both needs, in core (`hosts_needs`, `is_private_host`, the outbound
   check's rule moved there), read by the server's manifest, `agent::plan`'s `may`, `holon check`
   and the wasm bridge (`Evaluator.hosts_needs`, for the browser's settings step). A deployment's
   own `plain_http`/`private_addresses` still add to them until the deploy body loses them. The
   named host's lookup and the replay's report are steps of their own: a lookup at preview is a
   network call to pace and test apart.
4. **The flow line** (§3.2): `recommends` with `port`, `keep`, `limits`, `browsers`, each value
   with an optional reason; `taint`, `never_keep`, `tags` stay where they are; one `recommends`
   unit param; the import attribute `optional` refused (its fix: set it on the deployment). Parsed in `ts.rs` `kind`, lowered in `lower.rs` `settings`, printed in `print.rs`
   `settings`, typed in `holon.d.ts`, `LANGUAGE.md`'s settings table; `holon fmt` stable.
5. **One acknowledge rule** (D4): every path acknowledges what the preview says needs approval;
   `deploycmd.rs` `commit` stops adding `plan.may`.
6. **The browser.** The settings panel reads and changes the deployment's values, a first deploy
   filled in from the recommendations; `FlowSettings` leaves the saved document; `settingsSaid` and
   `TEXT_LIMITS` go; the deploy, preview, Approvals and Review pages send no requirements.
7. **The terminal, `holon deploy` and agents.** The terminal's Settings page shows and changes
   every value, each with the flow's recommendation beside it; its first-deploy dialog fills them
   in. `holon deploy` and the MCP `deploy` send none; `holon settings <slug>` changes them.

**Class tests** (one per class, every case through one place):

- *Same flow, same deploy:* for every sample, the browser's way (vitest, the wasm Evaluator) and
  the terminal's (`agent::plan`) give the same unit hash; with step 2 the body has nothing else
  that grants.
- *A redeploy keeps every value:* a table, one row per `DeploySettings` field: set it, redeploy
  from each path, restore an older version: it is as set.
- *Every need is inferred alike:* a table of calls (bare, `https://`, `http://`, `localhost`,
  private IP, public IP, a name) and the needs each gives, through core, the wasm bridge and the
  server's preview.
- *The text round trip loses nothing:* for every recommendation and rule, a document with it set,
  written as text and compiled back, has it set the same, its reason too.
- *Policy holds for every field:* a change a host never grants is refused, whichever route carries
  it; a recommendation above the ceiling is said, not applied.

## 5. Part 2: a flow and its deployments

The fix for D5, on part 1: values on the deployment are what let one flow run twice.

1. **A deployment records its flow.** `DeploymentRecord` gains `flow` (the saved flow's name) and,
   per version, the save it ran (`saved_at`, as `HolonUse` already names a save). A deployment's
   name is its own; a first deployment takes its flow's name unless told otherwise.
2. **A saved flow keeps every save.** `FlowRecord` keeps all its saves, numbered, so "billing runs save
   3; save 5 is the latest" can be said and a deployment brought up to date.
3. **Deploying is "this save of this flow, to this deployment"** on every path: the deploy body
   names the flow and save; `holon deploy <file> --as <name>`; the MCP `deploy` takes both; the
   terminal's and the browser's deploy ask which deployment, new or one of the flow's.
4. **A call reaches a deployment.** `RunsAction("billing/charge")` names a flow; with several
   deployments of `billing`, the calling deployment says which of them it reaches (its own value,
   like a port), and a deploy names a call that reaches none.
5. **Access splits.** `flow.edit` is the flow's; `flow.deploy`, lifecycle, settings, runs and state
   are the deployment's. `flows.rs` `may`'s draft rule (saved, not deployed, by the caller)
   becomes "a flow none of whose deployments the caller doesn't own". Agent proposals: a new save
   of the flow plus a deploy to a deployment that waits, as now.
6. **The Flows page, web and terminal,** lists flows, each with its deployments under it, and says
   which run an older save.
7. **`uses` is the flow's** (a placed flow is a class): a save records it; a deploy doesn't send it.
8. **A deployment's export** carries its settings and secrets' names for a move to another host.

Class tests: one flow deployed twice runs each under its own values, secrets and state; a call
reaches the deployment its caller names; every access row of the split (`tests/access_table.rs`)
asks the flow's or the deployment's right as the table says; the Flows page's grouping for every
sample.

## 6. Steps, one commit each

Part 1:

1. Tests that show today's differences, failing now: D2 (a redeploy from the terminal drops a
   browser setting), D3, D4 (confirms or corrects it).
2. The settings record and its one change function; `POST …/settings` takes every field; the
   policy class test. *As built:* the one function is `deploy` itself, of the version running, as
   `Kind::Settings` (`change_settings`): policy, approvals, proposals and the under-lock re-check
   are a deploy's, with no new version and a `settings` line on the timeline. The route asks
   `flow.propose`, as `/deploy` does; its in-place parts (agents' toggles, limits lowered) ask
   `flow.deploy` inside. An agent's change is a proposal carrying `settings`, approved by a
   person setting what it asks. Port and keep join the record with `recommends` (after R70).
3. The deploy body without `requirements` and `browsers`; `VersionRequest` gone; restore under
   today's settings, its review in two parts; the redeploy class test. Goldens move.
4. Needs inferred: the `scheme` param, `PlainHttp` and `PrivateAddresses` from the code, the
   preview's lookup; the needs class test.
5. The flow line: `recommends` with reasons, one unit param; `holon fmt`, `LANGUAGE.md`,
   `holon.d.ts`; the round-trip class test. Then every sample rewritten as `fmt` writes it
   (`port` into `recommends`), in one mechanical commit of its own. The import attribute
   `optional` goes from main's ~30 lines (the coordinator's count: three samples, holon-author/src
   12, the manual 6, LANGUAGE.md 5, editor/src 2, …). Three samples (dexpaprika, guarded-api,
   slugs) deploy today with their secret unset because the import says it is optional: the e2e
   sweep (`e2e/sweep.e2e.ts`) sets it optional on their deployment as it deploys them (a sample's
   entry in `samples.rs` names the deployment values it is tried with), and each one's "how to try
   it" says so, or the three stop deploying.
   *As built (the block, no sample rewritten yet):* `holon-author/src/deployment.rs` is the one
   table: the block by the server's names and units, each limit with the unit it was written in;
   the text's names (`written_names`) are a limit's own unit and the larger ones, so
   `max_await_ms` isn't one (a value the server can't keep). `ts.rs` parses `deployment:` beside
   the old keys, never with them; a floor without a default is where a first deploy starts. The
   document keeps the block in `server.deployment`, its defaults in `port`, `requirements` and
   `browsers` too; `routes::server_unit` writes it as the frozen `deployment` param, core's
   `Server.deployment` reads it back as text, and the editor passes it to the wasm unit builders
   (`unitArgs`), so its Deploy builds the text's unit. `fmt` prints the block from it. The floor
   check is `holon/src/floors.rs` `short`, under `Grant::held` (the grant's value, the host's
   ceiling): `deploy` refuses below one on every kind (first deploy, new version, settings,
   restore), checked on the manifest with all it asks granted, before a proposal too;
   `change_grant` refuses a lower below one; `grants::recheck` pauses on one (after the grant's
   own attention, so a ceiling below a floor says the ceiling). A deploy that keeps the
   deployment's settings (no `requirements`: the terminal's, an agent's, a restore) raises a limit
   below the version's floor to it (`floors::raise`), which is then asked as any raise; a lowering
   under a floor goes up to it. The preview says `raised` and `below_defaults`; a deployment's
   entry carries its version's block (`flow_deployment`), and `Deployment::says` is the one
   wording of it (`default 45 s, at least 30 s: "…"`), through the wasm bridge for the browser.
   `holon settings` shows it beside each limit and says a change below a default; `holon deploy`
   and the MCP `deploy` say what was raised and what is below a default; the browser's deploy
   question and review list them, and its Limits rows show what the flow says, marked when a
   value is below the floor (not looked at in a browser yet: signing in to a scratch server there
   needs its test password). Tests: deployment.rs's own, print.rs's round
   trip in every unit and its table of refusals, `holonText.test.ts`, `tests/floors.rs` (paths by
   values).
   *As built (the samples):* every sample and every other text that wrote a flow line (tests, the
   manual, LANGUAGE.md, the editor's tests, the README) is written with `deployment`, by one
   script (re-run after a rebase, not merged by hand); `port`, `keep`, `limits` and `browsers` are
   refused, the fix named at the key (`port is said in deployment: deployment: { port: 8080 }`).
   The block is a `deployment` param of the unit whenever it says more than the port, a plain
   default as much as a floor, so the server can say where a deployment differs from it
   (`floors::differences`): a version that changes a default is another unit. A block of the port
   alone is kept as the port, as a canvas keeps it, until the port moves to the deployment, when
   the exception goes. The samples whose block says more than the port (chess, marketplace,
   rolling-log) have new units. `Settings::block` reads the kept block, or makes one from a
   canvas's defaults (`Deployment::of_defaults`), and the printer writes it. The import attribute
   `optional` is still there (its own step, with the three samples it touches).
6. One acknowledge rule.
7. The browser: the panel on the deployment's values, filled from the recommendations; wasm rebuilt
   (`wasm-pack build`, then `wasm-pack test --node crates/holon-wasm`); the same-deploy class test.
   *As built (before the recommendations):* a deployment's entry says its settings
   (`requirements`, `browsers`). The editor's Settings pane shows the deployment's values, or, for
   a flow not deployed yet, what its text says (a first deploy's); a change made there is the
   tab's (`FlowMeta.ask`), never saved with the flow, and carried by the next deploy or set at once
   ("apply now", `POST …/settings` after its preview). A redeploy that changed nothing there sends
   none, and its question says where the text says otherwise than the deployment
   (`deploymentSettings.ts` `deploySends`, `textBeside`; the review and the Approvals cards go by
   the same rule, a settings proposal approved by setting it). The pane no longer rewrites the
   text's `keep`/`limits`/`browsers`: those are what a first deploy starts from. Plain HTTP and
   private addresses are shown as inferred (`Evaluator.hosts_needs`), not set. A deployment's
   Settings tab raises a limit in place, as a settings change. `settingsSaid` and `TEXT_LIMITS` are
   gone; `settingsOf` reads only what a text says. A limit a person who approves its deploys sets
   anew in its settings is no longer held to what it was lowered to, and a settings change checks
   the deployment again under its new grant (`grants::recheck`: its attention, paused or resumed).
8. The terminal, `holon deploy`, `holon settings`, the MCP tools.
   *As built (before the recommendations):* `holon deploy` and the MCP `deploy` already sent the
   text's settings on a first deploy only (`deploycmd::previewed`). One module, `settingscmd.rs`,
   changes a deployment's settings by named changes (`Op`: a limit, an action agents may run,
   agents reading its log lines, optional, its web pages), previewing the version it runs under
   them and asking `POST …/settings` with what needs approving acknowledged or not: `holon
   settings <slug>` (exit 1 when it needs `--approve`), the MCP `settings` tool (an agent's is a
   proposal), and the terminal's Settings page (a higher limit, the actions agents may run, their
   reading its log lines, its web pages; what it asks is confirmed, then approved) all go through
   it. The terminal's first-deploy dialog still starts from what the text says.
9. Lowering never pauses (§3.2, the owner, 2026-11-19): a granted limit covers any lower value of
   it, so `lower` (and a settings change to a lower value) takes nothing back; the floor check's
   first case, refused only below a floor, once floors exist. Next, before the deployment block.
   *As built:* `change_grant`'s `lower` no longer takes the item back, and `needs_approval`
   counts a limit at or below a granted value of it as covered, as one at or below the host's
   default is; the lowering a person made stays across redeploys, lifted by a settings change
   that sets that limit (step 7).
10. A sample flow that calls a service on this machine over `http://`, recommends a run budget with
   its reason, and lets agents run one action once set up; run live; e2e.
11. The manual: deploying.md, cli.md, permissions.md; the replay's report of what runs used.

Part 2, after part 1 is on main:

11. A deployment records its flow and save; saves numbered.
12. Deploying a save to a named deployment, every path; a flow deployed twice (a sample, run live).
13. A call reaching a named deployment.
14. The access split.
15. The Flows page, web and terminal; `uses` from saves.
16. A deployment's export; the manual.

## 7. Fit with other work

From the coordinator, 2026-11-18, on `b65296cd` (#114-#117 merged); the terminal editor (#119) has
merged since, main `2cb80b7e`.

**Order.**

1. Part 1 is one pull request, begun after `r72-run-error-paths` (#120: the answers a failed deploy
   gives, `deploy.rs` ~:602-616, :1575) and R70 (the echoed-key sample's routes in `eval.txt`) are
   on main. Step 5's samples commit touches every sample's text and unit and both goldens, which
   collides with any branch that adds or edits a sample: it is made last in the pull request, on a
   fresh main, as `fmt` writes it. Beside the 83 samples it rewrites main's 482 other lines that
   write a flow line with `port:` (counted by the coordinator at `2cb80b7e`: holon-author/src 210,
   holon/src 139, docs/manual 47, LANGUAGE.md 34, editor/src 12, editor/e2e 12, holon/tests 12, and
   a few elsewhere; a floor, from a one-line search: a flow line split over lines, or one setting
   only `keep:`, `limits:` or `browsers:`, isn't counted, and the compiler and the tests find them
   all). The old form is refused after it (dev phase), the refusal naming the fix at the
   spot (`port is a recommendation now: recommends: { port: 8080 }`); `fmt` doesn't rewrite it, as
   it parses first. Open branches rewrite their own new flows on taking main in, by the rule: move
   `port`, `keep`, `limits` and `browsers` into `recommends`, unchanged. R99 (a run's `skipped`
   list) moves both goldens and ships a sample: it keeps them for last and blesses again after part
   1.
2. Part 2 is a second pull request, on part 1.
3. The next release candidate waits for R92. Whether this goes in before or after it is the
   owner's; the coordinator advises after, since part 1 changes what every deploy sends.

**In flight beside it** (neither in `deploy.rs`): a run's entry gains a `skipped` list (each effect
a run held and did not make, and why: `firing.rs`, `recorder.rs`); the server's HTTP library gets a
patched copy under `vendor/` (`main.rs`, `http.rs` lightly).

**What it must keep holding.**

- **R25** (owner, 2026-11-15): every agent version of a deployed flow waits for a person with a
  diff of all it changes; "deploys at once" is the deployment's, off by default, set only by
  someone who may approve its deploys, and a policy can forbid it. With part 1 an agent's version
  changes no value, and the settings route becomes the one place to guard: an agent's settings
  change waits as its version does (§8). `tests/meanwhile.rs` must still hold with a settings
  change racing a deploy.
- **The review** builds on R25's (`~ handler GET /hello/:name`, `+ host example.com`; restore goes
  through it). Two parts: *what this version changes* (the text, what it needs, its
  recommendations, its taint and never_keep keys: for an agent's version, what a person approves)
  and *what stays as set on the deployment* (plain HTTP, private addresses, what agents may do
  there, deploys at once, the web origins, limits), shown so no one thinks approving changes it.
- **#117:** an agent version that drops a never_keep key waits (`KeepAgain`): the flow's rules stay
  in a version's diff.
- **R60:** every MCP tool and `holon` command goes through the server's routes as whoever signed
  in. `holon settings` and an MCP settings tool go through `POST /deployments/{slug}/settings`,
  with their rows in the sweep that drives every agent tool.
- **The route sweeps:** `tests/whereabouts.rs` (#116) sends every GET route as two callers who may
  not bind; R56's and R57's check which right each route asks; R89's editor test reads `can.rs`'s
  route table for the open routes. Part 1 changes the settings route's body, not its right. Part 2
  changes rows: `flow.edit` on `/flows/{name}`, every `/deployments/{slug}/…` route on the
  deployment's rights, and a deploy asking both (`flow.deploy` on the deployment, `flow.view` on
  the flow); step 14 lists each row it changes.
- **R92:** a restore review says when a run's state can't be restored in R92's words, not its own.

Nothing in the register is made obsolete; no open item is about `requirements` in the deploy body.
`deploycmd.rs`, `mcp.rs` and the terminal are touched by no one else.

## 8. Open questions

1. **Inferring optional** (later, not in this plan): a permission every use of which handles its
   call failing could be marked optional from the code, once the language shows that reliably.

Settled by the owner, 2026-11-18:

- **Optional is the deployment's:** whoever sets it up decides, for now; the text's marker goes.
- The port is the deployment's, recommended by the flow; needs are inferred, not declared;
  recommendations are grouped under `recommends`, each value with an optional reason.
- **Tags stay the flow's**, in its text: whoever edits the flow edits them, before or after a
  deploy. Every deployment of a flow carries its tags.
- **An agent changing settings waits for a person**, as an agent's version does.
- **A flow keeps all its saves** (part 2).
