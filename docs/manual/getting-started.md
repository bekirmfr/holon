# Getting started

In about fifteen minutes you will install Holon, start a server, deploy a flow, send it a
request, look at the run, and change the flow. At the end, an agent writes one for you.

You need a terminal and a browser. Nothing else: the editor is built into the server.

## 1. Install

On macOS or Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/bekirmfr/holon/releases/download/v0.1.0-rc.42/holon-installer.sh | sh
```

On Windows, in PowerShell, download the script and then run it (run straight from the
download, `irm … | iex`, it can fail in Windows PowerShell):

```powershell
cd $env:TEMP
irm https://github.com/bekirmfr/holon/releases/download/v0.1.0-rc.42/holon-installer.ps1 -OutFile holon-installer.ps1
powershell -ExecutionPolicy Bypass -File .\holon-installer.ps1
```

The script fetches the right build, checks it and puts `holon` in `~/.holon/bin`, on your PATH.
Open a new terminal and check it is there:

```sh
holon version
```

The URLs name the version: while Holon is in release candidates, GitHub's `latest` has none.
Each release's page has its own, and `holon update` keeps an install current. If an antivirus
stops the script on Windows, see [the command line reference](reference/cli.md#install), which
has the installer's options too.

## 2. Start a server

```sh
holon serve
```

```
holon: data in /home/you/.holon/data
holon: no accounts yet. Open the editor and set up the first admin with this code: K7QM-4XWP
holon: the editor (built in) at http://127.0.0.1:7420/
holon: listening on http://127.0.0.1:7420 (waiting to be set up; see access.rs)
holon: warning: no backup folder is chosen: the runs each flow's log lets go of (past its keep, or its age) are deleted for good; choose a folder (an external drive, or one a cloud client keeps in sync): holon policy --backup DIR, or the editor's Host page; or choose none on purpose: holon policy --backup none
```

The server keeps everything in `~/.holon/data`. It listens on 127.0.0.1 only: nobody else on the
network can reach it until you say so ([Server configuration](reference/server.md)).

## 3. Create the admin

Open http://127.0.0.1:7420. The editor asks for the **setup code** the server printed, your name
and a password (at least ten characters). The code works once: whoever enters it first is the
server's admin, which is why it is printed only where the server runs.

Then it asks **where runs go**. Each flow's log keeps its newest runs (500 unless the flow says
otherwise) and lets go of older ones. A folder keeps them, as exports `holon verify` checks: an
external drive, or a folder a cloud client keeps in sync. **None** deletes them. **Later** is fine
for trying Holon out: they are deleted meanwhile, and the server warns until you choose (the
`holon: warning: no backup folder is chosen` line above).

The editor opens on **Getting started**. It has the same steps as this page, each with the
command that does it from a terminal, and short docs.

## 4. Deploy a sample

Press **Library** in the nav. Under **Samples** there is one flow for each thing Holon can do.
Find the **Hello API** sample and press **Open**. It opens in its own tab, as an unsaved copy:

- the **canvas** shows the flow as a graph: a request node, the text it builds, and a respond
  node;
- the **text** pane shows the same flow in the language (press **text on** in the toolbar if
  your window is narrow):

```ts
import { flow, route } from "holon"

flow("hello-api", { deployment: { port: 8101 } })

route.get("/hello/:name", (req) => `Hello, ${req.params.name}`)
```

Press **deploy**. Holon works out what the flow may do and asks you to approve it:

> **Deploy "hello-api"?**
> It needs your approval to:
> - receive requests
>
> What it touches (+ new, - no longer, ~ changed, ! not ready on this server):
> What starts it
> &nbsp;&nbsp;+ requests: receive — approved by confirming

That list comes from the flow itself, not from anything its author wrote about it. This flow can
only answer requests. Press **Approve and deploy**. The deploy bar now says **● running :8101**.

## 5. Send it a request

```sh
curl http://127.0.0.1:8101/hello/ada
```

```
Hello, ada
```

The flow has its own server, on its own port. You can also send a request from the editor:
**Try a request**, in its bottom pane, lists the routes and sends them requests. From a terminal,
`holon call hello-api GET /hello/ada` does the same.

## 6. Look at the run

Switch the toolbar from **edit** to **view**. The canvas is now the deployed flow, read only, and
the **run** pane at the bottom lists its runs. Pick the one you just sent:

- each node shows the value it made, beside its outputs;
- the text pane marks the same values beside each expression;
- **◀** and **▶** step through the run one node at a time, in the order it was evaluated;
- **✓ replayed, the run gives what its record says** means the editor ran the flow again from
  what the run log recorded, and got the same answer.

Every run is kept like this, with everything it read from outside. That is what makes replay
exact, and what lets anyone check a deployment's runs later ([Checking runs](guides/checking-runs.md)).

## 7. Change it

Switch back to **edit**. In the text pane, change the route to answer a record instead of text:

```ts
import { flow, route } from "holon"
import { now } from "holon:clock"

