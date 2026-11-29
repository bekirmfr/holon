# Testing

What the tests hold Holon to, which test holds which property, and why each exists. A test here is
named as it is in the code; search for the name.

## 1. The suites

| Suite | Run with | In CI (`.github/workflows/ci.yml`, on every pull request; `e2e.yml` for end to end) | Size |
|---|---|---|---|
| Rust workspace | `cargo test --workspace`, then `cargo clippy --workspace --all-targets -- -D warnings` | job `native`, with Postgres 17, MySQL 8.4 and a MongoDB replica set beside it (`HOLON_TEST_POSTGRES`, `HOLON_TEST_MYSQL`, `HOLON_TEST_MONGODB`) | about 1,180 tests, 5 ignored (measurements) |
| A sample from the CLI | `cargo run -p holon -- new … --sample slugs`, then `check` | job `native` | 1 |
| wasm parity | `wasm-pack test --node crates/holon-wasm` | job `wasm-parity` | 23 under wasm, 15 native |
| Editor | `npx tsc --noEmit -p .`, `npx vitest run` (`npm test` in `editor/`) | job `editor`, against a freshly built wasm | 357 at `905e9fc`, every sample built in `samples.test.ts` |
| Embedded editor | `cargo test -p holon --features embed-editor editor` | job `editor` | |
| End to end | `npm run e2e` in `editor/` (Playwright, the real editor and server) | `e2e.yml`, jobs `e2e (1)` and `e2e (2)`: on main, nightly, and a pull request labelled `e2e` or a release's (`release-…`) | 131 tests on 2026-11-16, 23 of them every sample deployed from its text, four to a test (`sweep.e2e.ts`, about five minutes on CI); it skips `atlas-notes` and `ledger-watch` without `HOLON_TEST_MONGODB` and `HOLON_TEST_POSTGRES` |
| VS Code extension | `xvfb-run -a npm run test:vscode` (in `editors/vscode`: `holon lsp` in a real VS Code) | job `vscode` | |
| Golden records | inside `cargo test`; `HOLON_GOLDEN=update` rewrites them | yes | `crates/holon-author/tests/golden/eval.txt` (379 cases), `crates/holon/tests/golden/server.txt` (342 runs) |

Every Rust test runs as a debug build, so the debug-only checks (the redaction shortcut's, below)
run in all of them.

Most server tests are in `crates/holon/src/tests.rs`, driving the server through its routes as a
client would. `dataplane.rs`, `listeners.rs` and `units.rs` have no tests of their own; they are
tested from there.

## 2. What holds what

A test here holds a class of cases, not the case that was found: a sweep over every leaf, a
property against a plain model, an oracle asked over generated cases (JavaScript itself, SQLite's
authorizer, the eager evaluator), a model run with failures put in, a table with a row for every
kind. A test written for one bug holds that bug; the bug beside it is found by the next person it
bites. Each says in its doc what it **guards**, **why** that can break, and what it means for
someone **if it fails**. When a test of a class is written, the tests of single cases it covers
are dropped, their cases made rows of it.

### What a flow's text says is what it does

- `a_handler_does_what_its_text_says` (`holon/src/tests/semantics.rs`): the same handler body run
  as a flow and as JavaScript (on the engine a `js` node runs on), over every way a statement is
  reached or not (an `if`, an else, after a `return`, a `switch`'s case, a branch of `?:`, what
  `??` falls back to, a `try`), every kind of thing a handler does (a write, a put, a log line, an
  action started, a function that writes and one that calls out, a request), every form of
  condition and requests with and without each field: 949 handlers, 7,016 runs. What each did is
  read from the run's own record. A flow differs from JavaScript by one rule (a value that isn't
  there, LANGUAGE.md §5.6), which the test writes out as JavaScript and holds exactly: 5,383 runs
  do as JavaScript does and 1,513 as that rule says. Three places where a flow doesn't yet do what
  it reads as are listed in it with why (`DEBTS`: a `try`, `&&` and `||`, a request inside a
  function), 128 runs, and the test fails when one stops differing. Before it, an action started
  and a function that writes or calls out ran on every path, 1,393 of the first 4,360 runs; it
  also found a function that writes entered in a branch not taken, and a `switch`'s default
  making its calls, though not its writes, with no subject. It replaced four tests of one or two
  such paths each.

