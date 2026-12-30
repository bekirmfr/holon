# The Holon language: flows as programs

**Status:** designed 2026-10-24 and built the same week (§12); written in TypeScript's syntax since
2026-11-06 (§12, step 9), its meanings Holon's. For writing flows, the rules are the
[reference](manual/language/reference.md) and the language by example is the
[tour](manual/language/tour.md); this document is the design: why a language, what each form
lowers to, and what is refused.
**Companions:** `COMPOSABLE_VM_DESIGN.md` (the invariants this language must keep),
`PLATFORM_LAYOUT.md` (the runtime it compiles for),
[`docs/L4s/typescript-syntax-L4.md`](L4s/typescript-syntax-L4.md) (the switch to TypeScript's
syntax, and the slices still to come).

---

## 0. In one page

A Holon flow is a TypeScript module, `NAME.holon.ts`, with Holon's meaning. Its text *lowers to the
exact units the canvas would have placed*: the core's hashed DAG is the intermediate
representation, and the language is a second surface over it, beside the canvas. Nothing in the
semantics moves. Purity, totality, derived manifests, content addressing and exact replay are
properties of the IR, so they hold for every program by construction.

The text began as a netlist (one line per node, one line per wire: the graph serialized, not a
language), became a small language of its own on 2026-10-24 (`.holon`, the expression form this
document first designed), and took TypeScript's syntax on 2026-11-06. The syntax is TypeScript's
so that every editor, every reviewer and every agent already reads it; the meanings that differ
from JavaScript's (absence, writes at the end, logic on booleans) are Holon's, and where a
JavaScript reader would be misled the compiler refuses, saying what to write instead (§1, §6).

Total is the language's boundary, stated here so nobody finds it by surprise: every run ends.
There is no recursion and no loop; `map`, `reduce` and a list's other methods that take a function
go over a list, and `range(n)` counts to at most 10000. Anything with nested or unbounded structure (a tree of any depth, a search that runs
until it finds something) is out of the graph's reach, by design; it goes in a `js()` function,
under a fuel budget.

The guiding rule for the text: **what the flow touches is imported, by name, at the top; what it
does is TypeScript a reader already knows; and a line should read aloud as a sentence.** Every
construct is tested by reading it to someone who has never seen Holon.

```ts
import { flow, route } from "holon"

flow("hello-api", { deployment: { port: 8101 } })

route.get("/hello/:name", (req) => `Hello, ${req.params.name}`)
```

```ts
import { every, flow } from "holon"
import state from "state"
import { now } from "holon:clock"

flow("heartbeat")

every("10s", () => {
  const t = now
  state.last_beat = t
  state.beats = (state.beats ?? 0) + 1
  state.first_beat = state.first_beat ?? t
})
```

```ts
route.post("/stripe", async (req) => {
  const verified = stripe.verify(req, stripe_webhook_secret, now)
  if (verified.event === undefined) return status(400)
  const sent = await hooks.post(slack_webhook_path, {
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ text: `Stripe: ${verified.event.type}` }),
  })
  return sent.status
})
```

A nested call is a wire. A `const` is a named wire. A function is a holon. A route is one
connected group with a `request` node. `state.x`, a secret's name, `now`, `notes[id]` and
`hooks.post(…)` are each exactly one catalog leaf, and what each reads or calls is imported at the
top of the file. The hash of a program is the hash of the DAG it lowers to, so names and
formatting are cosmetic, and two differently written programs with the same graph are the same
unit.

**The decisions, in one table.** Each is argued in the section named.

| Decision | Choice | Where |
|---|---|---|
| What the language is | A surface over the existing IR; every construct lowers to catalog leaves, templates and composites that exist (two leaves, `as_text` and `coalesce`, were added for it) | §1, §6 |
| Its syntax | TypeScript's: a flow is a valid TypeScript module, read by a TypeScript parser (oxc's). The meanings that differ from JavaScript's are Holon's; where a JavaScript reader would be misled, the compiler refuses and says what to write instead | §1, §2, §6 |
| What it is not | General-purpose. No loops, recursion, classes, generics, imports of code, or standard library growth | §2 |
| The outside world | Imported by name: `import key from "secret:NAME"`, `import state from "state"`, `"collection:NAME"`, `"folder:NAME"`, `"database:NAME"`, `"channel:NAME"`, `"mail:NAME"`, `"feed:NAME"`, `"queue:NAME"`, `"host:HOST"`, `{ now } from "holon:clock"`, `{ random } from "holon:random"`, `{ charge } from "flow:SLUG"`; what started a run is its handler's parameter | §5.1, §5.4 |
| Settings | `flow("name", { deployment, taint, never_keep, tags })`, once, after the imports | §5.1 |
| Writes | Assignment: `state.key = v`, `notes[key] = v`, `delete notes[key]`, `reports[name] = text`. Method forms (`notes.put(k, v)`) when the write is a value to name | §5.4, §5.10 |
| Bindings | `const name = expr`; a `let` given a new value is a new name; destructuring is a `field` per name | §5.2 |
| Calls | `leaf(inputs…, { named… })`: positional arguments are inputs; a last record whose keys the unit takes names inputs and params. A method of a text or list is the leaf that does it | §5.3 |
| Literals | Numbers, texts, `true`, `false`; a template literal interpolates through `as_text`; `{…}` and `[…]` lower to `record`/`with_field` (`merge` for a spread after anything, `insert` for a computed key) and `list`; a duration is a text, `"10s"`, where one is asked | §5.5 |
| Operators | Arithmetic and comparison on numbers, logic on booleans, `??` (fallback), `===` (structural), `.` (field or output), `[ ]` (a list's item or a record's field), `c ? a : undefined` (guard), `c ? a : b` (a guard on each side of `c`), `switch` (a choice by value) | §5.6, §6.4, §6.5 |
| Multi-output values | `.name` selects an output when the name is one; otherwise it is a field. A bare multi-output value is its first output | §5.7 |
| Functions | `function name(inputs) { …; return out }` is a holon, its outputs named by what it returns; an arrow written in place for a list's methods that take one (`map`, `reduce`, `filter`, `toSorted`, …), a name it uses from around it an input of its own | §5.8, §5.9 |
| js functions | `const name = js(function name(inputs) { JavaScript }, { fuel, memory, outputs })`: a function whose body runs as JavaScript, in an engine that is a WebAssembly module with no imports, under a budget | §5.8a |
| Effects | An unused Effect is performed, an unused value is an error; no `perform` keyword | §5.10 |
| Handlers | `route.get("/path", (req) => …)`, `every("10s", () => …)`, `on.file.created(folder, (f) => …)`, `on.mail(mail, (m) => …)`, `on.feed(feed, (e) => …)`, `on.queue(queue, (m) => …)`, `export const name = action((input) => …)`, each with its options last (`{ resumes, matching, log }`); `return` is the answer | §5.1, §5.11 |
| Another flow's action | `import { charge } from "flow:billing"`, then `await charge(x)`: run by the host in-process, answered `{answer, run}` or `{error, message}`, a permission, never a loop | §5.4 |
| A run that waits | A route answers and is done: what waits (`await event(…)`) is an action, which the route starts by calling it without `await`, `payment(x)`, answered `{run, waiting}` with the token for each point it waits at | §5.4 |
| Sharing | A binding used twice is one node with two wires; the same expression written twice is two nodes. No common-subexpression elimination | §6.2 |
| Hash | The lowered DAG's. Binding names, function names, layout and comments are not in it; a function's parameter and output names are, as its ports | §7 |
| Layout | Not in the text. A hand-drawn layout is kept beside the text; compiling lays out automatically | §8 |
| Diagnostics | `file:line:col: message`; every node keeps its span, so `check`, replay and the agent tools point at the expression | §9 |
| A canvas the text can't spell | Has no text; the editor says what to change. The wiring form and flows without handlers are gone | §10 |

---

## 1. Why a language, and why now

Three reasons, in order of weight.

1. **Agents write the flows.** The product direction (agent actions you can prove) makes an agent
   the main author. An agent is far better at `text.toLowerCase().split(" ").join("-")` than at
   five node lines and four wires: fewer tokens, fewer places to misname a port, and errors it
   can read. The MCP tools (`check`, `deploy`, `call`, `explain`, step 7) speak this form.
2. **Expressiveness without new primitives.** Most of what takes five nodes on the canvas is one
   nested expression. The vocabulary stays at its leaves (the catalog's, listed in
   [leaves](manual/language/leaves.md)); the text gets shorter.
3. **Review, diff and version control** become ordinary. The derived manifest stays the thing a
   human approves; the text is what they read when the manifest surprises them.

**Why TypeScript's syntax.** The first syntax was Holon's own, and it read unevenly: each kind of
handler (a route, a clock, a file handler, an action) had a shape of its own, a function had two
(one declared, one written in place), and the `js` bodies inside a flow were JavaScript while the
code around them was not. TypeScript makes the whole file one language that people and agents
already know. GitHub, Prettier, ESLint and every editor read it as it is. Its types are optional, as Holon's port
types are, and TypeScript is the one form of JavaScript that can write them. A TypeScript checker
can also say, as the file is written, where an absence isn't handled (with the type package of the
L4's slice 11). Starlark is the precedent: Python's syntax, with semantics of its own where it
needs them, read without effort by everyone who knows Python. The design of the switch, construct
by construct, and what it refuses, is [`docs/L4s/typescript-syntax-L4.md`](L4s/typescript-syntax-L4.md).

And why it costs little: `holon-author` already held the `FlowBuilder` every flow is built with, the
composite freezer and the route derivation. The language is a reader (oxc's TypeScript parser, into
a syntax tree), a lowering of that tree onto the builder, a source formatter, and a printer for
the other direction. The switch to TypeScript replaced the reader and the formatter; the lowering
is the one the first syntax had, so the units did not move with it.

## 2. Principles and refusals

**P1. The IR is the program.** A `.holon.ts` text is a way to write a flow document; the flow
document is a way to write units; the units are what runs, hashes, deploys and replays. The
language adds no construct that does not lower to units that exist. If a construct needs a new
primitive, that primitive goes through the admission gate (design §13) on its own merits first,
and the language gets the sugar after. Two did, for this design, both built on 2026-10-24:
`as_text` (§5.5) and `coalesce` (§5.6). The TypeScript statements still to come (the L4's later
slices: loops as folds over a bounded range, `try` as a fallback) follow the same rule.

**P2. Small, and deliberately not general.** The pull of every language is toward a type system
with generics, modules, a standard library, loops. Each of those would cost a year and would break
the thesis: the manifest is derivable and replay is exact *because* the vocabulary is closed and
every program is total. TypeScript's syntax doesn't change that: the syntax is general, the
language is not, and what TypeScript can write but a graph can't keep is refused. The language is
closer to Dhall or Nix with effects at the edges than to Python. When expressiveness genuinely runs
out, the answer is a sandboxed deterministic WebAssembly primitive (a module with no imports is
pure, and is content-addressed by its bytes), which a flow writes as a `js()` function (§5.8a),
never a language feature.

**P3. Names are cosmetic, the graph is identity.** A binding name, a function name, a comment, the
order of independent statements: none of it reaches the hash, but for the names a function takes
and returns, which are its ports. Two programs that lower to the same
DAG are the same unit, and the printer (§11) writes them identically. `fmt` lays each out as its
author wrote it (§7).

**P4. The canvas is a view of the same program.** Text to canvas is compilation; canvas to text is
printing; both go through the IR, and both directions preserve every unit hash. The canvas stays
what it is best at: showing a run, node by node.

**P5. One implementation.** Reader, lowering, formatter and printer live in `holon-author`, pure
like core, and run natively in `holon`, in the server, and in the editor through `holon-wasm`. The
editor has no second copy of any of it in its own code.

**P6. Names are sugar, never magic.** `state.beats` reads as a variable and *is* one `store_read`
node; `notes[id] = v` reads as a mutation and *is* one `collection_put` node whose effect the host
performs when the run finishes. An import names; it grants nothing. The table in §5.4 is
exhaustive: a reader who knows it knows exactly which leaf every form is, and the manifest is still
derived from the leaves, never from the words.

**Refused, with the reason:**

| Refused | Why |
|---|---|
| `while`, `for`, recursion, unbounded iteration | Totality. A list's methods that take a function (`map`, `reduce`, `filter`, `find`, …) are the only iteration, bounded by the list; `range(n)` makes a list to count over, of at most 10000. The L4's slice 6 lowers a computing loop to a fold over a bounded range, which keeps totality; until it is built, a loop is refused |
| `class`, `this`, `new`, generators, `eval` | A flow is a module of functions and records; computing that needs all of JavaScript goes in a `js()` function |
| Generics, type parameters, types beyond the nine | The checker is wire-time compatibility over nine types (§6.8). A type system is a different project |
| Imports of code, packages | An import names something outside a run. Reuse across files is the marketplace's job (a published holon placed by hash), not an import of code (the `marketplace` sample). Revisit when people share holons across flows |
| Globals: `fetch`, `Date`, `setTimeout`, `process` | A flow uses only what it imports, so the top of the file is the whole of what it touches. `JSON`, `Object`'s record functions, `Math`, `Number`, `parseInt`, `parseFloat`, `isNaN`, `isFinite`, `String`, the URI functions, `btoa`, `atob`, `structuredClone`, and `Date` in UTC (`new Date(t)` read by its methods, `Date.UTC`, `Date.parse`) are there, as the leaves that do them (§5.3, §5.6). `new Date()` and `Date.now()` are the time now, which is the clock's: `now * 1000`, `now` imported from `"holon:clock"`. `NaN` and `Infinity` aren't values: a leaf gives nothing where JavaScript gives one, and a calculation fails (§6.3) |
| `\|\|` and `&&` on anything but booleans | `a \|\| "none"` is JavaScript's fallback, and Holon's logic is on booleans: the fallback is `??` |
| Common-subexpression elimination | The text's structure is the graph's. Sharing is explicit (a binding), so the canvas shows what was written |
| A key written twice in one object, `{ status: "ok", status: "done" }` | JavaScript keeps the last without a word, so the first reads as if it counted; TypeScript refuses it (its error 1117). Refused wherever an object is written, at the second: `key "status" is written twice on lines 3 and 5: keep the one you mean` (§5.5) |
| `null` | Absence is not a value. `undefined` is written only for "no value": as a branch, `c ? a : undefined`, and in `x === undefined` and `x !== undefined`. `none()` is the optional's empty arm (§6.3) |
| Reading a collection or folder after writing it | A run reads its starting state and writes once, at its end, and the syntax looks like JavaScript's, where a write is seen at once. So a read after a write in the same handler is refused, per collection or folder, as it would mislead |

## 3. A tour, by the samples

The samples, in the language. `req` is the name a route gives its request; bare, it is the whole
request record. Each sample is a file, `crates/holon-author/samples/NAME.holon.ts`, kept exactly as
`holon fmt` writes it (§7); the texts below are those files with the comments that open them (what
the sample shows, how to try it) left out, and, where a subsection says so, some of their handlers.

### hello-api

```ts
import { flow, route } from "holon"

flow("hello-api", { deployment: { port: 8101 } })

// Greets the name in the path.
route.get("/hello/:name", (req) => `Hello, ${req.params.name}`)
```

Lowers to: `request{method: GET, path: /hello/:name}`, `field{name: name}` on its `params`
output, `as_text` of that, `const{type: Text, value: "Hello, "}`, `concat(a, b)`, and
`respond{status: 200, missing: 404}` with `request` and `body` wired. Six nodes, six wires. The
comment is the text's, not the unit's.

### notes-api: a collection

```ts
import { flow, route, status } from "holon"
import notes from "collection:notes"

flow("notes-api", { deployment: { port: 8102 } })

route.get(
  "/notes",
  (req) => notes.list({ after: req.query.after ?? "", limit: 50 }),
  { log: "lazy" },
)

route.put("/notes/:id", (req) => {
  notes[req.params.id] = req.json
  return req.json ?? status(400)
})

route.get("/notes/:id", (req) => notes[req.params.id])

route.delete("/notes/:id", (req) => {
  delete notes[req.params.id]
  return status(204)
})
```

`import notes from "collection:notes"` names the collection; it grants nothing, and the manifest is
still derived from the leaves. `notes[k]` is `collection_get{collection: notes}`, `notes[k] = v`
is `collection_put`, `delete notes[k]` is `collection_delete`, `notes.list({ … })` is
`collection_list` with its optional input `after` and its `limit` param named in a last record
(§5.3). `?? ""` is a `drop_null` node, a `null` counting as missing as in JavaScript, and a
`default{type: Text, value: ""}` on it. The write in the PUT route is an
Effect nobody reads, so it is exposed and the host performs it when the run finishes (§5.10).
`req.json ?? status(400)` answers 400 when the body isn't JSON, and `GET /notes/:id` answers 404
when there is no such note, as an absent answer does. `status(204)` has no body. `{ log: "lazy" }`
says how the route's runs are recorded (§5.1). `respond(page, { headers: { "content-type":
"text/html; charset=utf-8" } })` sets response headers (a record, text values): a page instead of
JSON, or `respond("", { headers: { location: "/" }, status: 303 })` for a redirect; without it, a
text body goes out as plain text and anything else as JSON (the `guestbook` sample).

### site: the rest of a path, and a folder served

```ts
route.get("/api/hello", () => ({ hello: "world" }))

route.get("/api/*rest", (req) => status(404, { error: `no API at /api/${req.params.rest}` }))

route.get(
  "/assets/*file",
  (req) =>
    respond(site.serve(`assets/${req.params.file}`), {
      headers: { "cache-control": "public, max-age=31536000, immutable" },
    }),
  { log: "lazy" },
)

route.get("/", () => site.serve("index.html"), { log: "lazy" })

