# Run records and `holon verify`

Every run a deployment makes leaves a record a third party can check: a hash-chained log entry
holding everything the run depended on and everything it produced, a head a witness outside the
server can hold, and an export `holon verify` runs again, offline, to what the log says. How the
records are synced and cut back is told in [Resilience](../themes/resilience.md) (G1, G5, G7b) and
[Performance](../themes/performance.md#2-how-a-request-goes-through); this doc is the record
itself.

## 1. What it is

- **The run log** (`crates/holon/src/recorder.rs`): one `LogEntry` a run, in memory and in
  `<deployments>.logs/<slug>.jsonl` (owner-only), older runs in sealed segments beside it.
- **The witness** (`heads.rs`): with `--export-heads URL`, each head goes to a server outside.
- **Exports** (`verify.rs`): `GET /deployments/<slug>/export` and `holon export`; the backup writes
  the same, gzipped ([Storage](storage.md#the-backup)).
- **`holon verify`** (`verify.rs`, `run`, `check`): checks an export and runs every run again.
- **A replay** (`verify/replay.rs`): `GET /deployments/<slug>/replay?unit=<hash>` runs a new
  version, offline, on a deployment's last runs, and says which it answers the same.

The sample `witness` is a flow that takes the heads a server sends (`holon serve --export-heads`),
keeps each batch and answers a receipt; `rolling-log` shows retention. `loyalty` shows a run's
notes of the effects it held and didn't make (`skipped`, `skipped.rs`, R99): its purchases answer
"recorded" whatever became of the points write, and the run names the write that wasn't made and
why.

## 2. How it works

### An entry

A `LogEntry` holds a run's whole input and output: `seq` (one more per entry, across sessions),
`prev`, `format` and `holon` (the shape its line is written in and the Holon that wrote it,
[Formats](#formats)), `session`, `at_ms`, `kind` (`request`, `trigger`, `tick`, `file`, `resume`), `route` (the
handler's label), the `request`, the `sourced` values (`Clock`, `Random`, `NetworkIngress`),
`state_before`, `state_after` (a snapshot's hash in the content store), `commit` (the commit to
the state it began after and its own, counted under the state's lock: `recorder::Commit`),
`outputs`, `performed`,
`response_body` (cut at 64 KiB as the line writes it, once its values are their marks), `error`, the `timeline` of each step, the outbound `rounds`, the
`run_id` and its `nonce`, the `unit` (version) it ran on, the `grant` (hash) it was held to, the
collection `reads`, `claims`, `retries`, `by` (who sent it over the control plane), the `secrets`
it was given by version and fingerprint, and for a durable run's part `parked`, `progress` and
`events` ([Durable runs](durable-runs.md)). Evaluation is pure, so this is enough to run it again
exactly. An entry is written as the control plane serves it: secrets and tokens already redacted
(`‹secret:name›`, `‹token:name›`), a caller's look-alike escaped (`escaped`).

### The chain

Each entry's `prev` is the BLAKE3 hash of the line before it, exactly as written (`line_hash`);
the log's `head` is the hash of its newest line. The line is made before the log's lock
(`Made::line`, which splices in `seq` and `prev` under it). Opening a file checks the chain: an
entry whose `prev` isn't the line before it (changed, removed or inserted outside Holon) is a
**break**, recorded by its seq (`Log::breaks`), printed when the server loads the deployment
(persist.rs) and answered by `GET /deployments/<slug>/log` beside `head`. Entries from before the
chain (no `prev`) check only once one with a `prev` has been seen. A line half-written by a crash
is skipped (`Log::cut`).

A line that couldn't be written (a full disk) leaves the chain where it was: `head` moves, and the
witness is sent a head, only once a line is in the file. The next line written follows the last
one that was and says from which run on the lines before it were lost (`lost_since`), so a lost
run reads as lost, not as a break: `verify` lists it as not in the file, and the run after it
isn't checked where it began, as the lost run may have left its state. Lines lost just before a
restart are said by no line, as a crash's are, and their seqs are given again; a crash that cut a
run off between its commit and its line, leaving the state ahead of the log, is said by an event
naming the state the server loaded, and the run after it, begun from that state, isn't checked
where it began ([G11](../themes/resilience.md#g11-a-run-a-crash-cut-off-reads-as-cut-off-not-as-tampering)).
Seqs are otherwise
one after another (a cut-back drops only the oldest), so `verify` reports runs missing between two
lines that no `lost_since` covers as **gaps** (`Report::gaps`), a failure: runs removed and the
lines after them chained again. A removal chained again with a `lost_since` saying it reads as a
loss; only a witnessed head, no longer found, tells it.

### Keeping and cutting back

A log keeps the newest `keep_runs` runs (default `DEFAULT_KEEP`, 500, or the host's
`--keep-runs`), none older than `keep_run_days` when set: the flow's `keep` setting
(`flow("rolling-log", { deployment: { keep: { runs: 5, days: 1 } } })`) or the deploy settings, approved past the
host's default, up to 20,000 runs and 3,650 days (`LogLimits::ceilings`). Cutting back keeps the
newest lines byte for byte, so the chain still checks from the oldest kept, whose `prev` names one
no longer there; the newest line is always kept, carrying the numbering and the chain on. A
cut-back is made outside the log's lock
([G5](../themes/resilience.md#g5-no-run-waits-while-its-log-is-cut-back)); what it lets go of goes
to the backup first when there is one.

**Sealed segments.** A log keeps its newest `HOT` (128) runs in its file as written and seals the
older ones it keeps into `<slug>.sealed/<first>-<last>.jsonl.gz` as it cuts back (`split`,
`write_segment`); each segment records the `prev` its first line names, so the chain runs across
segments unchanged. A cut that crashes between sealing and replacing the file leaves runs in both;
opening reads each once.

**Sealed at rest.** Each line is sealed on its own under the deployment's keys as it is written
(`at_rest::LineSeal`, docs/L4s/at-rest-encryption-L4.md §5.1), and a segment is gzipped then
sealed whole. The chain hashes the line as made, before it is sealed, and every reader opens what
it reads (`lines_of`, `each_line`, `Wanted::read_if`, `Log::lines`), so heads, exports and
`holon verify` are over plaintext as before. A line that doesn't open is skipped as a line cut
short is, and the line after it shows as a break. `LineAt.len` is a line's length on disk, which a
cut-back copies by, byte for byte.

**In memory.** A log on file keeps its newest `IN_MEMORY` (32) runs whole and of the rest only
their seqs and times (`Log::kept`); older runs are planned under the lock (`Log::plan`) and read
from the file and segments with it released (`Wanted::read`)
([G7b](../themes/resilience.md#g7b-a-logs-memory-is-bounded), R8).

**Synced** as [G1](../themes/resilience.md#g1-an-answered-strict-run-is-on-disk) says, at the
handler's level ([Performance](../themes/performance.md#three-levels-of-record)).

### Reading the runs

`GET /deployments/<slug>/log` answers a page of runs: those after `after` up to `through`, the
newest `limit` of them. One run is asked for by its seq alone (`after=N-1&through=N&limit=1`,
`opscmd::one_run`): `holon runs --run`, an agent's `explain`, the editor's run page (the runs
either side of it asked brief), the terminal console's run picked (`Client::run`), so a run costs
its own bytes wherever it is among those kept.

The lists never ask for whole runs. The web console's ask `brief=1` (or `…/log/heads` where the
reader may not read a run's steps); so do the terminal console's (`workbench/client.rs`:
`runs_path` for a flow's page and View runs, falling back to `heads_path`; `recent_path`, heads,
for each flow's row). Whatever shows one run in full (its detail, its steps over the text, its
timeline, its error, explain, the graph's newest run) reads it alone with `Client::run`, which
keeps that one run until another is asked for: never a page of them.

A page of whole runs holds at most `PAGE_BYTES` (16 MiB) of their lines, the newest that fit, and
always the newest asked for however long it is (`Log::plan_page`): the lengths of the lines in
memory and in the file are kept, so those are planned under the lock; a sealed segment's are
known as it is read, a line at a time (`each_segment_line`), the newest segment first, holding no
more of it than what is left of the page. A page that leaves runs out names the newest of them,
`earlier`, and `through=<earlier>` asks for the next. A brief page (`brief=1`) and the list of
runs (`…/log/heads`) make each run short as it is read (`Wanted::read_each`), one whole at a time.
The page is written as the answer directly, never made a JSON value first. Before, a page held
whatever it was asked for: parsed, made a value and written, about sixteen times its lines in
memory, and `holon runs --run N` asked for every run after N (12 GB of the server's memory for the
oldest of 300 runs of 2.6 MB).

### The witness

With `--export-heads URL` (or `HOLON_EXPORT_HEADS`; https, or http to this machine), each new head
is queued (`Head`) and the queue goes in one `POST` every few seconds, at most `MAX_BATCH` (1,000)
heads, named by their hash (`batch`) so a retry is harmless. `kind` is `run`, `event` (the deployment's events have their own chain)
or `trim`, sent when a cut-back drops runs (its `seq` the oldest kept, its `head` the hash of the
last dropped): runs before it are gone by the host's choice. Only heads leave the server. Before a
batch goes, the server syncs its logs (`Exporter::before_send`, `sync_logs`), so a witness never
holds a head the disk lacks. A run queues its head in memory, nothing written under the queue's
lock, which every run takes under its log's (release audit R45). Until a 2xx, the heads wait in
`<deployments>.heads/pending.jsonl`, written and synced with the logs every second (`heads::sync`,
under the file's own lock: appended, or written afresh after a batch is taken or the queue cut);
the witness's answer is kept as a line of
`receipts.jsonl`, synced, rolled to `receipts.1.jsonl` past `RECEIPTS_ROLL_BYTES` (16 MiB) so the
newest are kept in at most twice that (the witness keeps every one it gave); a failing witness is tried again after a growing pause, up to
`MAX_BACKOFF` (five minutes). Past `MAX_PENDING` (10,000) heads waiting, each deployment's newest
of each kind stands for the ones before it (`Exporter::compact`): a head pins every line before it
in its chain, so the witness loses steps, not runs. The batch being sent is left as it is, as it
is taken off the front once taken. `HOLON_EXPORT_HEADS_TOKEN` is sent as a bearer token.

### Exports

`handle_get_export` takes the log's head with its file under the lock, reads the lines with the
lock released to that head (`LogCell::lines_to_head`; a replay and a removal's records too, so
reading and opening a big sealed log holds up none of its runs, release audit R45), and calls
`export_of`, which the
backup shares: an `Export` (format `holon-runs/1`, `FORMAT`) of the lines exactly as written,
the head, every unit the runs ran as canonical bytes, the texts of files they read that their log
keeps by hash (`blobs`, up to `?max_files_bytes=N`, none with `?without_files=1`; none holding one
of the deployment's secrets), what was left out or no longer kept, and the deployment's events with
their head. `holon export <slug>` writes it (`--to`, `--as`, `-o`, `--max-files-bytes`,
`--without-files`).

### Formats

Each line names the shape it is written in (`format`, `recorder::RECORD_FORMAT`, 1 today) and the
Holon that wrote it (`holon`, its version): `recorder::Format` and `Writer`, this Holon's on an
entry it makes, and absent from a line written before lines named them, which reads back as none.
`holon verify` runs again only the runs whose lines are in the shape it writes. Of any other it
checks the chain, as of every line, and says which Holon wrote it and that that one checks it
(`in_another_shape`, a `Rerun::Skipped`: exit 3, never FAILED); a line that doesn't read as this
Holon's entries is read for its number, its chain and its shape alone (`in_another_shape_heading`).
The run after such lines isn't checked where it began (`OTHER_SHAPE_BEFORE`): the state it began
from is theirs to say. A line's format is its say-so, held by the chain and so by a witness's
head; its writer's version is one of the fields only the chain holds (`NOT_HELD`).
`RECORD_FORMAT` is raised whenever a line this Holon wrote would no longer check as it did:
`tests::kept_records` keeps a record of each format in `crates/holon/tests/records/` and fails,
saying so, when the one of this Holon's format stops checking. The promise that a record stays
checkable on every later Holon starts at the launch (the owner, 2026-12-26): lines from before
lines named a format are said to be another Holon's to check.

### A removed deployment's records

Removing a deployment writes its runs as an export to `<logs>/removed/<slug>-runs-<ms>.json.gz`
(`keep_records`) before its log goes, and so does the backup, of each batch a cut-back let go of
(storage.rs `archive_one`). Both are written as the log is read: `LogCell::to_remove` plans the
read (and the runs an admin gives up), `Removal::each_to_head` gives the lines to the head one at
a time (a sealed segment inflated a line at a time, `segment_lines`), `verify::write_export` writes
each as JSON as it comes, gzip compresses it, and `at_rest::Pieces` seals it in pieces as it is
written, into a file written aside and renamed in once whole. What is held is about one run's line, the
gzip's and the files' buffers, the units the runs ran and the names of the texts they read; the
texts themselves are read one at a time, twice (which to ship, then each as it is written). The
export inside is what it was before, byte for byte (`write_export` writes serde_json's own output
of `export_of`; a test holds this); the gzip of it may differ by a few bytes, as gzip's output
depends on how its input is handed to it. The file is sealed in pieces (at_rest.rs §4's second
form, `HLA2`): the header names that form, and the gzip is sealed in pieces of 64 KiB under
STREAM (the `aead` crate's, XChaCha20-Poly1305, a random 19-byte nonce for the file, each piece's
place and whether it is the last added to it), each with the header and role as associated
data, so a piece changed, moved, dropped or taken from another file, or the file cut at a piece's
end, doesn't open (a test changes it each of those ways). Its reader (`open_export_reader`, what
`holon verify` reads it with) opens it a piece at a time; records sealed whole, as removals and
backups wrote them before, still open. `holon verify` still holds the export's JSON text and the
export whole once opened. `write_export` buffers what it writes:
serde_json hands a line over in pieces between the characters it escapes, and a gzip handed each
piece alone took about a minute where read whole took ten seconds. A read or a write that fails
leaves no file and nothing removed, as before. Read whole first, a removal held three to four
times the log's bytes: a board of 486 kept runs, in a 735 MB log, took the server from 140 MiB to
2.5 GiB for a few seconds; written as it is read, to 151 MiB, in 8 seconds against 10.

### `holon verify`

`read_export` reads a `.json` or, by its gzip magic, a `.json.gz` (a backup's). `check` then:

1. **The chain**, as the server checks it: bad lines, breaks, whether the oldest line names one
   not there (`trimmed`), and whether the last line's hash is the export's head. `--head <hex>`
   checks a head a witness holds is in the export (`witnessed`), so no run from the export's
   oldest to it was changed or removed; of runs a trimmed log no longer holds it says nothing,
   and `describe` says so. Each line is one the server writes (`ill_formed`, `Report::malformed`):
   a kind of run there is with that kind's fields, values a run holds, each commit numbered once
   and a numbered one naming the state it left, what was delivered only on a resumed part's.
2. **The units**, each against its hash.
3. **Every run again** (`rerun`): the same unit, request, state, clock and random, its outbound
   answers and collection reads from the entry, through the same core and rounds, compared with
   its run id, outputs, effects and status; its answer as the line keeps it (`answered_as_said`,
   the server's own `deploy::action_answer`, `websockets::reply_of`); its steps, round by round
   (`steps_of`: its own requests answered as it sends them, `Answering`, so it takes its steps in
   the rounds it took them, and what is stood in is a step's outputs in that round,
   `Asserting::at`); the points it waits at; and what it was delivered, each at a point it
   reached waiting (`Waits::event_at`), an approval's decisions replayed by the server's own rules
   (`durable::StoredWaiting::decided_as`: `take`, `Excluded`, the run's starter from its first
   part's `by`); a part that failed before the point it was delivered at (its last try held back
   at a call before it) is held to the point its earlier part settled waiting at, run again
   (`Given::waited`), the waiting the server kept; and what its earlier parts were delivered,
   each event its last earlier part's line holds the same in its own, but at a point that part
   waits at (the server only adds to them, `durable::ParkedRun::resume`). A node that computed with a secret or a resume token
   can't be computed again; what the log kept for it stands in (`Asserting`), and the report names
   each such node by its leaf and the secrets and tokens it was fed (`given`, `Stood`), by run.
   Not every leaf fed one: those core lists as exact on a mark (`taint::on_a_mark`: the ones that
   move a value, and `secure_equals` where each mark has a fingerprint) are computed on the
   placeholder, and the log's record of them is held to what they give (`Asserting::computes`).
   What is taken from the log is held to its leaf's shape (`shaped`: the outputs' number and
   types, 32 bytes for a hash) and, across the export, to itself (`Taken`): one leaf, the same
   inputs, the same record. A run that failed is run again too, its status aside: what it
   computed, and what its writes made of its state (none, where its error says the commit refused
   them: `firing::STATE_NOT_WRITTEN`). Runs that can't be run again at all (crashed, no outputs
   kept for such a node, a file read whose text neither the export nor `--files DIR` holds, a
   line in another format, [Formats](#formats)) are counted, not failed (`Rerun::Skipped`). A run
   that failed and, run again, gets further than its line says, which names no place a limit
   stopped it, nothing the server dropped and no busy claim, differs (`SAYS_NO_PLACE`). A run one of its
   limits stopped (`RunError::limit`) is not one of these: its line says where each limit ran out
   (`LogEntry::stopped`, `LoggedStop`: the limit, the round, and the step last entered or left
   before it as `Asking` saw it, and the js and module calls it had asked fuel for, fuel's own
   call not among them; for requests and time between rounds, before
   or after the round's calls), and verify runs it again with `run_rounds_stopping`, which makes
   each limit run out at its place and counts none of them (`Asking::make_stops`: each past as
   many calls as its line says, so fuel at its call, the others also once the run has asked
   every read its line kept and reached every event, taking
   steps one at a time meanwhile so a map's batch doesn't carry it past; memory by
   `holon_core::memory::stop`), then holds the run to all its line says: its steps exactly, where
   its limits ran out, its error's words and its answer (`answered_failed`). What a round holds
   isn't counted alike on every build (`holon_core::memory`), and the steps a build takes may
   change; neither changes the check. That it ran out there is the server's word, held by the
   chain, not counted again. A run whose writes and sends the server dropped past a limit it
   holds them to once the run is over (`firing::past_its_limits`: its file writes, with the
   files it read; its packs; its mails; its queues' messages) says which, and the number
   (`LogEntry::dropped`, `LoggedDrop`), as does a part that settled packs as it began to wait
   past its pack limits (no error: it goes on waiting). Verify runs it to its end and drops it
   again by the same check (`Held`: the server's own limits as they are, each its deployment or
   its queue sets at its line's number where `dropped` names it, else at none; `files_read`
   counts its reads as `folders::reads_a_file` does), clears what it did, and holds it to the
   same `dropped`, its error's words (a pack limit's in this Holon's words, or in those a record
   kept before said for the same limit and numbers: `Past::says`) and its answer
   (`answered_dropped`: a route's caller told a file wasn't written or its packs were past their
   limits, 500, else answered as the run answers; an action its answer at a failure's status; a
   block told it failed). Past a limit its
   deployment or its queue sets, or one of the server's own that such a limit checked before it
   may have come before (`unchecked_drop`), the export holds no number to check: matched in all
   else, it reads as failed to check, saying which (`DROPPED`, `PAST_UNHELD`, `PAST_OWN`;
   `PARKED_DROPPED`, `PARKED_UNHELD`, `PARKED_OWN` for a waiting part's packs, whose limits only
   its deployment sets). A run that failed at a claim
   another run held past its wait (`RunError::Busy`, its error in those words) is run again to
   that claim: `Logged::claim` finds the key held at the claim its line's rounds come to
   (`busy_at`), and the run is held to all its line says, its answer the server's to such a run
   (`answered_failed`: 503 for a route's caller, a block told it failed). A request no route
   took and a run turned away (`firing::TURNED_AWAY`) ran nothing: their entries must say so
   (`Rerun::NothingRan`), and the state checks pass over them.
4. **The states** (`check_states`): each run began from the state the run before it left, and left
   what its writes make of the state it began with. The run before it is the one whose commit it
   began after (`began_after`), not the line before: a line is numbered after its commit, so two
   runs committing close together can be numbered the other way round. Their numbers also say
   whether another commit landed while it ran, and which runs of a trimmed log began after a
   commit older than every one here (`before_the_first`: no run before them here, as the first);
   a line without them is taken by its place and times. A resumed part, and a run beside others,
   committed onto the state the commit numbered before its own left (`state_at`, `written_on`):
   what it left is that, its writes applied.
5. **Where the secrets went** (`check_sends`): each request carrying a secret's mark went to a host
   its unit sends that secret to; **the events** (`check_events`), their chain and head.

It exits 0 when it all checks (`Report::ok`) and everything was checked (`Report::complete`: every
run run again, every run's state checked), 1 when it doesn't check, 3 when it checks but some runs
weren't run again or some states weren't checked (`States::unchecked`), 2 when it can't read the
export. What it couldn't check, `describe` says in the owner's words (relayed 2026-12-27), all
made in one place beside it: each reason, which says "it" of one run wherever it is made, with
the runs put in (`Failed to check: run 4 read …`, `runs 3, 5 and 9 …`, `14 runs (3, 5, 9, …)
…`), a state's as `Failed to check where run 12 began: …` or `what run 12 left: …` (of several
runs, `where each of runs 3 and 5 began: …`, as each reason is written of one run), and the one
last line `INCOMPLETE: nothing here fails, but some of it Holon failed to check (said above)`.
`describe` writes from `Report::shown`, the report with every text taken from the export (each
field named, so a new one is sorted when it is added) as `shown` makes it: control, direction
and zero-width characters as their escapes, so an export changed and chained again can't write a
line of the report or recolour one. A line's writer is printed as advice ("check the export with
Holon …") only in a version's shape (`a_version`), else as a Holon the record does not name.
`tests::kept_records::no_text_of_an_export_reaches_the_report_as_it_is` holds both, every text
of every line poisoned one at a time.
A run with no run before it here is checked where it began only in an export from the
log's first line, and only if its line says it began from nothing (`began_from_nothing`: an
empty state, after no commit); else it is `NONE_BEFORE` (the export begins later) or
`NOT_FROM_NOTHING`.

### A replay of another version

`replay` runs a version that isn't the run's own on the last runs of a deployment (20 unless `runs`
says, at most 200), as `rerun` does but through the version's handler for the entry's route, clock,
file or action, and compares status, outputs, effects, the packs sent as it waits and where it
waits. A new version moves nodes, so nothing is matched by path: a request is answered by the run's
answer to the same request (`ByRequest`), a read by the run's read of the same request (`ByRead`).
What the run never asked can't be answered offline: the run is `cant_tell`, never sent. A pure leaf
fed a placeholder is computed twice, with two placeholders (`Fed`): if what it gives depends on
which, it computed with the secret's value, and the run is `cant_tell`; if not, it passed it along
or picked past it, and stands. What `Fed` computes stands in for the node, so the round's budget
never counts it: it computes on a budget of its own, made afresh each round, of twice the round's
steps, fuel and memory, and a version that wants more is `cant_tell` too. Each run is held to
`rerun_limits()` but `within` what the deployment's permit grants a run of its kind (`Granted::of`:
a request's limits, or a clock's for a tick, file, mail, feed or queue run): each round's steps,
fuel and memory, the run's `run_budget`, and its `max_requests` times its parts (a later part sends
its earlier parts' requests again). A replay needs no approval, and runs a version anyone who may
read the deployment stages (an agent, with its `replay` tool) on up to 200 runs, so it computes no
more than a person approved for the deployment's own runs. A version asking for more has it once
deployed; replayed, a run that needs it differs ("the new version does not finish within what the
deployment is granted"). A run that has missed a request or a read is `cant_tell` whatever it does next, so it
goes no further: `ByRead::claim`, which the host asks before each round it sends, ends it as an
overtaken run ends. And the replay as a whole is held (`Replays`, on `AppState`): it runs for
`DEADLINE` (30 s) at most, a run's budget cut to what is left, the runs not reached by then counted
(`not_reached`, the oldest; one its time ran out in is `cant_tell`), and the server runs `AT_ONCE`
(two) at a time, the next answered 503 with `Retry-After`: a replay holds a thread of the control
plane while it runs. Before (the release audit's H10, the register's R27), a replayed run had an
hour and any number of requests, a missed one was answered offline and the run went on, and nothing
held a whole replay or how many ran. The run id isn't compared:
another version's differs by design. The file texts come from the export machinery (`export_of`), so
a file holding a secret isn't read back, as in an export. The editor shows it on a version's review
and in the deploy dialog (`ReplayRuns.tsx`); the sample `price-rules` is the flow to try it on.

## 3. Why it is this way

- **Answered means recorded**, a record a third party can check: most of a request's cost
  ([Performance](../themes/performance.md#1-what-it-is)); strict by default (Q6).
- **A chain over the bytes as written.** Hashing each line, not a re-serialised entry, lets a
  cut-back and sealing copy lines without parsing them (C2 c, `7c08198`) and keeps the chain whole
  across them.
- **A witness outside, heads only.** Without a copy elsewhere, whoever holds the disk can rewrite
  the log and re-chain it: `exported_runs_verify_and_a_rewritten_log_doesnt` shows a re-chained copy
  still links. A head held outside fixes the past; heads carry no run data. Logs are synced before
  each send (C2 d, `e32aecc`).
- **The record keeps each step's output** (Q16), though dropping it was faster
  ([Performance](../themes/performance.md#tried-and-left)).
- **Retention per log, not per handler** (RP C5): per-handler retention would cut lines from the
  middle of the chain.
- **Only the newest 32 in memory** (R8): a log kept every run whole, 1.1 to 3.6 times its lines,
  about 86 MB for the soaks' `notes` listing and 3.6 GB at the ceiling for a 50 KB line; after, a
  server on the soaks' data started at 39 MB instead of 320
  ([RA §2.12](../../L4s/resilience-audit-L4.md)).
- **Sealed, gzipped segments, the newest 128 as written**: the soaks' logs went from 192 MB to 37
  MB, a run's append and sync unchanged ([storage L4 step 9](../../L4s/storage-L4.md)).
- **An export proves itself**: lines as written, units as bytes, so `holon verify` needs nothing
  of the server, and a backup is an export, gzipped ([storage L4 step 6, 8](../../L4s/storage-L4.md)).
- **Verify trusts only marks the log wrote**: a caller's look-alike is escaped, so verify computes
  with it instead of taking the log's word (CHANGELOG rc.27).

## 4. Reach and limits

- **Retention cuts history.** A run cut without a backup is gone; the witness hears a `trim`, so
  the gap is said, not hidden. A log's file and segments may hold up to about twice what a cut
  leaves until the syncer cuts it.
- **A changed log is detected, not repaired.** A break is reported at the entry after the change;
  without a witness, a log rewritten and re-chained whole is not detected by the log itself.
- **The witness export costs 4–13% of throughput** ([Performance](../themes/performance.md#limits)).
  A witness's receipt is whatever JSON it answers: the sample `witness` keeps batches but signs
  nothing, and nothing checks a receipt.
- **A page of old runs is parsed from the file each time**: a page of 200 runs past the 128 as
  written took 492–931 ms before sealing and 528–792 ms after, on the soaks' `notes-api` (storage
  L4 step 9). A log in memory only (`--deployments :memory:`) keeps every run.
- **Some runs can't be re-run**: those computed from a secret are checked only around the node
  the log stands in for; one that computed from a secret something no mark stands for (a true or
  false, a number, a short text; or inside a function applied to each item) isn't run again, and
  its reason names the leaf and the secret (`withheld_why`); budget failures and file reads
  without their text are counted, not checked. A run that comes out other than its entry is
  skipped, not said to differ, whenever its timeline has a node that may compute from a secret
  with no outputs kept (`left_out`).
- **An unrecorded run leaves no entry** ([G8](../themes/resilience.md#g8-an-unrecorded-run-leaves-no-entry-failed-or-not-and-is-counted)),
  so verify can say nothing of it; a run that panics leaves none either (G3).
- **Exports asked for are whole**: `GET …/export` (and `?run=N`, which reads every line to find
  one) is one JSON value made in memory. A replay reads every run the log keeps to replay its
  recent ones. Neither is bounded as a page of `…/log` is. A removal's records and the backup's
  archives are written as they are read; `holon verify` reads an export whole.
- **The terminal console lists whole runs** (`…/log?limit=200`, and 50 for a deployment's row):
  past `PAGE_BYTES` it shows the newest that fit.
- **What only the chain holds** (`NOT_HELD`, audit R26): which Holon wrote its line, when a run began and took, when each
  step did, its session, its commit's cell and number, its tries, who called it and the grant it
  ran under (by hash) are the server's account; none is made by running the run again, so each is
  held by the chain alone, and so by a witness. A commit's cell and number changed may make
  verify check less of a state, and it says which. `by` is the server's account of its caller;
  an approval's decisions are held to it as their run's starter. Left out of holding decisions,
  as no log holds them: the host's approval settings and whether each named binding let its
  principal. The export doesn't carry grants, so a run's grant is a hash nothing checks.

## 5. What the tests hold

In `recorder.rs`: the chain (`each_entry_names_the_line_before_it_and_the_chain_survives_cutting_back`,
`a_line_changed_removed_or_inserted_outside_holon_is_a_break_at_the_entry_after_it`,
`entries_from_before_the_chain_read_back_and_the_chain_starts_after_them`); keeping
(`a_kept_log_reads_back_after_a_restart_skips_a_cut_line_and_stays_bounded`,
`a_log_keeps_runs_by_age_and_reads_back_more_when_it_keeps_more`,
`keeping_more_again_forgets_nothing_the_log_was_doing`: a break, a line to sync and the backup kept
when the keep is raised again); sealing (`a_log_seals_its_older_runs_and_reads_them_back_as_it_wrote_them`,
`a_run_sealed_and_still_in_the_file_after_a_crash_is_read_once`); memory
(`a_log_on_file_keeps_its_newest_runs_in_memory_and_reads_the_rest_from_its_file`); and the
cut-back and sync tests in [Testing](../themes/testing.md#log-cut-backs-and-sweeps).

In `heads.rs`: `heads_wait_on_disk_until_the_witness_takes_them_and_its_receipt_is_kept`,
`a_batch_goes_only_after_its_hook_has_run` (the logs synced first), and three on the queue and the
URL.

In `tests.rs`, through the routes: `no_line_changed_and_chained_again_passes_as_checked`, the
class test of forged records (every value of every line of an action's, a request's and an
approval's exports changed one at a time and the lines chained again, and an approval's decisions
forged whole: each fails unless it is `NOT_HELD` or its format, `ANOTHER_FORMAT`, which reads
as another Holon's to check; with the witnessed head every one fails; none passes saying it
checked less); `kept_records::a_kept_record_checks_while_its_format_is_this_holons` (each line
names its format and writer; the kept record of this format checks whole, and every other, a line
from before lines named one, one in a later format that doesn't read as an entry, and an export
of two formats, is said to be another Holon's to check, exit 3, the first run after one unchecked
where it began); `a_stopped_runs_line_changed_reads_as_forged`, beside it (a run whose `js()`
calls ran out of the round's fuel: its line, saying where, reads as matched, and every value of it
changed, and each two neighbouring steps swapped, fails but in a field verify doesn't hold or its
format; its place taken out, it fails, said so);
`dropped_runs::a_dropped_runs_line_reads_as_checked_and_changed_as_forged` (runs dropped past
100 mails and 100 queue messages read as matched, past a deployment's pack and file-write limits
as failed to check, naming the limit; every value of each line changed but deep in a step or an
output fails but in a field verify doesn't hold or its format, `dropped` taken out included);
`dropped_runs::a_run_dropped_however_it_read_reads_as_its_limit_says` (past how many files a run
may touch, however it read them, a failed read, one too many, a resumed part's and a try after
one overtaken: failed to check, its count in its error; a pack with no JSON form, and a queue
message the queue won't take after one it would: failed to check; that message alone: matched;
a waiting part's packs past its deployment's limit: failed to check);
`dropped_runs::a_dropped_runs_pack_words_check_in_the_new_words_and_in_the_older` (runs past a
deployment's pack limits, their records in the new words and in the older: each failed to check,
saying its record's words; another number in either: fails);
`tried_again::a_part_held_back_before_its_waits_checks_and_keeps_what_its_earlier_parts_took` (a
part held back before both its waits: matched; its earlier part's event changed: fails);
`a_busy_runs_line_reads_as_checked_and_changed_as_forged`
(a run that waited past `claim_wait`: matched, and every value of its line changed fails but in a
field verify doesn't hold); `a_line_without_a_read_its_run_makes_reads_as_forged`;
`a_flow_log_is_a_chain_and_a_changed_run_shows_as_a_break`;
`exported_runs_verify_and_a_rewritten_log_doesnt` (every run re-runs to its entry; a copy
re-chained after a change links but that run no longer re-runs; a witnessed head is found only in
its own copy); `verify_checks_that_each_runs_state_follows_from_the_one_before`;
`runs_beside_each_other_numbered_the_other_way_round_follow` (two runs writing different keys of a
collection, their lines swapped: the run after both follows by its commit numbers, broke without
them, and still breaks from a state the run it began after didn't leave);
`a_run_after_a_commit_the_trimmed_log_lost_has_no_run_before_it` (the log trimmed past the commit
a run beside the first began after: not checked, where without the numbers it broke);
`a_run_that_received_a_secret_or_a_token_keeps_its_logged_run_id`;
`an_export_goes_to_a_folder_as_a_name`; `a_deployment_keeps_as_many_runs_as_its_retention_says`;
`the_runs_a_log_lets_go_of_are_backed_up_as_exports_verify_checks` (a backup's `.json.gz` verifies);
the handler tests that end "…and verify" (file handlers, actions, clocks, folders); and the golden
record `the_server_records_what_its_golden_record_holds`, which holds the entries and hashes of
every sample that needs nothing outside the server.

A replay: `a_version_replays_on_its_deployments_recent_runs` (same, differs, can't tell, no
such action, nothing changed), `a_replay_answers_a_request_the_run_sent_and_cant_tell_one_it_didnt`,
`a_replay_cant_tell_a_run_that_computes_with_a_secret` (and is told one that passes it along);
`a_replay_is_bounded_whatever_the_version_does` (the grant's requests, the deadline and what it
didn't reach, two at once) and `a_replayed_run_goes_no_further_than_what_it_missed`.

Reading the runs (`tests/log_pages.rs`): `asking_for_one_run_moves_one_runs_bytes_wherever_it_is`
(the newest, one in the file, the oldest sealed: the answer and what the server read are one
run's bytes) and `no_log_page_builds_past_its_bound_for_any_reader` (every reader's request, the
command line's, the agents', the console's and the editor's, against a small bound: none reads or
answers past it, and paging by `earlier` gives every run asked for once). The terminal console,
driven by its keys (`workbench/tests.rs`): `every_list_of_runs_the_console_reads_is_brief_or_heads`
(every page and tab of a flow, its row, View runs: each read of runs is brief, heads, or one run
alone) and `opening_a_run_reads_that_run_alone_and_shows_it_whole` (one read for all of a run's
tabs, which show its values past where a brief cuts them).

A removed deployment's records (`tests/removal_records.rs`):
`removing_a_deployment_reads_its_runs_one_at_a_time` (what the removing thread holds, at each line
read and each write to the sealed file, stays within a few runs' lines and the buffers, for runs in
memory, in the file and sealed) and `a_removed_deployments_records_hold_every_kept_run_and_verify`
(the archive is the whole log's export byte for byte, holds every kept run and verifies); in
`at_rest.rs`, `a_file_sealed_in_pieces_opens_to_what_was_written`,
`a_file_sealed_in_pieces_changed_any_way_doesnt_open` and
`an_export_sealed_whole_before_still_opens`.

End to end: `a deployment's runs export from view mode and from holon export, and holon verify
runs each again`, and the `inbox-report`, `log-archive`, `journal`, `drop-box` and `file-audit`
tests, each exporting and verifying its runs.

**Gaps.** No test sends heads to the `witness` sample end to end; nothing in CI checks the
witness's cost; the directory sync after a cut-back's swap is untested
([Testing](../themes/testing.md#4-gaps)).

## 6. History

The chain, the witness and `holon verify` predate the CHANGELOG's first entry (rc.15).

| Commit or release | Change |
|---|---|
| rc.16 | `holon verify` checks runs that made requests (it answered only a durable run's earlier parts) |
| rc.27 | Verify trusts only the marks the log wrote; a run that received a secret or token keeps its logged id |
| `18aee8e` | `holon verify` checks that each run's state follows from the one before (rc.30) |
| `e6c34b2`, `a598533` | Retention a deploy setting (`keep_runs`, `keep_run_days`), then a line in the flow's text |
| `8c28340`, `7c08198` | A lock per log through an open file (C2 a, b); cut-backs copy lines by byte range (C2 c) |
| `e32aecc`, `4191326` | Logs synced every second and before each witness send (C2 d); the witness's queue file kept open |
| `b1259e3` | Strict by default, lazy where a handler says (C2 e, C5) |
| `0e482b4` | The line made before the log's lock (12.4 c) |
| `dc21f76` | Cut-backs outside the lock (R4) |
| `824db82` | A log keeps only its newest runs in memory (R8) |
| `4e3d47f` | What a log lets go of backed up as gzipped exports; `read_export` reads `.json.gz` |
| `09f0bdc` | Logs seal their older runs, gzipped |
| `ca69399`, `d896a4c` | Review: raising the keep forgets nothing; a failed swap leaves no segment |
| `13b4494c`, `912d631d`, `9e760226`, `7e69c424` | Forged records (R26): each line one the server writes; its steps round by round, its answer, where it waits, the state it left and what it was delivered held to its run again; `NOT_HELD` said |