flow("hello-api", { deployment: { port: 8101 } })

route.get("/hello/:name", (req) => ({ greeting: `Hello, ${req.params.name}`, at: now }))
```

The canvas follows as you type. A mistake is underlined in the text, and the canvas keeps the
last version that compiled until you fix it.

The deploy button now reads **update •**: the canvas differs from what is deployed. Press it. This
version also reads the clock (`now`), which the first grant didn't cover, so Holon asks for that,
and only that:

> **Update "hello-api"?**
> It needs your approval to:
> - read the clock
>
> What it touches (+ new, - no longer, ~ changed, ! not ready on this server):
> What starts it
> &nbsp;&nbsp;· requests: receive
> Also
> &nbsp;&nbsp;+ the clock: read — approved by confirming

Approve it, and send the request again:

```sh
curl http://127.0.0.1:8101/hello/ada
```

```
{"at":1793001600,"greeting":"Hello, ada"}
```

The flow is now a new version, with a new hash. Each run names the version it ran on, so view
mode shows an older run on the canvas it ran on.

Press **save** to keep the flow on the server; it appears under **saved flows** on the flows page.

## 8. Write a flow as text

Flows are plain text files, and the `holon` command works with them on any machine, with no
server:

```sh
holon new todo.holon.ts
holon check todo.holon.ts
```

`new` writes a starter flow; `holon new todo.holon.ts --sample notes-api` writes a sample instead
(`holon new --help` lists them). `check` compiles it and tells you what it is and what it may do,
or each mistake with its line and column. A flow is TypeScript, so any editor reads it: beside it,
`new` writes `holon.d.ts` and a `tsconfig.json`, and an editor's TypeScript then completes and
checks the flow as you type. `holon fmt todo.holon.ts` writes it in the canonical form.

To deploy a text file, press **import text** on the flows page: it opens as a tab, ready to
deploy.

## 9. Let an agent write one

Holon has a tool surface for agents, over MCP. Add it to your agent's host:

```sh
holon mcp setup claude-code
```

`holon mcp hosts` lists the hosts it knows (Claude Code, Claude Desktop, Cursor, VS Code, Zed and
many more). Restart the agent, and ask it for something:

> Write a Holon flow that keeps a counter per name: POST /count/:name adds one, GET /count/:name
> answers the count. Deploy it.

The agent reads the language, checks its flow until it compiles, and deploys it. Through MCP it
can't approve what the flow may do, so the first deploy stops there: the flow appears on your **flows**
page, saved by the agent. Open it, read what it asks for, and press **deploy** and **Approve and
deploy** if you agree. Each version it deploys after that waits for you the same way, with what
it changes, and once one is deployed the agent can send it requests. To explain its runs it
needs a grant of yours too, since a run's steps hold every value it read: when it asks, run the
command it gives you (`holon bind viewer --to <agent> --flow <slug>`). See
[Working with agents](guides/agents.md#reading-a-runs-steps).

All of that holds for what the agent does through MCP. Claude Code also has a shell, which runs as
you, and on this machine a `holon` command run as you signs in as you, the server's admin: [An
agent with a shell](guides/agents.md#an-agent-with-a-shell) says what that means and how to keep
the agent to its own token.

## Next

- [Concepts](concepts.md): what a flow is, what "may do" means, and what the run record holds.
- [A tour of the language](language/tour.md): the language, by example.
- [Stripe to Slack](guides/stripe-to-slack.md): a real webhook, end to end.