route.get("/*path", (req) => site.serve(req.params.path) ?? site.serve("index.html"), {
  log: "lazy",
})
```

`/*path` is a rest segment, only ever last: it matches the rest of the path, one segment or more,
and `req.params.path` is what it matched, each segment decoded (`/docs/a%20guide/part%202` gives
`docs/a guide/part 2`). It never matches nothing, so `/` has its own route. A route without a rest
beats any route with one, and among rest routes the most literal segments win, so `/api/hello`
answers itself, any other path under `/api` gets the JSON 404, and every other path gets the page:
a single-page app's deep link opens the app where it points. A segment that is empty, `.` or
`..`, or that decodes to `/` or `\`, matches no rest, so the param never names another path than
the request's.

`site.serve(name)` (`import site from "folder:site"`) answers with a file of the folder: the
file's handle, served, its bytes sent by the host once the run is over, with the type its name
says and its hash as its `etag`, so a browser's copy that is still the file's gets a 304. The host
sends the file the run saw or nothing: one changed since is a 503 to retry, and a big one that
changes while it is streamed is cut. No such file is no value, so `??` falls back to the page; a
route answering with no value answers 404, as `/assets/*file` does for a script that isn't there.
It asks for `FileServe("site")`. See the files guide (`docs/manual/guides/files.md`).

### stripe-to-slack

```ts
import { flow, route, status, stripe } from "holon"
import slack_webhook_path from "secret:slack_webhook_path"
import stripe_webhook_secret from "secret:stripe_webhook_secret"
import hooks from "host:hooks.slack.com"
import { now } from "holon:clock"

flow("stripe-to-slack", { deployment: { port: 8103 } })

route.post("/stripe", async (req) => {
  const verified = stripe.verify(req, stripe_webhook_secret, now)
  if (verified.event === undefined) return status(400)
  const sent = await hooks.post(slack_webhook_path, {
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ text: `Stripe: ${verified.event.type}` }),
  })
  return sent.status
})
```

`stripe.verify` is the `stripe_verify` template, its `tolerance` param 300 seconds unless a last
record says otherwise; it has two outputs, so `.event` selects one (§5.7). A secret's name is a
`secret{name: …}` node, the secret its import names: someone sets it before the flow works, and
the top of the file says so. `now` is a `clock`. `hooks.post(path, { … })` is
`http_request{method: POST, host: "hooks.slack.com"}` with the path positional and the optional
inputs named; the host is the import's, because it is the permission. `JSON.stringify(x)` is
`json_stringify`. When the signature fails, `verified.event` is absent: the route checks that
first and answers 400, and nothing is posted. Without the check, `verified.event.type` would be a
read of nothing, which fails (§6.3), and the route would answer 500.

The request is written with `await`, as TypeScript reads one, so the route is `async`. Today
`await` changes nothing about it: a request is answered between rounds whether it is awaited or
not, as it always was; the order two `await`s in a row give, and `Promise.all`, come with the L4's
slice 7.

### guarded-api

```ts
import { flow, hmac_sha256, route, secure_equals, status } from "holon"
import api_token from "secret:api_token"
import receipt_key from "secret:receipt_key" with { optional: "true" }

flow("guarded-api", { deployment: { port: 8109 } })

route.get("/me", (req) => {
  const ok = secure_equals(req.headers.authorization, `Bearer ${api_token}`)
  const receipt = hmac_sha256(receipt_key, req.path) ?? "unsigned"
  return (ok ? { receipt } : undefined) ?? status(401)
})
```

`import api_token from "secret:api_token"` names the token the route reads; `with { optional:
"true" }` names a secret it can run without, the deploy setting `optional
SecretRead("receipt_key")`, and its reads have no value when it isn't set. `secure_equals` and
`hmac_sha256` are leaves, imported from `"holon"` before they are called (`hmac_sha256`'s
`encoding` param is `hex` unless a last record says otherwise). `req.path`: `path` is not an
output of `request`, so it is a field of the request record. `ok ? { receipt } : undefined` is
`guard(cond, value)`: when `ok` is false the body is absent and the route answers 401.

### slugs: functions

```ts
import { flow, hmac_sha256, route, status } from "holon"
import state from "state"
import receipt_key from "secret:receipt_key" with { optional: "true" }
import posts from "collection:posts"
import { now } from "holon:clock"

flow("slugs", { deployment: { port: 8110 } })

function slugify(text) {
  const slug = text.toLowerCase().split(" ").join("-")
  return slug
}

function publish(slug, author) {
  state.last_post = slug
  const put = posts.put(slug, { author, at: now })
  const receipt = hmac_sha256(receipt_key, slug) ?? "unsigned"
  return { put, receipt }
}

route.post("/slugs", (req) => {
  const title = slugify(req.json.title)
  const author = slugify(req.json.author)
  const published = publish(title ?? "", author)
  return { title, author, receipt: published.receipt } ?? status(400)
})

route.get("/slugs", () => posts.list())
```

A function is a holon: a composite with a given boundary, frozen exactly as `end_holon_exact`
freezes it. Its parameters are its input ports; what it returns names its outputs: `return slug`
gives one output, `slug`, and `return { put, receipt }` two, `put` and `receipt`. Inside
`publish`, the collection's write is a value, bound and returned in the method form,
`posts.put(k, v)`, the same leaf the assignment form lowers to; the state write leaves the holon
as an output of its own, `write`, as a holon's effects leave it through its boundary and a
boundary port has a name. The route never mentions `put` or `write`: they are Effect outputs
nobody reads, so they are exposed and performed. `slugify` is placed twice and is one unit, one
hash. `text.toLowerCase()`, `.split(" ")` and `.join("-")` are the leaves `lowercase`, `split` and
`join` (§5.3).

### heartbeat: a clock flow

```ts
import { every, flow } from "holon"
import state from "state"
import { now } from "holon:clock"

flow("heartbeat")

every("10s", () => {
  const t = now
  state.last_beat = t
  state.beats = (state.beats ?? 0) + 1
  state.first_beat = state.first_beat ?? t
})
```

`every("10s", () => { … })` is a clock handler: its tick node (`every{seconds: 10}`) is the
trigger of what the block writes, and the server runs it every ten seconds, with no input. A flow
with no port and only clocks is a server of clocks, listening on no port. In a clock, `now` is the
time of the tick. `state.beats` on the right is `store_read{key: beats}`, the run's starting
value; the assignment is `store_write{key: beats}`, committed when the run finishes, which is why
the line means exactly what it says. `const t = now` is one node read twice (§6.2), and
`state.first_beat ?? t` keeps the first beat's time through `coalesce` (§5.6).

In the first syntax heartbeat had no handler: a header set the server's interval and the file's
statements were the run. TypeScript has no way to write a flow without handlers, so it became
one handler, whose tick is its trigger (§10, §12).

### approval: a durable run

```ts
import { action, event, flow, route } from "holon"
import state from "state"
import orders from "channel:orders"

flow("approval", { deployment: { port: 8105 } })

route.post("/orders", (req) => {
  const started = payment(req.json)
  return `/paid/${started.waiting.paid}`
})

export const payment = action(async (order) => {
  orders.send({ item: order.item, status: "waiting for payment" })
  const paid = await event("paid", { expires: "1d" })
  state.last_order = { ...order, paid_via: paid.method }
  orders.send({ item: order.item, status: "paid", via: paid.method })
})

route.get("/paid/:token", () => "thanks, the order is paid", { resumes: "paid" })

route.get("/orders/live", () => orders.subscribe({ from: "kept" }))
```

A route answers and is done, so what waits is a run it starts: `payment(req.json)`, not awaited,
starts the action `payment` with the order (`flow_start{flow: approval, action: payment}`) and is
answered once that run parks, with the token for each point it waits at, so the route answers the
link at once. `await event("paid", { expires: "1d" })` is `await{name: paid, expires: 86400}`. When
the link is opened, the third route delivers the event (`{ resumes: "paid" }` is the request
template's `resume` param), and the order's run finishes: the state write happens then. Elsewhere
statement order carries no meaning beyond names being defined before use; past a wait it does. In
an action, what is written after a wait comes after it, as in JavaScript: a write, a send, a
request, a call or a start of another action is asked for only once the wait is answered, never
before, even one that uses nothing of it. What it reads there is the state as the run found it
when it began, until each part of a run is saved as it parks. The answer comes after the waits
too. For now, a wait that runs out gives `{ expired: true }` in its place, so what follows it is made then
too: a step that uses nothing of the wait is made whether it was answered or ran out, and
`if (paid.expired ?? false) return …` before it keeps it to an answer. Each such step takes its
trigger from what the wait gave, `paid` (past two waits the list of what each gave, `[a, b]`); one
hold for the action, read by nothing,
`when(<the action's input>, has_value(paid))` (past two waits `has_value([a, b])`, so the run
reaches both at once), keeps a step that uses nothing of what was sent in the action. The text
writes both by order alone, and the canvas prints them back so. A
wait stands on a line of its own at the top of
the action's body, `const paid = await event(…)`. A `return` before the first wait may answer
without it (`if (order.skip ?? false) return "skipped"`): where it does, the wait isn't asked for
and the run doesn't park, whatever past it reads what it gave. A wait is a step that does
something: it takes a `trigger`, as a write does, tied to the returns not taken (`when(true, c)`,
`c` the returns not taken), so it is asked only where its line is reached; the hold too reads the
wait only there (`when(<the hold>, c)`), and the answer is held to the waits only past the first.
Every wait of an action is tied the same way, never to an earlier wait, so they are still asked
together. Such returns
are a row right above the wait, one to a line: `if (test) return value`, or `return` alone
(`{ return value }` is the same), their tests and values over what the run already has; anything
may be written above the row. A test may be a name made above the row (`const big = …`, `if
(big) return …`) and read again past the wait: the printer writes it with its `const`, and shows
an action with such a row only where its text reads back as that very action. A test with no
value (a field not sent, with no `??`) ends the run there, answering nothing and waiting for
nothing: every step past the wait, a write's too, is held to the returns not taken. That is the
one shape the canvas, the step view and both editors write them back in, so it is the one taken.
An `else`, an `if` inside another, a block holding more than the return, a `switch` or a `try`
there, a statement between the row and the wait, or a test or value that calls a function of
the flow's, makes a request, sends, starts an action or reads state, a collection or a database
(make that above the row and name it) is refused, naming the row. So is a `throw` there: answer
the failure in the row instead (`if (order.bad ?? false) return { error: "a bad order" }`), or
throw in what starts the action. So is a state key written above the row and again after the
wait: a run that returned keeps the first value, which the text can't show, so write it once. A wait in an `if`, a `try`, after
a `return` between two waits, or inside another expression is refused, as is an `if (x !== undefined)` after a wait
whose `x` is there before the wait is answered (a read, `now`, `random`, what was sent). Two waits
in a row still park together: the run waits at both from the start, asks for them in the order
written (the order it lists them in), and what follows the second waits for both, whichever is
answered first. A wait with a request (or another call awaited) written between it and the wait
before is reached once that is answered, as JavaScript awaits in turn: a request can fail
(§6.5a), so what follows it waits for its answer, a wait too. A state key written before a wait and after it is written once, after it, with the
last value. `{ ...order, paid_via: … }` is `with_field` over an existing record (§5.5).

`await approval("payout", { expires: "1d", people: 2 })` waits the same way, as
`approval{name: payout, expires: 86400, steps: "person*2"}`, for people rather than a request: no
token is handed out for it and no route resumes it. Two different people signed in to Holon approve
it (or one declines), and the run gets `{approved, by, decisions}`: who approved, and every decision
taken, a decline included, as `{slot, who, kind, role, at, approved, reason, note, binding,
access}` (`slot` 0 and no `role` for `people`; `note` any JSON the decider sent with it; `binding`
and `access` what let them, below), with `declined_by` and
`reason` when declined, or `expired: true` when nobody decided in time. Its permission, `Approval("payout/person*2")`, names who decides it: its steps,
one step of two people. A name is one wait across the flow: a run keeps one decision a name, so
a second `approval` named alike asking for other steps, or an `event` named as an approval, is
refused where it is written (the second would be answered with the first's decision, and what it
asks for never asked); the same approval in two handlers is one.

An approval in steps names who takes each step, by the role they hold where the approval is (the
target design, [`docs/L4s/access-and-approvals-L4.md`](L4s/access-and-approvals-L4.md) §8):

```ts
  const decision = await approval("payout", {
    expires: "1d",
    steps: [
      { role: "classifier", kind: "agent" },
      { role: "reviewer" },
      { role: "approver", people: 2 },
    ],
  })
```

Each step is taken after the one before. `order: "any"` takes them in any order; a list inside
`steps` is a stage, its steps taken in any order and the stages in turn: `steps: [[{ role: "a" },
{ role: "b" }], { role: "c" }]`. A step with no role is anyone holding `run.decide` there, a
person; an agent's step (`kind: "agent"`) names its role, and a service never takes one. Up to 5
steps, each taken by 1 to 5 different principals (`people`). `starter: true` lets whoever started
the run, or one acting for them, take that step (`{ role: "editor", starter: true }`: an output
review, the one who asked checking what was made, or their own agent drafting it); left out, they
may not. An agent's step may say it too.
`people: N` is the short form of one step with no role, which the starter doesn't take, and
`people` beside `steps` is refused, as are an empty stage, a stage of one
step and `order` with stages, each saying what to write.

The steps lower to one canonical text, which the permission names: stages joined by `>`, a stage's
steps by `+`, a step its kind, `:role`, `*N` and `^` when it takes the starter. Here,
`approval{…, steps: "agent:classifier>person:reviewer>person:approver*2"}` and
`Approval("payout/agent:classifier>person:reviewer>person:approver*2")`. A version that changes
the steps changes the permission, so it asks anew, as weakening an approval should (§8.2).
`holon fmt` writes one form for each steps: `people: N`; a flat `steps` when every stage is one
step; a flat `steps` with `order: "any"` for one stage; nested lists otherwise, a stage of one step
unwrapped.

The host decides each step in its order (§8.3, §8.4): a step opens once every stage before it is
filled, and takes a principal of its kind (a person's a person, an agent's an agent), bound to its
role, directly or through a group, on the host, the flow or the approval itself, and holding
`run.decide` there. Holding everything (admin) isn't holding `reviewer`. Each principal decides one
step of an approval, once, and each party one step: an agent or a service is one party with
whoever owns it or made a token of it, and with another agent or service one of them answers for.
Whoever started the run, and their party, take no step but one that says `starter: true`, which
the starter's party fills, one principal each; an agent never decides a run it started. One
decline ends it. A decision names its step (`slot`), or
takes the one open step its decider may fill. The host's approval settings say three things more,
for every flow (§8.4, `holon access approvals`): with `exclude_deployer`, whoever deployed the
version a run is on, and their party, decide none of its steps; with `agents` off, no agent decides one, and a flow
whose approval has an agent's step doesn't deploy; with `starter` off, whoever started a run takes
no step of it, and a flow whose approval has a `starter` step doesn't deploy.

Each decision keeps what let its decider (§8.6): `binding`, the id of the binding they took the
step through (`holon access show` lists it), and `access`, the version of the access document it
was read in. The run is given them, so the resumed part's log entry, the run's export and `holon
verify` carry them: an auditor checks the order, the kinds, the different principals and their
bindings offline, against `holon access show --version N`. On the server's machine, `holon
decide` signs in as the account that set the server up, one principal with its session. The approved-payout
sample pays in three steps: an agent bound to `classifier` takes the first with a note (`holon
decide --note`, or `holon mcp`'s `decide`), a person bound to `reviewer` the second, and you,
bound to `approver`, the third, each bound on its tag.

Those who decide an approval see what they approve. `shows:` names it, any value the run has
before it waits: `shows: { account: account.id, amount: asked.amount }` is the leaf's optional
`shows` input (`approval{…}` with `shows` wired), and the request carries it. With no `shows` they
see what the run was started with: the action's argument, a request's record without its headers,
or what a source delivered; a run a clock started shows nothing. Either is kept when the run parks,
as its log keeps it: a field tainted by a secret's mark redacted as the log redacts it
(`‹taint:card›`), a value a secret may have made as its mark (`‹derived #7c1e9a02›`) or, where no
mark stands for it, withheld whole, one past 16 KiB cut down (a text to its first KiB, a list or
record to its first 64 items, each saying how much more), and past that still, its size.
Runs waiting lists it under the point (the editor's Approvals and the flow's Waiting, `holon
decide`, `holon mcp`'s `runs`), and whoever holds `run.decide` on a flow's approvals without
`run.view` lists only the runs waiting at an approval they may decide, those points alone: the
editor's Runs waiting finds them across flows (`GET /runs/waiting`), though it lists them no flow.
It draws an approval in steps as its chain, `✓ classifier (scout, invoice, 0.93) → ◻ reviewer →
◻ approver (not open yet)`, each decision on hover, and the run's page, once it is given the
decision, says each step's decision a line, with the binding that let it.

A waiting run's writes and sends wait for it to finish, though a request or a call it made before
it parked has gone out (and is answered from its record when it resumes, a secret it holds set
anew meanwhile too: a request is told from another with each secret's value as its name. One
asked differently is sent: one holding a value computed from a secret set anew, a signature, a
Basic credential or another encoding; one built from a row or a file read again that changed).
Its progress goes out
too: the packs it has settled when it parks,
the ones that don't wait for the payment, are sent then (and logged with the parked part, its
`progress`); the rest when it finishes. The resumed part runs again from the start and settles the
first pack again, the same, and it isn't sent twice. Channels are §5.4 and the live-board sample.

### fetch-json, sign-payload, likes, witness

```ts
import { flow, route } from "holon"
import httpbin from "host:httpbin.org"

flow("fetch-json", { deployment: { port: 8106 } })

route.get("/slideshow", async () => {
  const page = await httpbin.get("/json")
  return JSON.parse(page.body).slideshow.title
})
```

```ts
import { base64, flow, hmac_sha256, route, status } from "holon"
import signing_key from "secret:signing_key"

flow("sign-payload", { deployment: { port: 8107 } })

route.post("/sign", (req) => {
  return (
    { signature: hmac_sha256(signing_key, req.body), body_base64: base64(req.body) } ?? status(400)
  )
})
```

```ts
import { flow, route, status } from "holon"
import likes from "collection:likes"

flow("likes", { deployment: { port: 8108 } })

route.post("/posts/:id/like", (req) => {
  const id = req.params.id
  const n = (likes[id] ?? 0) + 1
  likes[id] = n
  return n ?? status(400)
})

route.get("/posts/:id/likes", (req) => `${likes[req.params.id] ?? 0} likes`)

route.get("/likes", () => likes.list())
```

```ts
import { flow, route, secure_equals, status } from "holon"
import witness_key from "secret:witness_key"
import batches from "collection:batches"
import { now } from "holon:clock"

flow("witness", { deployment: { port: 8130 } })

route.post("/heads", (req) => {
  const ok = secure_equals(req.headers.authorization, `Bearer ${witness_key}`)
  const batch = req.json.batch
  const t = now
  batches[batch] = ok ? { ...req.json, witnessed_at: t } : undefined
  return (ok ? { batch, witnessed_at: t } : undefined) ?? status(401)
})

route.get("/batches", (req) => batches.list({ after: req.query.after ?? "", limit: 200 }))
```

A route that reads nothing of its request leaves its parameter out: `async () => …`. likes reads
`likes[id]` before it writes it, as a run must (§2); two likes at once both read the old count,
and the host runs one of them again (§6.6). witness binds `const t = now` and uses it twice: one
`clock` node. Written twice, `now` is two `clock` nodes (§6.2), both reading the same instant, the
run's start. Its write is guarded: without the key, the value is absent and nothing is written.

### inbox-report: folders on the host

```ts
import { flow, js, respond, route } from "holon"
import inbox from "folder:inbox"
import reports from "folder:reports"

flow("inbox-report", { deployment: { port: 8123 } })

const summarize = js(function summarize(name, csv) {
  const lines = csv.split("\n").filter((line) => line.trim() !== "");
  if (lines.length === 0) throw new Error("the CSV has no header line");
  const header = lines[0].split(",").map((cell) => cell.trim());
  const records = lines.slice(1).map((line) => line.split(",").map((cell) => cell.trim()));
  const totals = header.flatMap((column, i) => {
    const numbers = records.map((record) => Number(record[i] ?? ""));
    const all = numbers.length > 0 && numbers.every((n) => !Number.isNaN(n));
    return all ? [`| ${column} | ${numbers.reduce((a, b) => a + b, 0)} |`] : [];
  });
  const report = [`# ${name}`, "", `${records.length} rows.`, "", "| column | total |", "|---|---|", ...totals, ""].join("\n");
  return { rows: records.length, report };
}, { outputs: ["rows", "report"] })

route.post("/report", (req) => {
  const name = req.json.name
  const summary = summarize(name, inbox[name])
  reports[`${name}.md`] = summary.report
  return { rows: summary.rows, report: `${name}.md` }
})

route.get("/reports", () => reports.list())

route.get("/reports/:name", (req) =>
  respond(reports[req.params.name], {
    headers: { "content-type": "text/markdown; charset=utf-8" },
  }),
)
```

`import inbox from "folder:inbox"` names a folder on the host; an admin binds the name to a real
folder (`holon folder add inbox /srv/drop --read-only`, `--for <slug>` for one deployment only, or
the editor's admin page), and a flow never sees the path. A folder reads and writes as a
collection does, by file name: `inbox[name]` is `file_read{folder: inbox}`, the file's text as the
run began (no value if there is none); `reports[name] = text` is `file_write`, the whole file
written when the run finishes; `delete reports[name]` is `file_delete`; `reports.list()` is
`file_list`, a record of file name to `{size, hash, modified}`. A name is a path inside the folder
(`2026/10/a.csv`) and never leaves it. Reading asks `FileRead("inbox")`, writing and deleting
`FileWrite("reports")`, and a deploy is refused until each folder it needs is bound, and bound
read-write where it writes. The run log keeps what a run read (or only its hash, for a folder
bound with `--keep hash`; for a while, then its hash, with `--keep 7d`) and what it wrote by its
hash; a folder bound with `--cap 10M` takes no write past that (the `journal` sample). Design:
`docs/L4s/named-folders-L4.md`. `summarize` is a `js()` function with two outputs (§5.8a).

### log-archive: big files, by handle and by range

The sample without its listing route:

```ts
import { flow, route } from "holon"
import archive from "folder:archive"
import logs from "folder:logs"

flow("log-archive", { deployment: { port: 8124 } })

route.get("/logs/:name/tail", (req) => logs.lines(req.params.name, { from: -20, limit: 20 }))

route.get("/logs/:name/head", (req) => logs.slice(req.params.name, { offset: 0, length: 256 }))

route.post("/archive", (req) => {
  const log = logs.file(req.json.name)
  archive[`${log.name}.${log.hash}`] = log
  return { archived: `${log.name}.${log.hash}`, size: log.size }
})
```

A file of any size never enters a run whole. `logs.file(name)` is a handle,
`{folder, name, size, hash, modified}`, without the bytes; writing a handle to a folder
(`archive[n] = log`, or `archive.copy(n, log)`) copies the file host to host when the run
finishes, and fails if it no longer has the handle's hash. `logs.lines(name, { from: i, limit: n
})` reads `n` lines from line `i` (from the end when negative), and `logs.slice(name, { offset: o,
length: n })` `n` bytes from `o`: only those enter the run, and the log keeps with them the hashes
that prove them part of the file, so `holon verify` checks the run without it.

A file that isn't text (an image, a PDF, an archive) is read as bytes: `logs.bytes(name)` is its
bytes whole, under the same limits as its text, a `Uint8Array` to TypeScript. `b.length` and
`b.slice(start, end)` read as JavaScript's do, and leaves take the rest by name: `sha256(b)` and
`hmac_sha256(key, b)` hash them as they hash a text's UTF-8, `bytes_to_text(b, { encoding: "hex" })`
writes them (`utf8`, `hex`, `base64`, `base64url`) and `text_to_bytes` reads them back,
`bytes_concat`, `bytes_to_list` and `list_to_bytes`. Bytes are equal when their bytes are;
`JSON.stringify` has no form for them (write them as base64 first), and a route that answers them
sends them as they are, `application/octet-stream` unless its headers say otherwise. The
file-checksums sample hashes each file dropped in a folder.

A payment file is CSV, and its amounts are decimals. `csv_parse(text)` reads it into records keyed
by its first row (`{ header: "none" }` for lists, `{ separator: ";" }` and the like), every field a
text, and gives nothing for a file that is malformed; `csv_format(rows, columns)` writes records
back in the columns' order. An amount stays a text, and the decimal leaves compute on it exactly:
`decimal_add`, `decimal_sub`, `decimal_mul`, `decimal_sum` (a control sum),
`decimal_div(a, b, scale)`, `decimal_round(a, scale)` (half to even unless `{ rounding: … }` says
otherwise) and `decimal_compare`, so `0.10` and `0.20` make `0.30`. Their results are texts, so the
compiler refuses `+` on one (it would join them) and `<` (it would compare letters):
`decimal_add` and `decimal_compare` say what is meant. The payout-totals sample totals a CSV of
payouts by currency.

Its dates are business days, at a bank's offset. `date_part` and `date_text` take an offset after
the date (`"+01:00"`, or minutes east of UTC), the date's parts and text there, and `date_text`
writes the date alone with `{ format: "date" }`; `date_add(t, n, { unit: "months" })` keeps the
day of the month or clamps it to the month's last. `business_day_add(d, n, holidays)`,
`business_days_between(from, to, holidays)` and `is_business_day(d, holidays)` count days in
neither the weekend (`{ weekend: "sat_sun" }`, `"fri_sat"`, `"none"`) nor `holidays`, a list of
dates the flow holds: a calendar is data. A calendar date is a `YYYY-MM-DD` text or a time value's
date in UTC, and a business-day leaf gives one as text. There are no time zones (host-capabilities
L4, fork 3): an offset is fixed. The due-dates sample schedules payouts past TARGET2's closing days.

And it is XML, whose schema fixes the order of every element. An element is a list, as JsonML
writes one: its name, a record of its attributes when it has any, its children in order (`["Amt",
["InstdAmt", { Ccy: "EUR" }, amount]]`), so a flow writes a pain.001 as a list literal, a `.map`
spread into it, and `xml_format` writes it out (`{ layout: "indented" }`). `xml_parse` reads XML
back into the same form, refusing a DOCTYPE, so no entity is ever defined or fetched, and
`xml_find(e, "Rpt/Pmt/Tx")`, `xml_text(e, path)` and `xml_attribute(e, name)` read it by path, as
Python's ElementTree does. The payment-batch sample writes a pain.001 from a CSV of payouts and
reads the bank's pain.002 back.

A bank's statements come zipped, or gzipped. `unzip(b)` reads a zip into a record of each file's
bytes under its name, and `zip(files)` writes a record of texts or bytes as one, deflated; `gzip`
and `gunzip` do the same for one stream. A logged run gives the same bytes again, so the deflate
is pinned, and what isn't a whole zip or gzip gives nothing: a checksum that doesn't match, an
encrypted or zip64 file, a name that would land outside its folder (`../x`, `/x`), more than
64 MiB inflated or 10,000 files, so a zip bomb stops early. A folder's file is written as bytes as
it is as text, `dir[name] = zipped`, and the log keeps its size and hash. The statement-archive
sample unzips each delivery of camt.053 statements dropped in a folder, reads each statement's
closing balance, archives the delivery as one zip with a manifest beside its statements, and
serves a statement back gzipped when the client takes it.

A partner's service calls with a token it signed itself. `jwt_verify(token, key, now, { audience })`
gives the token's claims when its signature verifies with `key` and they hold at `now`: `exp` after
it, `nbf` not, the issuer and audience given. The key decides the algorithm, never the token: a
shared secret allows HMAC, an RSA, P-256 or Ed25519 public key (a PEM text or a JWK; a JWKS by the
token's `kid`) its own signatures, so `alg: none`, or HMAC signed over a public key, gives nothing.
`jwt_decode(token)` reads a token's header and payload without trusting them, to find the key that
checks it. The jwt-api sample keeps each partner's public key, added by a person running an action,
and verifies each request's bearer token with the key of the partner it names.

A bank takes payment files encrypted to its OpenPGP key, and signs what it sends back.
`pgp_encrypt(data, key, random_bytes, now, { armor: "ascii" })` writes what GnuPG decrypts: a
session key for the key's encryption key valid at `now`, then AES-256 with its modification
detection code, every random byte drawn from the run's recorded `random_bytes`, so a replay writes
the same file. `pgp_verify(data, signature, key, now)` gives who signed and when, when a detached
signature verifies with a key that could sign then; `pgp_key(key)` gives its fingerprint, user IDs,
expiry and revocation as its own signatures say, what a person compares before trusting it. The
pgp-outbox sample encrypts each payment file dropped in a folder to the bank's key, which a person
trusts by running an action, and verifies each report the bank delivers with its signature beside
it.

### drop-box: a run per new file

```ts
import { flow, on } from "holon"
import receipts from "folder:receipts"
import drop from "folder:drop"
import httpbin from "host:httpbin.org"

flow("drop-box")

on.file.created(drop, async (f) => {
  const sent = await httpbin.put("/put", {
    headers: { "content-type": "application/octet-stream" },
    file: f,
  })
  receipts[`${f.name}.json`] = JSON.stringify({
    file: f.name,
    size: f.size,
    hash: f.hash,
    status: sent.status,
    received: JSON.parse(sent.body).headers["Content-Length"] ?? "nothing",
  })
})
```

`on.file.created(drop, (f) => { … })` makes the flow run once for each file new or changed in the
folder `drop`, once the file stops changing: the server looks every second at a folder the OS says
changed, and at every folder each 30 seconds, by each file's size and time, and a file the same at
two looks in a row starts a run. A file whose writing pauses for a second or more is read part
way, and the rest starts a second run, `changed`, with the whole file: write a file under a name
the handler doesn't take (or elsewhere on the same disk) and rename it in once it is complete. In
each run `f` is the file's handle, `{folder, name, size, hash, modified, event}`: the `file`
output of the handler's trigger node, `on_file{folder: drop}`, and the deployment asks to run on
the folder's files, its trigger. Files already there when it is first deployed aren't new; files
that arrive while the server is down, or the deployment is paused, start their runs when it is
back; one its own runs wrote into the folder doesn't start it again (unless it changes).

`file: h` in place of `body:` sends a file as the request's body, by handle:
`http_upload{method, host}(path, headers, h)`. The server streams the bytes from the folder, never
through the flow, checks before and as it sends that they still hash to the handle's hash (else
the call fails, `fetch failed (changed)`), and the run log keeps the request with the
handle, never the bytes. The handle's folder must be one the deployment reads, or the one whose
new file started the run.

In the first syntax drop-box had no handler: a header named the folder whose files started it, and
a word of the language was the handle. It is one handler now, and the handle is its parameter.

### file-audit: several folders, removals, some names

```ts
import { flow, on } from "holon"
import audit from "folder:audit"
import inbox from "folder:inbox"
import outbox from "folder:outbox"

flow("file-audit")

on.file.created(inbox, (f) => {
  audit.create(`${f.folder}/${f.modified}-${f.event}-${f.name}.json`, JSON.stringify(f))
}, { matching: "*.csv" })

on.file.deleted(inbox, (f) => {
  audit.create(`${f.folder}/${f.modified}-${f.event}-${f.name}.json`, JSON.stringify(f))
})

on.file.created(outbox, (f) => {
  audit.create(`${f.folder}/${f.modified}-${f.event}-${f.name}.json`, JSON.stringify(f))
})
```

Each `on.file` call is a handler: a CSV new or changed in `inbox` (`{ matching: "*.csv" }`, an
option of the handler, so one folder can have several), any file removed from it
(`on.file.deleted`), any file new or changed in `outbox`. A file no handler is for (a `.txt`
dropped in the inbox) is seen, not run on. `f.event` says which: `new`, `changed` or `deleted`,
and a removed file's handle is as it was last seen, `{folder, name, size, modified, event}`,
without a hash (its bytes are gone). A file its own runs deleted from a folder it watches starts
nothing. `audit.create(n, e)` writes a file that must not exist yet (`file_create`): the run
fails, and nothing it did lands, rather than replace one; `audit.create_copy(n, h)` is the same
for a copy by handle.

### orders-api: a database on the host

```ts
import { flow, route, status } from "holon"
import shop from "database:shop"

flow("orders-api", { deployment: { port: 8150 } })

route.post("/orders", (req) => {
  shop.exec(
    "insert into orders (customer, total) values ($1, $2)",
    req.json.customer,
    req.json.total,
  )
  return status(201, { placed: req.json.customer })
})

route.get(
  "/orders/:customer",
  (req) =>
    shop.query(
      "select id, total, refunded from orders where customer = $1 order by id",
      req.params.customer,
    ),
  { log: "lazy" },
)

route.get("/order/:id", (req) =>
  shop.one("select id, customer, total, refunded from orders where id = $1", req.params.id),
)

route.post("/order/:id/refund", (req) => {
  shop.exec("update orders set refunded = 1 where id = $1 and refunded = 0", req.params.id, {
    expect: 1,
  })
  return { refunded: req.params.id }
})
```

`import shop from "database:shop"` names a database on the host; an admin binds the name to a
SQLite file, or to a Postgres or MySQL database by where its URL is fetched from
(`env:HOLON_SECRET_SHOP_URL`, as a secret's source: `engines.rs`), with the schema that makes its
tables (`holon database add shop ~/shop.db --schema "create table orders (…)"`, `--read-only`,
`--for <slug>`, or the admin page), and a flow never sees where it is or runs DDL; its text is the
same on each engine. `shop.query(sql, v…)` is `db_query{database: shop, sql}(params)`, the rows as
the run began; `shop.one(…)` is `db_one`, the first row or no value; `shop.exec(…)` is `db_exec`,
the statement run when the run finishes, and with `{ expect: n }` only if it changes `n` rows, or
nothing the run wrote lands and the route answers 409. The SQL is a text literal, because its
tables are the grant: core parses it (`sql.rs`) and `select … from orders` asks
`DbRead("shop/orders")`, `update orders …` `DbWrite("shop/orders")`; the values after it are `$1`,
`$2`, …, as many as it takes. The commit re-reads what the run read in the same transaction as its
writes, and marks the run in the database's `holon_commits`. Design: `docs/L4s/databases-L4.md`.

### refund-once: a row held while a run calls out

```ts
import { flow, route, status } from "holon"
import shop from "database:shop"
import httpbin from "host:httpbin.org"

flow("refund-once", { deployment: { port: 8151 } })

route.post("/refund/:id", async (req) => {
  const order = shop.one(
    "select id, total from orders where id = $1 and refunded = 0",
    req.params.id,
  )
  const paid = await httpbin.post("/anything/refunds", {
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ order: order.id, amount: order.total }),
  })
  shop.exec("update orders set refunded = 1 where id = $1 and refunded = 0", order.id, {
    expect: 1,
  })
  shop.exec(
    "insert into refunds (order_id, amount, status) values ($1, $2, $3)",
    order.id,
    order.total,
    paid.status,
  )
  return { refunded: order.total, payment: paid.status } ?? status(409)
})

route.get("/refunds/:id", (req) =>
  shop.query("select amount, status from refunds where order_id = $1", req.params.id),
)
```

A run that reads a row it may write and then calls out holds the row (`claims.rs`:
`ClaimKey::Row`) from its first outbound call until it commits, as a collection's key is held: the
second of two refunds at once waits at `httpbin.post`, reads the order again when it is let go,
finds no row, and runs again sending nothing. The row is the one a `where` pins by the table's
whole primary key (core's `sql::pins`, the key read from the database); any other read holds the
table, a file read the file, a listing the folder. These are held in the server's table, by the
resource's real address, so two deployments bound to one database exclude each other. Design:
`docs/L4s/databases-L4.md` §7.2.

### atlas-notes: documents

Two of the sample's routes:

```ts
import { flow, route, status } from "holon"
import notes from "database:notes"

flow("atlas-notes", { deployment: { port: 8154 } })

route.get("/notes/:owner/tagged/:tag", (req) =>
  notes.find(
    "notes",
    { owner: req.params.owner, tags: { "$in": [req.params.tag] } },
    { sort: { _id: 1 } },
  ),
)

route.post("/notes/:owner/:id/done", (req) => {
  const note = notes.find_one("notes", { _id: req.params.id, owner: req.params.owner, done: false })
  if (note === undefined) return status(404)
  notes.update("notes", { _id: note._id }, { "$set": { done: true } }, { expect: 1 })
  return { done: note._id, text: note.text }
})
```

A database an admin binds to a MongoDB (`mongodb+srv://…`, fetched as a secret is: `mongo.rs`) is
called with records instead of SQL: `find`, `find_one`, `insert`, `update` and `delete`, the
collection in quotes first (the grant, as a statement's tables are), then record literals written
in the call, then the call's options (`{ sort, limit }`, `{ expect }`). The lowering freezes each
record's shape into the leaf as a **template**, JSON whose values may be holes (core's
`documents.rs`): every key, operator and constant is the flow's, and each other value is a hole,
`$1`, `$2`, … in the order written, wired as the leaf's `params` list. So `{ owner:
req.params.owner, tags: { "$in": [req.params.tag] } }` is the frozen `{"owner":$1,"tags":{"$in":[$2]}}`,
and a request can never add an operator: the host fills each hole with its value as data, and a
record value with a `$` field fails the run. A record from a value, or a spread, is an error that
says so; `$where`, `$function` and `$accumulator` are refused anywhere, an update is update
operators only, a sort fields of `1` and `-1`. The printer writes the records back from the
templates, the values in place.

### live-board: a channel

The sample without its page (a `js()` function whose `EventSource` adds each ticket as it arrives)
and the route that serves it:

```ts
import { as_text, flow, route, sha256, slice, status } from "holon"
import tickets from "collection:tickets"
import updates from "channel:updates"
import { now } from "holon:clock"
import { random } from "holon:random"

flow("live-board", { deployment: { port: 8126 } })

route.post("/tickets", (req) => {
  const title = req.json.title
  tickets[`${now}-${slice(sha256(as_text(random)), 0, 6)}`] = { title, at: now }
  updates.send({ title, at: now })
  return status(201, { ok: true, title }) ?? status(400)
})

route.get("/live", () => updates.subscribe())
```

`import updates from "channel:updates"` names a channel: packs the flow sends to whoever
subscribes (`docs/L4s/channels-L4.md`). `updates.send(v)` is an effect,
`channel_send{channel: updates}(v)`: the pack goes out once the run is over, its writes have
landed and its record is on disk (a lazy run's within a second), so a subscriber never hears of a
ticket that wasn't stored, nor of one a power loss took back (an `unrecorded` handler's packs go
out at once, as it keeps no record); a run that fails, or is run again,
sends nothing. A route answers with `updates.subscribe()`: a 200 whose body is the channel's packs
as server-sent events (`id: 12.0`, `data: {"at":…,"title":…}`), while the caller stays.
`subscribe({ from: "kept" })` sends the packs the channel keeps first; a browser's `EventSource`
that reconnects says the last id it saw and gets the kept ones past it. Sending on a channel is a
permission (`ChannelSend("updates")`), and so is letting callers subscribe
(`ChannelRead("updates")`).

`import ops from "mail:ops"` names a mail an admin bound to an SMTP server, with its sender and
every address it may send to (`docs/L4s/host-capabilities-L4.md` §5.2.2). `ops.send({ to,
subject, text })` (and `cc`, `html`, `attachments`) is an effect, `mail_send{mail: ops, to}(m)`,
sent as a channel's pack is: once the run is over and its record is on disk (an `unrecorded`
handler's at once), from a queue that
tries again for a day. Its `to` parameter is the recipients the call's record writes as text in
quotes, joined with commas, or `*` when one is computed: the grant names each,
`MailSend("ops/approvals@acme.com")`, or says `MailSend("ops/*")`, held to the binding's list.
The approval-mail sample mails a payout's approval link from the route that starts its waiting
run, and whoever asked once it is approved.

The same mail, bound to a mailbox (`--imap`, §5.2.4 of the L4), is received with a handler of its
own: `on.mail(ops, (m) => { … })` runs for each message that comes there, `m` the message read
(`from`, `subject`, `text`, `attachments`, `authenticated`, …), and the message is moved to the
binding's done folder once the run is over. `authenticated` is the mailbox's own server's verdict
that the domain in `From` sent it, the only part of a message's sender a flow can believe. The
remittance-mail sample settles invoices from the CSVs customers mail, once it has checked it.
How the host logs in is the binding's business, not the flow's: the support-inbox sample
receives requests from a Microsoft 365 mailbox and answers them through the same mail, the host
logging in to both servers with an OAuth token (`--oauth`), and nothing in its text says so.

### room: a WebSocket chat

The sample without its page (a form to join under a name, and a `WebSocket` on `/room/<name>`
that shows what the room says) and the route that serves it:

```ts
import { flow, route } from "holon"
import people from "collection:people"
import room from "channel:room"

flow("room", { deployment: { port: 8132 } })

route.websocket("/room/:name", {
  open: (req) => {
    people[req.conn] = req.params.name
    room.send({ joined: req.params.name })
    return room.subscribe()
  },
  message: (m) => {
    room.send({ from: people[m.conn], text: m.text })
  },
  close: (c) => {
    delete people[c.conn]
    room.send({ left: c.params.name })
  },
})
```

`route.websocket(path, blocks)` holds the WebSocket connections pages open on the path, and runs
its blocks, each a handler of its own: `open` as one opens, its record the opening request with
`conn`, the connection's id (16 hex digits, the same in each of its runs); `message` for each text
the page sends (`m.text`, and `m.json` when it is JSON); `close` once the connection has ended
(`c.code` and `c.reason` say how). `open` answers as a route does: `return room.subscribe()`
accepts the connection and sends it each pack sent on the channel from then on, a status of 300
or more refuses it (the page sees the opening fail), and any other answer is the connection's
first message. What `message` returns goes back on its connection; `close` answers nobody. So a
channel is how one connection's runs reach the others: a message's pack goes to every page in the
room once its run is over and its record is on disk, as live-board's tickets do. A connection's
messages run one at a time, in the order they came, and `close` runs once, after the last of them.

The host holds the connections, never a run: each run is over in milliseconds, and what outlives
it is in the collection and the channel. A page from another site can't open one: its `Origin`
must be the flow's own host or one its `allowed_origins` names. The limits `max_websockets`,
`max_message_bytes` and `messages_per_second` (in its deploy settings) bound what the flow holds and what each
connection sends; one past them is closed with the code that says why, and its `close` runs all
the same. A websocket is a permission, `WebSocket("/room/:name")`, as the channel and the
collection are.

### price-feed: a feed of server-sent events

Its handler and two of its routes (the page left out):

```ts
import { flow, js, on, respond, route } from "holon"
import latest from "collection:latest"
import ticks from "channel:ticks"
import prices from "feed:prices"
import { now } from "holon:clock"

flow("price-feed", { deployment: { port: 8187 } })

// Each event, {"symbol": "ACME", "price": 10.5}: kept by its symbol, and told to the page.
on.feed(prices, (e) => {
  const symbol = e.data.symbol
  latest[symbol] = { price: e.data.price, at: now }
  ticks.send({ symbol, price: e.data.price, at: now })
})

// The last price of each symbol.
route.get("/prices", () => latest.list())

// Each new price as server-sent events, for as long as the caller stays.
route.get("/live", () => ticks.subscribe())
```

`import prices from "feed:prices"` names a feed an admin bound to a stream of server-sent events
(`holon feed add prices --url env:…`, `docs/L4s/host-capabilities-L4.md` §5.9.2), its URL and the
key in it the binding's, never the flow's. `on.feed(prices, (e) => { … })` runs for each event the
feed sends, one at a time, in the order they came: `e` is the event, its `data` a value when it is
JSON (as here) and its text when it isn't, `event` its name (`"message"` when it gives none) and
`id` its id, absent when it has none. The host holds the connection and keeps where the feed is: a
connection lost is opened again from the last event run on (`Last-Event-ID`), an event the feed
sends again, by an id among the last 1,000 run on, is passed over, and events that come faster than their runs wait, up to the binding's
`--buffer`, before the connection waits too. A new listener starts at what the feed sends from
now. The grant is `FeedEvent("prices")`, "run on each event from the feed prices"; the page
listens to the channel the handler sends on, as live-board's does.

### trading-bot: a WebSocket feed, and an order placed once

Its handler and the order's run (the signing function, the approval and the routes left out):

```ts
import { action, decimal_compare, decimal_mul, flow, on } from "holon"
import levels from "collection:levels"
import orders from "collection:orders"
import prices from "collection:prices"
import ticker from "feed:ticker"
import exchange from "host:api.exchange.coinbase.com"
import { now } from "holon:clock"

flow("trading-bot", { deployment: { port: 8190 } })

on.feed(
  ticker,
  (e) => {
    const product = e.data.product_id
    prices[product] = { price: e.data.price, at: now, replaced: e.replaced }
    const level = levels[product]
    const started = level.started ?? false
    const under = decimal_compare(e.data.price, level.price) <= 0 && started === false
    const order = under
      ? { product, price: level.price, size: level.size, id: level.id }
      : undefined
    if (order !== undefined) levels[product] = { ...level, started: now }
    place(order)
  },
  { log: "lazy" },
)

export const place = action(async (order) => {
  const body = JSON.stringify({
    type: "limit",
    side: "buy",
    product_id: order.product,
    price: order.price,
    size: order.size,
    client_oid: order.id,
  })
  const sent = await exchange.post("/orders", {
    headers: { "content-type": "application/json" },
    body,
  })
  if (sent.status === 200) {
    orders[order.id] = { product: order.product, exchange: JSON.parse(sent.body).id }
  }
  return { status: sent.status }
})
```

The feed is a WebSocket (`wss://ws-feed.exchange.coinbase.com`), bound with what the flow doesn't
say: the message that subscribes to the ticker (`--subscribe`), the messages that run (`--only
type=ticker`), their id (`--id product_id,sequence`), and, while runs are slower than the prices,
only each product's newest kept (`--on-full latest --key product_id`), `e.replaced` saying how many
waiting prices it replaced. The handler is `lazy`: it is a price, and where the host is in the
feed moves once the record is synced, so after a crash the prices of the last second run again.
The order is not lazy. `place(order)` starts the flow's own action, a strict run, and `order` is
absent unless the price is under the level, so no run starts for the others: a call bound on a
statement is made when the run reaches it, but not without its input (§6.3). The order's client
id is the level's, made when the level was set, so a price run again after a crash, or the action
run again by hand, sends the same order, and the exchange places it once. The handler marks the
level as started and reads nothing the order's run writes: a run that has started another holds
the keys it read until it commits, so the order's run would wait on them. In the sample, an order
worth more than 1000 waits for a person's approval (`await event("approved")`) in a run of its own,
which starts `place` once approved, so the order is signed with the time it is sent.

### bluesky-mentions: a feed opened again from where it was

```ts
import { flow, on, route } from "holon"
import mentions from "collection:mentions"
import watch from "collection:watch"
import posts from "feed:posts"
import { now } from "holon:clock"

flow("bluesky-mentions", { deployment: { port: 8192 } })

on.feed(
  posts,
  (e) => {
    const post = e.data.payload
    const text = post.record.text
    const kept = text.toLowerCase().includes(watch["word"].text)
      ? { text, by: post.did, at: post.time, seq: e.id }
      : undefined
    mentions[`at://${post.did}/${post.collection}/${post.rkey}`] = kept
  },
  { log: "lazy" },
)

route.put("/watch", (req) => {
  const word = req.json.word.toLowerCase()
  watch["word"] = { text: word, since: now }
  return { word }
})

route.get("/mentions", () => mentions.list())
```

The feed is Bluesky's Jetstream, a WebSocket that numbers each post (`payload.seq`) and sends again
what came after a number when a connection asks from it (`?cursor=…`). The flow says none of it:
the binding names the id (`--id payload.seq`), the posts that run (`--only
payload.operation=create`) and where the feed takes the id (`--resume query:cursor`). So when the
connection is lost, or the server stopped, the host opens it again from the last post it read, and
the posts that came meanwhile run; the one at the cursor, which Jetstream sends again, is passed
over by its id. `kept` is absent unless the post mentions the word, so the write is made only then
(§6.3), and it is keyed by the post's own address: a post the feed sends twice, as a feed that
sends at least once may, writes the same item. Until `PUT /watch` sets a word, `watch["word"]` is
absent, and so is everything read from it: nothing is kept.

### trade-tape: what a feed skipped, fetched

```ts
import { decimal_sum, flow, on, route } from "holon"
import volumes from "collection:volumes"
import trades from "feed:trades"
import exchange from "host:api.exchange.coinbase.com"

flow("trade-tape", { deployment: { port: 8193 } })

on.feed(trades, async (e) => {
  const trade = e.data
  const product = trade.product_id
  const was = volumes[product] ?? { volume: "0", trades: 0, fetched: 0, unfetched: 0 }
  const page =
    e.gap > 0
      ? await exchange.get(
          `/products/${product}/trades?after=${trade.trade_id}&limit=${Math.min(e.gap, 1000)}`,
        )
      : undefined
  const skipped = (page.status === 200 ? JSON.parse(page.body) : undefined) ?? []
  const sizes = skipped.map((t) => t.size)
  volumes[product] = {
    volume: decimal_sum([was.volume, trade.size, ...sizes]),
    trades: was.trades + 1 + sizes.length,
    fetched: was.fetched + sizes.length,
    unfetched: was.unfetched + e.gap - sizes.length,
    last: trade.trade_id,
  }
})

route.get("/volumes", () => volumes.list())
```

The feed is Coinbase Exchange's matches channel, a WebSocket that numbers each product's trades
(`trade_id`) and never sends one again. The binding numbers them (`--sequence trade_id --key
product_id`), so each event's `e.gap` says how many of its product's trades came while the host
wasn't reading: across a reconnect, or a restart, from the numbers the host keeps with where the
feed is. When it is above 0, the handler asks the exchange's REST API for the trades before this
one (`after=`), as many as the gap, a page of 1,000 at most, and adds their sizes with
`decimal_sum`: the volume stays exact. `page` is absent when no gap asks, and so is everything read
from it, so `skipped` falls to `[]`; a page that doesn't answer 200 adds none, and the gap is kept
as `unfetched`. The handler is strict (the default log): where the host is in the feed moves once
a run's record is on disk, so a trade a crash cut short is in the next one's gap.

### payout-events: a queue in, a FIFO queue out

```ts
import { flow, on, route } from "holon"
import payouts from "collection:payouts"
import payout_events from "queue:payout_events"
import payout_retries from "queue:payout_retries"

flow("payout-events", { deployment: { port: 8194 } })

on.queue(payout_events, (m) => {
  const payout = m.data.payout
  payouts[payout.id] = {
    amount: payout.amount,
    currency: payout.currency,
    account: payout.account,
    status: m.data.type.replace("payout.", ""),
    event: m.id,
    at: m.sent,
  }
  if (m.data.type === "payout.failed") {
    payout_retries.send({ data: payout, group: payout.account })
  }
})

route.get("/payouts", () => payouts.list())
```

`import payout_events from "queue:payout_events"` names a queue an admin bound to an Amazon SQS
queue (`holon queue add payout_events --url env:…`, `docs/L4s/host-capabilities-L4.md` §5.9.9),
its URL and the access key in it the binding's, never the flow's. `on.queue(payout_events, (m) =>
{ … })` runs for each message the queue holds, one at a time, in the order received: `m.data` is
its body, a value since it is JSON, `m.id` the queue's id for it, `m.sent` when it was sent. The
host deletes it once the run's record is on disk, so a crash runs it again rather than losing it,
and a message among the last 1,000 it ran is passed over. `payout_retries.send({ data, group })` is an effect,
`queue_send{queue: payout_retries}(message)`, performed once the run is over and its writes have
landed: a failed payout goes to a FIFO queue, its group the account, so one account's retries keep
their order, and its deduplication id is the run's, so a send tried again is taken once.

### ledger-watch: a Postgres channel as a feed

```ts
import { decimal_sum, flow, on, route } from "holon"
import balances from "collection:balances"
import ledger from "database:ledger"
import entries from "feed:entries"

flow("ledger-watch", { deployment: { port: 8195 } })

on.feed(entries, (e) => {
  const entry = e.data
  const was = balances[entry.account] ?? { balance: "0", entries: 0, read: 0, last: 0 }
  const unheard =
    entry.seq > was.last + 1
      ? ledger.query(
          "select amount from entries where account = $1 and seq > $2 and seq < $3",
          entry.account,
          was.last,
          entry.seq,
        )
      : []
  const amounts = unheard.map((u) => u.amount)
  if (entry.seq > was.last)
    balances[entry.account] = {
      balance: decimal_sum([was.balance, entry.amount, ...amounts]),
      entries: was.entries + 1 + amounts.length,
      read: was.read + amounts.length,
      last: entry.seq,
    }
})

route.get("/balances", () => balances.list())
```

The feed is a channel of a Postgres database an admin bound (`holon feed add entries --database
ledger --channel ledger_entries`, `docs/L4s/host-capabilities-L4.md` §5.9.11): a trigger on the
ledger's `entries` table sends each row as it commits (`pg_notify`), and the host listens on the
channel, so each entry starts a run, `e.data` the row as the trigger built it. Postgres keeps no
notification for a session that isn't listening, so the flow keeps each account's last `seq`
itself: an entry past the one after it reads the entries between from the ledger
(`ledger.query`, the rows as the run began, logged with it), and an entry at or below it changes
nothing (`if` with no `else`: no write). The balance and the last `seq` are one write, so they
move together, and `decimal_sum` keeps the balance exact: an amount is read as text, from the
payload and from the table.

### chat-proxy: a streamed reply

Its `/chat` route (the imports, the page and the `js()` function `answer` left out):

```ts
route.post("/chat", async (req) => {
  const prompt = req.json.prompt
  const sent = await anthropic.post("/v1/messages", {
    headers: {
      "content-type": "application/json",
      "x-api-key": anthropic_api_key,
      "anthropic-version": "2026-10-21",
      "anthropic-beta": "server-side-fallback-2026-07-01",
    },
    body: JSON.stringify({
      model: "claude-opus-5-5",
      max_tokens: 1024,
      stream: true,
      fallbacks: "default",
      output_config: { effort: "low" },
      messages: [{ role: "user", content: prompt }],
    }),
    stream: true,
  })
  chats[as_text(now)] = { prompt, said: answer(sent?.body) }
  // Without a prompt no call is made: nothing to forward, and the route answers 400. A streamed
  // answer is a route's only one, so the 400 is its fallback, not a return of its own.
  return respond(sent?.body, { stream: true }) ?? status(400)
})
```

A call with `stream: true` in its options (after its headers and body) is `http_stream`: a call
like `http_request`, whose answer the server also forwards to the route's caller as it reads it.
The route says so where it answers, `respond(sent?.body, { stream: true })`: once the upstream
answers 2xx, the caller gets a 200 with the upstream's content type and each piece as it arrives
(a model's tokens, here), before the run is over. The flow still gets the whole answer when it
ends, and goes on with it as with any call's: `answer`, a `js()` function, reads the text out of
the events, and the run stores it. Nothing the run computes can change what was sent, so a
streamed reply takes no `status` or `headers`: its status is the call's (the respond's status
input, wired from `sent.status`). A call that fails (not 2xx: a bad key, a limit) forwards
nothing, and the reply is its answer, whole, with that status, so the caller sees the 401 and why.
With no prompt the call is never made, so `sent` has no value: `sent?.body` reads it quietly,
where `sent.body` would fail (§6.3), and the respond, given nothing, falls to `?? status(400)`. A
run that fails
after the first piece ends an event stream with `event: error`. The log keeps the whole answer,
as for any call, so the run replays.

```ts
route.post("/room", (req) => {
  const prompt = req.json.prompt
  const sent = room.pipe(
    anthropic.post("/v1/messages", {
      headers: {
        "content-type": "application/json",
        "x-api-key": anthropic_api_key,
        "anthropic-version": "2026-10-21",
        "anthropic-beta": "server-side-fallback-2026-07-01",
      },
      body: JSON.stringify({
        model: "claude-opus-5-5",
        max_tokens: 1024,
        stream: true,
        fallbacks: "default",
        output_config: { effort: "low" },
        messages: [{ role: "user", content: prompt }],
      }),
    }),
  )
  // Without a prompt no call is made, and the route answers 400.
  if (sent === undefined) return status(400)
  const said = answer(sent.body)
  room.send({ prompt, said })
  return { prompt, said }
})
```

`room.pipe(call)` sends the call's answer to the channel `room` instead (`import room from
"channel:room"`): each piece, as it arrives, is a text pack to whoever is subscribed, without an id
and never kept, so a late subscriber gets the packs the run sends once it is over, with ids, and
not the pieces. Piping is sending on the channel (`ChannelSend("room")`); the piped call is still a
value, the whole answer, as any call's. The pieces are the upstream's bytes, never the flow's
computation, so they stay true whatever the run does after: a run that runs again answers the call
from its record and pipes nothing twice. A piped call needn't be in a route.

### ticker: a clock beside routes, and an action

The sample without its page and the route that serves it:

```ts
import { action, every, flow, route } from "holon"
import state from "state"
import ticks from "channel:ticks"
import { now } from "holon:clock"

flow("ticker", { deployment: { port: 8156 } })

every("2s", () => {
  const n = (state.ticks ?? 0) + 1
  state.ticks = n
  ticks.send({ n, at: now })
})

export const reset = action((input) => {
  state.ticks = input.to ?? 0
  return { was: state.ticks ?? 0, set: input.to ?? 0 }
})

route.get("/count", () => state.ticks ?? 0)

route.get("/live", () => ticks.subscribe())
```

A flow with routes may have clocks beside them: `every("2s", () => { … })` runs every two seconds,
apart from the routes, with no input, and `now` in it is the time of the tick. It is a clock
handler in the flow's server, beside the routes' endpoints (`declare = "every"`, `seconds: 2`), and
the deployment asks `Clock`. The handler is everything tied to its tick (§5.11): the write and the
send take it as their trigger, so they are the clock's, though neither reads it. The state is the
flow's, one for every handler: the clock counts, and `GET /count` reads the count.

`export const reset = action((input) => { … })` is run by hand, by its name, and the network never
reaches it: the port answers only the routes. It is exported because it is what reaches the flow
from outside; an `action(…)` that isn't exported is refused, as nothing could reach it. A person
runs it from the editor's Try a request or the deployed page, or a script with `POST
/trigger/ticker/reset` on the holon server (as an editor or an admin); `input` is the JSON they
sent, `{}` for nothing, so `{"to": 0}` and nothing both set the count back to 0. What it returns is
the answer to whoever ran it: `state.ticks` on the right is the count at the start of the run
(§6.6), so `was` is the count before the write. The deployment asks `Action("reset")`. An agent
runs it (`holon mcp`'s `run` tool) only once a person lets agents run `reset` in the flow's deploy
settings, which asks `AgentRuns("reset")`: an optional permission, as the flow runs the same
without it.

### shop and billing: a flow calling another's actions

```ts
import { action, flow, route } from "holon"
import charges from "collection:charges"

flow("billing", { deployment: { port: 8158 } })

export const charge = action((input) => {
  charges[input.id] = { amount: input.amount, fee: 1 }
  return { id: input.id, total: input.amount + 1 }
})

export const refund = action((input) => {
  delete charges[input.id]
})

route.get("/charges/:id", (req) => charges[req.params.id])
```

```ts
import { flow, route, status } from "holon"
import orders from "collection:orders"
import { charge, refund } from "flow:billing"

flow("shop", { deployment: { port: 8159 } })

route.post("/orders", async (req) => {
  const paid = await charge({ id: req.json.id, amount: req.json.amount })
  // Billing couldn't be reached: its answer says why, and has no answer of billing's.
  if (paid.answer === undefined) return status(502)
  orders[req.json.id] = { amount: req.json.amount, total: paid.answer.total }
  return status(201, paid.answer)
})

route.delete("/orders/:id", async (req) => {
  await refund({ id: req.params.id })
  delete orders[req.params.id]
  return status(204)
})

route.get("/orders/:id", (req) => orders[req.params.id])
```

`import { charge, refund } from "flow:billing"` names the other flow's actions, and `await
charge(x)` runs one with `x` (`flow_call{flow: billing, action: charge}`): the shop asks to "run the
action charge of the flow billing" (and refund), which a person approves like any permission, and
the call is in the shop's hash (§5.4). The call answers `{answer, run}`; when billing can't be
reached (stopped, not deployed, charge revoked) it answers `{error, message}` instead, so
`paid.answer` has no value, the order isn't stored, and `?? status(502)` answers 502: the failure
is handled by absence, as a failed request is. `refund` only writes, so the shop ignores its
answer, and a call nobody uses is a statement. billing logs each as an ordinary action run by
"flow shop, run …", and the shop's log keeps the call and its answer, so `holon verify` replays the
shop from its own record without calling billing again.

### intake: try, catch, throw and finally

```ts
import { flow, length, route, status } from "holon"
import orders from "collection:orders"
import state from "state"

flow("intake", { deployment: { port: 8178 } })

// An order's total, or a throw saying what is wrong with it.
function total(order) {
  if (order.lines === undefined) throw new Error("not an order")
  if (length(order.lines) === 0) throw new Error("an order has lines")
  if (!order.lines.every((line) => typeof line.price === "number")) {
    throw new Error("each line of an order has a price")
  }
  const sum = order.lines.reduce((s, line) => s + line.price, 0)
  if (sum <= 0) throw new Error("an order's total is more than 0")
  return sum
}

// Keeps an order only when every line of the try block above its write succeeded; counts every
// attempt.
route.post("/orders", (req) => {
  let order
  try {
    const body = JSON.parse(req.body)
    order = { id: body.id, total: total(body) }
    orders[body.id] = order
  } catch {
    return status(400, { error: "not an order: the run's log says why" })
  } finally {
    state.tried = (state.tried ?? 0) + 1
  }
  return status(201, order)
})

// Checks an order without keeping it: 422 with what is wrong with it.
route.post("/check", (req) => {
  try {
    return { total: total(req.json) }
  } catch (e) {
    return status(422, { error: e.message })
  }
})

// One order, as it was kept.
route.get("/orders/:id", (req) => orders[req.params.id])

// How many orders were sent, kept or not.
route.get("/stats", () => ({ tried: state.tried ?? 0 }))
```

`throw new Error(message)` is the `fail` leaf: where it is reached, no value, and its failure
`{ name: "Error", message }`, which `catch (e)` reads; the message goes to the run's log too.
`total` fails for an order without lines, and the try block fails at that line: the
write to `orders` is below it and isn't reached, so nothing is kept, and the catch's 400 answers. A
body that isn't JSON fails it the same way. A missing value is no failure, as in JavaScript (§6.5a):
a line without a price would only make a sum of nothing, and a body with no `lines` a length of
nothing, and the block would go on. So `total` checks for them itself and throws (`typeof
line.price === "number"`, `order.lines === undefined`). `finally` is tied to neither, so every
attempt counts. `/check` answers 422 with what `total` threw, read from `e.message`: `"not an
order"` for a body with no `lines`. Without its try, the throw would end the route, as a throw
nothing catches does in JavaScript, and it would answer 500 `{"error": "an order has lines"}`.
(Until 2026-11-26 a throw nothing caught was a value of nothing, and `/check` was written
`status(200, { total: total(req.json) }) ?? status(422)`. Until stage 3, step 4c, a value that
never arrived ran the catch too, with `e` nothing there: `total` didn't check, and `/check` read
`e?.message ?? "not an order"`.)

### map and reduce

From the `quote` sample: each line's function uses `tax` from the route around it.

```ts
import { flow, route } from "holon"

flow("quote", { deployment: { port: 8112 } })

route.post("/quote", (req) => {
  const tax = req.json.tax ?? 0
  const lines = req.json.items.map((item) => ({
    name: item.name,
    total: item.price * item.qty * (1 + tax),
  }))
  const total = lines.reduce((acc, line) => acc + line.total, 0)
  return { lines, total, tax }
})
```

`xs.map(f)` is the `map` leaf, `xs.reduce(f, start)` the `fold` leaf with the start first. `f` is a
function's name or an arrow written in place; either lowers to a composite whose hash becomes the
frozen `fn` param, which is what `eval_map` and `eval_fold` resolve. What an arrow uses from around
it reaches it as an input after the item (§5.9): `tax` here.

## 4. Lexical structure

- **A file** is `NAME.holon.ts`: a TypeScript module, UTF-8, lines
  ending in `\n` or `\r\n`. It is read by oxc's TypeScript parser, so what isn't TypeScript is a
  mistake at its place, in the parser's words, before Holon's rules apply.
- **Comments:** `//` to the end of the line, and `/* … */`. They are the text's and never the
  unit's. `fmt` keeps every comment where it was written, with its statement (§7).
- **Keywords** are TypeScript's; Holon adds none. Its vocabulary is names imported from `"holon"`:
  `flow`, `route`, `every`, `on`, `action`, `js`, `respond`, `status`, `stripe`, `event` and `approval`, and
  every leaf, each imported by name before it is used (`import { sha256 } from "holon"`). A name
  is imported once.
- **Identifiers** are TypeScript's. Any name may be bound; names aren't in the hash (§7), except a
  function's parameters, which are its ports.
- **Numbers:** a finite decimal: `0`, `86400`, `2.5`, `1e3`, `1_000_000`. A number is its value,
  however it is spelled: `1e3`, `1_000` and `0x3e8` are one number, `1000`, and `0.10` is `0.1`,
  in the flow as JavaScript writes the value; a key `1e3` is the key `"1000"`, as in JavaScript.
  A minus before a number is part of it (`-1`); before any other value it is
  `negate(x)` (§5.6). No infinity, no NaN, since `const` refuses them.
- **Texts:** `"…"` or `'…'` with JavaScript's escapes, and template literals, `` `Hello, ${name}` ``,
  whose `${…}` parts are any expression (§5.5).
- **Durations** are texts where one is asked: `every("10s", …)`, `event("paid", { expires: "1d" })`.
  A number with a unit, `s`, `m`, `h` or `d`, lowered to a whole number of seconds (`"5m"` is
  `300`). A limit in the deployment block is a number in the unit its name ends in instead
  (`run_budget_seconds: 60`).
  Anywhere else a duration is a number of seconds, written as one (`now + 86400`).
- **Budgets:** a `js()` function's `fuel` and `memory` are a whole number (`1_000_000_000`) or a
  text with its scale (`"50M"`, `"2K"`, `"16MB"`).
- **Route paths:** a text literal, `/` followed by segments of `[A-Za-z0-9_.~-]+` or `:name`, the
  last of which may be a rest, `*name`, as `parse_path` accepts.
- **Import sources** are text literals of a fixed shape: `"holon"`, `"state"`, `"secret:NAME"`,
  `"collection:NAME"`, `"folder:NAME"`, `"database:NAME"`, `"channel:NAME"`, `"mail:NAME"`,
  `"feed:NAME"`, `"queue:NAME"`, `"host:HOST"`, `"holon:clock"`, `"holon:random"`, `"flow:SLUG"`. An import attribute, `with { optional: "true"
  }`, is in quotes, as an attribute's value is a text.

## 5. Syntax and lowering

The grammar is TypeScript's. This section says, for each form a flow may use, the leaf or template
it lowers to; a form not listed is refused, with a message that says what to write instead (§9).
The reader (`lang/ts.rs`) turns the text into a syntax tree; the lowering (`lang/lower.rs`) places
that tree's nodes through the `FlowBuilder`, every node from the live catalog, so a text and the
same flow drawn on the canvas are the same unit. A file, in shapes:

```
import { flow, route, every, on, action, js, respond, status, stripe, event, LEAF… } from "holon"
import NAME from "secret:NAME"                       (with { optional: "true" })
import state from "state"
import NAME from "collection:NAME"                   (and folder:, database:, channel:, mail:, feed:, queue:)
import NAME from "host:HOST"
import { now } from "holon:clock"
import { random } from "holon:random"
import { ACTION, … } from "flow:SLUG"

