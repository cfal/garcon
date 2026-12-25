# Event Loop And Storage Boundaries

What may run on the controller and executor loops of the shipped Rust server,
what must leave them, and which primitive owns each kind of work. The decisions
are [ADR-017](DECISIONS.md#adr-017-one-core-thread),
[ADR-022](DECISIONS.md#adr-022-the-controller-and-the-executor-are-separate-crate-graphs),
[ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order),
[ADR-034](DECISIONS.md#adr-034-contain-a-panic-where-the-original-catches-its-error-and-release-state-by-guards)
and [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage); the
enforceable rules are in [RULES.md](RULES.md).

## One Loop Per Role

Each server binary calls `run_on_server_thread`
(`crates/garcon-base/src/runtime_thread.rs`): a dedicated thread with the 8 MiB
`SERVER_STACK_BYTES` stack, a current-thread Tokio runtime from
`build_server_runtime`, and one `LocalSet` that every local task runs on.

`garcon-controller` runs Local as a `garcon-executor --managed-local` child on
its own loop (ADR-037), supervised from the controller's `LocalSet`
(`crates/garcon-controller/src/server/local_executor.rs`). No process runs the
controller and an executor on one loop. `garcon-executor`, whether managed or
remote, runs the worker on its own server thread and runtime
(`crates/garcon-executor/src/cli.rs`).

Loop state is owned with `Rc`, `Cell` and `RefCell`; `Arc` and `Mutex` are only
for state shared with worker threads, links or FFI. No `RefCell` borrow spans an
`.await` (`clippy::await_holding_refcell_ref` is denied), and an async port used
through a reference is `#[async_trait(?Send)]` behind `Rc<dyn Trait>`. Other
threads receive owned input and return a result; they never touch loop state.

Observable order is the per-chat, per-socket contract order of
[ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order), not a
scheduler interleaving. `microtask_hop` and `spawn_started`
(`crates/garcon-base/src/event_loop.rs`) stay only where a documented contract
or a shutdown-registration boundary needs the original's first `await`.

### Retained Scheduler Hops

The table lists the remaining production scheduler hops and their witness
tests. A grouped row names the sites covered by the witness; it does not imply
that each site was proven necessary in isolation.
Two helpers add a hop only when the awaited work is ready on its first poll:
`await_microtask` in garcon-agents-acp `runtime_helpers.rs` and
`await_promise` in garcon-agent-opencode `request_control.rs`. The table has a
row for each call to them. Remove a hop only together with its test, and only
once the order or boundary the test checks is no longer required.

| Crate | Site | Witness test |
| --- | --- | --- |
| garcon-execution | `runtime_router/launch.rs` `launch_settled` (both hops) | `publishes_session_creation_before_{start,resume,compaction}_releases_its_reservation` (garcon-controller) |
| garcon-execution | `agent_registry/transcript_commits.rs`, run-ended listener | `delegated_startup_notice_uses_the_committed_failure_without_its_diagnostic` (garcon-controller) |
| garcon-execution | `command_ledger/chat_deletion.rs` `cancel_chat_deletion` | `cancelled_chat_deletion_suspends_between_ready_receipt_publications` |
| garcon-execution | `chat_execution_coordinator/stop.rs` `abort_session` | `shutdown_waits_after_a_ready_abort_before_retiring_the_attempt` |
| garcon-chats | `inter_agent_message_controller.rs` `deliver` | `discarding_the_source_immediately_after_request_suppresses_the_message_outcome` |
| garcon-http | `server_event_wiring/lifecycle.rs` `release_ownership` | `terminal_processing_includes_a_control_turn_waiting_for_retirement` |
| garcon-http | `server_event_wiring/lifecycle.rs` `handle_finish`, `handle_failure`, `mark_public_terminal` | `child_terminal_fans_out_the_parent_result_before_followup_child_idle` |
| garcon-http | `ws/server_sockets.rs`, browser receive loop | `buffered_dispatch_settles_the_first_hop_before_the_second_message` |
| garcon-http | `routes/auth.rs` `logout` | `logout_takes_the_guard_inline_but_awaits_before_starting_the_write` |
| garcon-link | `noise_ws/websocket.rs`, receive drive | `what_a_message_queues_runs_before_the_next_message_of_the_same_read_is_applied` |
| garcon-stores | `settings/store.rs` `mutate` | `lets_the_locked_registry_callback_observe_a_deletion_after_route_validation` (garcon-http) |
| garcon-stores | `auth/service.rs` `change_credentials` | `credential_change_keeps_admission_when_the_body_rejects_inline` (garcon-http) |
| garcon-stores | `auth/store.rs` `snapshot` | `auth_reads_that_straddle_an_uncertain_write_preserve_the_storage_fence` (garcon-http) |
| garcon-stores | `auth/token.rs` `verify_upgrade_token_claims` | `rechecks_shutdown_after_async_authentication_before_admitting_the_browser` (garcon-http) |
| garcon-runtime | `agents/integration_registry.rs` `stop` | `panicking_provider_lifecycle_settles_waiters_rolls_back_and_can_retry` |
| garcon-runtime | `terminals/terminal_manager.rs` `terminate` | `a_create_started_right_after_a_terminate_queues_behind_the_released_lock` |
| garcon-remote-client | `remote_client/cli_dispatcher.rs` `request` | `settled_delegated_route_replies_from_a_continuation` |
| garcon-search | `transcript_search_service/ingest.rs` `drain_ingest` | `unavailable_indexer_does_not_drain_the_entire_backlog_in_one_poll` |
| garcon-agents-common | `shared/shared_probe.rs` `shared_probe` | `keeps_an_immediately_ready_probe_shared_until_its_continuation` |
| garcon-agents-common | `cli_update/latest_version.rs` `get` | `shares_an_immediately_failed_lookup_with_the_next_caller_in_the_same_poll` |
| garcon-agents-common | `cli_update/bounded_command.rs` `collect` | `buffered_output_does_not_drain_in_one_poll` |
| garcon-agents-acp | `client.rs` `connect` | `shutdown_signals_a_child_mid_connect_and_confirms_its_exit` |
| garcon-agents-acp | `agent_runtime/steering.rs` `AcpAgentRuntime::steer`, preparation (`await_microtask`) | `begins_preparing_a_steer_in_its_callers_step_and_runs_nothing_past_its_first_await` (garcon-agent-antigravity) |
| garcon-agents-acp | `turn_prompts.rs` `with_steer_slot` (`await_microtask`) | `retains_the_steer_slot_until_an_already_settled_delivery_is_awaited` |
| garcon-agent-antigravity | `auth.rs` `refresh_listing`, after the models listing | `defers_listing_eviction_after_an_immediate_cli_refusal` |
| garcon-agent-claude | `integration.rs` `ClaudeSingleQuery::run` | `cancelled_single_query_does_not_create_a_working_directory` |
| garcon-agent-amp | `cli.rs`, steer delivery (both hops) | `keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack` |
| garcon-agent-factory | `models.rs` `get_catalog` | `retries_catalog_discovery_after_a_missing_binary_fallback_expires` |
| garcon-agent-opencode | `endpoint_coordinator.rs` `track_protected_native_work` (`await_promise`) | `a_ready_protected_operation_starts_inline_but_settles_after_the_caller` |
| garcon-agent-opencode | `runtime.rs` `run_request` (`await_promise`) | `a_refused_immediate_deletion_is_retained_after_the_cleanup_yields` |
| garcon-agent-opencode | `runtime/turns.rs` `run_turn_request` and `runtime/events.rs` `complete_prompt_request`, which wraps it (`await_promise`, nested) | Joint-removal witness: `an_immediately_answered_prompt_completes_after_the_start_returns` fails when both nested `await_promise` calls are removed; removing either alone did not fail this test. |
| garcon-agent-opencode | `steering.rs` `deliver_to_provider` (`await_promise`) | `a_preparation_that_settles_at_once_submits_after_the_caller_yields` |
| garcon-agent-opencode | `global_event_listener.rs` `read_events` | `resumes_the_delivery_waiter_between_buffered_events` |
| garcon-agent-pi | `lazy_runtime.rs` `get_runtime`, cached runtime | `aborts_an_active_runtime_turn_while_cancelling_a_matching_queued_turn` |
| garcon-agent-pi | `lazy_runtime.rs` `get_runtime`, loader | `publishes_an_immediately_loaded_runtime_after_the_callers_poll` |
| garcon-agent-pi | `rpc_runtime/retirement.rs` | `retires_an_already_exited_process_after_the_callers_stack` |
| garcon-agent-pi | `rpc_runtime/steering.rs` | `keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack` |

## The Trade-off ADR-035 Keeps

One wanted property is synchronous committed success: when `publish()` returns,
the row is committed and survives a process crash, so everything that follows
may rely on it. The other is a loop that never waits for disk. Moving the
connection to another thread resolves nothing: either the loop waits for the
commit and can still be stalled by the disk, or `publish()` returns before the
commit is known and every consumer waits for a later acknowledgement.

The shipped decision keeps `publish()` synchronous on a warm `WAL`/`NORMAL`
writer. A warm single-row commit or bounded read measured a p99 below 0.2 ms on
Linux ext4, a Linux bind mount and native Windows. With no `await` inside a
publish, "check, write, update state, register for broadcast" is atomic for free
and two publishes for one chat never overlap.

The commit consumers that rely on that durability are browser `chat-messages`
fanout; the metadata index of previews and run outcomes; search synchronization;
session listeners into the chat registry (`chats.json`); the remote producer
acknowledgement and its settled frontier; permission state and actionability;
run-end listeners, ownership release and queue transitions; and embedded-command
dispatch.

The accepted residual, stated in ADR-035: an operating system stall of a warm
read, write or fsync still pauses the loop, no timeout bounds file I/O, and an
external reader can grow a chat's WAL.

## Choosing The Primitive

`TranscriptLedgerStore::new_managed` is the store constructor, so the table
assumes managed residency.

| Work | Owner | Where it runs |
| --- | --- | --- |
| Warm committed append or bounded read on an installed chat ledger | Inline call under a `LedgerPin` | Controller loop |
| Cold open and probe, idle eviction, explicit close, trash deletion, `HandoffFull`, staging batches, abandoned-staging cleanup | Managed ledger lifecycle (`crates/garcon-ledger/src/blocking_store.rs`, `crates/garcon-ledger/src/store/residency.rs`) | Blocking pool, at most four ledger opens at once |
| Legacy ledger migration build and verification | `LedgerMigration` (`crates/garcon-ledger/src/migration.rs`) | One `ledger-migration` thread, started only when a legacy ledger needs it and joined when its queue drains; its prepare and cutover file steps run on the blocking pool under the chat's `Migrate` checkout |
| Background checkpoints | `PassiveCheckpoints` (`crates/garcon-ledger/src/store/passive_checkpoint.rs`) | Blocking pool, on a separate connection, at most two at once |
| Idle maintenance of a ledger-v4 chat: sealing tail rows into zstd blocks, `incremental_vacuum`, and a best-effort WAL `TRUNCATE` | `maintain_if_idle` (`crates/garcon-ledger/src/store/maintenance.rs`), started by the idle-trim loop under a `Maintain` checkout | Blocking pool, on the checked-out writer, at most 8 blocks and 1,024 freed pages per step |
| `last_run_outcome` | Read-only activity worker (`crates/garcon-ledger/src/store/activity.rs`) | Blocking pool, indexed marker lookup on v4, 256-row pages on legacy |
| Handoff `rows_after` | `scan_rows_after` on the pinned warm connection | Loop, in bounded pages with a yield between pages |
| Resend candidates and input composition | Connection-local resend cache (`crates/garcon-ledger/src/input_composition.rs`) | Loop on a cache hit; the exact SQL scan on a miss |
| `tickets.sqlite` | Private SQLite worker (`crates/garcon-stores/src/private_sqlite/worker.rs`) on `OwnedWorker` (`crates/garcon-base/src/owned_worker.rs`) | One FIFO thread per database |
| `workflows.sqlite` with one attached run journal, `workflow-runs/<id>/journal.sqlite` | Workflow worker, `Worker<WorkflowStore, WorkflowCommit>` in `crates/garcon-stores/src/workflows/service.rs` | One thread, `garcon-workflows-db`. A statement waits up to 5 s for a lock that another program holds on `workflows.sqlite` or the attached run journal, such as a `VACUUM INTO` backup. After that it fails with `WORKFLOW_STORAGE_UNAVAILABLE` and closes the store. Creating a run begins `EXCLUSIVE`, so its wait ends before the last check whether a scheduled run may still start. Other saves begin `IMMEDIATE` and wait when they commit. A call attaches its run's journal to the central connection and detaches it before another run is selected. Run progress writes such as commits, claims, settlement and signals use a reserved lifecycle class. |
| Derived search index | `garcon-search` | Search workers |
| Provider native SQLite logs, such as `ShellNativeStore` (`crates/garcon-agent-shell/src/native_store.rs`) | Off-loop worker, under the same rule as the controller stores | Worker thread |
| Pure CPU or serialization transform of stored rows or large payloads | `TaskWorker` (`crates/garcon-base/src/task_worker.rs`) | Its own thread |
| Incremental passes that must touch loop-owned state | `EventLoopSteps` (`crates/garcon-base/src/event_loop.rs`) | Loop, one turn per pass |
| A bounded synchronous operating system, filesystem or CPU call | `tokio::task::spawn_blocking` | Blocking pool |

`TaskWorker` suits a pure whole-transcript transform: an export, a share, a
handoff artifact or token fitting. Feed it rows as the ledger stores them and
take its output as bytes, so the loop neither decodes nor serializes the
transcript.

`EventLoopSteps` suits a pass that must touch `Rc` or `RefCell` state, or work
that arrives incrementally from I/O: a history import, a ledger reload, a
handoff continuation. Create one named instance per operation
(`EventLoopSteps::new("<operation>")`) and share it across the consecutive
passes with `for_each`, `try_for_each`, or `due` followed by `next().await`.
Once a pass has spent its 10 ms budget, `next()` yields to the loop; a pass that
took 50 ms or more is reported with the operation's name. Revalidate watermarks,
generations and ownership after every pass.

`spawn_blocking` suits one bounded synchronous call: a trash rename or orphan
sweep, an asset's compressed encoding, password hashing,
an executable lookup on `PATH`. Never detach one that holds a workspace or chat
file handle across teardown or rename.

## Managed Ledger Invariants

### Pins

- A workflow takes its pin on its async path, before its synchronous section:
  `ensure_open_pinned(key)` where creating the ledger is authorized, and
  `probe_existing_pinned(key)` for an existing-only lookup, which returns `None`
  without creating anything.
- A synchronous callback, such as a producer publish, a permission reply, a
  queue admission or a commit fanout, never cold-opens or evicts. It uses a pin
  its workflow already holds, or `pin_installed(key)`, which pins an installed
  writer synchronously and never opens one.
- A pinned chat is never evicted. Idle writers beyond the cache size, 10 by
  default, are retired while unpinned; the cap is exceeded temporarily rather
  than breaking a pin. An open still settles when its requester is gone, and one
  that finishes after a delete is closed.

### Checkout Exclusivity

There is one `ConnectionEntry` per chat incarnation: the store epoch, the chat
ID and the chat's lifetime. A checkout takes it. The slot is marked exclusive
before the loop yields, with a `CheckoutReason` of `EvictIdle`, `Close`,
`Delete`, `HandoffFull`, `StageBatch`, `Maintain` or `Migrate`
(`crates/garcon-ledger/src/store/residency/checkout.rs`). Admitted uses drain,
then the writer itself moves to the blocking job, so no loop write and no second
open runs on that chat while it is checked out. `HandoffFull`, `StageBatch` and
`Maintain` return the writer; `EvictIdle`, `Close` and `Delete` retire it.
`Migrate` retires the cached connection, activity readers and passive
checkpoints before preparation, cutover or dual-file recovery. The off-loop
job is never a second serving writer on a chat.

A `Maintain` checkout starts only for an idle ledger-v4 chat, with no pin and
none pending, once both its last use and the drop of its last pin are at least
five seconds old, whose tail holds a complete block (64 rows or 512 KiB) or
whose freelist exceeds 64 pages, and which has no write fence, open failure or
suspended maintenance. One predicate decides this for the maintenance
candidate, the checkout and idle eviction. Every idle writer counts toward the
cache size; eviction takes the oldest idle writer without due maintenance first
and falls back to the oldest due one, whose figures a later cold open
recomputes. The idle-trim loop rechecks cache pressure before every bounded
maintenance step, so a maintenance backlog never postpones eviction, and a
writer-returning checkout keeps the time the chat's last pin dropped. A step that rolls back cleanly, or that seals and frees nothing
while still due, suspends maintenance for that writer instead of fencing the
chat or retrying.

### Pragmas

- A cold open runs off the loop with `busy_timeout = 5000`, set before
  `journal_mode = WAL` so setup can wait for a connection that holds the
  database exclusively, then `synchronous` and `foreign_keys`
  (`crates/garcon-ledger/src/connection_setup.rs`). The read-only activity
  connection keeps that wait; the background checkpoint connection uses
  `busy_timeout = 0`.
- Before staging cleanup, a v4 cold open validates block coverage, the last
  block's extent, hot-tail continuity and the current view's content boundary.
  The tail count and byte sum also seed maintenance. When the legacy file
  and a migration receipt remain, cold open verifies lookup facts and
  provider activity for the entire current view, including later appends or
  a replacement view. For the original view it also checks the migrated
  prefix against the receipt. This runs before read or write admission,
  without waiting for the background scan or for legacy deletion.
- `configure_warm_writer` switches the installed warm writer to
  `busy_timeout = 0` and `wal_autocheckpoint = 0`. Automatic checkpoints, which
  measured 5 to 28 ms about every 168 rows, no longer run on the loop.
- A checked-out writer keeps the warm settings, except that `HandoffFull` sets
  `busy_timeout = 5000` around `PRAGMA wal_checkpoint(FULL)` and `Maintain` sets
  it around the seal and vacuum, then returns it to 0 for its WAL `TRUNCATE`.
  `HandoffFull`, `StageBatch` and `Maintain` all call
  `restore_checked_out_writer` before the writer returns, whatever the outcome.
- Serving a legacy `ledger.sqlite` uses a read-only connection with the same
  connection-local warm settings, no journal-mode change, no staging cleanup
  and no checkpoint on close. Recovering a hot rollback journal or upgrading
  version 1 or 2 indexes requires a short writable connection before serving
  reads. Migration preparation can repair write
  permissions and must checkpoint the legacy WAL before copying rows.
  Handoff requests writable admission before closing its producer. This
  migrates a legacy ledger first or, without an upgrade service, returns
  `422 TRANSCRIPT_UNAVAILABLE` with cause `LegacyLedgerReadOnly`.

Never raise the warm `busy_timeout` and never re-enable `wal_autocheckpoint` on
an installed writer. Zero busy timeout bounds lock waits only, not disk I/O.

### Bounded Scans

No transcript scan may walk the whole history on the serving loop.

- `last_run_outcome` looks up the last indexed v4 activity marker or scans a
  legacy ledger newest first in 256-row pages. Both use the read-only worker,
  a fixed view and high watermark, and recheck the incarnation before returning.
  At most nine reads are admitted at once: one running and eight queued.
- Managed staging batches hold up to 500 rows or 2 MiB of UTF-8 payload.
  Both staging and whole-view read pages admit a single over-budget row
  alone so the next batch can make progress.
- Bounded replay and stored-row pages check a sealed singleton's recorded
  payload size before fetching the block. If it exceeds the remaining byte
  budget of a nonempty page, the next page reads it instead.
- The handoff boundary's `rows_after` runs on the pinned warm connection in
  pages bounded by 1,000 rows or 4 MiB of UTF-8 payload
  (`crates/garcon-ledger/src/store/read_pages.rs`). Every row is decoded, the
  loop gets a turn between pages, and the incarnation and head are rechecked
  afterwards. A corrupt row still fails closed.
- Resend candidates and input composition read the connection-local cache on
  `ConnectionEntry.memory.resend`: the window since the last stopping row and
  the eight most recent closed windows. A hit returns the exact candidates with
  no SQL. A managed open fills it off the loop; every committed append records
  into it. Seeding and view replacement install a cache built from the rows they
  commit, and a rehydration keeps the cache when the view and next ordinal are
  unchanged.
- A stopping row is a provider row that is not presentation-only, a
  `PermissionRequested` row, or a `RunEnded` row other than `Interrupted`. The
  candidates are the non-literal user inputs since that row, in ascending
  ordinal order.

An uncached read keeps the exact scan instead of truncating. After a failed or
skipped hydration, a rehydration that finds a different view or next ordinal, or
for a watermark older than the retained windows, the backwards SQL scan decodes
every row it visits up to the stopping row and fails closed on a corrupt row,
installing the same read or write fence as before. A corrupt row never fails an
open; the next resend or compose read that reaches it fails inside that fence.

One difference is disclosed: while a connection stays warm, external on-disk
corruption of a row the cache already skipped is not decoded again on a cache
hit. It is detected after a cold reopen, on a page or replay read, or on an
uncached watermark read. Rehydration is not a detection point, because it keeps
an unchanged view's cache.

### External Locks And WAL Growth

In-process handles never contend with the warm writer: it is the sole writer, a
background checkpoint is `PASSIVE` only, and the activity connection is
read-only. Any `SQLITE_BUSY` or `422` under normal in-process concurrency is a
defect, not contention, and a stop.

A reader alone can still take the WAL write lock: SQLite reads the WAL-index
header without a lock, and a reader that finds it torn by a commit in progress
takes the write lock for a moment to read it again (`walIndexReadHdr`). A warm
write that begins inside that moment fails at once. The background checkpoint
and activity connections therefore open through the off-loop VFS
(`crates/garcon-ledger/src/off_loop_connection.rs`), which wraps the default VFS
and refuses them the write lock, so SQLite retries their read instead. Such a
handle cannot run WAL recovery, so it opens only while the chat's warm writer is
installed. An external reader is not wrapped and can fence a warm write the same
way an external writer does.

An external writer lock is refused instead of waited for. An external
`BEGIN IMMEDIATE` makes a warm write fail at once with a write fence and a
non-retryable `422 TRANSCRIPT_UNAVAILABLE`; reads of prior rows still succeed
and other chats are unaffected. An external `EXCLUSIVE` lock fences reads and
writes. No retry is added.

WAL growth has no write refusal and no hard quota. A background checkpoint is
due once a writer has recorded 128 commits or 2 MiB of row bytes. Afterwards the
`ledger:checkpoint` logger warns when 4,096 or more frames remain
uncheckpointed or the log holds 8,192 or more frames (rate-limited to 2x growth
or 60 s intervals while lagged), and logs the recovery when
the lag clears. Close keeps its best-effort `PASSIVE` checkpoint; an incomplete
or failed one is diagnostic and never blocks close, delete or lease release.

The serving writer sets no `journal_size_limit`. With a limit, the warm commit
that restarts the WAL would also truncate the file on the loop, which measured
over 50 ms for a large WAL. A WAL therefore keeps its largest size while the
writer stays installed: a `PASSIVE` checkpoint copies frames but never shrinks
the file. Space is reclaimed off the loop under an exclusive checkout. Idle
eviction runs one `TRUNCATE` checkpoint with `busy_timeout = 0` in place of the
close-time `PASSIVE` one, and empties the WAL even when another connection keeps
the file open and so prevents SQLite from deleting it on close. The checkpoint
reports busy when another connection holds the checkpoint lock for a competing
checkpoint, holds the write lock (the checkpoint then runs as `PASSIVE` and
still reports busy), or pins WAL frames as a reader, that is, holds a snapshot
that still reads from the log; a snapshot taken after every frame was copied
does not block it. A busy result is not a failure: the writer closes at once
and the WAL keeps its size until a later eviction.

A chat that stays installed reclaims its WAL in idle maintenance: after the
seal and vacuum, a `Maintain` step whose WAL file exceeds 4 MiB runs the same
`TRUNCATE` with `busy_timeout = 0` (`try_truncate_wal`), under the same busy
rules, and a completed truncate resets the passive-checkpoint counters. The two
truncates never overlap, because a chat is either checked out for maintenance
or for eviction, and a chat evicted while its maintenance is due still gets the
eviction truncate.

## Shutdown And Handle Custody

The controller's close (`crates/garcon-controller/src/server/cleanup.rs`) runs
in this order:

1. Seal admission: workspace writes close, executors quiesce, handoffs stop,
   scheduled prompts and workspace features stop, and browser sockets drain.
2. Drain executor configuration and mutations, dispose the chat surface with
   its flushes while the sealed web listener keeps refusing new workspace
   writes with `503`, close executor sockets, stop the web and CLI listeners,
   and then close and join the transcript rendering worker.
3. Drain and seal each store owner, wait for admitted HTTP workspace writes,
   close workspace features and tickets, and wait for every persistence owner
   and flush. The ticket worker joins its thread here.
4. Close the ledger migration, cancelling its queue and in-flight build and
   joining its thread, then finish ledger retirement. `LedgerRetirement`,
   installed when the ledger opens, seals ledger admissions, seals and joins
   the activity readers and background checkpoints, checks out and physically
   closes every writer off the loop, joins the lifecycle tasks and waits for
   tracked trash removals. Closure that cannot be proven is
   `LedgerNotDrained`.
5. Finish search retirement. It closes the search index only after ledger
   retirement has settled, including when a cancelled startup or a dropped
   controller starts both retirements at once.
6. Release the `ControllerLease` last.

On `LedgerNotDrained` the lease is not released, and the ledger and the lease
are retained until the process exits. The derived search index follows the same
rule through `SearchRetirement`, installed when the search controller is created
and before its first initialization await: it waits for the search
controller's jobs, which returns at once after disposal drained them, and then
closes the search index, which waits for admitted deletions and filesystem work
and joins every worker, before it lets go of its lease. Its close resumes a
teardown that failed once; if a job outlives the drain deadline or the workers
still cannot be proven stopped, shutdown returns `SearchIndexNotReleased` and
retains the search controller and the lease until the process exits. A cancelled startup or a controller dropped without shutdown
retires search the same way before the lease can be released. An
already-joined failed JSON or metadata flush does not hold the lease. A drain phase has a deadline, 3 s in production;
an expired deadline cancels queued lock waits, never persistence that owns the
lock.

Every resource is owned as soon as it opens (`ControllerResources`), so a
cancelled or failed startup unwinds through the same close while still holding
the lease. Local executor disposal settles provider writes under the same lease,
before it is released.

On Windows a directory cannot be renamed or removed while a handle to a file in
it is open, so every SQLite and file handle on a chat or session directory is
closed and joined first. A delete retires the chat's background checkpoints and
activity readers, closes its writer, and only then renames the directory to
`.trash` on the blocking pool; the removal is joined before the lease is
released.

## Instrumentation And Gates

- `ActivityTracker::track_activity` and `with_activity`
  (`crates/garcon-base/src/event_loop_stalls.rs`) name the work that was
  running. The watchdog samples every 100 ms and logs a stall of 250 ms or more
  with those activities.
- `EventLoopSteps` reports a pass of 50 ms or more with its operation's name.
- On Windows, `HighResolutionTimerGuard`
  (`crates/garcon-base/src/timer_resolution.rs`) holds the 1 ms timer period:
  `run_on_server_thread` holds one for the life of the server thread, and
  `Controller::start` holds one for the controller's lifetime through shutdown
  and ledger retirement. On other systems it does nothing.
- `long-chat-responsiveness.test.ts` in `integration-tests/tests/server/` holds
  the mounted long-chat check in every execution lane.
- The [storage decision gate](../../.github/workflows/storage-decision-gate.yml)
  captures held ledger I/O and warm measurements on hosted Linux and Windows
  through `storage_decision_gate::captures_ledger_lifecycle_gate`, then scores
  the pair with `bun scripts/storage-serving-gate.ts` and `--option-a`: a p99
  under 25 ms for each probe family
  (authenticated request, correlated pong, append), progress before each held
  operation is released, zero refusals and timeouts, and the warm pragmas read
  back on live writers. Run it whenever controller storage residency, pragmas,
  scans or loop scheduling change.