### What a statement touches is what its manifest names

- `sql_oracle.rs` in holon-core's tests: see [Databases](../capabilities/databases.md), §5.

### Nothing changes by accident

The golden records are the floor every optimisation stands on.

- `the_evaluator_gives_what_its_golden_record_holds` (`holon-author/src/golden.rs`): every node's
  outputs over every sample and the `crunch` flow. It was added (`7eb8e22`) before the evaluator
  was touched, and caught a planted change to `concat`.
- `the_server_records_what_its_golden_record_holds` (`tests.rs`): the answers and log entries of
  every sample that needs nothing outside the server, with the clock, random numbers and nonce
  fixed (`firing::fixed`).
- `the_encoding_is_pinned` (`value_hash.rs`): the exact bytes and hash of a value. A change to the
  encoding changes every state root and run id; it must come with an `ENCODING_VERSION` bump.
- wasm parity (in `holon-wasm`, each run natively and under wasm): `check_fraction_parity`
  pins the hash of fraction arithmetic over random, everyday and raw-bit operands (subnormals
  included), and `check_signature_parity` signs with the RFC's test vectors, so those two agree
  across the targets bit for bit. `check_hash_parity` and `check_eval_parity` check the bridge
  against the core within one target (a unit's hash as the bridge gives it and as the core
  does; a few evaluations, NaN by `is_nan`): no unit's hash is pinned as a literal. That the
  editor's hashes are the server's is shown end to end by the samples the editor's own tests
  deploy through its Deploy (`samples.e2e.ts`); every sample's unit, built natively by
  `holon deploy` from the same `flow_unit`, is deployed by `sweep.e2e.ts`.

### Fast paths answer as the plain ones

Each faster path is tested against the one it stands in for, on many inputs.

- `a_composite_run_down_its_plan_does_what_the_walk_does` (`eval.rs`): 3,000 random graphs, the same
  observer events in the same order and the same outputs.
- `a_pass_through_found_not_true_hands_the_run_to_the_walk`,
  `a_plan_out_of_order_hands_over_and_a_kind_that_isnt_its_bodys_computes_nothing` (R3: writing it
  found the pass-through step answering absent instead of handing over),
  `a_run_whose_scratch_is_taken_uses_one_of_its_own` (S4), `a_composite_with_a_choice_is_walked`.
- `has_cycle_is_exactly_where_topo_order_finds_no_order`,
  `the_edge_table_reads_as_a_map_of_its_edges_and_takes_no_more_room`: the evaluator's edge
  table, in both its forms, against a map of the edges.
- `lazy_and_eager_agree_on_generated_graphs`, `every_samples_routes_give_what_the_eager_evaluator_gives`.
- `keeping_each_composites_shape_changes_nothing_the_evaluator_gives` (step 1b).
- `a_cut_back_keeps_its_lines_byte_for_byte_without_parsing_them`: the indexed cut-back against the
  old one that parsed every line.
- `a_line_made_before_the_lock_is_the_one_serializing_writes` (12.4c).
- `a_state_changed_exactly_when_its_snapshot_hash_moved`,
  `a_collection_read_is_asked_again_only_when_its_root_moved`,
  `a_store_failing_at_the_commit_check_fails_only_a_run_whose_collection_moved` (step 2's one
  change of behaviour, `1c562de`).