flow("NAME", { deployment: { port, keep, limits, allowed_origins }, taint, never_keep, tags })

const NAME = LITERAL
function NAME(input, input: type, …) { statements; return outputs }
const NAME = js(function NAME(inputs) { JavaScript }, { fuel, memory, outputs })

route.METHOD("/path", (req) => answer, { resumes, log })
every("DURATION", (now) => { … }, { log })
on.file.created(FOLDER, (f) => { … }, { matching, log })
on.file.deleted(FOLDER, (f) => { … }, { matching, log })
on.mail(MAIL, (m) => { … }, { log })
on.feed(FEED, (e) => { … }, { log })
on.queue(QUEUE, (m) => { … }, { log })
export const NAME = action((input) => { … }, { log })
```

### 5.1 Imports, settings and handlers

An import names something the flow uses from outside a run; its source says what it is.

| Import | Names | Lowers to |
|---|---|---|
| `import { flow, route, … } from "holon"` | the vocabulary and the leaves | nothing: names |
| `import key from "secret:NAME"` | a secret set for the deployment, read as `key` | `secret{name: NAME}` at each read |
| `import key from "secret:NAME" with { optional: "true" }` | a secret the flow can run without | the same, and the deploy setting `optional SecretRead("NAME")` |
| `import state from "state"` | the flow's state, its keys by use (`state.hits`) | `store_read{key}`, `store_write{key}` |
| `import notes from "collection:notes"` | a collection, under its own name | the collection leaves (§5.4) |
| `import inbox from "folder:inbox"` | a named folder on the host | the file leaves |
| `import shop from "database:shop"` | a named database on the host | the database leaves |
| `import updates from "channel:updates"` | a channel | `channel_send`, `channel_subscribe`, a piped call |
| `import ops from "mail:ops"` | a mail an admin bound to an SMTP server, a mailbox, or both | `mail_send{mail}`; `on.mail`'s trigger |
| `import prices from "feed:prices"` | a feed an admin bound to a stream of server-sent events | `on.feed`'s trigger |
| `import payouts from "queue:payouts"` | a queue an admin bound to an Amazon SQS queue | `queue_send{queue}`; `on.queue`'s trigger |
| `import api from "host:api.example.com"` | a host the flow calls, over HTTPS (written bare or `https://`) | `http_request{host}` and its kin |
| `import meter from "host:http://192.168.1.20:8080"` | a host it calls over plain HTTP: the flow then needs plain HTTP to it, and, written as a private address (`localhost`, `192.168.…`), private addresses, both inferred and asked at deploy | the same, `scheme: http` |
| `import { now } from "holon:clock"` | the time the run started | `clock()`; in a clock, the tick |
| `import { random } from "holon:random"` | one random number for the run | `random()` |
| `import { random_bytes } from "holon:random"` | the run's 32 random bytes | `random_bytes()` |
| `import { charge } from "flow:billing"` | an action of another deployed flow | `flow_call{flow: billing, action: charge}`, or `flow_start` when not awaited |

**The imports name everything that comes from outside a run or outlives it; the handlers use only
names the imports gave.** So the top of a file is what the flow needs provided, read without the
body: the review an approver makes. Three things are named that the first syntax inferred, the
outbound host, the clock and randomness, so a reviewer reads them in the first lines. An import
names; it grants nothing: what the flow may do is worked out from what it does with what it
imports, so a collection the flow only reads asks only to read it, and an import nothing uses asks
for nothing. ES imports are static by definition, at the top, with a literal source, which is the
rule a manifest needs: a secret or a host can't come from a value. A state key is a name
(`state.hits`), never computed, as `store_write`'s key is a frozen param. A name used without its
import is an unknown name, and the mistake says so. For now, a collection, folder, database or
channel is imported under its own name, and only a secret is optional.

**Settings.** `flow(NAME, { … })` comes once, after the imports, its arguments literals. Its name is
what the flow deploys as; its options are its settings (`Settings`):

