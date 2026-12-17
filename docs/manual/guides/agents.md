# Working with agents

Holon is built for flows that agents write and people approve. An agent connects through
`holon mcp`, a [Model Context Protocol](https://modelcontextprotocol.io) server: it reads the
language, checks its flow, saves and deploys it, sends it requests and reads its runs. Through
`holon mcp` it can't approve what a flow may do: that stays with a person. An agent that also has
a shell on the server's machine can, as you, unless you keep it to its own token: see [An agent
with a shell](#an-agent-with-a-shell).

## Connecting an agent

On the machine where you run `holon serve`:

```sh
holon mcp setup claude-code
```

This adds a `holon` entry to the host's own settings file, and leaves the rest of the file as it
was. Restart the agent to pick it up.

- `holon mcp setup` with no host lists the hosts Holon knows and which are on this machine;
  `--all` sets up every one found.
- Known hosts: Claude Code, Claude Desktop, Cursor, VS Code (Copilot), Visual Studio, GitHub
  Copilot CLI, Devin, Windsurf, Zed, Gemini CLI, Antigravity, OpenAI Codex, Cline, Junie, Kiro,
  opencode, LM Studio and Continue. For Goose and JetBrains AI Assistant it shows the entry to
  paste. `holon mcp hosts` lists them with where each keeps its settings.
- `--project DIR` writes the hosts' project files in `DIR` (for a repository shared with others)
  instead of your own; `--print` shows the entry without writing it; `--remove` takes it out.
- A host Holon doesn't know: `holon mcp setup --config PATH --like HOST` writes its file as
  `HOST`'s is written, and `holon mcp hosts add NAME --config PATH --like HOST` keeps it for next
  time.

`holon mcp` signs in as an **agent**, a principal of its own, never as you, so the server holds it
to proposing, and what it does is under the agent's name. On the same machine it finds the server
you run, and the first time, makes your agent there: *you*-agent (`ada-agent`), owned by you, with
the **agent** role. Its token is kept in `~/.holon/tokens.json`, readable only by you; the
server's **People and access** lists it with its tokens, when it was last seen and when each
token was last used. `setup` makes it at once when the server is running, and says so:

```
holon mcp signs in to http://127.0.0.1:7420 as ada-agent, an agent owned by ada.
holon: commands run as ada on this machine sign in as this server's admin, an agent's shell running as ada too (the manual: "An agent with a shell")
```

`--agent NAME` signs in as another agent instead (made if it isn't there): one per host, say. One
there already is taken only when it is yours: an agent someone else owns is refused, saying whose
it is (its owner makes your machine a token on the People page).

### A server on another machine

```sh
holon mcp setup claude-code --server https://holon.example.com
```

`setup` asks for an agent's token, checks it, and keeps it in `~/.holon/tokens.json`, readable
only by you. An admin adds the agent, owned by you (**People and access**, or `holon people add
NAME --agent --owner YOU`), and you make its token in the editor's **Your agents and services**
(an admin, on **People and access** or with `holon people token NAME`); see
[People, agents and services](people.md#an-agent-of-your-own).
The host's settings file never holds the token. `HOLON_TOKEN` gives one without asking.

`holon mcp` takes only an agent's token: a person's or a service's is refused, at setup and when
it connects, so nothing an agent does through `holon mcp` approves anything. What it runs in a
shell is another matter: see [An agent with a shell](#an-agent-with-a-shell). A setup from before
agents were principals, which kept a person's token, says to run `setup` again with an agent's.

## An agent with a shell

An agent that runs commands on your machine, as Claude Code does, has more than `holon mcp`. On
the machine where you run `holon serve`, every `holon` command you run signs in as you, the
server's admin, through the file the server writes for them ([the run
file](../reference/surfaces.md#the-run-file)). The agent's shell runs as you, so its commands do
too. `holon deploy --approve` run there approves what its own flow asks for, and the deployment's
timeline says you approved it. The activity log says it came through the run file, but not who
typed it. `holon serve` says so when it starts, and `holon mcp setup` when it sets up your agent:

```
holon: commands run as ada on this machine sign in as this server's admin, an agent's shell running as ada too (the manual: "An agent with a shell")
```

A rule in the server wouldn't change this. To your operating system the agent's shell is you: it
can read what you can, the run file, the server's data folder and its key among them. To keep such
an agent to its own token, give it less than you have:

- **No shell, only `holon mcp`.** An agent host that runs no commands leaves the agent with its
  tools, and they always sign in as your agent.
- **An agent's token in `HOLON_TOKEN`**, in the environment its shell starts with (`holon people
  token NAME` makes one). The `holon` commands it runs then sign in as that agent, held to
  proposing. It can unset it, so this keeps an agent from approving by accident, not one set on
  doing it.
- **Another OS user** for the agent, who can't read your run file.
- **A container or another machine** for the agent, reaching the server with an agent's token.

The rest of this guide is about the agent as `holon mcp` signs it in.

## What an agent can do

The tools `holon mcp` offers:

| Tool | Does |
|---|---|
| `reference` | the language on one page, every leaf, and the samples; with a topic, that one in full |
| `check` | compile a flow: its routes, its version, and what it may do; or each mistake, with line and column |
| `save` | save a flow on the server, for a person to open; never replaces a flow someone else saved |
| `deploy` | deploy a flow; when it needs approval, propose it for a person instead, with a `why` and a `note` |
| `replay` | a new version of a deployed flow run offline on its recent runs: how many it answers the same, and how the others differ or why they can't be told; nothing is deployed, sent or written. It reads the runs' steps, which takes a person's grant ([below](#reading-a-runs-steps)) |
| `call` | send a request to a deployed flow's route, logged as a run like any other |
| `run` | run one of a deployed flow's actions by its name, with what to send it: only an action a person lets agents run |
| `whoami` | who it is signed in as, its owner, and what it may do: each role bound to it or to a group it is in, where (this host, a flow, an approval point), until when, and the actions it allows |
| `deployments` | what is deployed; with a slug, one in full: routes, what it may do, what isn't granted, which secrets are set, its proposals (a declined one with its reason), its text |
| `flows` | the saved flows; with a name, its text |
| `runs` | a deployment's latest runs, one line each (what started it, its status, how long it took, who sent it); then the runs waiting now, at an approval with who has approved each step so far and the steps the agent may take, or at an event |
| `decide` | approve, or decline with a reason, a step of an approval written for an agent, as the agent, bound to its role there, with a `note` the run is given; never a person's step: for one it says who decides it, and where |
| `state` | what a deployment keeps now: each state value, and its collections; with a collection, its items (with a key, one) |
| `explain` | one run as the program: each statement's value, where a missing value came from, the effects and calls. It takes a person's grant ([below](#reading-a-runs-steps)) |
| `history` | a deployment's timeline: its runs, each with the version it ran on, and what was done to it between them, by whom (deploys, restores, grant changes, secrets, pausing); with a `cell`, the runs that changed that value, before and after |
| `restore` | a dry run of going back to a version or a run: the code's text beside today's, the permissions, what it touches (each folder, database, secret, host, key… new, gone or as now, and whether the server is ready for it), the state's keys and items now → then, the runs since and the files they wrote; it changes nothing. With `ask`, it saves the restore for you to approve |
| `settings` | a deployment's settings: its limits, which actions agents may run, whether they may read its log lines, what it can run without, its web pages, its port. They are the deployment's: a new version never changes them. With a change, it is proposed for you to approve, on the version it runs, with a `why` |

`check` and `reference` need no server; the rest reach the one `holon mcp` connects to.

### Reading a run's steps

What an agent reads of a flow's runs is given twice over, each part by a different grant.

- **A run's steps and values** (what `explain` shows, what `replay` runs again, a run's export)
  take `run.steps` on the flow. The agent role doesn't hold it: a person gives it by binding the
  agent a role that does, on one flow or a tag, the viewer role say:

  ```sh
  holon bind viewer --to claude --flow payout --why "fixes the payout flow"
  ```

  or in the editor, on **People**. Until then `explain` and `replay` answer with that command,
  for the agent to tell you, and `call` and `runs` still say each run's route, status, how long it
  took and who sent it, but not what it read, sent or answered.
- **The lines a flow writes with `console.log`** are the deployment's to give: the deploy setting
  **agents may read its logs**, approved with the flow's next version
  ([Who may read a flow's log lines](../reference/permissions.md#who-may-read-a-flows-log-lines)).

They differ because of who gives each and what it opens. A binding is given to one agent, where a
person who may give access says (and where access changes wait, once another person approves
it), and opens every value a run read, computed and sent, a secret's choices included; a flow
that uses a secret is read by whoever approves it, and its runs only by whoever is given them. The
log setting opens what the flow's own text chose to print, to every agent, and is approved with the
flow, by whoever approves the flow.

The agent role **never** approves a grant, starts, pauses, stops or deletes a deployment, sets a
secret, restores one, takes a person's step of an [approval](../language/leaves.md#approval) a
run waits at, or
replaces a flow someone else saved. The server enforces this, not the tool: it answers an agent's restore only as a dry run, or saves it for you. An agent that asks
(`restore` with `ask`) leaves a row on the deployment's timeline, "asks to put back the state run
41 left", by *ada-agent*; in the editor's history, pick that row and restore what it asks, after
the same dry run as any restore. Nothing changes until you do.

Within that, an agent does what it is bound: its role on the host (agent, or only viewer), and
any role an admin binds it on one flow or through a group it is in
([`holon bind`](../reference/cli.md#holon-bind),
[a role on one flow](people.md#a-role-on-one-flow-and-roles-of-your-own)), a role of the admin's
own making included. `whoami` lists each, where it holds and what it allows, so the agent
knows before it tries what it must ask you for.

An agent runs a flow's [action](actions.md) only once you let it: in the deployment's settings (the editor's **Settings**),
**agents may run** lists the flow's actions, and each one you tick, or `holon settings <slug> --agent name`, asks for
`AgentRuns("name")`, which you approve as a change of its settings; every later deploy keeps it. **tick all** (or
`--agents all`, or `--agents all-except refund,void`) ticks every action it has now; one a later version adds
stays unticked. Until then, `run`
answers that agents may not run it, naming that command, and
revoking it on the deployed page refuses them again. The agent's runs are logged as anyone's,
"by *ada-agent*".

An agent reads a flow's log lines, what its flow wrote with `console.log`, only once you let it too: **agents may read
its logs** in its settings (or `holon settings <slug> --agent-logs on`) asks for `AgentReadsLogs`, which you approve as a change
of its settings. Then the `logs` tool
answers, oldest first, a line each (when, level, the run, the text), at a level or louder, or a run's lines; until then it
answers that agents may not read them, and so it does once you revoke it.

A run that waits at an approval (`await approval("payout", { people: 2 })`) waits for people:
`runs` shows which run waits, who has approved each step so far and what the approval shows
(its `shows`, or the run's input), and the agent tells you. You
decide it in the editor's Approvals (Runs waiting) or with [`holon decide`](../reference/cli.md#holon-decide).
Who may do what is a person's to change, and an access change that waits for people is approved by
people (Approvals › Access changes, or [`holon access approve`](../reference/cli.md#holon-access)), never by an agent.
An approval in steps may have a step written for an agent (`{ role: "classifier", kind: "agent"
}`): bind a role of your own to the agent where the flow is (`holon roles define classifier
--allow run.view,run.decide --kinds agent`, then `holon bind classifier --to ada-agent --flow
payout`, or the same in the editor's People and access), and `runs` lists the step as its own, and `decide` takes it, with a `note` (a label, a
confidence) the run is given. A person's step it never takes: it says who decides it and where,
for the agent to tell you. Turning agents off for the host (`holon access approvals --agents
off`, [Who decides an approval](people.md#who-decides-an-approval)) keeps them out of every
approval.

## Approving what an agent proposes

The first deploy of a flow always needs approval, so an agent's first `deploy` is a proposal: the
server keeps the version, with the agent's `why` (what it changes, in a line) and `note`, and
saves the flow under the agent's name. It answers:

```
Not deployed yet: proposed as version 1 of "counter" (proposal 1), with your why. A person has to
approve what it may do. It asks to:
  - receive requests
  - read items of its collection "counts"
  - put and delete items of its collection "counts"

What it touches (+ new, - no longer, ~ changed, ! not ready on http://127.0.0.1:7420):
What starts it
  + requests: receive — approved by confirming
What it keeps
  + collection counts: read, put and delete — approved by confirming

It waits in the editor's Approvals on http://127.0.0.1:7420 (#approvals.counter.v1), where they
approve it, which deploys it, or decline it with a reason. …
```

and the agent tells you so. In the editor:

1. **Approvals** lists it: the flow, the agent's why and note, and how many new permissions it
   asks for.
2. **Review** opens it as it was proposed: what it may do, its changes, its whole text and its
   canvas, and *If approved*, what approving it does.
3. Tick that you read it and press **Approve and deploy** if you agree. Set any secrets it needs
   in the flow's settings.
4. Or **Decline with a reason…** it, saying why. The reason is kept on the flow's history, and the agent reads
   it with `deployments` and the flow's name. The version stays saved, and what runs keeps
   running.

Opening the flow from the **flows** page and deploying it there approves the proposal too.

A flow's settings have **agents may propose versions**. Turned off, an agent's deploy of it is
refused, neither proposed nor saved. The **Proposal** sample is a flow to try this with. For the
whole host, the policy's `[agents] propose = false` refuses every agent version, on every flow
([The policy](../reference/server.md#the-policy)); the **Policy** page and `holon policy` say
which it is.

Every version an agent deploys waits for you like this, the first and each after it, whatever it
changes: its review shows all of it, the code beside what runs now, what it may do (new, gone, or
*asked again*) and its settings. Nothing an agent writes runs before a person has read it.

You can let one flow take an agent's versions without you: its settings have **agents' versions
deploy at once**, off until someone who may approve its deploys turns it on, and its timeline says
who did. Turned on, a version that asks for nothing more deploys from the agent at once; turn it
off again from the same place. The policy's `[agents] deploy_at_once = false` keeps it off on
every flow. Even with it on, some versions still wait for you. A version
that asks for something new (another host, another secret, a site in its `allowed_origins` whose
pages it doesn't answer yet) is proposed to you again. So is a
version whose code changed and that reads a secret: what a secret is used for is the code, so a
person approves it again. A secret the flow marks optional doesn't hold it up: the version
deploys with that secret withheld (its reads refused), and you grant it back from the
deployment's permissions once you've read the change. So is a version whose changed code sends
something out of the flow (to a host, a mail, a channel, a queue, another flow, a process, a
folder or a database), or feeds code that does (a key it writes that another handler sends on),
or changes what a route answers from a database or a folder the host binds: you let the old
code send there, not what the agent put in its place. Those rows say *asked again*. A version that runs another
flow's action the agent may not run itself waits for you too, if you may run it. An agent never restarts a deployment a
person paused or stopped; its `deploy` answers that a person runs it first.

## A good loop

Agents work well with Holon when they use the tools in this order:

1. `reference` once, to learn the language;
2. write the flow, and `check` it until it compiles and asks for no more than it should;
3. for a flow already deployed, `replay` the new version on its recent runs, and say in the
   deploy's `why` which runs it answers differently; then `deploy`; if it needs approval, ask the
   person;
4. `call` it with a few requests (or `run` an action it is let run), then `runs` and `explain` to
   see what each statement did (`explain`, once a person has given it the flow's runs' steps: its
   first refusal says the command they run, for you to pass on);
5. fix, `check`, `deploy` again.

`explain` is the agent's view of what the editor's view mode shows you: the flow's text with the
value of each statement in a run, and, for a value that is missing, where it went missing.

When a flow that worked starts answering differently, `history` is where to look: the deploy, the
grant change or the secret set just before the first run that went wrong. `explain` that run and
the one before it to see what changed, and `restore` with the run before says what going back would
do: the code's text beside today's, the prices or counts it would put back, and what the runs since
did outside their state, which a restore doesn't undo. The agent then tells you; you restore it, in
the editor's history or with `holon restore`.

## Without MCP

An agent that can only write files can still write flows: `holon check file.holon.ts` gives it the
same answers as the `check` tool, and you deploy the file with **import text** on the flows
page.
