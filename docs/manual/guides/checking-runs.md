# Checking runs

Every run of a deployment is kept in its run log, with everything it read from outside and
everything it did. This guide shows how to export a deployment's runs and check them on another
machine, and how a witness makes the log tamper-evident. [Concepts](../concepts.md#the-run-record)
explains why this works.

## What a run didn't make

A run makes its writes, sends, log lines and calls, and starts actions, from values. When one of
those values doesn't arrive, the effect isn't made, and the run can still answer as if nothing had
happened. Its line in the log names each effect it held and didn't make, and where the absence
began. `holon runs <slug> --run N` shows that under the line that would have made the effect, or,
in a handler that catches a failure, under the handler's first line. Here is a run of the sample
**loyalty** (`holon new --sample loyalty`), whose purchases always answer "recorded": for a member
nobody added, the sum of nothing and the points fails, its `catch` takes the failure, and the
points write isn't made:

```
17  route.post("/purchases", (req) => {
      ⇒ { body: "recorded", status: 200 }
      ⇒ not made: collection_get "members" found nothing at members[bob]
      ⇒ add gave nothing: TypeError: cannot add nothing and a number
18    const member = members[req.json?.member]
```

What it says, and when:

| Said | When |
|---|---|
| `collection_get "members" found nothing at members[bob]` | a read found nothing: an item, a row, a file, a state key; for a collection, with the key it asked |
| `field "amount" gave nothing: what it read lacked it` | a value lacked a field or an item: a request sent without it |
| `earned failed: an amount is more than 0` | a step failed: a function that threw, with the throw's message; a js body's exception, at the body's line; an engine out of fuel; a read of a part of nothing (`req.json.amount` where the body isn't JSON: `cannot read "amount" of nothing`), or a method called on nothing (`req.json.name.trim()` without a name: `cannot read "trim" of nothing`) |
| `withheld: where it stopped may be computed from a secret` | where it began may be computed from a secret, so the note reads the same whichever way the secret went |
| `refused: not granted` | it was made, and the host refused it, by the rule named |

Where the absence began inside a `map` or a fold, whose items the record doesn't keep one by one,
the note adds "as far as the record sees".