| Option | Meaning |
|---|---|
| `deployment: { … }` | What the flow says of its deployments, below: each value a default, a limit's or `keep`'s with the least the flow needs too, and a reason |
| `port`, `keep`, `limits`, `browsers` | Refused, all of a line's in one sentence that gives the settings to write, its own values moved into `deployment` (into the block the line already has, if it has one), `browsers` as `allowed_origins` and a limit under a name that ends in its unit, a whole number in it, its other settings kept, and checked first: `port and limits now go inside deployment: write { deployment: { port: 18963, limits: { max_requests: 7 } } }`. Each of keep's runs and days and each limit is moved on its own, beside what the block has; one written both inside the block and beside it is refused, at the one beside: `keep's runs inside deployment and beside it are one setting: keep the one you mean` |
| `taint: ["x-api-key", "number"]` | Keys whose values the host keeps out of what it records of the flow's runs (a value shorter than a secret may be, which can't be told from ordinary text, and a true or false, are kept), each once, as written. They are a frozen `taint` param of its server unit, written only when there is one, so a version that drops a key is a different unit; a flow without handlers has no server and so none. The editor's deploy settings list them, beside the four every flow taints; a person's review of a version that drops one says so, and an agent's waits for a person, `Untaint("number")` |
| `never_keep: ["cvc", "pin"]` | Keys whose values the host never keeps, guarded by where they stand, under their key, whatever their length; each once, as written, and none of them in `taint` too (`"cvc" is never kept, so it needn't be tainted too`, said where it is tainted). A tainted value is found once and then removed by its text wherever the run has it, which a short one can't be: a CVC `737` is also in an amount `1737`, so a tainted value under 6 characters is left as it is. A key never kept is replaced where it stands, at any length, by `‹never_keep:cvc›`: a record's field at any depth, a header's `[name, value]` pair, a JSON text's field at any depth (a body, a call's answer, a text the flow built, spliced over the value's own bytes, the rest of the text as it was), a query's or a form's `name=value`, either inside a JSON text's string too (a host's echo of the request); a value of 6 characters or more is removed by its text everywhere too, as a tainted one is. Nothing else is touched: the amount `1737` stays. A write or a send that holds the key in one of those places is refused, as a write of a secret is: state, a collection, a file, a database, a channel, a mail, a queue, a line of the flow's log, another flow's action; a request to a host is sent (sending the CVC to the payment processor is the point), and its record is redacted as the rest. In this stage, a flow with `never_keep` can't wait (`await event`, `await approval`: a waiting run is stored whole until it goes on, the value with it), said where it waits; and a value read out of its key into a plain value (`const c = req.json.cvc`) is followed no further, so `state.c = c` or `console.log(c)` keeps it. The value is in the server's memory while the run goes on. A frozen `never_keep` param of its server unit, written only when there is one; the editor's deploy settings list them under "never keeps", `holon check` says `it never keeps: cvc`, and an agent's version that drops one (or moves it back to `taint`) waits for a person, `KeepAgain("cvc")`; one that moves a key from `taint` here asks nothing |
| `tags: ["payments"]` | The flow's tags, each lowercase letters, digits and `-`, 1 to 40 of them; kept sorted, once each. They are a frozen `tags` param of its server unit, written only when there is one, so an untagged flow's hash is as it was, and a version that adds a tag is a different unit. Each is an item of its manifest, `Tag("payments")`, which a person approves and the policy never grants: a binding on the tag (`holon bind editor --to bob --tag payments`) covers every flow deployed with it, while it is |

**The deployment block.** A flow is a class and each deployment of it an instance: the values a
deployment runs with (its port, its limits, how long it keeps runs, the pages that may call it) are
the deployment's, set by whoever deploys it and changed in its settings (`holon settings`, the
editor's Settings). The flow says what they start from, what it can't run below, and why:

```ts
flow("bank-sync", {
  deployment: {
    port: 8080,
    keep: { runs: 500, days: { min: 90, reason: "invoices are disputed for three months" } },
    limits: {
      max_request_mib: 5,
      request_timeout_seconds: { default: 45, min: 30, reason: "the bank answers in up to 25 s" },
    },
    allowed_origins: ["https://app.example"],
  },
  taint: ["x-api-key"],
})
```

| Key | Meaning |
|---|---|
| `port` | A flow with routes: the port a first deploy answers on, 1 to 65535 |
| `keep: { runs, days }` | How many runs the deployment's log keeps, and for how many days (the limits `keep_runs` and `keep_run_days`), each 1 or more; either alone works |
| `limits: { … }` | Any other limit (`docs/manual/reference/permissions.md`), under a name that ends in its unit, a whole number in it: lengths of time in `_ms`, `_seconds` or `_minutes`, sizes in `_bytes`, `_kib`, `_mib` or `_gib`, a count as the host names it (`max_requests`). A limit takes the host's unit and the larger ones (`max_await_seconds` or `max_await_minutes`, never `_ms`); `max_memory` takes one (`max_memory_mib`). Text such as `"1m"` is refused (a minute or a month?); `_` groups digits (`1_000_000`). One limit written twice, in two units, is a mistake. Above the host's default asks for approval, `Limit(request_timeout_ms=45000)`, up to its ceiling. A `js()` function's fuel and memory are its own options |
| `allowed_origins` | The web pages whose scripts may call its routes (CORS): origins, or `"*"`; one may be written alone |

Each value is a **default**, bare (`max_request_mib: 5`) or `{ default, min, reason }`, each part
optional but one of the first two:

- **`default`** is what a first deploy starts from, shown with its reason to the person approving
  it, who keeps or changes it. A later version never changes a deployment's value: a changed
  default shows in its review.
- **`min`**, on a limit or `keep` only, is **the least the flow needs**: a deployment below it is refused, on every
  path (a first deploy, a new version, a settings change, a limit lowered, a restore), and a host
  whose ceiling falls below it refuses the deploy, or pauses the deployment when its policy is
  reloaded so. A value other than the default, above or below, goes ahead, said where it is
  deployed or shown, as every path says it. A `min` grants nothing: a raise up to it
  is approved by a person as any raise is. A `min` without a default is where a first deploy
  starts. A default below its `min` is a mistake; `max` isn't taken (only the least is said).
- **`reason`** is one line of 1 to 200 characters, the author's, shown quoted beside the value.

The block is kept as written, in the host's names and units with the unit each limit was written
in, as a frozen `deployment` param of its server unit, written whenever it says more than the
port: so a version that changes a default, a `min` or a reason is another unit, every path can say
where a deployment differs from it, and `holon fmt` gives back the unit the author chose. Its
defaults are the document's `port`, `requirements` and `browsers` too, which a first deploy reads.
A block of the port alone is kept as the port, as a canvas keeps it.

**Handlers start runs.** A flow has one or more, each a call at the top level whose function is
the handler and whose options come last; each is everything tied to its trigger (§5.11), and a
statement in it tied to nothing is an error, as is a handler that does nothing.

- **A route,** `route.get("/path", (req) => …)`, and `post`, `put`, `patch`, `delete`, runs on each
  request to the flow's port, `req` the request (§5.11). It lowers to a `request{method, path,
  resume, log}` template node, its trigger.
- **A websocket,** `route.websocket("/room/:name", { open, message, close })`, holds the WebSocket
  connections pages open on the path, on the flow's port beside its routes, and runs each of its
  blocks as a handler of its own: `open: (req) => …` as one opens, `req` the opening request with
  `.conn`, the connection's id; `message: (m) => …` for each text it sends (`.conn`, `.text`,
  `.json`, and the opening request's `.path`, `.params` and `.query`); `close: (c) => …` once it
  has ended (`.conn`, `.code`, `.reason`, and the same three). One block at least, each written
  once; the option `log` is one level for every block, or each block's own (`{ log: { message:
  "lazy" } }`). Each block lowers to a `websocket{path, on, log}` template node, its trigger, `on`
  the block's name (§5.11).
- **A clock,** `every("2s", (now) => { … })`, runs every 2 seconds, with no input: its parameter,
  or `now` imported, is the time of the tick, and a clock that reads neither leaves it out. Its
  period is a whole number of seconds, from `"1s"` to `"366d"`; one clock per period. It lowers to
  an `every{seconds, log}` node, its trigger, whose output `now` is the tick's time; a flow with a
  clock asks `Clock` whether or not it reads the time.
- **A file handler,** `on.file.created(inbox, (f) => { … })`, runs for each file new or changed in
  the folder `inbox` imports, once the file stops changing; `f` is its handle (`.name`, `.size`,
  `.hash`, `.folder`, `.modified`, `.event`). `on.file.deleted` runs for files removed from the
  folder, and the option `{ matching: "<glob>" }` for the names that match (`*` and `?` within a
  folder, `**/` any number of folders, letters either case). Several handlers may watch one
  folder, each with its own pattern. It lowers to an `on_file{folder, on, matching, log}` node, its
  trigger, whose output `file` is the handle.
- **A mail handler,** `on.mail(remit, (m) => { … })`, runs for each message that comes to the
  mailbox an admin bound the mail `remit` imports to; `m` is the message read (`.from`, `.name`,
  `.to`, `.cc`, `.subject`, `.date`, `.message_id`, `.text`, `.html`, `.attachments`,
  `.authenticated`, `.verdict`), and once its run is over the host moves it to the binding's done
  folder. One handler a mail; its first argument is an imported mail. It lowers to an
  `on_mail{mail, log}` node, its trigger, whose output `message` is the message (a
  `mail_arrival{mail}` leaf inside it, sourced: `MailArrival("remit")`).
- **A feed handler,** `on.feed(prices, (e) => { … })`, runs for each event the feed `prices`
  imports sends, one at a time, in the order they came; `e` is the event (`.data`, a value when it
  is JSON and its text when it isn't; `.event`, its name, `"message"` when it gives none; `.id`,
  when it has one), and the host keeps the id of the last event run on and sends it when a lost
  connection is opened again, so a feed that gives ids goes on from there. One handler a feed; its first argument is an imported feed, and its
  run answers nobody, so a `respond` in it is refused. It lowers to an `on_feed{feed, log}` node,
  its trigger, whose output `event` is the event (a `feed_event{feed}` leaf inside it, sourced:
  `FeedEvent("prices")`).
- **A queue handler,** `on.queue(payouts, (m) => { … })`, runs for each message the queue
  `payouts` imports holds, one at a time, in the order received; `m` is the message (`.data`, a
  value when its body is JSON and its text when it isn't; `.id`; `.attributes`; `.sent`, in
  seconds since 1970; `.count`, how many times the queue handed it out; `.group`, a FIFO queue's),
  and the host deletes it once its run's record is on disk. One handler a queue, and one
  deployment listening to it; its first argument is an imported queue, and its run answers
  nobody, so a `respond` in it is refused. It lowers to an `on_queue{queue, log}` node, its
  trigger, whose output `message` is the message (a `queue_message{queue}` leaf inside it,
  sourced: `QueueMessage("payouts")`).
- **An action,** `export const reset = action((input) => { … })`, runs when someone runs it by its
  name, `input` what they sent (a JSON value; `{}` when they sent nothing). It answers with what it
  returns, a value alone (a route's `status(…)` and `respond(…)` are not an action's); an action
  that only writes answers nothing. It is exported, as it is what reaches the flow from outside: a
  person runs it from the editor, the deployed page or a script (`POST /trigger/<slug>/<name>` on
  the holon server, as an editor or an admin), an agent only one a person lets agents run, in the
  flow's deploy settings, and another flow by importing it. An `action(…)` that isn't exported is
  refused. It lowers to an `action{name, log}` node, its trigger.

A handler that reads nothing it receives leaves its parameter out: `() => "ok"`. A route's or an
action's parameter may be destructured (`({ params, json }) => …`, §5.2).

**How a handler's runs are recorded.** Each run of a handler is a line of the deployment's log (its
record, what `holon runs`, revert and the witness read), and by default the line is on disk before
the run's answer: the handler is *strict*. Its option `log` says otherwise:

- `"lazy"`: the run is recorded, and its line and the state it saved are on disk within a second
  of its answer. A crash in that second may lose the line and the run's writes to its state and
  collections (the deployment starts again from the state before them), not what it did outside:
  its requests had gone out, and its files in bound folders and its database rows were written as
  a strict run's are. Its mail, queue and channel sends wait for both its state and its line to be
  on disk, so a run lost that way sent none of them. The next start names each run lost on the
  flow's timeline: its line stays in the log, as what it did, and the timeline says its state
  didn't land and what it would have sent didn't go. Put plainly: a lazy handler's run can lose
  its last second at a crash, the part of a run that went on after an approval included. A handler
  whose loss isn't acceptable is written strict. A strict handler is strict for its own writes:
  before it answers, its flow's state is on disk, a lazy run's of the same flow that it began from
  included. It doesn't make a lazy route or action of another flow that it calls strict: what that
  one saved may still be lost with its last second. While the server's disk won't take its flow's
  state, a lazy handler saves as a strict one does, and its runs fail, until a save goes through.
- `"unrecorded"`: the run is not a line of the log, failed or not. It is counted (how many, how
  many failed, the last failure's status and error, never its request), but it isn't in the runs
  table, so it can't be replayed, reverted or explained. To see why one fails, make it `"lazy"` for
  a while. Each such handler is an item a person approves at deploy, `Unrecorded("GET /health")`;
  not approved, or taken back, the handler is strict. For what is called often and says nothing
  worth keeping: a health check, a page of what is already recorded.

```ts
import { action, flow, route } from "holon"
import notes from "collection:notes"
import seen from "collection:seen"

flow("status-board", { deployment: { port: 8170 } })

route.get("/health", () => "ok", { log: "unrecorded" })

route.get("/notes", () => notes.list({ limit: 50 }), { log: "lazy" })

route.post("/notes/:id/seen", (req) => {
  seen[req.params.id] = req.json.by
  return "ok"
}, { log: "lazy" })

export const report = action(() => notes.list({ limit: 50 }), { log: "unrecorded" })
```

Either level goes on any handler, as its author chooses: `"unrecorded"` where a run's record isn't
worth keeping (a health check, a handler that only reads, one called so often its records would
only fill the log), `"lazy"` where a handler must answer fast and losing its last second of records
and state writes to a crash is fine (a lazy run that writes state costs no wait for the disk: the
second's writes go to it together). An unrecorded handler saves its state as a strict one does. A
handler that writes, calls out (a request, another flow's action), sends on a
channel or parks a durable run is what it says too: an unrecorded one's runs aren't in the log, and
a crash may lose a lazy one's last second, so `holon verify` leaves the state they may have moved
unchecked (not a break), a restore's dry run says unrecorded runs aren't counted, an unrecorded
run's channel messages go to whoever is listening then, not kept, and a lazy run's go out once its
record is on disk, within a second. A parked run keeps what it waits with, and what it sent as it
parked, whatever its level, and each part after is recorded at its handler's. `"strict"` may be
written and is what an unsaid handler is; it is never written into the unit. The level is the
trigger's `log` param (`docs/L4s/request-path-L4.md`, C5): a strict handler's unit is the one it
always was, and a lazy one's is another.

**The top level** holds the imports, the `flow(…)` line, the handlers, functions, `type` and
`interface` declarations, and `const`s of literals (§5.11); anything else is refused, saying to
move it into a handler. **Every file has handlers.** A file with none has nothing to run: `check`
finds its canvas empty and deploy refuses it; to run its statements by hand, put them in an
exported action. The first syntax's flows without handlers (a header naming a schedule or a
folder, the file's statements the run) are gone: TypeScript can't write one, and each became one
handler (§10, §12).

### 5.2 Statements

| Statement | Lowers to |
|---|---|
| `const name = expr` | a binding: a name for the node `expr` places, no node of its own |
| `let name = expr`, `name = expr`, `var name = expr` | a new name per assignment; where branches assign it, the value after them is the branch taken's, chosen as `?:` and `switch` choose (`guard`, `coalesce`). `var` reads as `let`, and `fmt` writes it as `const` or `let` |
| `n++`, `n += 2`, `x ??= y` | an assignment of `(n ?? 0) + 1`, `n + 2`, `x ?? y`; `%=`, `**=`, `&=`, `\|=`, `^=`, `<<=`, `>>=` and `>>>=` likewise, each its operator's leaf (§5.6). A state key changed twice in a run is refused |
| `n++`, `++n` where a value goes | the change made before the statement it is in, its value `n ?? 0` (`default`) or that plus one, read left to right; refused after `?`, `&&`, `\|\|` or `??` and in a function written in place |
| `xs.push(x)`, `order.total = t` (on a local) | a new value: `[...xs, x]` (`append`), `{ ...order, total: t }` (`with_field`) |
| `Object.assign(t, a, b)` alone, on a local | a new value, `{ ...t, ...a, ...b }` (`merge`); on a parameter or a record another name holds, refused, as for `push` |
| `const d = new Date(t)`; `d.setUTCHours(h, m)` alone; `d = new Date(t2)` | `d` is a Date, held as its time value (`date_part{part: time}(t)`) and read only by a Date's methods (§5.3); a setter alone gives `d` a new value, `date_set{part: hours}(d, h, m)`, and `const ms = d.setUTCHours(h)` gives it that and `ms` the time value; a setter elsewhere in an expression is the time value, and `d`, changed in place, is read no more; `d` read any other way is refused, naming `d.getTime()` and `d.toISOString()` |
| `Object.freeze(r)` alone, `const r = Object.freeze(x)` (`seal`, `preventExtensions`) | `r` itself, marked frozen: a later change in place (`r.k = v`, `delete r.k`, `Object.assign(r, …)`), which would throw in JavaScript, is refused, naming a new record |
| `xs.sort()`, `xs.reverse()`, `xs.fill(v)`, `xs.copyWithin(t, s)` alone; `xs.pop()`, `shift()`, `unshift(x)`, `splice(…)` | refused, naming what to write: `xs = xs.toSorted()`, `xs = xs.toReversed()`, `xs = [...xs].fill(…)`; `xs.at(-1)` and `xs.slice(0, -1)`, `xs.at(0)` and `xs.slice(1)`, `[x, ...xs]`, `xs.toSpliced(…)` (a flow's list doesn't change) |
| `const { a, b = 1, ...rest } = r` | a `field` per name; `b = 1` is `r.b ?? 1` (`default`, or `coalesce` when the default is computed); `rest` is `without_field` per named key |
| `const [x, y] = xs`, `const [first, ...rest] = xs` | `get` at each index; `head` and `tail` |
| `state.key = expr` | `store_write{key}`, performed when the run finishes |
| `coll[key] = expr`, `delete coll[key]` | a collection's or folder's write or delete (§5.4); a number key through `as_text`, as JavaScript's property key |
| `if (c) …; else …` | its writes guarded by their branch's condition; writes to one key in both branches are one write, of `a` or `b` as `c` says. On a `c` with no value neither branch runs (§6.4) |
| `if (x !== undefined) { … }` | its writes and calls tied to `x` (§5.11) |
| `switch (s) { case …: … }` | a choice by value (§6.5) |
| `try { … } catch { … } finally { … }` | a choice on a step in the try block having failed: each line of the block is reached where the lines above it that can fail didn't, so what it did above the line that failed is kept and a name keeps the last value reached; its returns are tied to the block succeeding, the catch block's statements to its failing, and a name either assigns is the one chosen, as after an `if`; `finally`'s are tied to neither, only to the `try` being reached (§6.5a) |
| `throw new Error(m)` | the `fail` leaf, nothing, `m` for the run's log: in a try block, its failure; elsewhere the handler's answer, as a `return` of nothing: a route's 404 (§6.5a) |
| `return e` | the handler's answer (§5.11), or a function's outputs (§5.8) |
| `expr` | an effect (§5.10) |

A name bound in a handler is visible after its binding, in that handler; functions and top-level
`const`s are visible to the whole file, in any order. Destructuring places only the leaves the
catalog has (`field`, `default`, `without_field`, `get`, `head`, `tail`); a name a pattern binds
is a binding like any other.
A handler's parameter may be a pattern: a route's request is already split into `params`, `query`,
`headers`, `body` and `json` (its outputs), so `({ json: { move } }) => …` reads one field of one
output, the graph `req.json.move` gives. A function's parameter is a name, destructured on the
first line, as its ports are named by its parameters (§5.8).

```ts
import { flow, route } from "holon"
import state from "state"

flow("fees", { deployment: { port: 8210 } })

route.post("/fee", (req) => {
  const { amount, tier = "basic" } = req.json
  let fee = 0
  if (amount > 100) fee = 5
  else if (tier === "vip") fee = 1
  if (fee > 0) state.last_fee = fee
  else state.last_fee = 0
  return { amount, fee }
})
```

`fee` is three names in the graph, one per assignment, and the one the record reads is chosen
among them by the two conditions; the two writes to `state.last_fee` are one `store_write`, of the
value its branch chose, as a run writes a key once.

### 5.3 Calls: inputs in order, a last record for the rest

```
leaf(input, input, { name: value, … })
```

Positional arguments are **inputs**, matched to the unit's input ports in catalog order; each
becomes a wire. A last record is the call's named inputs and **params** when each of its keys is
one the unit takes by name, and with the arguments before it gives every input that can't be left
out; otherwise it is a record like any other, passed in order. A key is an input when the unit has
an input port of that name (`api.post(path, { headers: h, body: b })`, `notes.list({ after: a })`),
otherwise a param, frozen into the node (`{ encoding: "hex" }`, `{ limit: 50 }`).

- A leaf is imported from `"holon"` before it is called: `import { hmac_sha256 } from "holon"`.
- The one unit with an input and a param of the same name is `default`, and it is never written:
  `??` is its spelling.
- Too many positional arguments is an error, except on a variadic leaf (`add`, `multiply`, `max`,
  `min`, `and`, `or`, `concat`, `list`, `merge`, `from_codes`, `date_utc` and others: core's
  `VARIADIC` lists them), where each extra argument grows the node by one input, named as the
  canvas names them (`c`, `d`, … then `in<n>`), through `FlowBuilder::arity`; a variadic leaf's
  inputs aren't named.
- An optional input (`http_request`'s `headers` and `body`, `collection_list`'s `prefix` and
  `after`, as `is_optional_input` and core's `has_optional_ports` say) may be left out. Any other
  input left out is an error naming the port.
- An unknown name, or a name given twice, is an error naming the unit. Params not given take the
  catalog's defaults, as a dropped node does.
- A zero-input leaf written as a call still takes parentheses: `record()`, `none()`.

Every catalog leaf is callable by its own name with this rule (`concat(a, b)`, `select(c, a, b)`,
`field(r, { name: "id" })`); the forms of §5.4 and the methods below are sugar over those calls.

**Methods are leaves.** A text's or list's method is the leaf that does it:

| Written | Lowers to |
|---|---|
| `t.toLowerCase()`, `t.toUpperCase()` | `lowercase(t)`, `uppercase(t)`; `toLocaleLowerCase()` and `toLocaleUpperCase()` the same, without a locale (one given is refused, as a flow has none) |
| `t.split(sep)`, `t.split(sep, n)`, `xs.join(sep)` | `split(t, sep)`, the limit wired when given (`""` cuts every code unit); `join(xs, sep)` |
| `t.length`, `xs.length` | `text_length(t)` where `t` is known to be a text, `length(xs)` where `xs` is known to be a list: a node whose output is a `Text`, or a `List`, or a function's parameter written with its type (`xs: string[]`), in the function and in one written in it. On anything else (a request's field, a parameter written without one), refused, naming both, to call by name |
| `t.charAt(i)`, `t.charCodeAt(i)`, `t.codePointAt(i)` | `text_at(t, i)`, `code_at{mode: unit, point}(t, i)`; the index left out is 0 |
| `t.startsWith(s, p)`, `t.endsWith(s, e)` | `text_contains{at: start, end}(t, s, p)`, the position unwired when left out |
| `t.substring(a, b)` | `slice{mode: substring}(t, a, b)`, the end unwired when left out |
| `t.trim()`, `t.trimStart()`, `t.trimEnd()` | `trim{side: both, start, end}(t)` |
| `t.padStart(n, f)`, `t.padEnd(n, f)`, `t.repeat(n)` | `pad{side: start, end}(t, n, f)`, the fill unwired when left out (a space); `repeat(t, n)` |
| `t.replace(a, b)`, `t.replaceAll(a, b)` | `replace{count: first, all}(t, a, b)`: `a` a text, `b` JavaScript's replacement (`$&` the match, `$$`, `` $` ``, `$'`); a regular expression or a function in their place is refused, naming `js()` |
| `t.normalize()`, `t.normalize("NFD")` | `normalize{form}(t)`, the form one of `"NFC"`, `"NFD"`, `"NFKC"`, `"NFKD"` written in place |
| `t.isWellFormed()`, `t.toWellFormed()` | `is_well_formed(t)`; `concat(t, "")`: a flow's text is always well formed |
| `t.concat(a, b)` | `concat(t, a, b)` where `t` is a text written in place or known to be one, each argument as `String(x)` writes it (`as_text`), a text as itself; on anything else, a list's (below) |
| `String(x)`, `x.valueOf()` | `as_text(x)`, as a template writes `x`; `x` itself |
| `String.fromCharCode(a, b)`, `String.fromCodePoint(a, b)` | `from_codes{mode: unit, point}(a, b)`, variadic; with none, `""` |
| `` String.raw`a\n${x}` `` | the template of its text as written, escapes kept |
| `encodeURIComponent(t)`, `encodeURI(t)`, `decodeURIComponent(t)`, `decodeURI(t)` | `uri_encode{set: component, uri}(t)`, `uri_decode{set: component, uri}(t)` |
| `btoa(t)`, `atob(t)` | `base64{bytes: latin1}(t)`, `base64{bytes: latin1, mode: decode}(t)` |
| `xs.map(f)` | `map{fn: f}(xs)` (§5.9) |
| `xs.reduce(f, start)` | `fold{fn: f}(start, xs)` (§5.9) |
| `xs.map((x, i) => …)` | `indices(xs).map((i) => …)`, `x` read as `get(xs, i)`; `xs` is a name or a field of one, as it is read twice |
| `xs.reduce(f)`, `xs.reduceRight(f, start)` | `fold{fn: f}(head(xs), tail(xs))`, `xs` a name or a field of one; `fold{fn: f}(start, reverse(xs))` |
| `xs.filter(f)`, `xs.some(f)`, `xs.every(f)`, `xs.find(f)`, `xs.findIndex(f)`, `xs.findLast(f)`, `xs.findLastIndex(f)` | `filter`, `any`, `all`, `find`, `find_index`, `find_last`, `find_last_index`, each `{fn: f}(xs)`: `f`'s answer read as JavaScript's truthiness, and `some`, `every` and the finds apply `f` to nothing after the item that decides |
| `xs.toSorted(f)`, `xs.toSorted()` | `sort_by{fn: f}(xs)`, a stable merge sort on the sign of `f(a, b)`; `sort(xs)`, by each item's `String(x)` in UTF-16 code units, as JavaScript sorts |
| `xs.flatMap(f)`, `xs.flat()`, `xs.flat(2)`, `xs.flat(Infinity)` | `flat(map{fn: f}(xs))`; `flat{depth}(xs)`, `depth: all` for `Infinity` (a number written in place) |
| `xs.at(i)`, `xs.includes(x, i)`, `xs.indexOf(x, i)`, `xs.lastIndexOf(x, i)` | `at`, `includes`, `index_of`, `last_index_of`: each one leaf for a list and a text; the position to start from, when given, wired to `from` |
| `xs.slice(s, e)`, `xs.slice(s)`, `xs.slice()` | `slice{mode: end}(xs, s, e)`, the end unwired when left out, on a list or a text; `xs` itself |
| `xs.toReversed()`, `xs.toSpliced(s, c, ...items)`, `xs.with(i, v)` | `reverse(xs)`, `to_spliced(xs, s, c, items)` with the rest as one list, `with_item(xs, i, v)` |
| `xs.sort()`, `xs.sort(f)`, `xs.reverse()`, `xs.fill(v, s, e)`, `xs.copyWithin(t, s, e)` as a value | `sort`, `sort_by`, `reverse`, `fill`, `copy_within`: the list they give, on a list made where they are called (`[...xs].fill(0)`) or a binding of the handler's own that isn't read after; on a parameter, a part of one or a list another name holds, refused, naming the value form |
| `[...xs.keys()]`, `[...xs.entries()]`, `[...xs.values()]`, each also as `Array.from(…)` | `indices(xs)`, `entries(xs)` (the `[index, item]` pairs), `xs` |
| `[...new Set(xs)]`, `Array.from(new Set(xs))` | `unique(xs)`: each item's first occurrence, by value |
| `xs.join()`, `xs.concat(ys, x)` | `join(xs, ",")`; on a value not known to be a text, `extend` for a list written as one, `append` for a literal that isn't one, and refused for anything else, which could be either |
| `Array.isArray(x)`, `Array.of(a, b)`, `Array.from(xs)`, `Array.from(xs, f)`, `Array.from({ length: n }, (_, i) => …)` | `is_list(x)`, `[a, b]`, `xs`, `map{fn: f}(xs)`, `range(n).map((i) => …)` (the item, JavaScript's undefined, read as absent) |
| `JSON.parse(t)`, `JSON.stringify(x)` | `json_parse(t)`, `json_stringify(x)` |
| `JSON.parse(t, (k, v) => …)`, `JSON.stringify(x, (k, v) => …)` | `json_parse{fn}(t)`, `json_stringify{fn}(x)`: the reviver applied bottom-up, the replacer top-down, as JavaScript's; what the function gives nothing for is left out of a record and `null` in a list; a step of the function that fails fails the parse or the stringify there, as a list method's (§5.9), its failure at the leaf's `failed` |
| `JSON.stringify(x, ["id", "name"], 2)`, `JSON.stringify(x, null, "\t")` | `json_stringify{keys: "[\"id\",\"name\"]", indent: "  "}(x)`: the keys a list of texts written in place, the indent a number written in place (that many spaces, ten at most) or a text; `null` and `undefined` leave either out |
| `Object.keys(r)`, `Object.getOwnPropertyNames(r)` | `keys(r)` |
| `Object.values(r)`, `Object.entries(r)`, `Object.fromEntries(pairs)` | `values(r)`, `entries(r)` (the `[key, value]` pairs, in key order), `from_entries(pairs)` (a later pair for a key replacing the earlier, a key a text) |
| `Object.groupBy(xs, (x) => …)` | `group_by{fn}(xs)`: a record of lists, each item under the text its function answers (an item it answers nothing or no text for is left out); `Map.groupBy` is refused, as a flow has no Map |
| `Object.assign({}, a, b)`, `Object.assign({ k: v }, a)` | `merge(a, b)`, `merge({ k: v }, a)`: into a record written in place; into anything else a change in place, refused, naming `{ ...a, ...b }` |
| `Object.hasOwn(r, k)`, `r.hasOwnProperty(k)`, `k in r` | `has(r, k)`: a record has no prototype, so `in` is its own keys |
| `Object.is(a, b)` | `same_value(a, b)`: `===` but for `NaN` and `-0`, by value |
| `typeof x` | `type_of(x) ?? "undefined"`: `"number"`, `"string"`, `"boolean"`, `"object"` (a record, a list or `null`), and `"undefined"` where nothing arrives |
| `structuredClone(x)`, `Object.freeze(x)`, `Object.seal(x)`, `Object.create(null)` | `x`, `x`, `x`, `{}`: a flow's values never change in place, so a copy is the value and each is frozen already |
| `new Date(t).getTime()`, `.getUTCFullYear()`, `.getUTCMonth()`, `.getUTCDate()`, `.getUTCDay()`, `.getUTCHours()`, … | `date_part{part: time, year, month, date, day, hours, minutes, seconds, milliseconds}(t)`, `t` a time value in milliseconds or a text `Date.parse` reads; on a Date bound to a name, the same of its time value |
| `new Date(t).toISOString()`, `.toUTCString()` | `date_text{format: iso, utc}(t)` (`toJSON` and `toGMTString` the same) |
| `new Date(t).setUTCHours(h, m)`, `.setUTCFullYear(y)`, … as a value | `date_set{part: hours, year, …}(t, h, m)`: the time value the setter gives, as many numbers as it takes |
| `Date.UTC(y, m, d, …)`, `Date.parse(text)` | `date_utc(y, m, d, …)` (variadic, 1 to 7 numbers), `date_parse(text)` |
| `Math.round(x)`, `Math.sqrt(x)`, … | `math{fn: round}(x)`: each of `Math`'s one-number functions, `f16round` and `clz32` among them, is `math` with its name |
| `Math.max(a, b, …)`, `Math.min(a, b, …)` | `max(a, b, …)`, `min(a, b, …)`, variadic |
| `Math.max(...xs)`, `Math.min(...xs)`, `Math.hypot(a, b, …)`, `Math.hypot(...xs)`, `Math.sumPrecise(xs)` | `aggregate{fn}(xs)`, the list built in place for `hypot`'s numbers |
| `Math.atan2(y, x)`, `Math.pow(a, b)`, `Math.imul(a, b)` | `atan2(y, x)`, `power(a, b)`, `bitwise{op: imul}(a, b)` |
| `Math.PI`, `Math.E`, `Number.EPSILON`, `Number.MAX_SAFE_INTEGER`, … | the constant's literal: `3.141592653589793` |
| `Number(x)`, `parseFloat(s)`, `parseInt(s)`, `parseInt(s, r)` | `to_number{grammar: number, float or int}(x)`, the radix wired when given; `Number.parseFloat` and `Number.parseInt` the same |
| `Number.isFinite(x)`, `Number.isInteger(x)`, `Number.isSafeInteger(x)`, `isNaN(x)`, `isFinite(x)` | `number_test{test, coerce}(x)`: `coerce: none` for `Number.`'s, `number` for the globals |
| `Number.isNaN(x)` | `false`: a flow has no NaN |
| `x.toFixed(d)`, `x.toPrecision(p)`, `x.toExponential(d)`, `x.toString(r)` | `number_format{style}(x, d)`, `d` wired when given |
| `x.toString()` | `number_format{style: string}(x)` when `x` is known to be a number (a node whose output is a `Number`); otherwise `as_text(x)`, as `String(x)` |

A method reads what it is called on first, as JavaScript reads `x.m` before it calls it: `x.m(…)`
is the method's leaf fed by `called_on{name: "m", missing: fail}(x)`, a step of its own on the
canvas, which fails on a missing or null `x` ("cannot read "m" of nothing", "… of null"), where
JavaScript throws a TypeError, and gives `x` on otherwise; `x?.m(…)` is the same step with
`missing: nothing`, which gives nothing there, and what follows it in the chain is read only where
`x` is (§6.3). `x.length` reads `x` so too. No step is placed where `x` is always there (§6.3: the
request and its parts, a record, a list or a text the text builds, `String(x)` and a template
among them, a value written in place) or is a list written in place (`[...xs].m()`), which
JavaScript makes before it reads the method. `fmt` writes the step back as the method it comes
before, and a leaf drawn on the canvas without one by its name (`uppercase(s)`; a list's method
off the list copied in place, `[...xs].map(f)`): its method form would read a check back.
(Stage 3 step 8, 2026-12-24; until then `x.m()` of a missing `x` gave nothing.)

A Date is JavaScript's in UTC: a flow has no time zone, so a local-time method (`getHours`,
`setDate`, `toString`, …) is refused, naming its UTC one, and `new Date(y, m, …)` names
`new Date(Date.UTC(y, m, …))`. A Date is an object in JavaScript and a time value in a flow, so it
is read only by its methods: `new Date(t)` alone, or a Date's name, returned, compared or put in a
record, is refused, naming `getTime()` and `toISOString()`. `new Date()` and `Date.now()` are
refused, naming the clock. `Object`'s functions that describe properties or prototypes
(`defineProperty`, `getPrototypeOf`, `isFrozen`, …) are refused, as is `instanceof`, `new Map()`
and `new Set()` outside a spread.