- `a_line_with_nothing_to_redact_is_the_redacted_line`, and inside `redacted_line` a debug-build
  check that the shortcut's line equals the redacted one on every logged run (D3), bytes holding
  `‹` or not; `a_run_whose_bytes_hold_no_mark_makes_its_line_once` (the bytes' own test);
  `with_nothing_to_mark_a_text_without_a_mark_sign_stays_as_it_is`: 5,000 awkward texts.
- The timer's size bound: `the_bound_holds_over_random_values_of_every_kind` (20,000 values, D4),
  `the_bound_is_never_below_the_json`, `the_timer_keeps_outputs_exactly_when_their_json_fits`.

### Tripwires: fail when a fast path is left

A slower path that is still right would pass every test above; these fail instead.

- `the_compute_heavy_flows_functions_all_run_down_a_plan` (D5): at least 5 of `crunch`'s functions
  are planned (`would_plan`). Fails with the pass-through guard removed.
- `every_genesis_primitive_is_computed_somewhere_and_every_opcode_is_one` (D1): every primitive is
  reached by an opcode or the host, every opcode is a primitive. A name left out used to mean a
  node that silently computes nothing.

### Durability

- `a_strict_run_is_on_disk_before_its_answer_and_a_lazy_one_waits_for_the_syncer`: strict reads,
  writes and actions sync before answering; lazy ones and 404s add no sync; 32 strict runs at once
  take at most one sync each.
- `a_log_is_dirty_from_a_write_until_it_is_synced_and_a_cut_back_syncs_it`;
  `a_run_is_told_its_record_is_kept_exactly_when_its_line_is_in_the_file` (a model with failed
  writes and failed syncs) holds what a run is told.
- `a_run_writes_only_its_state_head_and_only_when_it_changed_the_state`,
  `a_state_is_kept_by_its_head_across_restarts_concurrent_writes_and_a_delete`.
- `every_table_opens_only_sealed_and_only_as_itself` (a corrupt file once loaded as empty,
  and the next save overwrote every deployment),
  `unloadable_records_are_an_error_and_state_always_survives_a_restart`,
  `persist_writes_whole_files_and_leaves_no_temp_files`.
- The chain: `each_entry_names_the_line_before_it_and_the_chain_survives_cutting_back`,
  `a_line_changed_removed_or_inserted_outside_holon_is_a_break_at_the_entry_after_it`,
  `a_kept_log_reads_back_after_a_restart_skips_a_cut_line_and_stays_bounded`.

### Isolation

- `nothing_a_run_computes_holds_up_the_data_plane` (B5, G2; `crates/holon/tests/data_plane.rs`, a
  binary of its own, so it runs apart from the unit tests): the real server, one long run, then
  more at once than there are cores, and beside them a request refused before its body is read
  and another deployment's route, each answered before any run ends. A run put back on the
  worker fails it with one.
- `a_panic_ends_its_run_and_nothing_else` (R1, G3): a table, each way a run starts a row (a request
  to an unrecorded route and to a recorded one, an action, a clock, a file, a waiting run at its
  deadline), a panic asked for in the run and in the request's handler before it. Calm, faulted,
  calm again: the run fails, its caller is told 500, it is logged as failed, the deployment beside
  it runs, and what drives runs goes on. It replaced the test of the two request rows alone.
- `one_deployments_log_doesnt_hold_up_another`: another deployment answers while a busy
  deployment's log lock is held (it waits on the lock's release, not on a time).
- `a_fire_in_progress_does_not_stall_the_table`: a regression (a persist held the table's lock
  waiting on a state lock). The other of its kind, a panic under a state lock that poisoned it for
  every later request (an effect written to state), is a row of
  `a_staged_unit_loads_or_is_refused_whatever_its_wiring`.
- `concurrent_runs_lose_no_update`, `a_slow_run_holds_up_no_other_and_retries_without_resending`.
- `a_closure_too_big_to_run_is_refused_and_every_sample_is_well_inside`,
  `a_composite_nested_as_deep_as_a_host_runs_fits_half_a_threads_stack`.

### Log cut-backs and sweeps

- `a_cut_made_outside_the_lock_leaves_the_file_one_made_holding_it_leaves` (R4: byte for byte,
  entry after entry), `lines_written_while_a_cut_is_made_outside_the_lock_are_all_kept_in_order`
  (8 threads), `a_cut_overtaken_by_the_file_changing_is_made_afresh_and_a_deleted_log_stays_deleted`,
  `a_file_changed_outside_holon_is_read_afresh_by_its_cut_back`.
- `a_log_seals_its_older_runs_and_reads_them_back_as_it_wrote_them` (step 9: against a log in
  memory, run for run and line for line, the cut outside the lock and the one holding it alike,
  every run let go of backed up), `a_run_sealed_and_still_in_the_file_after_a_crash_is_read_once`,
  `the_states_sealed_runs_left_are_kept_by_a_sweep`.
- `a_log_on_file_keeps_its_newest_runs_in_memory_and_reads_the_rest_from_its_file` (R8): against
  a log keeping them all in memory, run for run; `a_read_planned_before_a_cut_back_reads_the_runs_it_planned`.
- `a_log_read_a_line_at_a_time_holds_no_lock_and_sees_one_file_whole` (R5): taking the lock inside
  the reader's callback would never return if it were held.