An effect the flow itself chose to leave out isn't named. That covers an `if` not taken, an early
`return`, the side of `??` not needed, a throw its own `catch` took, and a write tied to a value the
flow tested (`if (x !== undefined)`). **loyalty**'s `earned` throws on an amount of 0, its `catch`
takes the throw, and the points write is named "not made: earned failed: an amount is more than
0". A run that failed, or waits, names none: its failure, or its wait, is what it says. A throw
nothing catches, in the handler or in a function it calls, fails the run, as an uncaught throw ends
a JavaScript handler (a route answers 500), and so does any step that fails outside a `try`. The editor's
view mode shows the same notes, in the same words
([View mode](editor.md#view-mode-replaying-runs)).

`holon verify` works these notes out again from what each run ran and read: a note dropped,
added or changed makes the run differ. Four of the rules a refusal names it can work out again:
"it holds a value its flow never keeps", "it holds a secret's value", "it holds what is computed
from a secret" and "it holds what was read from a reply that sent a secret back". The three that
turn on what the deployment was granted ("not granted", "a recipient its grant doesn't name", "a
copy from a folder it doesn't read") it can't. An export holds the runs and the units they ran,
not the grants, so such a refusal is the server's word.

## The chain

Each entry of the log includes the hash of the entry before it; the newest entry's hash is the
log's **head**. Change, remove or insert a run afterwards, and the hashes no longer line up.

The editor checks the chain as it shows the log. In view mode, above the run list:

- **chain unbroken**, or **✗ chain breaks at run N: changed outside holon**;
- **head** and its first twelve hex digits, with **copy**.

A deployment keeps its newest 500 runs by default (`holon serve --keep-runs N`). Older ones are
trimmed, and the chain is checked from the oldest kept run. How many, and for how long, is a
deploy setting of its own: in the editor's Settings, **runs the log keeps** and **days the log keeps runs**, or
the `keep` of the flow's `deployment` block, which they follow (`keep 5 runs for 1d`, `keep 500 runs`, `keep runs for
30d`). Fewer than the host's default is the author's to choose; more asks for approval, as it is
the host's disk (the sample **rolling-log** keeps 5, a day at most). The states a trimmed run
left stay in the content store until a sweep removes the ones nothing kept names any more: the
server's own, every ten minutes, an hour after they were put, or an admin's `holon store sweep`
(`--dry-run` first) at any time.

What was done to the deployment (its [events](deploying.md#the-timeline): deploys, restores, grant
changes, secrets, bindings, pausing and running) is a chain of its own, kept for good, so it is
checked from the first event.

## Exporting

From the editor: **export runs** above the run list saves `<slug>-runs.json`.

From the command line, on the machine where the server runs:

```sh
holon export notes-api
```

```
wrote /home/you/notes-api-runs.json: 42 runs of "notes-api" and its 3 events, head 3f9c2a7be01d
```

The file holds the run log and the events exactly as written and every unit the runs ran on, so
it needs nothing else to be checked. Options:

| Option | |
|---|---|
| `--to FOLDER` | where to write it (default: here) |
| `--as NAME` | its name (default `<slug>-runs.json`) |
| `-o PATH` | the whole path, in place of `--to` and `--as` |
| `--server PORT\|URL` | which server: with several running here, a port; a server elsewhere, its URL, with an API token in `HOLON_TOKEN` |
| `--max-files-bytes N` | ship at most `N` (`64K`, `10M`, `2G`) of the file texts runs read, the oldest runs' first |
| `--without-files` | ship none of them |
| `--run N` | run N alone, to `<slug>-run-N.json` |

**One run** (`--run N`, or **Check offline…** on a run's page): its line exactly as written, which
names the hash of the line before it, and the units and files it ran and read. `holon verify` runs
it again to its entry and checks its hash, and says the hash of the line before it, which only the
log has. Whether that line is the one a witness holds a head after takes the whole export.

## Verifying

On any machine with `holon`, with no server and no network:

```sh
holon verify notes-api-runs.json
```

```
notes-api: 42 runs, runs 1 to 42
  chain: unbroken
  head: 3f9c2a7be01d is the fingerprint of the newest run's record, as the export says
  events: 3, chain unbroken from the first event
  held by the chain alone, not by running each run again (a witnessed head holds them too: give one with --head): of each run, which Holon wrote its record, when it began, how long it took, when each step began, when each step ended, which run session it ran in (a deployment begins one each time it is started or restored), which load of the state it committed to, its commit's number, how many times the server tried it again before its commit landed (its tries), which keys it claimed before calling out, how long each waited and was held, and whether another run overtook it, how long each part of saving what it changed took, who called it (the server's account of its caller), the grant it ran under (by its fingerprint), when each call began, when each call ended, the rest of each fingerprint of a value computed from a secret, past what its stand-in shows (only the secret makes the value again), the commitments to its secrets (only a secret and its salt make one again)
  42 runs, run again, did what their records say, 3 of them using what the record kept for a step, not computed again (named below)
  runs 4, 17 and 30 were checked using what the record kept for 3 steps fed a secret, a token or another value the record does not hold (not computed again):
    hmac_sha256 fed version 3 of the secret "stripe_key" (fingerprint #a1b2c3d4): 3 steps in runs 4, 17 and 30, taken as recorded
  40 runs (2, 3, 4, 5, 6, 7, 8, 9, 10, 11, …) called out: the answer each call got is taken as recorded, held by the chain alone (and a witnessed head)
  runs 9 and 31 were checked using each run's id in its record, not made again from what started the run: that held a value found only as the run went, which the record does not hold (a resume token, a guarded value a call answered or a row held, or a text computed from a secret, a piece of one a host sent back among them)
  secrets: 38 outbound requests carried a secret, each to a host the version's approval shows that secret going to
  tokens: 12 outbound requests carried what a call answered to a secret, each to a host the version's approval shows what is answered to that secret going to
  state: run 1 began from nothing, as a deployment's first run does; 41 runs began from the state the run before them left, and 42 left what their writes make of the state they began with
ok
  (40 runs (2, 3, 4, 5, 6, 7, 8, 9, 10, 11, …) called out: the answers the calls got are the record's say-so, held by the chain)
```

`verify` checks that:

1. the chain is unbroken, the head is the newest run's, and no run is missing. A run whose line
   the server couldn't write (a full disk) isn't a break: the line after it says so, and the
   report lists it, `run 17 is not in the export: the server could not write its record, and the
   record after it says so`. The server numbers runs one after another, so runs missing that no
   line says were lost were removed, and the lines after them chained again: `runs 5 to 7 MISSING`.
   Runs an admin gave up removing the deployment, because part of its log couldn't be read
   ([`holon remove --give-up`](../reference/cli.md#holon-run-pause-stop-remove)), aren't missing:
   the records the server sealed name them, and `verify` says them `GIVEN UP`, by whom and when,
   where the chain breaks for them and nowhere else, and doesn't check them (exit 3). Only the
   sealed records are taken at their word: a plain copy naming runs given up is checked as if it
   named none. The
   deployment's events are checked the same way: an event the server couldn't write is said
   lost by the next (`event 3 is not in the export`), and one missing that none says was lost was
   removed. A run whose line couldn't be written sends nothing: no pack, queue message or mail
   of it goes out, so what its subscribers and queues got is what the log holds;
2. every line is one the server writes: a kind of run there is, with that kind's fields (a
   request's method, URL and status; what was delivered only on a resumed part's), each value one
   a run holds, each commit numbered once, and a numbered commit naming the state it left. One
   that isn't says why: `run 7 ISN'T A LINE THE SERVER WRITES: …`;
3. every unit in the export is what its hash says;
4. every run, run again from its log entry through the same core, produced what the log says:
   the same outputs, effects and status, the same answer (its body, as the line keeps it), the
   same steps in the same rounds (its timeline: what each step gave, or why it gave nothing), and
   the same points it waits at. Outbound calls are answered from the log, so nothing is sent:
   what each was answered is the log's say-so, which no run again makes, held by the chain alone
   (and a witnessed head), and the report says so of the runs that called out, `ok` or not.
   Reads are answered from the log too, and each read the log records is one the run makes
   again: the server records a read once, however often a run asks it, so one put in twice, one
   no step asks for, or one a step asks for that the log leaves out (one that found nothing
   too), differs. A whole file it read is the file its line names, by its hash
   and size, whether the line keeps its text or the export does. A
   run that failed is run again too: what it computed is checked, what its writes made of its
   state, and its status, unless that is its failure's. What a resumed run was delivered is held
   to what it waited for: an approval's decisions, taken in the order they came, are ones its
   steps take, each on a step there is and open as it came, by someone who decided no other step
   of it, of the step's kind and role, and whoever started the run only on a step that takes them;
5. each run's state follows from the one before: it began from the state the run before it left,
   and left what its writes make of the state it began with (see
   [The state, run to run](#the-state-run-to-run));
6. every outbound request that carried a secret (the log marks where it stood:
   `‹secret:stripe_key v3 #…›`) went to a host the flow's unit sends that secret to: what its
   approval showed ("read the secret "stripe_key", and send it to https://api.stripe.com"). A
   request the host refused before it left went nowhere. So did every request that carried a
   token a call answered to one (`‹token:answer access_token #…›`): to a host the approval shows
   what is answered to that secret going to ("…; what is answered to it goes to
   https://api.example.com").

It exits 0 when everything checks, every run was run again and every run's state checked, and 1
when anything doesn't
check, with what failed:

```
  chain: BROKEN at run 17: its record does not name the fingerprint of the one before it, so records were changed, removed or inserted outside Holon
  run 23 DIFFERS: …
  run 26 SENT the secret "stripe_key" to hooks.example.com, where the version's approval does not show it going
  run 27 SENT a token (answer access_token) to hooks.example.com, where the version's approval does not show what is answered to its secret going
  run 30's state DOESN'T FOLLOW: the state its record says it began with is not the one the run before it (run 29) left, nor one a run beside it left
FAILED
```

When nothing fails but some runs couldn't be run again (see below), or a run's state couldn't be
checked ([The state, run to run](#the-state-run-to-run)), it exits 3: nothing in the export was
found changed, and not all of it was checked, so a script reading the exit code doesn't take it
as checked. The report says which runs, and why:

```
  Failed to check: run 12 read inbox/sales.csv, whose text the export does not hold, because its folder keeps only fingerprints (--keep hash), the server no longer keeps the text, or the export left it out: give it with --files
INCOMPLETE: nothing here fails, but some of it Holon failed to check (said above)
```

### Records from another Holon

Each line names the shape it is written in and the Holon that wrote it (`"format": 1, "holon":
"0.1.0-rc.42"`). `holon verify` runs again only the runs whose lines are in the shape it writes.
Of any other it checks the chain around it, says which Holon wrote it, and leaves the run to that
one:

```
  Failed to check: runs 41 and 42 were recorded by Holon 0.2.0 (record format 2); this Holon checks format 1; check the export with Holon 0.2.0
INCOMPLETE: nothing here fails, but some of it Holon failed to check (said above)
```

A line written before lines named their shape says so: `Failed to check: run 7 was recorded by a
Holon from before records named their format; this Holon checks format 1; check the export with
that Holon`. The run after such lines isn't checked where it began (`Failed to check where run 8
began: a run before it in the export is in a record format this Holon does not check, and may have
left the state it began with`): the state it began from is theirs to say. Either way it
exits 3, never 1: nothing was found changed, and not all of it was checked. A line's format is its
own say-so, as the fields below are: changed, and the lines after it chained again, the run reads
as another Holon's; with a witnessed head it fails. So is the Holon it names: only a version
(`0.2.0`, `0.1.0-rc.42`) is printed as one, and any other text reads as `a Holon the record does
not name`. Whatever the report quotes from an export (a file's name, a route, a host, an error) it
writes with the characters that would move, recolour or turn around what a terminal shows as
their escapes (`\n`, `\u{1b}`), so no line of the report is one the export wrote.

### What only the chain holds

What `holon verify` checks without a witness is everything a run makes: run again, it computes
what it did, answered, waited for and left, and every line must be one the server writes. What
only a witness holds is the rest of a line, the server's account of when, where and for whom it
ran, which no run again can make. Someone who holds the server's data can change those fields and
chain the lines after them again: without a witnessed head that passes, and with one it fails
([Witnesses](#witnesses)). Without `--head`, the report says so (`held by the chain alone, …`).

| Field | What it is | Why running the run again can't make it | What holds it |
|---|---|---|---|
| `holon` | which Holon wrote the line, by its version | the server writes its own: nothing in a run makes it | the chain, and so a witness |
| `at_ms`, `duration_ms` | when the run began, and how long it took | the clock is the server's, read as it ran | the chain, and so a witness |
| the timeline's `start_us`, `end_us` | when each step began and ended | the same: a step's time is the server's | the chain, and so a witness |
| each call's `start_us`, `end_us` | when each outbound call began and ended | the same | the chain, and so a witness |
| what each call was answered | the status, headers and body a host gave a call, as the log keeps them | run again, a call is answered from the log and nothing is sent: what the host said is the log's account of it | the chain, and so a witness; the report names the runs that called out |
| `derived`, past each mark | the rest of each fingerprint of a value computed from a secret | only the secret makes the value again; `verify` holds each mark to the start of a hash the entry lists | the chain, and so a witness |
| `committed` | the commitments to the secrets the run was given | only a secret and its salt make one again; `verify` holds one value to one commitment across the export | the chain, and so a witness |
| `session` | the run session it ran in | the deployment's own count of each time it was started or restored, which no run sees | the chain, and so a witness |
| `commit`'s `cell` and `n` | which load of the state it committed to, and its commit's number | they number commits as they landed beside other runs; they say which run's state it began after, so changed, `verify` may check less of its state, and says which runs it didn't | the chain, and so a witness |
| `retries` | how many times the server tried it again before its commit landed | a try that was overtaken leaves nothing but the answers it got, which the last try is given | the chain, and so a witness |
| `claims` | which keys it claimed before calling out, how long each waited and was held, and whether another run overtook it | they are what other runs did beside it, which no run again has | the chain, and so a witness |
| `saving` | how long each part of saving what it changed took | the clock is the server's, read as it saved | the chain, and so a witness |
| `by` | who called it | the caller is the server's account: nothing in a run makes it | the chain, and so a witness; an approval's decisions are held to it (below) |
| `grant` | the grant it ran under, by its fingerprint | the export holds the units the runs ran, not the grants | the chain, and so a witness |

`by` is only the server's account of its caller: nothing in the run makes it, and nothing in an
export can check who sent a request. An approval's decisions are held to it, as their run's
starter (whoever started a run decides only a step that takes them), but that it was they who
started it is the server's word. So is who each person deciding is, and whether the role binding
each decision names let them; and so are the host's own settings for approvals (whoever deployed
the version kept out, no agents, no step for whoever started the run), which no log holds.

### The state, run to run

Each run's log entry holds the state it began with, whole, and names the state it left by its
hash (a snapshot, the one `holon restore --to-run` puts back). `verify` makes each state's hash
again from the entries, and checks that a run began from the state the run before it left, and
that what its writes make of the state it began with is the state it left. So a state can't be
changed between runs, or a run's writes dropped, without the report saying where, even in a log
chained again after the change.

The log's first run began from nothing: an empty state, after no commit. In an export from the
log's first line, that is checked: it says `run 1 began from nothing, as a deployment's first run
does`.

What it doesn't check, it says, by why, and the export is then INCOMPLETE (exit 3), as one with a
run not run again is:

- a run with no run before it here, in an export that begins after the log's first run (a log
  trimmed to its newest runs, one run's export): what it began from, the runs before it would
  check. In a trimmed log, so are those that ran beside it and began after a commit older than
  every one here, whose run's line is gone. Export from the first run to have it checked;
- in an export from the log's first line, a run with no run before it whose line says it began
  from a state, or after a commit, as no log's first run does;
- a run after a deploy, a stop, or a restore of a version's state, which put a state in place
  (the events say which). After a restore of a run's state, the next run is checked: it began
  from the state that run left;
- a run whose state holds a secret's or a token's placeholder, whose hash would be the
  placeholder's;
- a run after one whose line the server couldn't write, which may have begun from the state that
  run left;
- the first run after the server started again from a crash or a power loss, with a state the
  last run here didn't leave: a run the crash cut off between its commit and its line may have
  left it. The deployment's events say so, naming the state the server loaded, and only a run
  that began from that state is taken so. After a stop (ctrl+c, SIGTERM) nothing is cut off,
  and a state the last run didn't leave is a break: it was changed while the server was stopped;
- a run after one that named no state it left: its version held none, or its state, unchanged,
  couldn't be kept.

A collection is compared by its root, not its items: a run that wrote one is checked in the state
a later run began from, its other cells as it left them. Runs of one deployment run side by side,
each committing only if what it could read is as it found it: a run that ran beside another may
have begun from a state an earlier run left, or the other began with, and only the cells it wrote
are checked in what it left. The report counts those.

A run's line is numbered once it has committed, so two runs that commit close together can be
numbered the other way round. Each entry also says which commit to the state its run began after,
and its own (`commit`): the run before a run is the one whose commit it began after, wherever its
line is. It began from the state that run left and from no other, unless a deploy, a restore or a
stop put one in place between them (the events say which), however close their times: a line's
times are its say-so. A run no other commit landed beside is checked whole. A log written before
entries said so is taken by each line's place and times.

A node fed a secret, a resume token or a tainted value (a caller's API key:
[tainted keys](../language/reference.md#imports-and-settings)) gets a placeholder where the value
was: the log never holds it. A node that only moves the value (into a text, a record, a list) is
computed with the placeholder, and so is a `secure_equals` of it, since a caller's token is the
secret exactly when the log shows it as the secret's mark; what the log recorded for such a node
is held to what it gives, and a record that says other differs. A value a flow never keeps is a
placeholder too, `‹never_keep:cvc›` where it stood: as a tainted value's, it tells no value from
another, so a node that only moves it is computed with it and one that compares it is taken from
the log (the report names it as fed "the request's cvc, which its flow never keeps"); a write that
held it was refused when the run ran, and is refused again when the run is checked. A value read
out of its key into a value of its own (`const c = req.json.cvc`) is the exception: the run's
record then has the value as it is wherever it stands outside its key, and `holon verify` reads
that run as DIFFERS, though nothing in its record was changed: it runs the run again with the mark
where the request held the value, so the step that read it out gives the mark where the record has
the value. Only a value shorter than six characters does this; a longer one is marked by its text
wherever it stands. A node that computes with what the value holds (a signature, a hash, an
encoding) can't be computed again, nor can a check of a token that isn't the secret, of which the
log keeps only that it came. What the log kept for that
node stands in, as in the editor's replay, and the rest of the run is checked against it: the
answer built from a signature, the effects, the status. The report says which runs were checked
that way, and names each such step: its leaf, the secret or token it was fed (a secret by its
name, version and fingerprint, as the run's entry has them), how many nodes and in which runs,
`hmac_sha256 fed version 3 of the secret "stripe_key" (fingerprint #a1b2c3d4): 3 steps in runs 4,
17 and 30, taken as recorded`.
What is taken from the log is still held to itself: a leaf gives the same for the same inputs,
so two runs that record other for one leaf fed the same message under the same secret can't both
be the leaf's, and the later one differs (`its record and run 4's record give different values for
a hmac_sha256 step fed the same inputs`); and a recorded signature that isn't 32 bytes is no
HMAC's, whatever the secret (`its record says a step gave a kind of value that step can never give`).
The line that counts the runs that matched says how many matched given such a step. What such a
node produced is taken from the log, not checked: a run whose signature check the log says passed
is checked as if it had, and the named line is where the report says so.

A run's id is made from what it received, as its record keeps it: a secret a caller sent, a
tainted key's value (a credential header's among them) and a value its flow never keeps are
hashed as their marks, so the id beside the nonce in the record says nothing a guess at them could
check, and `verify` makes it again from the record. When what it received held something the
server finds only as the run goes (a resume link's token in its path, a tainted value it met
first in a call's answer or a database row, such as an email it looked up as `?q=`, or a piece of
its secret that a service it called sent back, which the caller sent too), the id hashed
it as it was, and can't be made again: the log keeps the run id it has, and the report lists
those runs. That is taken from the log too, but nothing is lost: the id binds nothing a forger
couldn't compute, and the chain and the head are what catch an entry that was changed.

That case is also the limit of the first: there the id still hashes the value as it was, so a
guess at it can be checked against the id and the nonce beside it. The record marks the email in
`?q=` once the run's call answers it under `email`; the id was made before the run knew that.
A value under its own key (a tainted field, a credential header, a key never kept) and a secret
are always hashed as their marks. A secret added while a run goes is the other case the start
can't know: the run's record marks it, but its id hashed it as it was, so that run reads "the
run's id in its record is not the one made from what started it".

A record made before run ids hashed what the record keeps, of a run whose request carried a
credential header or a guarded key's value under its key, now reads "the run's id in its record
is not the one made from what started it": its id hashed that value as it was. `verify` can't
tell such a record from one whose id was forged and the chain made again, so it doesn't take that
id as given. A run with no mark in what started it hashed the same either way, and still checks.

Only placeholders the server wrote are taken that way. A caller who sends text that looks like
one (`‹token:paid›` in a body) gets it logged escaped (`‹‹token:paid›`, with `"escaped": true` on
the entry), and `verify` reads it back as the text it was and computes with it like any other:
the run id and every node are checked. A channel's subscribers get it as it was sent. Entries
logged before this was escaped read every look-alike as a placeholder, as they did then.

The log keeps such a node's outputs only when they can't give the secret away. A one-way leaf
(`sha256`, `hmac_sha256`, `secure_equals`) fed the secret whole gives nothing of it away, as it
is or spelled another way (a key kept as base64 and signed with as bytes); fed a part of it, what
it gives says the part, and is computed from the secret like any other value below. A hash or a
signature kept in the log is still something made with the secret: where the flow sends one, or
which route answers with one, is in its approval ("…; a hash or signature made with it goes to
its callers"). A value that holds the secret as it is gets the placeholder. A value computed from the secret (base64 of it for a Basic
auth header, a trimmed or encoded copy) no longer holds it literally, so the log gives it a mark
of its own, as it does a secret: `‹derived #7c1e9a02›`, written wherever the run had the value
(the step that made it, a header it was sent in, what the far side echoed back, the answer). The
run's entry lists each such value by a whole hash (`derived`), of which the mark is the first
eight digits: an HMAC keyed by the salts of the secrets the run was given and bound to the run's
id. One value has one mark throughout a run and another in the next run; without the secrets'
salts the hash says nothing of the value. `verify` takes the step that made the value as
recorded and names it (`base64 fed version 1 of the secret "api_password" (fingerprint #…)`),
computes every later step that only moves the value on its mark, and compares what the run sent
and answered, marks and all. It also checks that every such mark in a line is the start of a hash
the entry lists.

A mark stands for a text of 6 characters or more. A true or false computed from a secret
(`key.startsWith(p)`, `key === v`), a number (`key.length`), bytes, a list, a field of a JSON
secret, a shorter text, and what a secret chose (`rec[key]`, `key ? a : b`) can't be marked, and
nor can what is computed inside a function applied to each item, inside a module, or deeper than
the log records a run's steps. For a run with any of those the log keeps no outputs for the
nodes that may compute from a secret; an outbound request built from one is logged with those
parts reading `‹withheld: computed from a secret›`, and so are the run's own outputs, its
response body and any other effect built from one. `verify` doesn't run such a run again, and
says which step and which secret: "`text_contains` computed a true or false from the secret
api_password: only a text of 6 characters or more, in a step the log keeps, is carried through a
replay". To keep a run checked, keep facts like that out of the secret (a setting of its own
beside it), and compare a secret whole with `secure_equals`.

A step that gives a secret, or a value computed from one, is kept when it fits what the log keeps
of a step (16 KiB) as the record writes it, each such value as its mark: whether it is kept says
nothing of how long the secret is. One larger than that even so makes a run like that too, the
same for any secret, and so does one that carries a file the log keeps by its hash (past 4 KiB):
the log doesn't keep the file twice. A step that only moves such a value (into a record, a list,
a longer text, or JSON) is the exception: `verify` builds it again on the marks, so leaving it out
costs nothing. Each entry says whether its record withholds (`withheld`), and `verify` holds the
line to that both ways: one that says it marked every such value fails where a step `verify`
can't build again on the marks (one that computes with a secret, or with a value computed from
one) has no outputs, where a step that only moves one has none though it fits, or where it
commits to no secret (without a commitment's salt there is no key to mark one with); one that
says it withholds fails where it keeps a step that may compute from a secret, where the run had
none, or where nothing in it made its record withhold (no step computed from a secret, and each
that `verify` can't build again kept).

A run's steps show which way a choice went, a choice by a secret included:
`key.startsWith("live_") ? a : b` lists the steps of the branch it took. That is by design:
whoever approves a flow reads what it chooses by, and reading a run's steps is a grant of its
own. What a secret chose to ask by is kept out of the log of a run like that. A read by one (a
collection's item under a key computed from it, a file it names) keeps which collection, folder or database it read and withholds the rest of what
it asked and what it found, but a database's rows. A header whose name is computed from one
withholds the request's headers, names and all. And `sort` and `unique` of a list that holds a
secret give something computed from it: where it came in the order. In any run, a key a secret
chose reads `seen[‹withheld: computed from a secret›]` where the log lists what the run claimed,
and in the 503 a run kept waiting on it answers; a read that failed by one says only that the
read failed.

A value computed from a secret is never kept, marked or not: a state, collection, database,
channel or file write of it is refused, as a write of the secret itself is.
A part of a file a run read that holds a secret isn't kept in the log, and a file text that holds
one isn't shipped in the export: verify asks for the file, as it does for a folder that keeps
hashes. Given it, such a run differs, since the log holds the secret's placeholder where the file
holds its value.

A secret is found in every spelling JSON gives it: one with a quote, a backslash or a newline in
it (a password, a PEM block) reads another way each time it is written out as JSON, and its mark
stands in place at each depth, the rest of the text kept. A text that holds it in a spelling no
mark can be put into (another writer's: `\u0022` for a quote) is kept out whole, as
`‹respelled:secret:name›`; a step fed one, or whose own record is one, is taken as recorded and
named in the report, as a step fed any value the log doesn't hold. A write or a send that the server refuses for a secret, it
refuses in any of these spellings.

Where a service sent a secret back and the flow took a piece of the reply (a slice, a field),
the log marks each piece of six or more of the secret's characters the same way, as
`‹derived #…›`, wherever the run had it; the rest of the reply stays readable. A piece the flow
changed (upper case, an encoding) is not marked, though it is still refused to callers and to
storage. One thing to know if you let people, or an agent, read a flow's runs: in such a flow,
when a caller's own text travels through the service and back (their email, a note), the log
marks it where it happens to be six characters of the secret in a row. Someone who can both
read that flow's runs and call it could use that to test guesses. It needs all three: a service
that sends the secret back, a flow that passes callers' text through it, and a reader who can
also call. If that is your case, stop the service sending the secret back, or limit who may read
that flow's runs.

The log keeps sizes as they came. It keeps the size line of a reply (`content-length`) as the
other service sent it, and a file's size beside its text. So where another service sends a
secret back, or a file holds one, the log shows how long the secret is, to people allowed to
read that run's details: the secret itself is marked, and the size is still the whole text's.
Nothing of the secret but its length shows. If that matters for one of yours, keep it out of
what the other service echoes, or limit who may read that flow's runs.

A credential a call answers with is kept out the same way when the request held a secret (an
OAuth token exchange): a value under `access_token`, `refresh_token`, `id_token`, `session_token`,
`token`, `client_secret`, `api_key`, `secret` or `password` in a JSON answer reads
`‹token:answer access_token #a1b2c3d4›` wherever it appears in the run, with a fingerprint like a
secret's. The run still sends it on, and checks, since the log's request holds the same mark. A
write of it to state, a collection, a database, a channel or a file is refused, so a flow can't
cache one; a run that tried is counted as one that wrote a secret's value. The same answer to a
request that held no secret is an ordinary value. Only those field names are recognised.

Some runs can't be run again at all, and are counted, not failed; an export with any exits 3: a
run whose such node the log keeps no outputs for (it computed from a secret something no mark
stands for, or the node's outputs are larger than 16 KiB or deeper than the log's timeline
records), a run that crashed (its record says what it did by then
isn't in it, and must say it did nothing), a run
that read a file whose text the export doesn't hold, and a run that wrote a secret's value, or
one computed from it (which the server refused). A run that failed is held to all its entry says,
as a run that didn't fail is. If, run again, it gets further than its entry says, and nothing
explains the failure (its entry names no limit that stopped it and no key another run held,
neither its entry nor the run again shows a refusal to answer with a secret, and nothing is dropped
past a limit when run again), it differs: one of those shows for every run that ends so.

A run whose mails, queue messages, packs or file writes went past a limit the server holds a run
to once it is over had all of them dropped: none went out or landed. Its entry says which limit,
and its number (`dropped`), and verify runs it to its end and drops it again by the same check.
Past one of the server's own limits (100 mails or 100 queue messages a run, a queue message
that is empty or holds bytes, a pack with no JSON form), it is checked as one that finished is: the same
limit, its error's words, and its answer (a route's caller is told 500 where a file wasn't
written or its packs were past their limits, and otherwise gets what the run answers). Past one
its deployment or its queue sets (`max_packs_per_run`, `max_pack_bytes`, `max_file_write_bytes`,
`max_files_per_run`, the largest message a queue takes), the export doesn't hold the number, so
verify takes its entry's and says it failed to check that number (exit 3). It says the same of
one dropped past a limit of the server's own where one its deployment sets, checked first, may
have dropped it before, and of a run that waits whose packs, settled as it began to wait, were
past its deployment's pack limits and weren't sent.

**What this check cannot see by itself.** Some runs are stopped because they did too much: too
many files, too much written to files, too many or too big packs, or a queue message that is too
big. Holon throws away what such a run did and writes that down.

Someone who can edit the records could rewrite that entry so the run looks like it finished
normally, and then fix up the entries after it so nothing looks out of place. The check would pass.

To catch this, keep a copy of the record's fingerprint somewhere they cannot reach ([a
witness](#witnesses)). With that copy, the check fails.

A run that waited too long for a key another run held, before it called out, is checked as one
that finished is: verify runs it again to that claim, where the key is held again, and the run
must stop there and say all its entry says, its error naming the key and its answer the server's
(a route's caller is answered 503).

A run one of its limits stopped (its steps, fuel, memory, time or outbound requests) is checked
as one that finished is. Its entry says where each limit ran out (`stopped`: the limit, its
number, the round, the step it had last entered or left, and how many `js()` calls it had
made), and verify runs it again to that place and stops it there, counting none of it itself.
So it checks the same on any build, whatever that build counts: it must take the same steps, each
giving the same, send the same calls, run out at the same places, fail with the same error, and
answer as the server answers a stopped run (a 500 with the error's words). That it ran out there is the server's word,
which the chain holds; verify doesn't count it again. A run turned away before it began (a resource
an admin set to `run` was held) ran nothing: its entry is checked to say it did nothing, and it
doesn't count; neither does a request no route took in a log from before such requests were only
counted. A run whose request body its entry keeps by hash is run again with the body the export
holds, checked against its hash; an export without it (`--without-files`) skips the run.

### Files

A run that read a file needs the file's text to run again. The export ships the texts the server
keeps, unless it was told not to. For runs whose texts aren't in the export (a folder bound with
`--keep hash`, or an export made with `--without-files`), give the folder of the original files:

```sh
holon verify inbox-report-runs.json --files /srv/drop
```

Each file is found by its hash, wherever it is under that folder.

## Witnesses

The chain shows a run changed after the fact, unless whoever changed it also rewrote every entry
after it. Someone who holds the server's data can do that. A **witness** stops it: another server
that is sent the new heads every few seconds, and keeps them. A head the witness holds can't be
rewritten; a run newer than the last head it took, or one queued while it can't be reached, isn't
pinned yet.

Start the server with a witness to send heads to:

```sh
HOLON_EXPORT_HEADS_TOKEN=… holon serve --export-heads https://witness.example.com/heads
```

Every five seconds it sends the new heads (`{batch, heads: [{deployment, kind, seq, head, at_ms}]}`,
`kind` `run`, `event` for the events' chain, `trim` when a log is cut back, or `removed` when the
deployment is removed, its last run's head: the slug deployed again starts a new chain at 0) with
`Authorization: Bearer` the token. Only hashes leave the server: nothing a run read or
answered. If the witness can't be reached, the heads wait in a queue and are sent later. Past
10,000 waiting, each deployment's newest head stands for the ones before it (of each of its lives
apart: a `removed` head ends one): it pins every run before it, so the witness is given fewer
heads, and loses no run.

A witness can be any service that keeps what it is sent. The **witness** sample is one, written as
a flow: deploy it on another machine, set its `witness_key` secret to the same token, and point
`--export-heads` at its `/heads` route.

To check an export against a witnessed head:

```sh
holon verify notes-api-runs.json --head 3f9c2a7be01d…
```

```
  witnessed head 3f9c2a7be01d: run 42, so no run from 0 to 42 was changed or removed
```

The head is the hash of one run's line, which chains back through every run before it, but only
the runs in the export can be checked against it: the line names them, from the oldest the export
holds. An export of a log trimmed to its newest runs (the newest 500 by default, `--keep-runs`)
says `from 500 to 742`, and adds that older runs were trimmed, and the witnessed head says nothing
of them. To check them too, export before they are trimmed, or keep more.

An event's head is checked the same way: `witnessed head …: event 7, so no event up to it was
changed or removed`.

An export `holon export` writes is plain: whoever holds the file reads every run in it, and you
decide how to keep it. The ones the server keeps on disk itself, a backup's archives and a removed
deployment's records, are sealed under its keys, as everything in its data folder is. `holon
verify` opens one with the server's root key. A backup folder keeps a copy of `keys.json` beside
its archives, which `holon verify` finds there, so on another machine, the data folder lost, the
backup and the root key are enough:

```sh
holon verify /mnt/backup/notes-api/holon-archive-notes-api-runs-…json.gz --root-key file:/media/usb/root.key
```

For a removed deployment's records, give it the data folder they are in (`--data
/srv/holon/data`).

A run the server couldn't write is said lost in the next line, whose head the witness holds.
Someone who removes a run and rewrites the lines after it to say it was lost makes a log that
checks without a witnessed head, as a full disk's does; with one, it fails, the head no longer
there.

Give the whole head, as the witness holds it.