`Math` and `Number` are namespaces the reader knows, as it knows `JSON`, `Object` and `Date`; a
flow's own function named `parseInt` is the one `parseInt(s)` calls, as in JavaScript, and
`Math.max` is the leaf whatever the flow defines. `Math.random()` is refused, with `import { random
} from "holon:random"`, a run's one recorded number. `.length` is a text's `text_length` or a
list's `length`, by the value's type: the node that made it, or a parameter's as written. A method no leaf does is
refused, with "do it in a `js()` function". `fmt` writes `entries` as `Object.entries(r)` where
`r` is known to be a record (a node whose output is a `Record`), else as `[...xs.entries()]`.

A text's positions and lengths count UTF-16 code units, as JavaScript's do; a result that would
begin or end inside a surrogate pair (half an emoji) gives no value, as a flow's text can't hold
half of one. `s.localeCompare(t)` is refused, as a flow has no locale (`a < b` compares texts in
code units), and so are the regular expressions (`s.match(re)`, `s.search(re)`, a pattern in
`replace` or `split`): they are done in a `js()` function. `escape` and `unescape` are refused,
naming the URI functions.

### 5.4 The outside world, as imported names

Each form is exactly one leaf. This table is exhaustive; nothing else is sugared.

| Written | Lowers to | Reads as |
|---|---|---|
| `req` (a route's parameter) | the route's `request` template node, its `request` output | the request |
| `req.params`, `req.query`, `req.headers`, `req.body`, `req.json` | that output of the request node | its parts |
| `key` (`import key from "secret:api_token"`) | `secret{name: api_token}` | a secret |
| `state.beats` (in an expression) | `store_read{key: beats}` | the state, as the run began |
| `state.beats = e` | `store_write{key: beats}(e)` | set the state when the run finishes |
| `now` (`import { now } from "holon:clock"`) | `clock()`; in a clock, its tick's `now` output | the time the run started; in a clock, the tick's |
| `random` (`import { random } from "holon:random"`) | `random()` | one random number for the run |
| `random_bytes` (`import { random_bytes } from "holon:random"`) | `random_bytes()` | the run's 32 random bytes, the ones `random` is read from |
| `f` (`on.file.created(inbox, (f) => …)`) | the handler's `on_file{folder: inbox}` node, its `file` output | the handle of the file that started the run, with its `event` |
| `m` (`on.mail(remit, (m) => …)`) | the handler's `on_mail{mail: remit}` node, its `message` output | the message that started the run, read |
| `e` (`on.feed(prices, (e) => …)`) | the handler's `on_feed{feed: prices}` node, its `event` output | the event that started the run: `{data, event, id}` |
| `input` (`action((input) => …)`) | the handler's `action{name}` node, its `input` output | what whoever ran it sent |
| `notes[k]` (`import notes from "collection:notes"`) | `collection_get{collection: notes}(k)` | the item under `k` |
| `notes[k] = e` | `collection_put{collection: notes}(k, e)` | put it when the run finishes |
| `delete notes[k]` | `collection_delete{collection: notes}(k)` | delete it when the run finishes |
| `notes.get(k)`, `notes.put(k, e)`, `notes.delete(k)` | the same three leaves, as expressions | the operation, as a value to name |
| `notes.list({ prefix: p, after: a, limit: n })` | `collection_list{collection: notes, limit: n}(p, a)` | a page of items, in key order |
| `inbox[n]` (`import inbox from "folder:inbox"`) | `file_read{folder: inbox}(n)` | the file's text, as the run began |
| `inbox.bytes(n)` | `file_read_bytes{folder: inbox}(n)` | the file's bytes, any file, as the run began |
| `reports[n] = e` | `file_write{folder: reports}(n, e)` | write the whole file when the run finishes |
| `delete reports[n]` | `file_delete{folder: reports}(n)` | delete it when the run finishes |
| `inbox.get(n)`, `reports.put(n, e)`, `reports.delete(n)` | the same three leaves, as expressions | the operation, as a value to name |
| `inbox.list({ prefix: p, after: a, limit: n })` | `file_list{folder: inbox, limit: n}(p, a)` | a page of files, `{size, hash, modified}` by name, in name order |
| `inbox.file(n)` | `file_handle{folder: inbox}(n)` | a handle: `{folder, name, size, hash, modified}`, no bytes |
| `return site.serve(n)`, `respond(site.serve(n), { headers })`, `site.serve(n) ?? …` | `file_serve{folder: site}(file_handle{folder: site}(n))` as `respond`'s body | answer with the file, its bytes sent by the host if they are still the handle's (`FileServe("site")`) |
| `inbox.lines(n, { from: i, limit: k })` | `file_lines{folder: inbox, limit: k}(n, i)` | `k` lines from line `i` (from the end when negative), without line endings |
| `inbox.slice(n, { offset: o, length: k })` | `file_slice{folder: inbox}(n, o, k)` | `k` bytes from `o` (from the end when negative), as text |
| `reports[n] = h` (`h` a handle read here, or a file handler's `f`), `reports.copy(n, h)` | `file_copy{folder: reports}(n, h)` | copy the file when the run finishes, host to host |
| `reports.create(n, e)`, `reports.create_copy(n, h)` | `file_create{folder: reports}(n, e)`, `file_create_copy{folder: reports}(n, h)` | the same write or copy, only if there is no such file yet: else the run fails |
| `shop.query(sql, v…)` (`import shop from "database:shop"`, `sql` a text literal) | `db_query{database: shop, sql}(list(v…))` | the rows, as the run began |
| `shop.one(sql, v…)` | `db_one{database: shop, sql}(list(v…))` | the first row, or no value |
| `shop.exec(sql, v…, { expect: n })` | `db_exec{database: shop, sql, expect: n}(list(v…))` | run the statement when the run finishes (only if it changes `n` rows) |
| `notes.find(c, { … }, { sort: { … }, limit: n })` (`c` a text literal, each record written in the call) | `db_find{database: notes, collection: c, filter, sort, limit}(list(v…))`, the records frozen as templates, `v…` their computed values | the documents, as the run began (no filter: all) |
| `notes.find_one(c, { … }, { sort: { … } })` | `db_find_one{database: notes, collection: c, filter, sort}(list(v…))` | the first document, or no value |
| `notes.insert(c, { … })` | `db_insert{database: notes, collection: c, document}(list(v…))` | add the document when the run finishes |
| `notes.update(c, { … }, { "$set": … }, { expect: n })` | `db_update{database: notes, collection: c, filter, update, expect: n}(list(v…))` | update what the filter selects when the run finishes (only if it matches `n`) |
| `notes.delete(c, { … }, { expect: n })` | `db_delete{database: notes, collection: c, filter, expect: n}(list(v…))` | delete what the filter selects when the run finishes (only if it deletes `n`) |
| `updates.send(e)` (`import updates from "channel:updates"`) | `channel_send{channel: updates}(e)` | send `e` to the channel's subscribers once the run is over |
| `payouts.send({ data, group })` (`import payouts from "queue:payouts"`) | `queue_send{queue: payouts}({ data, group })` | send a message to the queue once the run is over and its writes have landed; `group` a FIFO queue's |
| `return updates.subscribe({ from: "kept" })` | `channel_subscribe{channel: updates, from: kept}` as `respond`'s body | answer with the channel's packs, as server-sent events (`from: "new"`, the default: only those sent from now on) |
| `await api.get(path, { headers: h, body: b })` (`import api from "host:api.example.com"`), and `post`, `put`, `patch`, `delete`, `head` | `http_request{method, host: api.example.com}(path, h, b)` | a call to that host: `{status, headers, body}`, whatever the status; one that got no answer fails, `fetch failed (dns)` (§6.5a) |
| `await api.put(path, { headers: h, file: f })` (`f` a handle), any method | `http_upload{method, host}(path, h, f)` | a call sending the file's bytes, streamed by the server |
| `await api.post(path, { headers: h, body: b, stream: true })`, any method | `http_stream{method, host}(path, h, b)` | a call whose answer is forwarded to the route's caller as it arrives (`respond(sent.body, { stream: true })`) |
| `updates.pipe(api.post(path, { headers: h, body: b }))`, any method | `http_stream{method, host, pipe: updates}(path, h, b)` | a call whose answer goes to the channel's subscribers as it arrives, piece by piece |
| `stripe.verify(req, secret, now, { tolerance: 300 })` (`stripe` imported from `"holon"`) | the `stripe_verify` template | a verified Stripe event |
| `await event("paid", { expires: "1d" })` (`event` imported from `"holon"`) | `await{name: paid, expires: 86400}` | the event, when it arrives (in an action, never a route) |
| `resume_token({ await: "paid" })` | `resume_token{await: paid}` | the token that delivers it (in an action) |
| `await charge(x)` (`import { charge } from "flow:billing"`) | `flow_call{flow: billing, action: charge}(x, trigger)` | the other flow's action, run: `{answer, run}`, or `{error, message}` |
| `payment(x)` (the flow's own action), `charge(x)`, not awaited | `flow_start{flow, action}(x, trigger)` | the run of that action, started: `{run, waiting}` once it waits, `{answer, run}` if it finishes first |
| `JSON.stringify(x)`, `JSON.parse(x)` | `json_stringify(x)`, `json_parse(x)` | JSON out, JSON in |

Rules the table implies:

- A collection must be imported before `notes[k]` means a collection; `x[k]` on anything else is a
  `lookup` on a record (§5.6). The import is a *name*, not a permission: `check` still derives
  `CollectionRead("notes")` from the `collection_get` leaves. A folder the same: `import inbox
  from "folder:inbox"`, and `FileRead("inbox")` from `file_read`. A file read whole is text (UTF-8,
  up to the deployment's `inline_file_bytes`, 1 MiB by default; a run reads 64 MiB in all,
  `max_file_read_bytes`, writes 1 GiB, `max_file_write_bytes`, and touches 1,000 files,
  `max_files_per_run`); a read of anything else fails. A bigger one is read by handle, lines or
  slice; a copy also asks `FileRead` of the folder its handle names. A name no file can have (a
  `:`, a `<`, a `CON`) names no file: a read of it has no value, as a missing file has none. One
  that would lead out of its folder (a `..` part, a leading `/`, a `\`) fails.
- A read the host can't do fails its line, as a request with no answer does (S2 step 4): a file's,
  a database's, a collection's, whatever kept it from the read (not granted, not bound, a name
  leading out of its folder, past a limit, not text, the disk, the database refusing the query or
  out of reach). Outside a `try` the handler ends there, as at a `throw`, with the lines above it
  done; inside one, `catch (e)` reads `e.name`, `"Error"`, and `e.message` in fixed words: `the
  file read failed (too_large)`, `the database read failed (query)`, `the collection read failed
  (io)`, the kind one of `not_granted`, `not_bound`, `bad_name`, `too_large`, `too_many`,
  `not_text`, `io`, `not_kept`, `bad_query`, `connect`, `query`, `wrong_kind`. What the disk or the
  engine said stays in the run's record of the read. A read that finds nothing (a missing file, no
  row from `one`, a missing item) is no failure: it has no value, `[]` from `query` and `{}` from
  an empty listing, as before, in a `try` too.
- A host is its import, because the host is the capability the deployment asks for: a request is
  a method of an imported host, never a host from a wire. The path, headers and body can come from
  anywhere. A database's SQL is a text literal for the same reason: its tables are
  `DbRead("shop/orders")` and `DbWrite("shop/orders")`, a statement that names no table is an
  error, and so is a count of values that isn't the SQL's `$n`s.
- A request is written `await api.get(…)`, as TypeScript reads one, in an `async` handler or
  function (§5.8). Today `await` there changes nothing: a request is answered between rounds
  whether it is awaited or not.
  The L4's slice 7 gives it JavaScript's order (two `await`s in a row run in order, `Promise.all`
  sends several together) and makes it required.
- A call, a request or another flow's action (`CALLS`, `catalog.rs`), is an effect: the host makes
  it, and once made it can't be taken back. So it is made for what it does, whether or not its
  answer is read. One nobody uses stands as a statement, `await api.post("/a", { body: b })`, as
  `await refund(…)` does in shop; bound and never read, it is made just the same. Its handler keeps
  it as it keeps a write, so the same call written twice is two calls. Its answer is the far
  side's, never its handler's: a route or an action whose only effects are calls answers 204 (with
  no `return`, the lowering writes the answer). A clock or file handler of calls alone is a
  handler. The `fan-out` sample shows it. A call bound on a statement is made when the run reaches
  it, though only a branch reads its answer (§6.4); to make it only sometimes, tie it: the
  `idempotent` sample's charge, `if (first_charge !== undefined) processed = await
  httpbin.post(…)`, says when it goes out.
- A streamed call is a route's, and the route answers with it: `stream: true` comes in the call's
  options, takes `true` or `false`, sends a body (not a `file`), and a route makes one; its answer
  is `respond(sent.body, { stream: true })`, without `status` or `headers` (its status is the
  call's, `sent.status`, wired to the respond's status input). A streamed call the route doesn't
  answer with, or `stream: true` on anything but a streamed call's body, is an error that says so.
  The call asks `HttpRequest(host)`, as any other.
- A piped call, `updates.pipe(api.post(…))`, takes one call, sending a body (no `stream` or `file`),
  and asks `ChannelSend("updates")` beside its `HttpRequest`. Its pieces aren't packs a run sends:
  they don't count against `max_packs_per_run`, are cut where a character ends, and reach only the
  subscribers there as they arrive.
- A subscription is only a route's answer: `return updates.subscribe()`, or `respond(…, {
  headers })` around it if it wants, never a status or `?? status(…)` (it answers 200). Elsewhere
  `updates.subscribe()` is an error that says so. A pack is any value with a JSON form, up to the
  deployment's `max_pack_bytes` (64 KiB by default), and a run sends up to `max_packs_per_run`
  (1,000); a run past either writes and sends nothing, and answers 500 (requests and calls it
  made before then have gone out). Each channel keeps its newest
  `channel_keep` packs (100) for subscribers that ask; a subscriber that falls `channel_buffer`
  packs behind (256) is ended with `event: missed`, and catches up when it reconnects; one channel
  has up to `max_subscribers` (100). Pausing or stopping the deployment ends its subscriptions with
  `event: closed`.
- **Another flow's action** is run with `await charge(x)`, `charge` imported from `"flow:billing"`
  (a slug's `-` is kept in the source: `"flow:billing-v2"`). It lowers to the sink
  `flow_call{flow: billing, action: charge}(input, trigger)`: the host performs it between rounds,
  in-process, as a request is, and the answer goes into the run's record, so a retry, a replay and
  `holon verify` answer it from the log and never call again. `x` is one value (`{}` when none is
  written; a record to send more); the answer is `{answer, run}` (`answer` absent for an action
  that only writes, `run` the number of the run in the other flow's log) or `{error, message}` when
  nothing ran: `refused`, `not_found`, `not_running`, `no_action`, `waiting` (the action parked at
  an `await`; `run` says which), `failed` and `too_deep`. A value that isn't there is absent as
  anywhere (§6.3), and reading on into it fails, so `if (paid.answer === undefined) return
  status(502)` before `paid.answer.total` answers 502 whatever went wrong. The call is tied to
  the handler's trigger as a write is, `if (found !== undefined) …` ties it to a value (§5.11),
  and one nobody uses stands as a statement, made for what it does. It asks
  `RunsAction("billing/charge")`, which an approval says as "run the action charge of the flow
  billing", and the call is in the flow's hash: pointing it at another flow or action is a new
  version. The other flow runs an ordinary action run, under its own grant and limits, logged there
  `by` "flow shop, run <id>". A call refuses what it shouldn't carry: a secret, or a value computed
  from one, which the other flow's log would keep; and a flow already in its chain of calls (itself
  included), which would wait for the run that made the call. A chain is at most `max_call_depth`
  calls long (3 by default, 8 at most). Calls to one flow in a round go one at a time, in the order
  of their nodes. Revoking the permission pauses the caller, as any required one does, or with
  **keep running** ticked refuses the next call. Awaiting the flow's own action is refused: it
  would wait for its own run's end, which a flow can't yet (the L4's slice 7); it is started
  instead (below).
- **A route answers and is done.** A route that waits (`await event(…)`), or hands out a token of
  its own (`resume_token`), is refused, saying what to write instead, the canvas's route as the
  text's: what waits is an action, and the route starts it by calling it without `await`.
  `payment(x)` starts the flow's own action `payment`, and `charge(x)` another flow's, imported from
  `"flow:billing"`. It lowers to the sink `flow_start{flow, action}(input, trigger)`, performed and
  recorded as a call is (above), so a retry, a replay and `holon verify` answer it from the log and
  never start it again. It is answered once the started run first waits, `{run, waiting}`, `waiting`
  the token for each point it waits at (`started.waiting.paid` is the pay link's), or once it
  finishes, `{answer, run}`, or `{error, message}` when nothing ran, as JavaScript's async function
  runs to its first `await` before it hands back its promise. A start of the flow's own action is
  let through the rule against calling back, as the route doesn't wait for it; the started run is
  in the chain, so it can't start its own flow's action again. It asks
  `RunsAction("approval/payment")`, said "run the action payment of the flow approval". The token is
  the started run's: the starter's log keeps it as `‹token:paid›`, and the started run's own entries
  the same, never its value.
- `state.x` on the right of `=` and on the left are different leaves, read and write, and that is
  the whole semantics of state in Holon: read at the start, write at the end. A handler writes a
  key once (one `store_write` per key): assigned again, the key is written once with the value it
  was given last, as a `let` holds its last; assigned in both branches of an `if`, once with the
  branch taken's. Read anywhere in the run, `state.x` is the value the run began with. A key written
  in an `if (x !== undefined)` and elsewhere is an error that says so.
- The assignment and `delete` forms are statements; their Effect is exposed and performed
  (§5.10). The method forms are the same leaves as expressions, for a function that must name its
  writes as outputs, or for a write whose value is passed on (`const saved = visits.put(id, now)`,
  then `if (saved !== undefined) …`, in the `counter` sample).

### 5.5 Literals and text

| Written | Lowers to |
|---|---|
| `1`, `-2.5`, `1_000` | `const{type: Number, value: "<the value as JavaScript writes it>"}`: `1_000` and `1e3` are `"1000"`, `0.10` is `"0.1"`, so a number's spelling, which `fmt` rewrites, is never part of a unit |
| `"text"`, `'text'` | `const{type: Text, value: …}` |
| `true`, `false` | `const{type: Boolean, value: …}` |
| `` `Hello, ${name}!` `` | one `concat` over the pieces: `const` for each literal piece, `as_text(expr)` for each `${…}`; a template that is one `${expr}` with no literal text is `as_text(expr)` alone, and one with no `${…}` is a text |
| `{ k: e, "k 2": e2 }`, `{ k }` | `record()` then one `with_field{name: k}(record, e)` per field, in written order; `{ k }` is `{ k: k }` |
| `{ ...base, k: e }` | `with_field{name: k}` chained onto `base`'s value, fields in written order |
| `{ a: 1, ...r, ...s, [k]: v, b: 2 }` | read left to right, as JavaScript builds it: a spread after anything `merge` (one for several in a row, `merge(with_field{name: a}(record(), 1), r, s)`), a computed key `insert(…, k, v)`, and the fields after either `with_field` on what is before them |
| `[e1, e2, e3]` | `list(e1, e2, e3)`, variadic |
| `[]` | `const{type: Json, value: "[]"}`: a placed `list` has at least its two declared inputs, so the empty list is the one literal that is a `const` |
| `[e]` | `append(list: const "[]", item: e)`, for the same reason |
| `[...xs, x]`, `[...xs, ...ys]`, `[...xs]` | `append(xs, x)`, `extend(xs, ys)`, `xs` |
| `"10s"`, where a duration is asked | its number of seconds, frozen in the param that asks (`every`'s `seconds`, `await`'s `expires`), or milliseconds for a `_ms` limit |

A part is any expression, a template of its own included: `` `${slice(sha256(`${now}`), 0, 6)}` ``
reads as written.

Interpolation wraps every `${…}` part in `as_text`, the leaf built for it: a text stays itself, a
number or boolean is written as it reads, a record or list as JSON. So a part may be any value, and
the lowering never depends on knowing a part's type. The one `as_text` node per part is the price
of that rule; the alternative, skipping it when the part is statically `Text`, would make the hash
depend on type annotations elsewhere in the file.

Record keys are names or texts; a key that is not a plain word must be quoted (`"content-type"`),
and a computed key, `{ [k]: v }`, is `insert`, its key a text.
A key is written once in each object, wherever an object is written: a record, a flow's settings, a
handler's or a call's options, a websocket's blocks, a `js()` function's body. A key written twice
is refused at the second, as TypeScript refuses it, in any of its spellings: `status` and
`"status"`, `1`, `"1"` and `0x1`, and a computed key that is a text, `["status"]`, or a top-level
const that holds one, `[KEY]`. A computed key from a value, and the fields a spread brings, are
known only when the flow runs: there the last one wins, as in JavaScript (`{ ...order, status:
"paid" }` is the order with its status replaced). Two cases TypeScript refuses run so too: a
local const as a computed key, and a field written before a spread that always has it.
Record and list literals always lower structurally, never to a `const` of type `Json`, so the
lowering is one-to-one and the canvas shows the fields. A single-node JSON constant is the right
side of `??` (§5.6).

### 5.6 Operators

Lowest to highest precedence, as TypeScript has them; binary operators are left-associative, but
`**`.

| Operator | Lowers to | Note |
|---|---|---|
| `c ? a : b` | `coalesce(guard(cond: c, value: a), guard(cond: not(default{false}(c)), value: b))` | `a` if `c` is `true`, else `b`; the side chosen is the answer, absent if it is (§6.4) |
| `c ? a : undefined` | `guard(cond: c, value: a)` | absent unless `c` is `true` |
| `a ?? b` | `coalesce(drop_null(a), b)`; with a literal `b`, `default{type, value}(drop_null(a))` | `a` when present and not `null`, else `b`. The two leaves have one meaning; `default` is the one-node form for a literal (a number, text, boolean, or a record/list literal with only literals inside, frozen as `Json`) |
| `a \|\| b` | `or(a, b)` | variadic: `a \|\| b \|\| c` is one node; JavaScript's: read left to right, the first side that counts as true is the answer, whatever its kind, and what follows it isn't run; with none, the last. A side with no value counts as false: `name \|\| "anonymous"` is `"anonymous"` with `name` missing, `null` or `""` |
| `a && b` | `and(a, b)` | variadic; JavaScript's: the first side that counts as false (`false`, `0`, `NaN`, `""`, `null`, or no value) is the answer, and what follows it isn't run; with none, the last |
| `a \| b`, `a ^ b`, `a & b` | `bitwise{op: or, xor, and}(a, b)` | on int32s; each its own level, in that order, below `===` |
| `a === b`, `a !== b` | `strict_equals(a, b)`, `not(strict_equals(a, b))`; with neither side a literal, the `strict_equals` takes its reach and gives its failure | structural, any two values, never coerced; `false` (`!==` `true`) where one side is absent; where both are, it fails, reached ("cannot compare nothing with nothing"), so two missing values never count as equal; a side written as a literal (`x === "admin"`, a `switch`'s case) is always there, and that comparison never fails; `==` and `!=` mean the same, and `fmt` writes `===` |
| `x === undefined`, `x !== undefined` | `not(has_value(x))`, `has_value(x)` | whether `x` is present, a `null` too |
| `a < b`, `<=`, `>`, `>=` | `compare{op}(a, b)`, reached where its line is (its trigger) | two numbers, or two texts in UTF-16 code-unit order; reached with a side missing or null, or a number and a text, it fails ("cannot compare a text with a number"), where JavaScript converts |
| `a << b`, `a >> b`, `a >>> b` | `bitwise{op: shl, shr, ushr}(a, b)` | `>>>` gives a uint32 |
| `a + b`, `a - b` | `add(a, b)`, `subtract(a, b)`, reached where their line is (their trigger) | `+` adds numbers, and with a text on either side joins both as `String(x)` writes them, left to right (`1 + 2 + "a"` is `"3a"`); `-` on numbers only; `add` variadic; reached with a side missing or null, or of a kind it can't take (a list, a record, a boolean beside numbers), or past the largest number, it fails ("cannot add nothing and a number"), where JavaScript converts or gives `NaN` (§6.3) |
| `a * b`, `a / b`, `a % b` | `multiply(a, b)`, `divide(a, b)`, `remainder(a, b)`, reached where their line is | `multiply` variadic; `%` is fmod, with `a`'s sign; on numbers only: reached with a side missing, null or not a number, it fails ("cannot multiply a number and nothing"), where JavaScript converts or gives `NaN`, and so does a division by zero ("cannot divide a number by zero"), where JavaScript gives `Infinity` or `NaN` |
| `a ** b` | `power(a, b)`, reached where its line is | right-associative; its left is never a unary expression, so `(-2) ** b`; it fails as `*` does, and for zero to a negative power or a negative number to a fraction ("cannot raise zero to a negative power"), where JavaScript gives `Infinity` or `NaN` |
| `!a` | `not(a)` | |
| `-a` | `negate(a)`, reached where its line is | exact at `-0`, where `0 - a` isn't; it fails as `*` does, "cannot negate nothing" (until stage 3, 2026-12-22, `multiply(a, -1)`, whose failure read "cannot multiply nothing and a number"). A minus before a number literal is the literal (`-1`) |
| `+a` | `to_number(a)` | `Number(a)` |
| `~a` | `bitwise{op: xor}(a, -1)` | |
| `typeof a` | `default{type: Text, value: undefined}(type_of(a))` | §5.3; `fmt` writes it back as `typeof a` |
| `k in r` | `has(r, k)` | on the level of `<`; `instanceof` is refused, naming `Array.isArray` and `typeof` |
| `a.name`, `a?.name` | an output, or `field{name, missing: fail}(a)`, reached where its line is (its trigger); `a?.name` is `field{name, missing: nothing}(a)`; what follows `?.` in the chain (`a?.b.c`'s `.c`) is reached only where `a` is there, neither missing nor null | §5.7, §6.3; `fmt` writes `?.` back where `missing` is `nothing`; `a.name` fails on a missing or null `a` ("cannot read "name" of nothing"), `a?.name` gives nothing; a read of what is always there (a handler's `req`, `req.params`, `req.query`, `req.headers`; a record or list the text builds) is `missing: nothing` and written with `.` |
| `a[e]`, `a?.[e]` | `get(list: a, index: e)` when `e` is known to be a number and `a` a list or of no known type; `lookup(record: a, key: as_text(e))` when `a` is known to be a record; else `lookup(record: a, key: e)`, when `a` is not an imported collection or folder; `missing: nothing` for `a?.[e]`, as for a field, and it fails or gives nothing as a field does | the key arrives on a wire; a number on a text is refused, naming `s.at(i)` and `s.charAt(i)` |

`coalesce(a, b)` is the one leaf this language needed beyond `as_text`: `a` when present, else
`b`, the first input that arrived. It cannot be a composite, because no other leaf fires with a
wired input absent (the firing rule hands a node nothing), which is exactly the gap `default`
plugged for literals. It went through the admission gate as genuinely inexpressible, pure and
total (built 2026-10-24, the 70th leaf). It needed less of the evaluator than this design first
assumed: the leaf path already gathers present inputs in port order, so "the first present" is
"the first that arrived"; `eval_at` gives it an explicit arm anyway, so the contract is stated
where absence is visible rather than inherited from an implementation detail. The heartbeat
sample uses it to keep the time of its first beat: `state.first_beat = state.first_beat ?? t`.

Variadic flattening applies only to a chain of the *same* operator: `a && b && c` is one `and`
with three inputs; `(a && b) && c`, with explicit parentheses, is two nodes, and `fmt` keeps the
parentheses. They are the author saying "two". `+` joins texts as JavaScript's does; a template
literal is the other spelling, `concat(a, b)` the explicit call. `a || "none"` falls back as
JavaScript's does, for any value that counts as false, an empty text and `0` among them; `a ??
"none"` only where `a` is missing or `null`. (Until stage 3, 2026-12-22, a literal on the right of
`||` or `&&` was refused, with "use `??`".)

`&&` and `||` read their operands as JavaScript's do: left to right, stopping at the first that
decides (one that counts as false for `&&`, as true for `||`), which is their answer, whatever its
kind, and what follows it isn't run (§6.4); where none decides, the last is the answer. So `ok &&
record(x)` writes only where `ok` holds, `false && x` is `false` and `true || x` `true`, whatever `x`
is, absent included, and `"yes" && 5` is `5`. An operand with no value counts as false, as
`undefined` does: `x || true` with `x` absent is `true`, and `x && y` has no value. (Until
2026-11-11 they read every operand, and an absent one on either side made them absent: `ok &&
record(x)` wrote whatever `ok` was. Until stage 3, 2026-12-22, they took Booleans only: an operand
of another kind they reached made them absent, and so did an absent one, `x || true` too.)

A condition reads a value that isn't a Boolean as JavaScript does. `if (c)`, `c ? a : b` and `!c`
read `c` through `is_truthy`, JavaScript's `Boolean(c)`: `false`, `0`, `NaN` and `""` don't hold,
anything else does, an empty list or record included. So `if (!s) throw …` throws for an empty
text. `&&` and `||` inside a condition read their operands so too, and give the condition a
Boolean, as JavaScript's `if` reads their answer; elsewhere they give the side that decides. A
condition that is a Boolean already (a comparison, a `!`, `&&` of them) is read as it is, with no
`is_truthy`. An absent `c` is still absent: `!c` has
no value (JavaScript's `!undefined` is `true`), `c ? a : b` is `b`, and an `if` on it runs neither
branch (§6.4).

### 5.7 Multi-output values: `.name`

A call to a function with several outputs, or to the `request` or `stripe_verify` template,
produces several values. The rules:

1. `v.name`, where `name` is one of `v`'s output names, is that output. No node is placed.
2. Otherwise `v.name` is `field{name}` applied to `v`'s value (its first output), one node.
3. A bare multi-output `v` in input position is its first output. For `request` that is the
   request record, which is what `stripe.verify`, `respond` and `field` want.

Output names win over field names. To read a field of the request record that shares a name with
an output (`body`), write `req.request.body`: output `request`, then the field. The printer uses the
same rule in reverse, so the text round-trips.

A function with several outputs may also be destructured: `const { rows, report } =
summarize(x)`. Each name is that output, no node.

### 5.8 Functions

```
function publish(slug, author) { …; return { put, receipt } }
const slugify = (text) => text.toLowerCase().split(" ").join("-")
```

A function (or an arrow bound by a top-level `const`) is a holon. It lowers through
`FlowBuilder::begin_holon` … `end_holon_exact`: its statements are the inner canvas, each parameter
is a boundary input wired to every use, and each output a boundary output wired from its
expression. The parameters are the unit's input port names, in order, so the composite freezes
exactly as the expand view would freeze it. Its outputs are named by what it returns:

- `return slug`, a binding, gives one output named after it, `slug`;
- `return { rows, report }`, an object literal, one output per key; a function whose every `return`
  is an object literal with the same keys has those outputs, each chosen among the returns as
  `?:` chooses;
- anything else, one output, `out` (the L4's fork 7), shown on the canvas as its type, as a leaf's
  single output is.

An input never used is an error (a function written in place may leave one unused, §5.9), and so
is an output that is an input passed straight through. A
parameter is a name: a pattern is written on the body's first line (`const { price, qty } =
order`), as a port is named by its parameter, and it takes no default (every input is wired).

Types are optional annotations: `function slugify(text: string): string`. When given they are the
ports' types, checked against what the wires carry (§6.8); when absent, a port takes its first
wire's type, as the canvas does. A return type names one output's type. A function takes no params
(in the catalog's sense); it is placed by calling it, `slugify(x)`, and the unit's hash is the same
wherever it is placed. A function computes. It may be `async` and await what it sends, `const sent
= await hooks.post(…)`, as a handler writes a request, and its caller may await it, `await
toSlack(event)`: the `await` adds nothing yet (§5.4), so an `async` function is the same unit as
the function without it, and a request in it is made as a leaf's is (§6.4). A request bound on a
statement is made when the function is entered: its answer leaves by an output of its own after
the ones it returns, `called` (then `called_2`, …), as do those of a function it calls, so a
handler enters it for the request even where what it returns isn't needed. The function's value
is still what it returns: `ask(x)` reads it, and the printer writes no `called` back, as the
lowering names it again. It never waits: `await
event(…)` in a function is refused, as a wait is an action's, and so is another flow's action
awaited, as a call is a handler's. A method given a function (`map`, `filter`, `sort`, a
reviver…) takes no `async` one, by name or written in place, as it would be handed a promise for
each value, which `Promise.all` gathers (the L4's slice 7). The `stripe-to-slack` sample shows it:
`fromStripe`, and `async toSlack`, which posts to Slack.

A function that writes names its writes as outputs, because a holon's effects leave it through its
boundary and a boundary port has a name: a collection's write in the method form, bound and
returned (`const put = posts.put(k, v)`, `return { put, … }`), and a state write as the output
`write` (slugs' `publish`). Writes the caller doesn't read are performed (§5.10).

**A function with a sink has a `trigger` port it doesn't declare,** its last input, whether the sink
is in its body or in a function it places; it is the one port a function has without declaring
it, as `respond` has its request. Its sinks are tied to it, and a placement is tied as a sink is
(§5.11): to the handler's trigger, so `bump()` in a route writes with the route's request, or to
what an `if (x !== undefined)` around it names. A function with no sink, a calculation, has no
trigger.

What a function does is done where its call is reached and nowhere else, as JavaScript runs a
function's body only when it is called. A sink under the function's own `if`, below its own
`return` or in its own `try` is tied to what its conditions there give, held to the trigger being
there: `guard(same_value(trigger, trigger), c)`, `same_value` so that a trigger of any value
counts. A request or a start in a branch of the function's `?:`, `&&`, `||` or `??` is made when
the branch is taken, as in a handler, and only once the function is entered: its trigger is the
function's, held to the branch's test, and its answer leaves by a `called` output, so it is made
whatever reads it. So `function ask(x) { if (x)
ping(x); return 1 }`, called in a route under `if (req.json.go)`, starts `ping` only where `go`
holds and `x` does. A function may start an action, its flow's own or another flow's; calling one
and awaiting it stays a handler's. A function drawn on the canvas without a `trigger` input still
loads and runs: an input nothing feeds reads as there (§5.11), so its sinks run where its value is
needed, as they always did; the text written back from it ties them to the call.

Functions are defined at the top level and are visible to the whole file, in any order, so a
function may use one defined below it. They may not be nested in text (a function declared inside
a handler is refused); a function placed inside another is the nesting. A function can't place
itself, as its hash doesn't exist until it is frozen: there is no recursion.

### 5.8a js functions

```ts
import { flow, js, route, status } from "holon"
import words from "collection:words"
import { now } from "holon:clock"

flow("nearest", { deployment: { port: 8117 } })

const closest = js(function closest(word, candidates) {
  const dist = (a, b) => {
    const d = Array.from({ length: a.length + 1 }, (_, i) => [i]);
    for (let j = 1; j <= b.length; j++) d[0][j] = j;
    for (let i = 1; i <= a.length; i++)
      for (let j = 1; j <= b.length; j++)
        d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    return d[a.length][b.length];
  };
  let found = { best: undefined, distance: Infinity };
  for (const c of candidates) { const k = dist(word, c); if (k < found.distance) found = { best: c, distance: k }; }
  return found;
}, { outputs: ["best", "distance"] })

route.post("/words", (req) => {
  words[req.body] = { added_at: now }
  return status(201, { added: req.body })
})

route.get("/nearest/:word", (req) => {
  const found = closest(req.params.word, Object.keys(words.list()))
  return { query: req.params.word, best: found.best, distance: found.distance }
})
```

A function passed to `js(…)` has a body in JavaScript, run as written (`docs/L4s/js-node-L4.md`).
Its parameters are its input ports. Its output is named after the function itself (`js(function
html(board) { … })` gives the output `html`), or `outputs` names several, two or more, each a
field of the object it returns. `fuel` and `memory` are its other options. It is bound by a
top-level `const`, visible to the whole file, and placed by name like any function
(`closest(a, b)`, `closest(a, b).best`, `xs.map(score)`). It lowers to a composite the printer reads
back: a `const` holding `(word, candidates) => { body }` (assembled from the parameters, so ports
and source can't disagree), the arguments as one list, the engine module placed by hash under its
budgets, and a `field` per output. The engine is Boa compiled to a WebAssembly module with **no
imports** (`fixtures/modules/js-engine/`): the body can reach no clock, randomness, network or
storage, which is why a `js()` function adds nothing to what a flow may do; what it adds is two
limits, its `fuel` (instructions per call, 200M when not written) and `memory` (16 MiB), which the
deploy asks for and the host's policy caps. `"50M"`, `"2K"`, `"16MB"` are numbers with a scale. A
run's calls between two of its outbound calls run no more than `max_fuel` instructions in all (4G
unless the flow asks for more in its `limits`): each gets its own fuel or what is left, the less,
and a run that wants more fails, as one past `max_steps` does.

The body is read by the same TypeScript parser, as a function, and is never Holon: nothing in it is
interpolated or renamed, so the source is part of the unit's identity, verbatim (P3 stops at the
brace). `fmt` lays a body out as it does the rest, so a body laid out anew is a new unit that does
the same. Types in it are blanked to spaces before Boa sees it (Boa runs
JavaScript), so its lines and columns stay where they were and a change to a type alone is not a
new version. It is never `async` or a generator. A body sees only its arguments: `undefined` for an
absent value inside a list, every core value as its JavaScript counterpart
(`docs/L4s/js-node-L4.md` §5). It returns one value (one output) or an object keyed by the output names (several); `undefined` or
`null` is an absent output. A call that runs and can't give its value fails on its line, as a
throw does (§8): a body that throws, one that returns a `Map`, a `Date`, a function or a Promise
(none can cross), one that runs out of its fuel or its memory. Its failure is `{name: "Error",
message}`, the message the call's fixed words, the kind, then what the engine said (for a throw,
the error as JavaScript's `String(e)` reads; where in the body it was thrown is kept in the run's
record, not in the message): `the js call failed (threw): TypeError: …`, `the js call failed (fuel): out of fuel (200000000 instructions)`;
the kinds are `threw`, `fuel`, `memory`, `trap`, `answer`, `effect` and `refused`. Inside a `try`,
`catch (e)` reads it; outside one it ends the handler, and a route answers 500 with the message.
A call not reached (in a branch not taken) is not made and gives no failure; one handed a value
that never arrived isn't made either, and gives nothing. Running out of the run's own `max_fuel`
fails the whole run, which no `catch` holds; its caller is answered 500 with what its record says,
as for each of a run's limits (`the run took more than 4000000000 instructions of js and module
code in one round (max_fuel)`). A syntax error is caught earlier, at its line in the
file. Each call is a fresh realm: nothing survives between calls, so two equal calls are equal and
a run replays.

The sample `nearest` shows a `js()` function doing the one computation the vocabulary can't spell,
an edit-distance search, with the flow around it storing, routing and answering.

### 5.9 Functions for a list's methods

`xs.map(f)`, `xs.reduce(f, start)` and a list's other methods that take a function (`filter`,
`some`, `every`, `find`, `findIndex`, `findLast`, `findLastIndex`, `flatMap`, `toSorted`,
`reduceRight`) take, as `f`:

- a function's name: `titles.map(slugify)`, lowered to that holon's hash;
- an arrow written in place, its body one expression (or `{ return … }` alone): `(acc, p) => acc +
  p`, lowered to an anonymous composite with the parameters as inputs in order and the body's
  value as its one output, `out`, then to its hash.

Each function takes what its leaf hands it: the item; `reduce`'s the result so far and the item;
`toSorted`'s the two items it compares. `map`'s may take the index after the item: the reader
writes it `indices(xs).map((i) => …)`, the item read as `get(xs, i)`. A function that takes more is
an error at the function: "filter's function takes the item: (x) => …; an index isn't passed".
One that takes fewer, or doesn't use a parameter (`() => 0`, `(_, i) => i`), leaves it unused: as
a composite's input feeds one inner port, the lowering wires it into a node nothing reads
(`is_list`, or one `list` for two), which never runs, and the printer writes it back as a
parameter the body doesn't use. `_` is a name like any other. The leaves pass a function the values given after the list,
after the item: `map{fn: f}(xs, a, b)` calls `f(item, a, b)`. They are ports of their own (`in2`,
…, typed `Any`), and the call fires only when every one is present, as any node does. The text
reaches them through captures; an explicit form for them comes in a later slice.

An arrow may use a name from around it (a binding of the handler or function it is written in, a
parameter of that function, or a parameter of an arrow it is written in): that is a capture. Each
captured name becomes an input of the function after its parameters, named after the name and
sorted, and the call passes the bound value there. So `Object.keys(r).map((k) => r[k])` passes `r`
from the route. Constants are lowered inside, not captured. A name bound nowhere around the arrow
is "unknown", as anywhere else; a function's body sees its own names only, so an arrow inside a
function cannot reach a route's.

The arrow's hash is its content's, so two identical arrows are one unit, and the printer names
anonymous composites `fn_1`, `fn_2`… only when it has to print them as functions. Parameter names
are part of the unit (ports are named), so `(k) => …` and `(key) => …` are two units that compute
the same.

A function reads from outside as anything else does: a collection read, an outbound request or a
waiting point inside it is answered by the host, once per item, recorded at the item's own path,
and replayed from there (the `basket` sample prices each line from a collection). View mode shows a
`map` or `fold` whose function reads from outside with what the run recorded it produced, as it
does a function that reads.

A list method's function may also do things, as a function of the flow may: write, put, delete,
send, log, ask a host or start an action (the `restock` sample asks a supplier and keeps a line for
each item of an order). What it does is made once per item it is applied to, in the order
JavaScript calls the callback: from the first item; `find`, `findIndex`, `some` and `every` stop at
the item that decides, `findLast` and `findLastIndex` go from the last. An item whose function
merely gives nothing (a field its item hasn't, read with a plain dot) stops nothing: there
JavaScript's callback returns `undefined` and the method goes on to the next item. A step in the
function that fails (a read of a field of nothing, a comparison or a sum that can't be made,
`JSON.parse`, a function of the flow's that fails) fails the method at that item, as JavaScript's
throw goes on through it: no item after it is applied, what the items before it did is kept, and
the line holding the method fails as any step that can fail does, so a `try` around it catches it
and, outside one, the handler ends there (§6.5a). Its message names the item by its place in the
list, whichever way the method walks it: `orders.filter((o) => o.amount > 100)` given an order
whose amount is `"120"` third fails with `cannot compare a text with a number, at the 3rd item`,
and a list in the function names its item of the item (`…, at the 2nd item of the 3rd item`).
JavaScript's message says no item. Three name none: a `reduce`'s, as the list it walks isn't
always the one written (without a start it begins at the second item, `reduceRight` at the last);
a `toSorted` comparator's, given two items in an order JavaScript leaves to the engine; and a
`JSON.parse` reviver's or a `JSON.stringify` replacer's, given a key and a value. The writes,
sends and log lines land in that order. The list call itself is reached as
any step that does something is: below a return that answered, in a branch not taken or an `if`
not entered, nothing of it is made; bound to a name read only in a branch not taken, it is made,
as JavaScript makes it. On the canvas the method's step takes a `trigger` input, tied as any such
step's; when its function has a step that can fail outside a `try`, an output `failed`, the
failure of the item it stopped at, its item named; and, when its function writes, sends or logs, a last output,
`did`: its effects in the order made, which the host performs with the run's others. A function written in place whose answer is
the write, send or log itself (`xs.map((x) => marks.put(x, x))`, where JavaScript keeps `undefined`
for each item) is refused: the write goes in a function of the flow's, as a statement, which
returns a value.

What bounds it: a list holds at most 1,048,576 items (`MAX_ITEMS`), and each application is a step
of the run's `max_steps`. The items' requests and starts are asked in one round, at most
`per_host_concurrency` at once to a host (6 by default, 32 at most; an action's starts one at a
time), and every one counts toward the run's `max_requests` (50 by default, 1,000 at most), checked
before the round is sent: a list of 10,000 items whose function asks a host fails the run with
nothing sent. Two differences from JavaScript are left: an item whose function starts something and
then fails stops the items after it only once the start is answered, so theirs are already asked;
and a `reduce` whose function adds a start's handle to a text fails at the first item, as a
handle is nothing in a flow and a sum with nothing fails (§6.3).

### 5.10 Effects and statements

The IR has one rule for effects: an Effect-typed output that nothing consumes is exposed by the
group, and the host performs it when the run finishes (writes, puts, deletes, egress). A call's
answer that nothing consumes is exposed the same way, after them: the call was made, and the
handler keeps it (§5.4). The language keeps that rule and adds no `perform` keyword:

- The write statements, `state.k = e`, `notes[k] = e` and `delete notes[k]`, are effects.
- An expression statement whose type is `Effect` is an effect: `notes.put(k, v)`,
  `updates.send(v)`. So is a call: `await api.post(path, { body: b })`, `await refund(x)`.
- An expression statement of any other type is an error: "a value nobody uses: bind it, or remove
  it".
- A binding to an Effect and never used is still performed; naming it changes nothing.
- A multi-output function's Effect outputs that the caller does not read are performed. The `slugs`
  route performs `publish`'s `put` and `write` without mentioning them. So are they when the caller
  is a function: an effect nothing in a function reads (one of a function it places, or a write it
  binds and doesn't use) leaves by the function's own boundary, an output named as it was where it
  came from (`put`, `write`), and so on up to the handler, at any depth. Returning it by name,
  `return { put: kept.put, … }`, is the same unit.
- An effect is read by what can pass it on: a choice (`c ? put : undefined`), a function it is
  handed to, a boundary. A node that only tells of it (a `try` block's test that a call arrived, a
  trigger that waits for it) doesn't take it in, and it is still performed (core's `default_spec`).

Effects are values, so a write's value may be guarded or chosen, and only a present value reaches
the boundary: `if (c) state.k = a; else state.k = b` is one write, of `a` or `b` as `c` says (and
none where `c` has no value), and witness's
`batches[batch] = ok ? { … } : undefined` writes nothing without the key. That guarded value is the
idiom the samples use for a write that may not happen.

### 5.11 Routes, and what a handler holds

```
route.METHOD("/path", (req) => answer, { resumes: "NAME", log: "lazy" })
route.METHOD("/path", async (req) => { statements; return answer })
route.websocket("/path", { open: (req) => answer, message: (m) => value, close: (c) => { … } }, { log })
```

**The path** is `/` and segments: literals, `:name` params, and a last `*name` that takes the
rest of the path, one segment or more. A route without a rest beats any route with one, then the
most literal segments win, then the earlier route; two routes of one method clash when they match
the same requests (a param alike any param, a rest alike only a rest). The `site` sample shows a
rest.

Lowers to a `request{method, path, resume, log}` template node, the route's trigger, and the
handler's nodes; `resume` is the option `resumes`, and `log` the option `log` (§5.1), empty for
strict, the same param a websocket block's `websocket`, a clock's `every`, a file handler's
`on_file`, a mail handler's `on_mail`, a feed handler's `on_feed` and an action's `action` carry. Every `return` and every use of `req` wires into the same connected group, which is what
makes the handler one route (`find_routes` works by connectivity, unchanged). `async` goes on a
handler that `await`s, as TypeScript requires.

**The answer.** A route answers with what it returns, through the `respond` template, whose hidden
`request` input the lowering wires to the route's request node:

| Written | Lowers to |
|---|---|
| `return body` | `respond{status: 200, missing: 404}(body)`: text as plain text, anything else as JSON |
| `return status(201, body)` | `respond{status: 201}` |
| `return status(code, body)`, `code` computed | `respond{status_input: true}`, its status input wired from `code` (a number out of 200–599 there answers 500) |
| `return body ?? status(400)` | `respond{missing: 400}`: the status of an absent body (404 when unsaid) |
| `return status(201, body) ?? status(502)` | `respond{status: 201, missing: 502}` |
| `return status(204)` | `respond{status: 204}` with no body input |
| `return respond(body, { headers, status })` | `respond` with its `headers` input: a record of texts |
| `return respond(sent.body, { stream: true })` | a streamed call's answer, forwarded as it arrives (§5.4) |
| `return updates.subscribe()` | a channel's packs as the body, streamed by the server (§5.4) |

- **Several `return`s are one answer,** the route's one `respond`: each body and status is chosen
  where its branch is taken, as `?:` and `switch` choose, with one status for an absent answer:
  two `return`s that say it differently are refused ("say it the same for both"). `status(…)` and
  `respond(…)` are a route's answer and nothing else: one bound to a name or passed to a function
  is refused, saying to return it, and an action answers with a value alone.
- A route needs an answer, or at least one effect (answered 204). A call's answer is never the
  route's: without a `return`, a write answers 204, and a route of calls alone answers 204 too.
- **Handlers are separate.** Two handlers may not share a node. A top-level binding would wire two
  of them into one group, so at the top level only `const`s of literals are allowed, lowered by
  placing a fresh `const` in each handler that uses them. A top-level binding of anything else is
  an error that says why: "the top level binds only literals (const limit = 50): put the rest in a
  handler, or in a function".
- Clashing routes and bad paths are the existing errors, said of the flow by its routes (`GET /a
  clashes with GET /a`), not yet at a column.

**A websocket's blocks.** Its path is a route's, and a path is a page or a connection: a websocket
whose path matches a GET route's requests is refused (`WebSocket /w/:name clashes with GET
/w/:id`), as are two websockets alike. A GET there without a WebSocket's opening headers is
answered 426. Each block answers as its event can:

| Block | Its record | Its answer |
|---|---|---|
| `open` | the opening request (`method`, `path`, `params`, `query`, `headers`, …) and `conn` | as a route's: `return ch.subscribe()` accepts and subscribes, `status(code, …)` of 300 or more refuses, `status(204)` or effects alone accept and send nothing, anything else accepts and is the first message |
| `message` | `conn`, `text`, `json`, `path`, `params`, `query` | a value alone, sent back on the connection (text as it is, anything else as JSON); none sends nothing; `status` and `respond` are refused, as an action's are |
| `close` | `conn`, `code`, `reason`, `path`, `params`, `query` | nobody: a `return` with a value is refused |

Without `open`, a connection is accepted as it comes, and sent nothing. Without `message`, a
connection that sends one is closed (1003). A message's run that fails sends nothing back; its
record says why. `conn` is the connection's id, a key a flow keeps what it knows of the
connection under, as the room sample keeps who joined; it is not a secret, and gives nothing to
whoever has it.

**A handler is everything tied to its trigger.** Each handler (§5.1) has a trigger node: a route's
`request`, a websocket block's `websocket` (its record), a clock's tick (its value the time of the
tick), a file handler's `on_file` (the file's handle), a mail handler's `on_mail` (the message), a
feed handler's `on_feed` (the event) and an action's `action` (what was sent). What reads from it is the handler's, and so is
every sink placed in it:

- **Every sink takes its trigger.** The writes (state, a collection, a folder, a database), the
  calls out (requests, another flow's actions), a send on a channel and `egress` take a `trigger`
  input, last, and the lowering wires it to the handler's trigger node. The text doesn't write it,
  as a `return` doesn't write its request. So a write that reads nothing of the request is still
  the route's:

  ```ts
  import { flow, route } from "holon"
  import state from "state"
  import visits from "collection:visits"
  import { now } from "holon:clock"

  flow("counter", { deployment: { port: 8155 } })

  route.get("/hit", () => {
    const hits = (state.hits ?? 0) + 1
    state.hits = hits
    return `hit ${hits}`
  })

  route.post("/visits/:id", (req) => {
    const id = req.params.id
    const saved = visits.put(id, now)
    if (saved !== undefined) state.last = id
    return `visited ${id}`
  })

  route.get("/last", () => state.last ?? "nobody yet")
  ```

  `state.hits = hits` never looks at the request, and is the route's. A function with a sink in it
  takes a trigger too, which its placement wires the same way (§5.8).
- **The trigger is never read;** it only has to be there. A sink whose trigger has no value does
  nothing. **Not connected means never:** a sink, or a placed function with a sink in it, whose
  trigger nothing is wired to never runs, and the check refuses the flow ("… has nothing wired
  to its trigger, so it would never run: tie it to what reaches it"). The lowering always wires
  it, so a text can't leave one untied; a graph built on the canvas or sent by an agent can.
- **`if (x !== undefined) …` ties a statement's sinks to `x` instead:** `if (saved !== undefined)
  state.last = id` writes once `saved`, the put before it, has its result in the run, so
  `state.last` never names a visit that isn't kept; `if (found !== undefined) state.seen = id`
  writes only when the lookup `found` found something. `x` is any value in scope in the handler. A
  `let` with no value before it, given one inside, is tied to `x` too: `let sent; if (x !==
  undefined) sent = await api.post(…)` is absent when `x` is. The tie is within the run: the run
  still commits as one, its writes at its end (§6.6). In the graph it is the trigger input wired
  from `x` in place of the handler's trigger.
- **A statement tied to nothing** (a binding nothing uses, `const t = now`) would not be part of the
  handler, and would be left out of the server. The lowering refuses it, pointing at the statement:
  in a route, "this isn't wired to the route's request, so it isn't part of the route … use the
  request in it". A handler with nothing tied to it is refused the same way ("the block does
  nothing: write something in it").

## 6. Semantics

The language has no semantics of its own: a program means what its DAG means under the one
evaluator. This section says what that is, in the language's terms, because it differs from a
conventional language, and from JavaScript, in a few places. The manual lists them for a reader
who writes flows ([How a flow runs](manual/language/reference.md#how-a-flow-runs)); where a
JavaScript reader would be misled, the compiler refuses instead.

### 6.1 Dataflow, not control flow

A statement does not "run"; a node computes when its inputs are present. Statement order only
constrains names (defined before use) and the printer's layout. A state write before the binding
the answer is built from, or after it, is the same unit.

### 6.2 Sharing is explicit

A binding is one node and as many wires as uses. The same call written twice is two nodes, each
computed (and, for `now` and a secret, each sourced, with the same value within a run). There is
no common-subexpression elimination, so the canvas shows exactly what was written, and a replay's
node-by-node values match the text's expressions one to one.

### 6.3 Absence

A node whose wired input did not arrive produces nothing, and nothing flows on from it. This is the
evaluator's firing rule and it is how the language expresses "not found", "unauthorized" and "not
verified" without exceptions:

- `notes[k]` of a missing key is absent; `?? 0` fills it; a route whose answer is absent answers
  404, or the status its `?? status(…)` says.
- `ok ? x : undefined` is absent unless `ok` is `true`.
- `stripe.verify(…).event` is absent when the signature fails, so nothing after it fires.

A read of a part of no value fails, as JavaScript's throws a `TypeError`: `a.b` and `a[k]` on a
missing or null `a` are a failure, "cannot read "b" of nothing" (a step that fails, §6.5a), caught
by a `try` and answered 500 by a route outside one; so is a method called on one, `a.trim()`
("cannot read "trim" of nothing", §5.3), and `a?.trim()` is nothing. A part a value hasn't is no failure: `a.b` of a
record without `b`, of a number or of a text is nothing, as JavaScript's `undefined`, and so is
`notes[k]` of a key not stored. `a?.b` is nothing where `a` is missing or null, and what follows it
in its chain is read only where `a` is there, as JavaScript's chain stops: `a?.b.c` is nothing for
a missing `a` and fails for an `a` without `b`; in parentheses, `(a?.b).c`, the chain is cut and
`.c` is read wherever its line is. A read of what is always there doesn't fail: the request a
route is given and its `params`, `query` and `headers` (its `json` is missing where the body
isn't JSON: `req.json?.name` reads it only where it is), and a record or a list the text builds.
Where JavaScript differs, Holon's meaning holds: `{ ...x }` with `x` absent is absent, not `{}`.
Absence is not a value: it cannot be stored, compared or passed to a function. `undefined` is the
text's word for it, written only as a branch and in `x === undefined` and `x !== undefined`; `null` is refused. `none()`
is a value (the optional's empty arm) and is unrelated.

A comparison that can't be made fails too, stricter than JavaScript, which converts or answers
`false`: `a < b` (and `<=`, `>`, `>=`) with a side missing or null, or a number and a text, is a
failure, "cannot compare nothing with a number" (a step that fails, §6.5a), named `TypeError`.
`a === b` fails where neither side came, "cannot compare nothing with nothing", so two missing
values never count as equal; where only one did it is `false`, as JavaScript's. A side written as
a literal is always there: `x === "admin"`, and a `switch`'s case, never fail. Where a missing
value should compare as something, the text says which: `(n ?? 0) > 3`.

A calculation that can't be made fails the same way, decided with the comparisons (2026-11-24):
`+`, `-`, `*`, `/`, `%` and `**` reached with a side missing or null, or of a kind they don't take,
are a failure, "cannot multiply a number and nothing" (a step that fails, §6.5a), named
`TypeError`, where JavaScript converts or gives `NaN`: `price * qty` with `qty` missing or `"2"`
answers 500 outside a `try`, and the catch's answer inside one. `+` with a text and a missing
side fails too, where JavaScript writes `"undefined"`. A division by zero fails, "cannot divide a
number by zero", where JavaScript gives `Infinity`, and so does a result past the largest number:
a flow has no `NaN` and no `Infinity`. Where a missing value should count as something, the text
says which: `price * (qty ?? 1)`.

### 6.4 `?:` is a choice

`c ? a : b` is `guard(c, a) ?? guard(!(c ?? false), b)`: `a` when `c` is `true`, otherwise `b`. So
`c` absent gives `b`, as JavaScript's `if` takes `undefined` as false, and the side chosen is the
answer: `c` true with `a` absent is absent, as JavaScript gives `undefined`, and doesn't fall to
`b`. `c ? a : undefined` is the first `guard` alone. A fallback is written as one: `(c ? a :
undefined) ?? b` is `b` when the chosen `a` is absent too.

`if (c) A else B` chooses between statements as `?:` does between values, but for one thing: on a
`c` with no value **neither branch runs**. A name either branch changes keeps the value it had
before the `if`, and a key either writes keeps what was written before it, or isn't written. If a
branch can return (or throw), nothing after the `if` runs either, and the answer is absent: a
route's 404, or the status its `?? status(…)` says. So a guard that refuses fails closed:

```ts
route.post("/pay", (req) => {
  if (req.json.amount > 1000) return status(403, "too much")
  payout({ to: req.json.to, amount: req.json.amount })
  return status(202)
})
```

With `amount` missing, or a text (`"5000"`), the comparison can't be made and fails (§6.3): the
route answers 500, "cannot compare nothing with a number", and starts no payout. JavaScript reads
`undefined > 1000` as false, and would pay. Where a missing value should count as false, the text says so:
`if (got.expired ?? false) return …`, as an event that arrived has no `expired`. Under the hood the
else is guarded by `!c`, where `?:`'s is guarded by `!(c ?? false)`, and what follows a branch that
returns by its not having returned, which has no value either. A `switch` that returns from a case
holds what follows it so too, where its subject is absent (§6.5). (Until 2026-11-11 an `if` took its
else on a `c` with no value, as `?:` does, and what followed a `return` in it ran: the guard above
paid.)

Only what the choice needs is run (lazy choices, `docs/L4s/lazy-choices-L4.md`): `a` only when `c`
is `true`, and `b` only when it isn't. So a branch not taken asks the host
nothing: its requests aren't sent, its `await`s don't park the run, its reads aren't made, and a
function in it isn't entered. `x ?? y` is the same rule: `y` only when `x` is absent, and so are
`x && y`, `y` only when `x` counts as true, and `x || y`, `y` only when `x` counts as false or
has no value (§5.6). This changes no value, only what runs, but for `&&` and `||`, which now decide
without the operand they don't run (`false && absent` is `false`). While `c` (or `x`) waits on an answer from the host, the choice waits
too, and decides in the next round. A function's inputs are computed before it is entered, as a
call's arguments are: `h(go, await api.get(…))` sends the request even if `h` only uses it when
`go`.

A binding isn't a branch. A call written in a branch, `ids[name] ?? JSON.parse((await
httpbin.get("/uuid")).body).uuid` (the `cache-aside` sample) or `c ? await api.get(…) : undefined`,
is made only when the branch is taken, as JavaScript evaluates it; a call bound on a statement of
its own, `const page = await api.get(…)`, is made when the run reaches the statement, whatever
reads `page`, even a branch not taken (§5.4). Either way, once made, it is made whatever reads its
answer: `const got = c ? ping(x) : 0`, where `c` holds and `got` is read only in a branch not
taken, starts `ping`, as JavaScript does. A statement in an `if` whose condition doesn't hold, or after a `return` that
answered, isn't reached: its call isn't made, though a later statement reads its answer. In the
graph the difference is the call's trigger: one bound on a statement is tied to its handler's
trigger, to what an `if (x !== undefined)` around it names, or to the conditions it runs under
(an `if`'s, and that no `return` before it answered), and its handler keeps it as an output; one
written in a branch is tied the same way, held also to the branch's test (`guard(taken, trigger)`,
`taken` the tests of the branches around it, innermost first), and kept as an output too. (Until
2026-11-24 one written in a branch was left untied and made only when its answer was needed: in
the case above `ping` wasn't started, and a function's `c ? ping(x) : 0` bound to a name read only
in a branch not taken started nothing.) So whether a call goes out is said where it is written: in the branch that is taken, or by
its own tie, `if (first !== undefined) charged = await api.post(…)`, never by a reader somewhere
else. The printer keeps each where it was written. A call in a branch of a value bound in an
`if`, or after a `return` that may answer (`if (d) { got = v ?? (await api.get(…)).body }`), is
held to both: the value bound is guarded by the statement's conditions too, so where they don't
hold it isn't needed, and the call isn't made. (Until 2026-11-11 `holon check` refused it, with
"`after` ties a write or a call to what it names: this statement makes none"; and one beside a
call bound on the statement, `if (d) { const got = ping(x) ?? ping(y) }`, made the fallback where
the `if` didn't hold, the first call not having been made.) In a function it is the same: a call
bound on a statement is made when the function is entered, whatever reads its answer. The call's
answer leaves the function by an output of its own, which it doesn't return (§5.8), and the
handler keeps it as it keeps its own calls, so the function is entered for the call even where
what it returns isn't needed. (Until 2026-11-11 such a call was made only when the function's
answer was needed: `const got = await ask(x)`, read only in a branch not taken, sent nothing.)

What is held to its statement's conditions this way is everything a handler does, not requests
alone: a write, a send, a log line, an action started (`payout(x)`), and a function of the flow's
called, which is held by its trigger when it writes and entered only when the run reaches it. A
function that writes, called in a branch (`c ? record(x) : undefined`, `kept ?? record(x)`, `ok
&& record(x)`, a `switch`'s case), writes only when the branch is taken. Until 2026-11-11 an action started and a
function called weren't held: each ran on every path, after a `return` that answered included. What
holds them now is a test, not the care of whoever adds the next kind of statement: the same handler
is run as a flow and as JavaScript over every way a statement is reached, every kind of thing a
handler does and requests with and without each field, and the two must do the same but for the
rule of §5.6 and the `if` above, which the test writes out
(`crates/holon/src/tests/semantics.rs`, `a_handler_does_what_its_text_says`).

The strict three-way choice, where an absent arm makes the whole result absent whatever `c` says,
is `select(c, a, b)`, written as a call. Being strict, it needs, and runs, both arms. It is rarely
what a flow wants.

### 6.5 `switch` is a choice

A choice of one value by another (an operator, an event's type, a command) is `switch`:

```ts
import { flow, route, status } from "holon"

flow("calc", { deployment: { port: 8116 } })

route.post("/calc", (req) => {
  const a = req.json?.a
  const b = req.json?.b
  if (typeof a !== "number" || typeof b !== "number" || (req.json.op === "div" && b === 0))
    return status(400)
  switch (req.json.op) {
    case "add":
      return a + b
    case "sub":
      return a - b
    case "mul":
      return a * b
    case "div":
      return a / b
  }
  return status(400)
})
```

The subject is compared with each case by `strict_equals`, as `===` compares (structural, never
coerced: `1` is not `"1"`; an absent subject equals no case), and the first case equal to it is
chosen. A case is a literal: a number, a text, `true` or `false`;
to test a condition, use `?:` or `if`. Several cases may share a body (`case "s": case "small":`),
`default`, if there is one, comes last, and each body returns, assigns, or ends with `break`: there
is no fall-through into another body. A case that breaks, like a subject no case equals, goes on
after the `switch`.

What makes it a choice: **the chosen case's answer is the switch's.** A case with no value leaves
the switch with none, and a case that fails fails it: `a / b` with `b = 0` can't be made (§6.3),
which is why the route checks `b` before the switch. A chain of `?:` chooses so
too (§6.4); it differs from the switch where the subject is absent. The cases not chosen
don't matter at all, and don't run (§6.4): `"add"` answers `a + b` whatever `a / b` would be. So a
case may send a request or `await`; only the chosen case's are asked. With the subject absent, the
switch is absent, and the `default` with it, where a chain's conditions are absent and each takes
its else, down to the last. With no case equal and no `default`, it is absent too. And with the
subject absent, if a case returns, nothing after the `switch` runs, as after an `if` (§6.4).

It is sugar: it lowers to `guard(equals(s, p), a)` for each case, chained by `??`, and the
`default` guarded by none of the cases matching, so a failed case can't fall through to it
(`docs/L4s/match-L4.md`, which calls it `match`, its name before the switch). The calc route's
returns fold into one answer: the case's value, its status chosen with it (400 past the switch). A `switch` that assigns a `let` in
each case chooses the name's value the same way.

### 6.5a `try` is a choice too

`try` is a choice on failure: **the try block succeeds where no step in it failed**, as
JavaScript's does where nothing in it threw. A step that can fail (a parse, a request that got no
answer, a read of a part of nothing, a throw, a function whose step failed; below) gives its
failure beside its value, and the block's `ok` is `!has_value(failure)`, where `failure` is the
first failure of its steps (a `coalesce` of them), nothing where none failed. A value that is
only missing (a field the body lacks, a read that finds nothing, a function that returned
nothing) is no failure: the block goes on with it, as JavaScript goes on with `undefined`, and the
catch doesn't run. Where a missing value should end the block, say so as in JavaScript: `if
(typeof n !== "number") throw new Error("…")`, or `if (x === undefined) throw …`. `has_value` is
one step, the leaf of that name: true when its input arrived, `false`, `0` and `NaN` included, and
false when it didn't, so it never gives nothing itself; a wait's hold and an `after` test with it
too, and a text may call it (`import { has_value } from "holon"`). (Until 2026-11-24 the test was
two steps, `same_value(x, x) ?? false`, drawn on the canvas as a doubled wire into `same_value`
and a `default` after it. Until stage 3, step 4c, the block succeeded when every value it made
arrived: a missing value ran the catch too, with `e` nothing there.)

A try block runs as JavaScript's does: **each line runs only where the lines above it that can
fail didn't**, and what the block did above the line that failed is done and kept. A write, a
send, a start or a request on a line above it is made; one below it isn't, nor one on the line
right of a part that failed: `fin(req.json.k ?? "none")` calls no `fin` where the body isn't
JSON, though `??` gives `"none"` there. Such a part, where nothing left of it does or reads
anything, is bound above the line and the line held to it, as a line below a binding is. Each name
and state key
the block changes holds the last value it was given on a line that was reached, so the catch, and
what follows the `try`, see what the block left, as in JavaScript. A state key written above the
failing line and again below it keeps the first value. Its returns answer only where `ok` holds:
`ok && c` for a return under `if (c)`, `ok` read first, so that the condition of a return below
the line that failed isn't read, as JavaScript never reaches it (stage 3 step 8: until then `c &&
ok` was read, and a `c` whose steps the failure held back left the route without an answer, 404,
where the catch answers). The catch block is read under `!ok`, and a name or state key either block changes holds
`ok ? tried : caught` after them, as after an `if`. `finally` holds statements tied to neither, made whichever block ran, as JavaScript's are, and
only where the `try` itself is reached: a `return` above the `try` that answered, or an `if` around
it not entered, leaves the `finally` unmade too, as it leaves a `try` without a `catch`. (Until
2026-11-24 a `finally`'s write was made though a `return` above the `try` had answered.) Here,
`note.id` is read only where the parse didn't fail, `notes[…]` is written only where neither
failed (the first failure so far is none), and the answer is chosen by `ok`. (A note with no `id` is kept by no key, and the answer is 201, as in
JavaScript, which would keep it under the key `"undefined"`; until stage 3 the missing `id` ran the
catch.)

```ts
route.post("/n", (req) => {
  try {
    const note = JSON.parse(req.body)
    notes[note.id] = note
  } catch {
    return status(400, "not a note")
  }
  return status(201, "kept")
})
```

is the same unit as (a test says so):

```ts
route.post("/n", (req) => {
  let note
  let failure
  try {
    note = JSON.parse(req.body)
  } catch (e) {
    failure = e
  }
  const parsed = !has_value(failure)
  const guard = !has_value(failure) ? true : undefined
  const guard_2 = (parsed ? parsed : undefined) ? guard : undefined
  let id
  let failure_2
  if (guard_2 !== undefined) {
    try {
      id = note.id
    } catch (e) {
      failure_2 = e
    }
  }
  notes[guard ? (parsed ? id : undefined) : undefined] = !has_value(coalesce(failure, failure_2))
    ? note
    : undefined
  const ok = !has_value(coalesce(failure, failure_2))
  return status(!(ok ?? false) ? 400 : 201, !(ok ?? false) ? "not a note" : "kept")
})
```

`throw new Error(message)` is the `fail` leaf, a step that fails where it is reached: no value,
and its failure `{ name: "Error", message }`, the message also handed to the run's log (the
observer, as a `js()` function's failure is). In a try block the block fails where the throw is
reached, the statements after it in the block aren't reached, and `catch (e)` reads the failure.
Elsewhere it ends the handler as a step that fails does (below): a route answers 500 with the
message (`{"error": "too much"}`), a function's caller ends there too, a clock's or a file's run
ends there. `fail(m)` may be called as a leaf too, in an expression. (Until 2026-11-26 a throw
nothing caught was a `return` of nothing: a route answered 404, or what its `?? status(…)` said.)

**`catch (e)`** binds what failed: `{ name, message }` of the first line of the try block that
failed, as JavaScript's `catch (e)` does. A throw gives `name: "Error"` and its message; a step that
can fail gives its own fixed words (`SyntaxError`, "JSON.parse: the text is not valid JSON"), the
same whatever it was handed. The catch runs only where a line failed, so `e` is always what
failed, as in JavaScript.

```ts
route.post("/parse", (req) => {
  try {
    return JSON.parse(req.json.text)
  } catch (e) {
    return status(400, { error: e.message }) // "JSON.parse: the text is not valid JSON"
  }
})
```

A failure runs the catch whatever its value is made into: `typeof JSON.parse(t)`, which is
`"undefined"` where the parse failed, and `JSON.parse(t) ?? 0` run it too, as in JavaScript.

**A step that fails, outside a try.** A step that can fail (`JSON.parse`, `csv_parse`,
`xml_parse`, `base64`, `uri_decode`, `gunzip`, `unzip`, the JWT and PGP steps, and a read of a part
of no value, `req.json.amount` where the body isn't JSON, §6.3) ends the handler
where it fails, as JavaScript's throw does: the lines below it run only where it didn't fail, and
those above it are kept. A line is read left to right, as JavaScript reads it: what the line itself
does (`state.total = JSON.parse(text).n`, `audit.send(JSON.parse(text))`) is done only where its
own step didn't fail; a call in an `if` or in a branch of `?:` below the step, only where the step
didn't fail and the branch is taken. This holds in every handler (a route, a clock, a queue, a
file, a mail, a feed, a socket, an action), in a function and in a list method's function
(§5.9). A route answers 500 with the step's fixed words
(`{"error": "JSON.parse: the text is not valid JSON"}`). A function's failure is its call's: the
caller's lines below the call don't run, as JavaScript's exception goes on up, and a `try` with a
catch around the call catches it. A `try` with a `finally` and no `catch` runs the `finally` and
lets the failure go on, so the lines after the `try` don't run, and a route answers 500. The
`finally`'s own lines run in order, each where the `finally`'s steps above it didn't fail; where
one fails, its failure is the one that goes on, whatever the try block did, as JavaScript's last
throw is. A step in an `if` that isn't entered doesn't run and so doesn't fail, in a function's
`try` as elsewhere.

```ts
function read(text) {
  const parsed = JSON.parse(text)
  ++state.inner // not run where the parse failed
  return parsed
}

route.post("/", (req) => {
  const got = read(req.json.text)
  ++state.n // not run either: the failure ends the caller too
  return got // a route answers 500 with the parse's words
})
```

`runs --run` shows where it stopped: the parse's line gives the failure, `{ message: "JSON.parse:
the text is not valid JSON", name: "SyntaxError" }`, and each line below it says it didn't run.

**A handler other than a route's that fails.** A clock's, a queue's, a file's, a mail's, a feed's or
a socket's run whose line fails outside a try is a failed run: `holon runs` lists it as failed with
why (`— failed: SyntaxError: JSON.parse: the text is not valid JSON`), and so do `explain` and the
editor's run list. Nothing else changes for it: a queue's message is not tried again for it, as a
run that ended at a `return` isn't.

**An action that fails** doesn't answer its `return`: its run is a failed one, with why, and
whoever ran it is answered 500 with why (`{"error": "SyntaxError: …"}`), as a route's caller is. A
flow that calls it does as JavaScript does with an async function that throws:

```ts
import { pay } from "flow:payments"

route.post("/awaited", async (req) => {
  const paid = await pay(req.json) // fails here, as the action did: a 500 where nothing catches it
  return paid
})

route.post("/caught", async (req) => {
  try {
    const paid = await pay(req.json)
    return paid.answer
  } catch (e) {
    return e.message // "the call failed (failed)": why is in the action's own log
  }
})

route.post("/started", (req) => {
  const h = pay(req.json) // not awaited: the route goes on, as an unhandled rejection doesn't
  return "started"        // stop its caller; the action's run is listed as failed
})
```

The caller is told that the action failed, not why: why is in the other flow's own log, under its
grants. A call that fails ends its line where it is, as a throw does: in
`await pay(a) ?? await pay(b)`, the second call is made only where the first gave nothing and
didn't fail. An action whose `return` gives nothing is no failure: a call to it answers no value, as one
to an action that only writes does (`await` on an async function that returns `undefined`
resolves).

**A request that got no answer fails,** as JavaScript's `fetch` rejects, whatever the reason: the
host's name doesn't resolve, nothing answers there, it takes too long, or the host won't send it
(a host not granted, a private address, a body or a reply past the limits, a secret bound
elsewhere). Outside a try the handler ends there, and a route answers 500 with the failure's
words; in a try, `catch (e)` reads them:

```ts
import { flow, route, status } from "holon"
import rates from "host:rates.example.com"

flow("rates", { deployment: { port: 8190 } })

route.get("/rate", async () => {
  try {
    const r = await rates.get("/latest")
    return JSON.parse(r.body)
  } catch (e) {
    return status(502, { error: e.message }) // "fetch failed (dns)", "fetch failed (timeout)", …
  }
})
```

The words are fixed for each kind: `fetch failed (` and the kind, `dns`, `connect`, `timeout`,
`transport`, `bad_url`, `bad_header`, `bad_request`, `too_large`, `too_many_redirects`,
`blocked_host`, `blocked_scheme`, `blocked_address`, `blocked_redirect`, `blocked_secret`,
`blocked_file`, `blocked_channel`, `revoked`, `changed` or `file`, then `)`; what the far side or
the network said is in the run's record of the call, not in the failure. An answer with a status
is a value, any status (a 404, a 503), as `fetch` resolves with it: read `r.status`. Until
2026-11-26 a request that got no answer gave `{status: 0, error, message}` as its value, and a
flow read `r.status === 0`. Calls between flows answer as before (`refused`, `too_deep`,
`waiting`); only a call whose action failed is a failure.

Where a secret only decides whether the handler failed (a step handed a secret fails with its
fixed words, as below, or `if (k.startsWith("x")) throw new Error("no")`), the run is listed as
failed, with its reason, as any is. A message built from the secret (`throw new Error("bad " +
k)`) is a value computed from it: its record says neither that it failed nor why, in every run
(`‹withheld: computed from a secret›`). An action's caller sees its 500 either way, as a route's
sees its own.

**A step a secret can make fail.** In a route, a step that can fail outside a try ends the handler
where it fails, as above, and the route answers 500 with the step's fixed words. When the step is
handed a secret, or what was computed from one, the secret decides whether it fails, as it decides
an `if` on a test of it. Holon hides a value computed from a secret, not what that value steers:
the lines below the step run where it didn't fail, as in JavaScript, and what they write, send or
start is kept, made and recorded like any other line's, since it carries nothing of the secret.
Whoever reads the state, the record or the other flow's log can tell which way the run went, so
`holon check` (and the deploy, beside what it may do) says so, one line for each such step:

```
with its secrets:
  GET /encoded, line 10: may write its state "encoded" only where base64 above it didn't fail, which the secret "password" decides: it carries nothing of the secret, and whoever reads what the run did sees which way it went
  GET /encoded, line 11: answers its caller with the secret "password" (approved apart, at deploy)
```

```ts
import { base64, flow, route } from "holon"
import state from "state"
import password from "secret:password"

flow("enc", { deployment: { port: 18998 } })

route.get("/encoded", () => {
  ++state.calls // kept: above the step
  const basic = base64(`user:${password}`)
  ++state.encoded // kept where base64 didn't fail: the secret steers it, check says so
  return { basic }
})
```

JavaScript runs it the same way: `btoa` throws on a character past Latin-1, and the lines after it
don't run. The run's answer is marked in its record, as every text computed from a secret is, and
`holon verify` runs it again; where the step failed, the record holds the 500 and its fixed words.
Which way the secret steered stands in the record: a true or false computed from a secret that
only steers (a condition, `!`, `&&`, `||`, a function's result used so) is kept as it is, and the
run stays whole. Anything else made of the secret is a value and is hidden as before: answered,
written or logged, a test's true or false is withheld, refused or withheld, and a number made of
it (`text_length(k)`) has no mark, even where only its comparison steers, so that run's record
withholds it (what the comparison steered is kept all the same). Whether a route may
answer its caller is a question of its own: an answer a secret reaches or only chooses (`return
k.startsWith("live_") ? "live" : "test"`) still asks the deploy to approve answering it.

Where this differs from JavaScript, Holon's meaning holds:

- **A call the try block binds is made when the statements before it succeeded,** as
  JavaScript's is: one written after a failure isn't made (until 2026-11-11 it was, unless it read
  what failed). So the requests a try block makes go one after another, each in a round of its
  own, where elsewhere those that don't read each other go together. Its failure is part of `ok`,
  so a failed request reaches the catch.
- A `return` or `throw` in `finally`, and a `switch` that returns inside a try block, come in
  later slices. A `catch` names its error with a plain name, `catch (e)`; `catch ({ message })`
  is refused.

These differ from JavaScript today and are owed, each to be made to run as JavaScript or be
refused:

- **An action whose step failed still answers its start.** An action's lines below a failed step
  don't run, but what it returns is still answered to the route that started it.
- **A field of a function's one value.** A function that returns one name (`const p = …; return
  p`) gives `p` itself, so a caller's `got.p` reads the whole value where JavaScript reads the
  field `p`; a function that returns `{ p: x }` gives `x` where JavaScript gives the record.

### 6.6 Reads at the start, writes at the end

`state.x`, `notes[k]` and `inbox[name]` are the values as the run began. The writes are Effects the
host commits when the run finishes. So a run never sees its own writes, and two runs that start
together both see the old value (the host runs one of them again when they changed the same item,
as the likes sample shows). A JavaScript reader expects a write to be seen at once, so within a
handler reading a collection or folder after writing to it is refused, and a state key, which is a
name, is written once with its last value and read, anywhere, as the run began (ticker's reset
answers the count before its write).

### 6.7 Totality and purity

Every program terminates: iteration is `map` and `reduce` over a list, bounded by the list (the one
leaf that makes a list from a number, `range(n)`, makes at most 10000 items), there is no loop
statement, and there is no recursion (a function cannot place itself, since its hash does not exist
until it is frozen). Nor does a value nest without end: at most 256 levels (`MAX_VALUE_DEPTH`; a
list's item, a record's field and an option's value are each a level down), and a leaf that would
build one deeper gives nothing, so a fold wrapping its accumulator (`[acc]`) stops at 256 steps.
What walks a value recurses on a thread of a few megabytes, and an overflowed stack would end
every run on the server, not this one. Nor does a value grow without end in one step: a leaf that
would join a text past 16,777,216 UTF-16 units (`MAX_TEXT`: `+`, `concat`, `join`, `pad`,
`repeat`, `replace`), bytes past 64 MiB (`MAX_BYTES`: `bytes_concat`, and what `fill` copies of
its value), a list past 1,048,576 items (`MAX_ITEMS`: `append`, `cons`, `extend`, `to_spliced`,
`flat`), or read more values than that out of one text or bytes (`split`, `json_parse`,
`csv_parse`, `xml_parse`, `bytes_to_list`) gives nothing, refused before it is made. What a run
computes is bounded by its host besides, between two of its outbound calls: `max_steps` steps
(each node evaluated, each item a function is applied to, and a step for each 32 items or 128
bytes a leaf reads or makes, at every level, so `xs.filter(x => xs.includes(x))` takes the square of its steps as
it takes the square of its time), `max_fuel` instructions of its `js()`
calls, and `max_memory` bytes held, counted as they are made; past any, the run fails and performs
nothing (`docs/manual/reference/permissions.md`). No construct performs an effect during
evaluation; effects are values that the
host performs after the run settles. A request is answered between rounds (§4.1 of
`PLATFORM_LAYOUT.md`); `await event(…)` parks the run. None of that is visible in the language
beyond the nodes' names.

### 6.8 Types

The ten wire types are core's: `Number`, `Boolean`, `Text`, `Bytes`, `Record`, `List<T>`,
`Product<…>`, `Sum<…>`, `Effect`, `Any`. A flow writes types only on a function's parameters and its return, as
TypeScript writes them, and only if it wants them checked:

| TypeScript | Holon |
|---|---|
| `number`, `boolean`, `string` | `Number`, `Boolean`, `Text` |
| `Uint8Array` | `Bytes` |
| `T[]`, `Array<T>` | `List<T>` |
| `[A, B]` | `Product<A, B>` |
| an object type, `{ name: string }`, `Record<string, T>`, an `interface` | `Record` |
| `unknown`, `any` | `Any` |
| `T \| undefined` | `T`: every type's value may be absent |
| a union of different shapes, a type parameter | refused, for now (F16) |

`type` and `interface` declarations are allowed at the top level; they name types and place no
node. `Effect` isn't written: a write is a statement. Checking is the existing wire-time
compatibility check: a `Text` into a `Number` port is an error, said today of the handler as a
whole (`GET /a: the derived unit failed validation`) rather than at the argument; `Any` is
compatible with everything, in both directions. The language adds no inference beyond what the
canvas does: a function's port takes its first wire's type. `tsc` isn't needed; an editor running
TypeScript's checker shows some mistakes earlier, and where the two disagree, Holon's compiler
decides.

## 7. Names, hashes and canonical form

- **The hash is the DAG's.** Binding names, function names, comments, blank lines and the order of
  independent statements are not in the preimage. They are kept in the flow document's `names` map
  (functions) and the nodes' `extra` (spans), never in a unit. A function's parameter and output
  names are in it, as they are its ports, and so is a `js()` body's text.
- **The same node many times over is fine.** Each `${…}` part of a template is an `as_text`, so a
  route with many templates holds many copies of one unit. The hash tells copies apart by where
  each one's value goes, down to the route's response and effects
  (`docs/L4s/child-order-canonical-L4.md` §4), so a route holds as many as it needs, in any order
  they were written. The one thing it refuses is the same value computed twice and never used:
  nothing tells those two apart, and `check` says so ("remove one, or use it"). The sample
  `issue-links` is a route of thirteen parts.
- **Resolution happens at check time.** A catalog name resolves to `interface_of`; a template to its
  builder; a function to the hash frozen for it in this file. Every hash the flow depends on is in
  the document's `units` closure, which is its lockfile.
- **Canonical text.** `holon fmt` is a source formatter (`lang/format.rs`): it lays the TypeScript
  out as Prettier does, through Oxfmt's formatter (`oxc_formatter`): two spaces, double quotes, no
  semicolons, 100 columns, a list that doesn't fit broken one item to a line with a trailing comma,
  an object the text broke kept broken, a function passed last hugged by its call, a chain of
  calls that doesn't fit broken one call to a line. It keeps every comment and a blank line where
  the text had one, an object's key quoted or not as written, and the parentheses around a side
  that holds the same operator, `(a + b) + c` or `a && (b && c)` (§5.6), which Prettier takes out
  or nests the other way. It rewrites `var` to `const` (or
  `let` where it is assigned again) and `==` to `===`, outside a `js()` body, which it lays out as
  JavaScript. It writes a text only once that text is the same program but for its layout and
  compiles to the same flow but for its `js()` bodies' text, its comments all there.
  `fmt(fmt(t)) = fmt(t)`. Two
  texts that lower to the same document stay two texts under `fmt`, each as its author wrote it;
  the printer (§11) writes one text for one document. The samples are kept as `fmt` writes them,
  and a test says so.

## 8. Layout

Positions are not part of a program. The text has no positions. A flow is saved and deployed as its
text; a canvas a person arranged by hand keeps its arrangement beside the text as a layout
(`kept_layout.rs`: each handler's nodes in the order its trace lists them, and the unit it was drawn
for), put back only on that unit's canvas, so a flow authored on the canvas keeps its layout through
save, deploy and open, and code compiled otherwise is laid out again whole, never in part. When
text is compiled, nodes are laid out automatically (`lang/layout.rs`): each connected group (a
handler) is a band, stacked in the order the text writes them; inside a band a node's column is its
depth, a node nothing feeds sits just before the first node it feeds, and a column keeps statement
order. A function's own canvas is laid out when it is expanded. When a document is printed,
positions are dropped.

## 9. Diagnostics and source maps

Every syntax-tree node the reader makes carries a span, `line:col` to `line:col` (columns in
characters, from oxc's byte offsets); every lowered node keeps the span of the expression that
placed it, in the document node's `extra` as `source: {line, col, endLine, endCol}`. From that:

- `holon check` prints `file:line:col: message`, with the offending line after it and a caret under
  the span:

  ```
  $ holon check broken.holon.ts
  broken.holon.ts:5:23: unknown name "nope"
    route.get("/a", () => nope)
                          ^^^^
  ```

- The editor highlights the node a check error names, and view mode, which already walks a run by
  node path, can show the text line beside each node's value.
- The agent tools' `explain` renders a run as the program with each expression's value, which is
  the observability surface the product direction asks for.

The error catalogue the reader and the lowering produce, each with the span it points at:

| Error | Points at |
|---|---|
| a syntax error | where the parser stopped, in its words |
| unknown name `x` (not bound, not imported; a global the flow has none of) | the name |
| `"x"` isn't something a flow imports; `x` is imported twice | the import |
| `f` takes `n` inputs, `m` given | the extra or missing argument |
| `f` has no input or param `p` / `p` given twice | the name |
| input `p` can't be left out | the call |
| a value nobody uses: bind it, or remove it | the statement |
| `notes` is read after this run writes to it | the read |
| `state.k` written twice, in an `if (… !== undefined)` and elsewhere | the second write |
| `status(…)` and `respond(…)` are a route's answer: return them | the expression |
| an action answers with a value alone | the `status(…)` or `respond(…)` |
| a route answers and is done, so it doesn't wait | the `await` |
| a function computes and never waits; calling another flow's action is a handler's | the `await` |
| a function written in place whose answer is a write, a send or a log: put it in a function of the flow's, as a statement of its own, and return a value | the function's body |
| a text the canvas can't write back as the same steps: an action awaiting its own flow's action | the function's name, or the list method its function is given to; else `flow(…)` |
| a flow too long or deeply nested to be shown back as text (from about 41 writes each under its own `if`, calls or templates nested 21 deep) | where the text nests deepest |
| a method's function (`map`'s, `filter`'s…) isn't async | the function |
| no leaf does `.m(…)`: do it in a `js()` function | the method |
| a loop | the statement |
| catch takes a name, `catch (e)`: `e.name` and `e.message` are what failed | the name |
| a throw throws `new Error(message)` | the throw |
| nothing in this try can fail, so its catch never runs | the `try` |
| a `finally` holds writes and calls: a return or a throw in it comes later | the `finally` |
| a case runs on into the next; a case is a literal | the case |
| the top level holds imports, `flow(…)`, handlers, functions and `const`s of literals | the statement |
| the top level binds only literals | the binding |
| a method's function takes what its leaf hands it: the item (and `map`'s index), `reduce`'s the result so far and the item, `toSorted`'s the two items | the function |
| a list changed in place: `push`'s answer, `pop`, `shift`, `unshift`, `splice`; `sort`, `reverse`, `fill` or `copyWithin` alone, on what another holds, or read after | the call, or the read |
| a function's input never used; an output that is an input passed straight through | the parameter or the return |
| two answers whose status for an absent body differs | the second `return` |
| a period written twice: one clock per period | the second clock |
| this isn't wired to the route's request; a handler does nothing | the statement; the handler |

Three mistakes are said of the flow, not yet at a column: two routes that clash, a path that isn't
a route path (both by the route), and a value of the wrong type for a port (`the derived unit
failed validation`, by the handler).

## 10. A canvas the text can't spell

The first syntax kept its netlist statements valid as the **wiring form** (one statement placing a
node, one per wire), so that any canvas could be printed: what the expression form could not spell
fell back to a node and its wires, in the same file. It had flows without handlers too, whose
top-level statements were the run. Both are gone with the switch to TypeScript (Holon is in
development, and nothing is kept compatible: §12).

So a canvas the TypeScript form can't spell has no text: nodes under no handler, beside the
handlers or alone, and a request node that isn't a route's (a group with two `respond`s, or none).
The canvas still holds it and shows it; the editor says what to change to make it a flow (the route
errors, at the nodes they name), and the text is written again once it can be.

## 11. Canvas to text: the printer

The printer (`lang/print.rs`) turns a flow document into TypeScript, laid out as `holon fmt` writes
it: the text a canvas exports as, a run's view is printed over, and the other direction of the
lowering. The algorithm:

1. Imports and settings: from `"holon"`, the vocabulary and the leaves the text calls by name; one
   import per secret, collection, folder, database and channel a leaf names, the state, each host a
   request calls, the clock and randomness, and each other flow whose actions it calls; then
   `flow(…)` with the settings.
2. Functions: every composite the document carries (the `units` closure), inner before outer, each
   printed once under its name from the `names` map (or a generated one), its inner canvas opened
   with `inner_canvas` exactly as the expand view opens it. Effect outputs print in the method form
   under their port names; a `js` node prints as its `js(function …)`, read back from its shape.
3. Handlers, in the order the routes, clocks, file handlers and actions derive (`find_routes` and
   its kin).
4. Within a handler, nodes in topological order. A node whose one output has exactly one consumer
   prints inline, as a nested expression, at its consumer, unless the text named it: the printer
   keeps an author's bindings, as a formatter keeps variables. A node with several consumers, or a
   multi-output composite, or an `await`, gets a `const`. The pass-through the lowering places for a
   function input used twice (§12, step 3) prints as the input itself, so `n + n` comes back as
   written. An Effect with no consumer prints as a statement, in the assignment form where there is
   one (`store_write` as `state.k = …`, `collection_put` as `notes[k] = …`, `collection_delete` as
   `delete notes[k]`), else as a call. Each leaf prints as its form in §5.4 (a secret as its
   import's name, `state.x`, `now`, `notes[k]`, `notes.list({ … })`, `api.post(…)`,
   `stripe.verify(…)`, `await event(…)`); consts print as literals, a duration-shaped period or
   `expires` as a duration text; `concat` over `as_text` parts and consts prints as a template
   literal; `record`/`with_field` chains print as object literals when the chain starts at
   `record()` or as `{ ...base, … }` when it does not, a `merge` as its spreads and an `insert` as
   `[k]: v`, a record built in place under them written in the same literal where ts.rs reads it
   back as the same nodes (`{ a: 1, ...r, ...s, [k]: v }`); each date leaf as a method of
   `new Date(t)` (`new Date(t).getTime()` for the time value), `Date.UTC(…)` and `Date.parse(t)`;
   `list` as an array literal; `type_of` under a `default` of `"undefined"` as `typeof x`;
   `default` with a literal param and `coalesce` as `??`; `guard` as `c ? a : undefined`, and
   `coalesce` over a `guard` and a `guard` on `!(c ?? false)` of the same `c` as `c ? a : b`;
   binary leaves as operators; `field` chains as `.name`; `respond` as the
   handler's `return`; MongoDB templates as the records they were frozen from.
5. Names: a binding takes the node's name from the text it came from when it has one (the
   lowering's names, handed to the printer), else one from what the node is (a `field`'s field, a
   secret's name, a state key, `t` for the clock, `item`, `page`, `response`), made unique and kept
   clear of the imports, the vocabulary and the functions.
6. What it can't spell has no text (§10).

The printed form has no destructuring, no reassignment and no early `return`: a text written with
them prints back as the same unit, one `const` per binding. A match prints as a `switch` where the
reader takes that back as the same values (a route answering one as a `switch` of `return`s, one
bound by name as `let name` and a `switch` whose cases give it its value), else as `?:` and `??`; a
write or a call that waits for a value (`after`) goes in `if (x !== undefined) { … }`. What a
canvas edit does to such a text is F15.

Properties, tested: `compile(print(doc))` carries the same unit hashes as `doc`;
`print(compile(t))` is the canonical form up to the author's bindings; `print` is idempotent
through `compile`. A `concat` of consts stays a `concat` (a template literal lowers with an
`as_text` per part, so only a `concat` with one prints as a template), and a JSON `const` prints as
a literal only when the literal writes back to the same text, with keys sorted as the lowering
writes them.

## 12. Build order

Each step is one inch: its tests, a live check, a commit. Steps 1 to 8 took about two weeks; the
one that changed core is done, and none of them changed the host, the server or the document
format. Steps 1 to 8 built the first syntax, Holon's own (`.holon` files: headers, `route GET /p
(req) { … }` blocks, `respond`, `holon`, `fn`, `match`), and are told in its words; step 9 switched
the syntax to TypeScript's, keeping the lowering.

1. **Lexer and parser with spans** ✅ (2026-10-24, `holon-author/src/lang/{lex,ast,parse}.rs`):
   keywords, nouns, durations, interpolated strings (each `{…}` part parsed with the columns of
   where it sits), the statement forms, and the wiring form's statements into the same tree.
   Tests: every construct, every error with its column, the eleven samples in the natural form,
   and every sample as the wiring form prints it, read as the old parser reads it. Two details
   the parser settled: a newline continues a statement after an operator or a comma and inside
   parentheses, brackets and record literals, and `else` may start the next line; and a keyword
   followed by a dot is a plain name, so a wiring-form node named after a leaf (`await.out`)
   still wires.
2. **`coalesce` in core** ✅ (2026-10-24): the leaf, its catalog entry (70th), an explicit
   `eval_at` arm, tests at the leaf and inside a composite, and the heartbeat sample keeping its
   first beat's time through it. No change to the composite walk was needed.
3. **Lowering onto `FlowBuilder`** ✅ (2026-10-24, `lang/lower.rs`): resolution, calls with
   named inputs, the noun and statement sugar of §5.4, literals and interpolation through
   `as_text`, operators, `.name`, holons via `end_holon_exact`, lambdas as anonymous holons,
   routes with the implicit request wires, effects, the error catalogue of §9, spans into
   `extra.source`. Golden tests, both green: every sample as the wiring form prints it, and the
   eleven samples in the natural form, lower to the unit hash the sample's builder gives, through
   `flow_unit`. The natural golden texts spell `concat` where the builder does (interpolation adds
   an `as_text`), carry a proposed holon's port names in quotes, and bind one `now` where
   the builder shares one clock node, since all three are in the hash. Three things the lowering
   settled: a holon's input feeds exactly one inner port in core, so an input used twice passes
   through one shared `guard(true, input)`, placed on the second use; a port or binding may not
   take a leaf's name (`sum`, `out`), so `holon total(prices) -> amount`; and type annotations on
   ports are parsed and not yet checked (the wire-time check at freeze still applies).
4. **Printer** ✅ (2026-10-24, `lang/print.rs`), the output of `holon fmt` and `holon new`, and
   what `holon check` and `show` read through (the wiring-form printer stays for the editor's
   export until step 5). Tests: the round-trip properties of §11 over every sample from its
   builder and from its natural text, a canvas grouped by hand (core's proposed port names, a
   holon placed twice, a variadic leaf, a multi-output composite with an effect, a lookup), the
   wiring-form fallback for a request group that isn't a route, and the canonical text of two
   samples pinned. Two things it settled: `fmt` keeps the author's bindings rather than inlining
   every single-use value, and the lowering now refuses a route statement not wired to the
   request, which the printer's output first made visible.
5. **`holon` and the editor** ✅ (2026-10-24). `check`, `show` and `fmt` print a mistake as
   `file:line:col: message`, the line, and a caret under the span. The editor's export and import
   go through the language (`compile_holon` and `print_holon` in `holon-wasm`), so a `.holon`
   downloaded from the flows page is the expression form, and an imported text keeps its names
   through an export (`print_holon` takes the lowering's bindings). The Inspector shows, for the
   selected node in either mode, its line in the flow as text: the canvas printed through the
   language (`print_lines`, each top-level node to the line it is written on; an inline node to
   its consumer's statement, a route's request to the route header). The flows page offers each
   sample as `.holon`, written by the language.
6. **Samples as text** ✅ (2026-10-24). Each sample is a `.holon` file in
   `crates/holon-author/samples/`, written in the natural form and embedded with `include_str!`;
   its entry in `samples.rs` keeps what the flows page shows (title, description, what it shows,
   how to try it, secrets), and tests hold the two together: the text's headers match the entry,
   and each file is exactly what `holon fmt` writes, so the files are canonical (defaults such as
   `limit: 100` or `encoding: hex` are not written, and statements inside a holon follow the
   unit's own child order). The Rust builders are gone, and the samples' hashes are the texts'.
   `CLAUDE.md`'s rule now says a sample is written in the language, and the sample is the
   documentation of the feature. One consequence worth knowing: a holon input used more than once
   lowers through a shared pass-through (step 3), so `publish` in slugs has two leaves more than a
   hand-wired canvas would, and `title ?? ""` moved to the call site so the holon needs no inner
   binding. Two things the step needed: the layout of §8, since the builders had placed every
   node by hand and a compiled sample otherwise opened on a plain grid; and `holon new --sample`
   and the flows page's `.holon` download write the sample's file as it is, its names and all,
   rather than printing its document again.
7. **Agent surface** ✅ (2026-10-24, designed in `docs/L4s/agent-surface-L4.md`). `holon mcp`,
   a Model Context Protocol server on stdin and stdout, with nine tools that speak this form:
   `reference` (this language on one page, every leaf, the samples), `check`, `save`, `deploy`,
   `call`, `deployments`, `flows`, `runs` and `explain`. What is already on a server reads back
   as text: a saved flow as the text it was saved with, a deployment in full (what it may do,
   the secrets it reads, what it waits on a person for) with its text as deployed. A run made
   through `call` names who sent it. `explain` is §9's promise: the deployed flow printed through the
   language, with the agent's own binding names, and under each statement of the run's route the
   value it had, or the node a missing value first went missing at (`field "author" gave
   nothing`), read from the run's recorded timeline through the document's `trace`. The tools
   never approve: each version an agent deploys is kept as a proposal for a person to approve
   from the editor, with all it changes (a version that needs nothing more deploys from the agent
   at once only on a flow whose settings a person set so, where the host lets them).
   The server holds it to that too: `holon mcp` signs in as an agent, a principal of its own
   whose `agent` role proposes and calls and never approves, grants, starts, stops or deletes,
   shown by its own name (`ada-agent`, made for the OS user on a server they run). Its own token
   holds it only where it signs in with it: a shell running as the server's OS user signs in
   through the run file as that user, the admin, and the server says so at start (the manual's
   "An agent with a shell" says what keeps such an agent to its token). Tests: the tools against the in-process router (text to an explained failing run), the
   protocol on raw lines, a person's saved flow never replaced, and an end-to-end test where a
   person approves the agent's flow in the real editor and the agent calls and explains it.
   `holon mcp setup` (`docs/L4s/mcp-setup-L4.md`) adds it to a host's own settings file, for
   19 hosts and any other a person adds, changing only its entry (for Goose and JetBrains it
   says what to add); for a server elsewhere it
   keeps the agent token itself, so no host's file holds one.

8. **Editors** ✅ (2026-10-24, designed in `docs/L4s/language-server-L4.md`). `holon lsp`, a
   Language Server Protocol server on stdin and stdout, and `editors/vscode`, the VS Code
   extension that starts it. As the text is typed: §9's mistake where the compiler stopped, in
   `holon check`'s words, and a mistake about the whole flow at its `flow` header; on hover, what
   a word is (a keyword or noun in a line, a leaf by its signature from the reference, a holon of
   the text, a binding as the node it is, the flow's name as what `check` says of it); completion
   of what may be written there (the text's names, the nouns, the leaves called by name, the
   keywords, and after a `.` the members of what is before it); Format Document as `holon fmt`
   writes. What an editor asks is holon-author's (`editing.rs`), so the
   web editor can ask it through the bridge too; the protocol only frames messages and converts
   positions to UTF-16. Highlighting is a TextMate grammar. Tests: each answer on the samples,
   the protocol on framed messages, the grammar on every sample through VS Code's own TextMate
   engine, and an integration test in a real VS Code that sees a mistake, completes, fixes it,
   hovers and formats. Each release carries the extension as `holon-vscode.vsix`. The web editor
   has the same answers in a text pane beside the canvas (designed in
   `docs/L4s/text-pane-L4.md`): the last edit wins, what is typed drives the canvas once it
   compiles with the nodes it didn't touch kept in place, and a canvas change writes the text
   again. `fmt` keeps a text's comments.

9. **TypeScript's syntax** ✅ (2026-11-05 to 2026-11-06, designed in
   `docs/L4s/typescript-syntax-L4.md`, its slices 1 to 4). The text became a TypeScript module,
   `NAME.holon.ts`, and the lowering stayed: a reader (`lang/ts.rs`) parses it with oxc's
   TypeScript parser into the syntax tree a `.holon` text parsed to, so while the rest switched
   both forms lowered to the same units.
   - *Slice 1, the core* (2026-11-05): imports for the outside world, `flow(…)` for the headers,
     the four handlers and their options (`resumes`, `matching`, `log`), `const`, writes, `return`
     with `status(…)` and `respond(…)`, functions and arrows written in place, `js()` with its
     output names, the library's methods as leaves, and type annotations as port types. Nothing
     read a `.holon.ts` from the command line yet, so a parity test stood in for a live run: 16
     samples written in TypeScript deployed as the units their `.holon` forms did, by hash. The
     L4's fork 7 was decided the same day: a function returning an expression names its output
     `out`, shown on the canvas as its type.
   - *Slice 2, statements* (2026-11-05): `let` and `var` as a new name per assignment,
     destructuring, `if` and `switch` choosing names and writes as `if` and `match` did, `if (x !==
     undefined)` as `after`, early returns folded into one answer, changes in place, `await
     event(…)`, and the L4's refusals, each saying what to write.
   - *Slice 3, routes answer and actions wait* (2026-11-05, F14): the leaf `flow_start`, the start
     in both forms (`start(payment, x)` in `.holon`, the action called without `await` in
     TypeScript), a start of the flow's own action let through the rule against calling back, the
     start kept in the run's record and its token kept out of the starter's log, `await` refused in
     a route; approval and approved-payout split into a route and the action it starts, run live.
   - *Slice 4, the switch* (2026-11-05 to 2026-11-06): `holon fmt` as a source formatter
     (`lang/format.rs`, §7); a converter (`lang/to_ts.rs`) that wrote 54 of the 55 samples in
     TypeScript, 50 to the same unit and the four without handlers (drop-box, file-audit,
     heartbeat, rolling-log) each to one handler, and slugs by hand; all 55 samples `.holon.ts`,
     read so by `samples.rs`, the bridge, `editor/src/samples.test.ts`, the e2e tests and `holon
     new`, whose starter is TypeScript too. Heartbeat and rolling-log tick by an `every` handler,
     so `holon tick` runs heartbeat by hand where `holon trigger` did. The manual's flows are `ts`
     blocks checked as `.holon.ts`, its reference and tour rewritten; the test flows and the agent's guide are TypeScript. The slice's last part
     removes the `.holon` parser and grammar, and with them the wiring form and flows without
     handlers (§10); the printer writes TypeScript (§11). Then the server stopped running a unit
     without handlers: no interval setting, no `ingress` leaf, no `holon trigger`.
   - *Async functions, early from slice 7* (2026-11-07): a function or a top-level arrow may be
     `async` and await a request, as a handler does, and is the same unit as without (§5.8); a
     wait in one stays refused (`await event(…)`, another flow's action awaited), and a method
     given a function (`map`, `filter`…) takes no `async` one until `Promise.all`. stripe-to-slack
     groups its two halves as `fromStripe` and `async toSlack`, run live. The printer still writes
     a function's request without `await`, which compiles to the same unit.

   - *Slice 5, `try` and `throw`* (2026-11-08): `try { … } catch { … }` a choice on the try
     block's values having arrived, its writes and returns tied to that and the catch's to its
     negation, `finally` tied to neither; `throw new Error(m)` the `fail` leaf, nothing, its
     message the run log's (§6.5a). The intake sample, run live.
   - *After slice 5* (2026-11-08): a condition on a value that isn't a Boolean reads it as
     JavaScript does, through `is_truthy`, now JavaScript's `Boolean(x)` (§5.6); a `status(…)`
     alone answers it with an empty body, a 204 with none (reference.md's answers).
   - *Bytes* (2026-11-08, host-capabilities L4 §5.10): a value kind, `Uint8Array` to
     TypeScript; `folder.bytes(name)`, `.length` and `.slice` on bytes, and seven leaves. The
     file-checksums sample, run live.
   - *Decimals and CSV* (2026-11-08, host-capabilities L4 §5.1.1, slice 1.2a): seven decimal
     leaves over amounts written as text, `+` and `<` refused on their results; `csv_parse` and
     `csv_format`. The payout-totals sample, run live.
   - *Dates and business days* (2026-11-08, host-capabilities L4 §5.1.3, slice 1.2b): `date_part`
     and `date_text` at a fixed offset, `date_text`'s `date` format, `date_add` by days, months or
     years, and three business-day leaves over a weekend and holidays given as data. The
     due-dates sample, run live.
   - *Types in the lowering* (2026-11-08): `a[i]` with a number is a list's item (`get`), on a
     value of no known type too, as an entry's `e[0]`; a parameter written with its type
     (`xs: string[]`) makes `.length` known, in the function and in one written in it. The
     printer writes a call to a function of several outputs read whole as the call, so a map's
     function using values from around it may call one. payout-totals uses both, run live.
   - *XML* (2026-11-08, host-capabilities L4 §5.1.5, slice 1.2c): an element as JsonML's list,
     `xml_parse` without a DTD and `xml_format`, compact or indented, and `xml_find`, `xml_text`
     and `xml_attribute` along paths. The payment-batch sample, run live.
   - *Zip and gzip* (2026-11-08, host-capabilities L4 §5.1.7, slice 1.2d): `zip`, `unzip`,
     `gzip` and `gunzip` on a pinned deflate, bounded at 64 MiB and 10,000 files, a name outside
     its folder refused; a folder's file written as bytes. A key a function returns named like a
     binding of its body no longer hides that binding from the other keys (`{ total: total * 2,
     again: total }`, `{ again: total, total }`). The statement-archive sample, run live.
   - *JWT* (2026-11-08, host-capabilities L4 §5.1.9, slice 1.2e): `jwt_verify`, the key deciding
     the algorithm (HS, RS, PS, ES256, EdDSA; PEM, JWK, a JWKS by `kid`), `exp` required and
     checked at `now`, and `jwt_decode`. The jwt-api sample, run live.
   - *OpenPGP* (2026-11-08, host-capabilities L4 §5.1.11, slice 1.2f): `pgp_encrypt`,
     `pgp_verify` and `pgp_key` for version 4 RSA and Curve25519 keys, written by hand over
     RustCrypto's primitives. A run's randomness is 32 recorded bytes, `random` read from them and
     `random_bytes` them, so an encrypted message replays byte for byte. The pgp-outbox sample,
     run live against GnuPG.
   - *A call under a condition* (2026-11-09): a call bound on a statement in an `if`, or after a
     `return` that may have answered, is tied to the conditions it runs under whether or not
     something reads its answer. One that was read had been tied to its handler alone, since calls
     became made where their statement is, and so was made whatever the condition: moving
     approved-payout onto `approval`, a declined payout was still sent.

   Next are the L4's slices 6 to 11: computing loops, as folds over a bounded range; requests and calls that wait (`await` with
   JavaScript's order and required, `Promise.all`, a call that parks its caller, a request recorded
   before it is sent); waits a route's caller outlasts; waiting loops; failures with a reason
   (`catch (e)`); and the language server and both editors over the type package `holon.d.ts`,
   which `holon new` and `holon types` write beside a flow (2026-11-07, ahead of slices 5 to 10).

Dependencies: 3 needs 1 and 2; 4 needs 3 (the golden test is what makes the printer checkable);
5 and 6 need 4; 7 and 8 need 5; 9 needs 3 (its lowering is 3's) and 6 (the samples it converted).

## 13. Open forks

Decided provisionally above; listed here so they are revisited on evidence, not forgotten.
Decided ones are kept, with the decision, for a reader who wonders why. F1 (bare words as param
values), F2 (positional params for zero-input leaves) and F9 (`respond` with a bare number) are
gone: TypeScript's syntax settled them (a text is quoted, the outside world is imported, a status
is `status(204)`).

- **F3. String interpolation.** *Decided (2026-10-24), and kept by the switch:* a template literal,
  `` `Hello, ${name}` ``, lowers to one `concat` over its pieces, each `${…}` part wrapped in
  `as_text`, the leaf added for this. `+` stayed numeric, refused beside a text, until
  *2026-11-07:* `add` takes any values and joins texts as JavaScript's `+` does, so `+` beside a
  text is read (js-library-races/texts.md).
- **F4. Top-level bindings beyond literals.** The restriction exists because handlers must be
  separate groups. An alternative is duplicating the whole subexpression per handler, which keeps
  them separate at the cost of hidden node copies. Refused for now: the error message points at
  functions, which is the honest fix.
- **F5. A choice is a fallback.** *Decided (2026-10-24, for the first syntax's choice; `?:`
  since the switch):* `c ? a : undefined` is the guard, and `c ? a : b` is the same guard with a
  `coalesce` fallback, so a choice has one meaning, fallback, which differs from JavaScript's where `a` has no
  value (§6.4), and `select` is a plain call for the strict choice. The `coalesce` leaf it needs is
  built (§5.6). *Reversed (2026-11-07):* `c ? a : b` is a guard on each side, `guard(c, a) ??
  guard(!(c ?? false), b)`, so a chosen `a` that is absent makes it absent, as JavaScript gives
  `undefined`; the fallback is written `(c ? a : undefined) ?? b`. The fall-through had made the
  natural text composites wrong (js-library-races/texts.md).
- **F6. Named inputs.** *Decided (2026-10-24):* a named argument is an input when the unit has that
  port, else a param. Since the switch the names are a last record, `{ headers: h, limit: 50 }`,
  read so when the unit takes each of its keys; otherwise the record is a value, passed in order.
  The one clash, `default`, is never written.
- **F7. Where the layout of a text-authored flow lives.** *Decided (2026-10-24):* in the editor's
  saved flow only, for now. Structure is identity and shape is only visual, so a `.holon.ts` file
  carries no positions: outside the editor it is laid out by the builder on import, and inside it
  the saved flow keeps each node's position by its name in the text, so a text edit or a canvas
  edit leaves the arrangement where it was (`docs/L4s/text-pane-L4.md`). An author who exports and
  imports again gets a fresh layout. A sidecar file (names to positions) is the next step if
  anyone asks; positions in the text are refused.
- **F8. Arrows with captures, by lifting.** *Built (2026-10-25):* `map` and `fold` pass the values
  given after the list to their function, after the item, and an arrow's captures are lifted to
  those inputs (§5.9). The `quote` sample shows it. The first syntax could also pass those values
  explicitly; TypeScript's form for that comes in a later slice.
- **F10. Effects inside functions.** Writes inside a function leave it as named outputs: a
  collection's write bound in the method form and returned, a state write as the output `write`.
  Alternative: names derived from their keys (`put_posts`, `write_last_post`). Decide when the
  first function with several writes exists.
- **F11. A choice by value, `switch`.** A record used as a table is spoiled by one absent entry,
  and a chain of `?:` fell through when the chosen arm failed (until F5's reversal). A `switch`
  chooses one case by the subject, so cases not chosen don't matter and a chosen case's failure is
  the result's. It lowers to `equals`, `guard` and `coalesce`, with the `default` guarded by "no
  case matched". Decided and built as `match` (§6.5), and written as `switch` since the switch,
  fall-through refused; the `calc` sample shows it. `docs/L4s/match-L4.md`.
- **F12. Lazy choices.** Every node was evaluated, so a request inside a branch not taken was sent
  anyway, and an `await` there parked the run. Decided and built: `guard` and `coalesce` evaluate
  only the inputs they need, with "not yet answered" kept apart from absent so a choice waits
  instead of deciding early (§6.4). No value changes, only what the host is asked. `select` stays
  strict: an absent side makes it absent, so it needs both. The `cache-aside` sample shows it.
  `docs/L4s/lazy-choices-L4.md`.
- **F13. Calls are effects.** A request nobody read was refused as a statement and dropped from its
  handler's effects, so a route or clock of requests alone did nothing and the same request twice
  was refused as a value computed twice; a route of `flow_call`s alone answered with the call's
  answer. Decided and built: a call is an effect, kept by its handler whether or not its answer is
  read, and its answer is never its handler's (§5.4, §5.10). The `fan-out` sample shows it. And a
  call bound on a statement was made only when something needed its answer, so whether a charge
  went out could be decided by a reader lines away. Decided and built: a call is made where it is
  written, when the run reaches its statement or when the branch it is written in is taken (§6.4);
  the `idempotent` sample's charge says its own condition. And in a function, a call bound on a
  statement was still made only when the function's answer was needed. Decided and built
  (2026-11-11): its answer leaves the function's boundary by an output of its own, `called`, which
  the handler keeps and the printer doesn't write back (§5.8, §6.4).
- **F14. Routes answer, actions wait.** A route answered first and waited after, so one handler was
  two in disguise: a request answered with a link, and a run that went on for days. Decided and
  built: a route answers and is done, and what waits is an action it starts by calling it without
  `await`, `payment(x)`, answered with the started run's tokens once it waits (§5.4). `await
  event(…)` and `resume_token` in a route are refused, saying so. The `approval` and
  `approved-payout` samples show it. Left open: a resume that finds its run by a key the route
  chose, which a payment provider's webhook needs. `docs/L4s/typescript-syntax-L4.md` §9.
- **F15. `fmt` and the canvas** (the L4's fork 13). `fmt` formats the source as written (§7); the
  printer writes its own form (§11). Open: what a canvas edit does to a text written in forms the
  printer doesn't write (reassignment, destructuring, an early `return`): either the canvas edits
  the source through the spans the reader keeps (`docs/L4s/text-graph-link-L4.md`), or editing
  such a handler on the canvas converts it to the printed form, said before it does.
- **F16. Types Holon doesn't have** (the L4's fork 19). An object type's fields (`{ price: number
  }`): Holon's `Record` has no field types, so they are either checked by core, which is new, or
  refused. A union of different shapes as `Sum<…>`. Type parameters, which a port of one type can't
  carry. Until decided, an object type checks as `Record`, and the other two are refused.

## 14. What this document does not decide

The MCP server and its tools (decided in `docs/L4s/agent-surface-L4.md`), the export and verifier
for run logs, and the marketplace's `use`. Each depends on this language existing and none changes
it. The sandboxed WebAssembly module is decided and built (`docs/L4s/wasm-module-L4.md`); the
language's spelling for one is the `js()` function of §5.8a, and a form placing a module by hash
waits for a second module. The TypeScript statements still to come (loops, requests and calls
that wait) and the type package are decided in
`docs/L4s/typescript-syntax-L4.md`, and arrive here as they are built.