- `the_server_sweeps_its_store_on_its_own_and_not_again_for_nothing` (R6),
  `the_server_sweeps_as_often_as_its_storage_setting_says`,
  `an_admin_sets_how_often_the_server_sweeps_in_its_policy_file` (its other sections and comments
  kept; the e2e `rolling-log` test sets it from the admin page),
  `the_host_says_what_it_holds_in_memory_and_on_its_disks`,
  `each_flow_says_what_it_holds_in_memory_and_on_disk`,
  `the_host_warns_of_a_full_disk_and_a_full_cache_once_each`,
  `a_full_disk_pauses_what_records_runs_until_there_is_room`, `a_full_disk_rolls_the_log_keeping_the_most`,
  `the_values_a_sweep_keeps_are_packed_and_read_back` (and swept from the pack once named no
  more), holon-host's `packed_values_read_back_as_put_and_a_rewrite_leaves_the_rest`,
  `a_pack_cut_short_is_said_and_the_others_read` (and a count past anything overflows nothing),
  `a_pack_that_cant_be_read_is_warned_of_and_the_store_opens`,
  `a_rewrite_hides_no_value_it_keeps_and_keeps_one_put_again` (a thread reading throughout),
  `the_runs_a_log_lets_go_of_are_backed_up_as_exports_verify_checks` (with the log, every run once;
  files of the folder's own left alone and uncounted; a batch that can't be exported holds up no
  other; a backup that can't be written keeps them in the log),
  `a_backup_batch_and_its_export_are_known_by_their_names_and_nothing_else_is`.
- From the review ([Lessons](lessons.md#what-the-review-found)), each failing without its fix:
  `keeping_more_again_forgets_nothing_the_log_was_doing`,
  `a_backup_written_to_again_is_no_longer_an_error`, `a_cut_whose_swap_fails_leaves_no_segment_behind`,
  `a_full_disk_rolling_sweeps_what_only_the_cut_runs_named`,
  `a_full_disk_rolls_the_log_biggest_with_its_sealed_runs`; and in
  `a_full_disk_pauses_what_records_runs_until_there_is_room`, a `full_at` reached before `warn_at`
  pauses once and holds.
  `what_a_crash_left_is_removed_once_it_is_old_and_nothing_else_is`,
  `a_write_made_aside_is_known_by_its_name_and_nothing_else_is`,
  `a_store_sweep_clears_the_states_no_kept_run_names_and_nothing_else`,
  `a_journal_keeps_what_its_runs_read_in_chunks_for_a_while_and_stays_under_its_cap`,
  `a_hash_is_exactly_64_hex_digits_anywhere_in_a_text`.

### Unrecorded runs

- `an_unrecorded_run_leaves_no_entry_failed_or_not_and_is_counted`,
  `an_unrecorded_failure_is_kept_redacted_and_cut_short`,
  `a_policy_without_allow_unrecorded_refuses_the_deploy`, `a_timer_that_is_off_keeps_nothing`;
  in the editor, `tallies.test.ts`.

### Caches

- `a_closure_is_kept_by_its_hash_and_its_units_are_shared`, `a_partial_closure_is_loaded_again_once_it_is_whole`,
  `a_closure_keeps_its_composites_shapes_for_its_own_units`.
- `the_flow_cache_lets_go_of_the_least_used_past_its_budget`,
  `the_store_keeps_the_values_it_read_within_a_budget`,
  `the_value_caches_size_is_a_setting_it_keeps_to` (S5). They read the sizes they expect from the
  cache, so a change to the footprint estimates doesn't break them.

### Hostile values

What a request or a flow can hand a leaf, and how deep a flow can nest, are held on a thread a
host's size (2 MiB), since an overflowed stack aborts every deployment on the server:

- `every_pure_leaf_over_hostile_values_answers_finitely_and_the_same_twice`
  (`holon-core/tests/audit_leaves.rs`): every pure leaf, each family value a leaf of its own and the
  higher-order ones given ten functions (an inconsistent comparator among them), over a pool of
  edge numbers, awkward texts and nested values, a list and a record as deep as a value may be
  among them: about 480 variants, 222,000 evaluations, none panicking, answering a number that
  isn't finite or a value nested past the bound, answering differently twice, or taking 2 s. It
  prints the slowest; `HOLON_AUDIT_TRACE=1` names each evaluation, for when one overflows.
- `no_pure_leaf_panics_on_a_number_that_isnt_finite` (the same file): the same variants over NaN
  and the infinities, alone and inside a list and a record. No leaf answers such a number, but a
  module may (a `js` function's `1 / 0`), and the pool above holds none. It found a number written
  beside a text panicking (`number_text`), and `number_format` in a radix asking for 64 GiB, which
  aborts the server where a panic is answered 500.
- How deep a value nests (256, `MAX_VALUE_DEPTH`): `a_leaf_puts_nothing_past_the_depth_a_value_may_nest`
  (each leaf that puts a value down, at the bound and one short of it, lent and given),
  `no_leaf_builds_a_value_nested_past_the_bound` (every leaf, a value at the bound or one short of
  it in each input: one that nests what it is handed without saying so fails),
  `a_value_built_a_level_at_a_time_stops_at_the_bound` (a fold, a map, a group, a reviver), and
  `a_value_nested_a_level_a_step_stops_at_the_bound_and_the_server_answers_on` (a list and a record
  at the bound answered, recorded and read back from the log; one past it, or 10,000, a 422).
- Reading back JSON holding such a value: `json_holding_a_value_as_deep_as_one_may_be_reads_back`
  (and JSON 100,000 deep refused before anything recurses),
  `a_log_holding_a_value_as_deep_as_one_may_be_reopens_whole` (every run, no break), and
  `a_durable_run_waits_resumes_by_token_and_expires` (a waiting run holding one survives a restart).
- `the_deepest_route_a_server_runs_fits_a_runtimes_thread` (`tests.rs`): a route nested to
  `MAX_CLOSURE_DEPTH`, composites in composites and maps in maps, through the server's own
  resolver, in a debug build.
- The bounds where a few bytes make much more: `a_text_padded_or_repeated_stops_at_the_bound`,
  `a_laid_out_text_stops_at_the_bound`, `a_replacer_nesting_without_end_gives_nothing`, and
  `a_cell_never_holds_what_it_couldnt_load` (a value too deep to read back isn't written to state).
- `a_flow_call_sends_and_hands_back_data_only`: an effect is neither sent to another flow nor
  handed back by one.

### Secrets

Redaction is held by many tests in `secrets.rs` and `tests.rs`: a secret reaches its runs and
nothing else, a value computed from one (base64, escaped, a field of it) stays out of the log, a
look-alike of a placeholder is taken as text, a waiting run's record is sealed, a secret is never
sent to another flow. See the coming security doc.

### Samples

Every sample is a test ([`CLAUDE.md`](../../../CLAUDE.md)):

- `samples.rs`: each builds, with a unique name and port; its text says what its entry says; it is
  as `fmt` writes it; a mistake in one names it and the line.
- `editor/src/samples.test.ts`: each builds through the real wasm core against the live catalog;
  its names are unique, each is one of a server, a clock or a file handler, servers on ports of
  their own; its endpoints, clocks and file handlers are as many as its document's `request`,
  `every` and `on_file` templates; its capabilities ask for nothing unknown and no `Spawn`, and
  for the secrets and optional permissions its entry names, and its `flow(…)`'s `keep` and
  `limits` are the limits the deploy asks for.
- `editor/e2e/sweep.e2e.ts`: each deploys from its text with `holon deploy` to the real server,
  its port moved, and a request sent to it is found in its log; then it is removed. Four samples
  to a test, each with a limit of its own; a sample `samples.rs` lists with no test fails the
  sweep's first test, which reads the list from `holon new --help`.
- `editor/e2e/samples.e2e.ts`: the flows page lists every sample; a sample is opened and deployed
  through the editor, its consent screen included, only for what the editor alone shows.

## 3. Measurements, run by hand

None of these fail on a slower build; they print numbers. See [Measuring](measuring.md).

| Test | Run with | Measures |
|---|---|---|
| `request_throughput` | `cargo test --release -p holon -- --ignored request_throughput --nocapture` (`HOLON_PERF_SECS`) | requests a second, p50 and p99 at 1, 8 and 64 threads, beside 30 other deployments, in process |
| `profile_one_route` | `HOLON_PROFILE=hello\|notes\|crunch HOLON_PROFILE_N=2000 cargo test --release -p holon -- --ignored profile_one_route`, under callgrind | one route, repeated, for a profiler |
| `measure_cache_memory` | `cargo test --release -p holon -- --ignored measure_cache_memory --nocapture` (Linux, glibc) | each cache's bytes in use (`mallinfo2`) against what it counts |
| `measure_log_memory` | `HOLON_MEASURE_LOG=path/to/slug.jsonl cargo test --release -p holon -- --ignored measure_log_memory --nocapture` (Linux, glibc) | a log's entries' bytes in memory against the lines they were written as (1.1 to 3.6 times, on the soaks' logs) |
| `what_a_call_costs` | `cargo test -p holon-module --test js_engine -- --ignored` | a js call's cost, cold and warm |

## 4. Gaps

Every test was read against §2's rule on 2026-11-11: five in six still hold a case, not a class.
The classes they are examples of, the generic test conceived for each, the order to take them in
and the holes in the class-level tests that exist are in
[the test suite review](../../L4s/test-suite-review-L4.md).

Known, and not yet covered:

1. The caches against real memory: only by hand, and it asserts nothing; a return to 2.8–7.8 times
   their size would pass CI.
2. The counting rule (D2) has no tripwire of its own, only the unrecorded tests.
3. The directory sync after a cut-back's swap.
4. The soak's flat lines (memory, threads, files, latency): no automated check; the soak script is
   not in the repo.
5. Tallies written by the syncer when only they changed, across a real restart.
6. One end-to-end isolation check (`nothing_a_run_computes_holds_up_the_data_plane`, a request
   beside long runs) and no latency check: the cross-deployment throughput figures come from `wrk`
   runs by hand.
7. The differential harness predates most of the library's leaves (its `LEAVES` list has the
   older ones the library changed, `slice`, `index_of`, `json_stringify`, but not `sort`, `flat`,
   `merge` or the date and math leaves) and runs no case through holon-host's sourced resolver;
   `differential.sh` builds only from `5f29d1d` on.
10. The plan against the walk on generated graphs draws only `add`, `subtract`, `divide` and
    `guard`, with fixed inputs: nested composites, folds and maps, `coalesce`, text and drawn
    inputs (NaN, `-0`, absent) are held only by the samples (G4).

## 5. Working on a grid

A fix loop runs only what the change touches; the complete round runs before the commit.

### Some rows alone: `HOLON_GRID_ONLY`

The grids (the handler grid of each block in `semantics.rs`, its sites, the list grid, the waits
grid) take `HOLON_GRID_ONLY="key=value;key=value"`: only the rows whose fields have those values
run, each checked as in the whole grid. A row's fields:

| Grid | Keys |
|---|---|
| handler grids, sites | `shape`, `mark`, `condition` |
| list grid | `shape`, `method`, `form`, `kind` |
| waits grid | `above`, `wait`, `past`, `uses`, `starter` |

```
HOLON_GRID_ONLY='shape=before a return;condition=notes[req.json.k] === "v"' \
  cargo test -p holon --bin holon -- --ignored --exact --nocapture \
  tests::semantics::a_clocks_handler_does_what_its_text_says
```

Each failing row ends with the value that reruns it alone (`[rerun alone: HOLON_GRID_ONLY='…']`).
A key the grid doesn't have, or values no row has, fail at once. Such a run is a partial round:
it says so in a banner at its start and its end, and skips what needs the whole grid (a debt or
a known fault still seen somewhere, the grid's size, every kind of finding still shown). It fails
under CI (`CI` set), so it never stands for a complete round there; a check script runs the
grids with `env -u HOLON_GRID_ONLY`. The 35 clock rows above take 10 s; the nine full grids
together took 65 minutes (debug, 2026-11-28).

### The complete round's grids: `--profile grids`

The grids run in the `grids` profile (the workspace's `Cargo.toml`): release's optimisation with
the debug build's own checks kept for the workspace's crates (`debug_assert!`, overflow checks),
so a grid run there catches what a run in debug catches. The dependencies' debug assertions stay
off: on under optimisation, they overflowed a test thread's 2 MiB stack
(`a_flow_reads_and_writes_bound_folders_and_its_runs_verify` and the small grids, 2026-11-28;
plain release, release with overflow checks, and the checks on for the workspace alone all
passed). Which dependency is unchecked. Give it its own target folder, as it builds apart:

```
CARGO_TARGET_DIR=…/hg cargo test -p holon --bin holon --profile grids -- --ignored --exact …
```

Times on this machine (16 cores, 2026-11-28, each alone unless said):

| What | debug | `grids` profile |
|---|---|---|
| A fresh build of the workspace's tests | (incremental, 133 s) | 639 s |
| The small grids (nine) | 1,143 s | 190 s (172 s with 16 workers) |
| The full grids (nine) | 3,917 s | 2,341 s (1,859 s with 16 workers) |
| The full route grid alone (84,000 runs) | — | 117 s |
| `audit_leaves` | 279 s | 142 s |
| The server's unit tests | 292 s | 84 s |
| `printer_ends` | 251 s | 216 s |

The full grids gain less than the small ones because the nine run at once, each with its own
workers, on the same cores: the route grid takes 117 s alone and 1,930 s beside the others. `HOLON_GRID_WORKERS=N`
sets a grid's workers (default: the cores, at most 8).

The online `grids` job (`.github/workflows/heavy.yml`) runs them the same way: in the `grids`
profile, with `HOLON_GRID_WORKERS` set to the runner's cores, and its build cache under a key of
its own, since that job now builds nothing in debug. The `records` job still runs in debug.

### The machine's ports

A connection a grid's run opens takes one of the machine's outgoing ports (16,384 here, from
49152), and a connection closed the plain way keeps its port two minutes after (TIME_WAIT). A
grid's runs talk to the tests' far sides (the counting server, the queue and mail stand-ins): the
full route grid's 84,000 runs make 4,640 calls, 2,631 queue requests and 2,630 mails (alone, in
two minutes), and each grid prints its count. The grids' own requests to the server go in process
and open none, but for the websocket grid's: a connection a message, 85,240 of them. While the far
sides closed the plain way, the nine grids run fast held every port, a call failed to connect (os
error 10048, `AddrInUse`, shown by a probe of the counting server: 6,497 of 43,000 calls in 20 s),
and other work on the machine could not connect either. So every far side of the tests ends a
connection with a reset once its client has closed (tests.rs `close_without_time_wait`,
`serve_closing`; the SMTP sink; the websocket grid's client): no side keeps it in TIME_WAIT, and no
answer is lost, since the client has read it whole before it closes. A grid then holds a port only
while a connection is open: at most its workers times a run's calls at once to one host (6), plus a
websocket each, some 900 for the nine grids at 16 workers, whatever the speed. Checked: the full
route grid alone left no TIME_WAIT at its far sides' ports (sampled every 10 s), where before the
change it left 8,400 and rising; all nine full grids together then left the machine at 113 to 2,205
TIME_WAITs, nearly all other work's, and 622 once at a stand-in of their own as they began. A test
that adds a far side of its own ends its connections the same way. The tests leave the machine's
TCP settings (port range, wait) as they are.

### The marks: what a group of tests holds true

Every group of tests names the documents it holds true, in a `**Marks:**` line at its head: a
document under docs/ and a heading in it, by the heading's number or its words, several parted
by `;`:

```
//! **Marks:** docs/LANGUAGE.md#6; docs/engineering/themes/testing.md#5
```

A group is an integration-test file (`crates/*/tests/*.rs`), a module of the server's tests
(`crates/holon/src/tests.rs` and each `crates/holon/src/tests/*.rs`), a crate's tests in its own
source (marked at the crate's root, `lib.rs` or `main.rs`), or the vendored tiny_http (marked in
its `PATCHED.md`). A group with no mark, or a mark naming a document that isn't there, one marked
`holon:dev-phase-only`, or a heading the document lacks, fails
`cargo test -p holon-author --test marks`. A group's **Guards:** notes stay as they are; its mark
says which documents they hold true. The groups of one mark, each with the command that runs it:

```
HOLON_MARK=docs/LANGUAGE.md#6 cargo test -p holon-author --test marks -- --nocapture
```

A document alone (`HOLON_MARK=docs/LANGUAGE.md`) takes all its headings. A mark on each single
test is left for later; the editor's tests (vitest, Playwright) are not marked yet either.
.github/what-changed.sh still decides by its file rules, not by marks: a document changed runs no
test, and a test's mark doesn't make the files it reads run it.
