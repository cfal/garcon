# Ledger verification notes

These checks cover the ledger owner. They do not claim that provider,
controller, search, or browser diagnostics and waits have been audited here.

## Permanent warnings (TLV5-OBS.01)

| Site | Context and privacy check |
| --- | --- |
| [Native adoption](../src/adoption.rs#L374), [original adoption](../../../server/controller/ledger/adoption.ts#L153) | Source failure reports chat, provider, phase and diagnostic code/name, not the provider message or native source contents. A listener failure uses a fixed notification-failure code. [The adoption storage test](storage/adoption.rs#L444) injects a source failure and verifies the warning metadata. |
| [Native permission projection](../src/presentation.rs#L57) | The omitted-request warning includes only chat, view and ordinal. [The projection test](../src/presentation.rs#L246) asserts the exact warning for a malformed requested tool. |
| [Native slow writes](../src/write_timings.rs#L137), [original slow writes](../../../server/controller/ledger/write-timings.ts#L40) | The staging context contains only chat, view, first ordinal, row count and UTF-16 payload length; promotions carry chat and view only. Neither logger gets rows from those callers. The native test feeds a private notice through the real staging context and compares the complete emitted diagnostic at the threshold. |
| [Native storage](../src/store.rs#L686), [original storage](../../../server/controller/ledger/store.ts#L939) | Failed eviction and passive checkpoint warnings contain the chat and storage error. They have no row input, but pass through raw storage errors; they do not guarantee a code-only diagnostic. |
| [Native discard](../src/staging_views/state.rs#L274), [original discard](../../../server/controller/ledger/staging-views.ts#L139) | Reports the chat and storage error, never the staged row. An abandoned generation is not a cleanup warning. Raw storage error formatting is not independently audited for privacy. |
| [Native deletion](../src/store/cleanup.rs#L116), [original deletion](../../../server/controller/ledger/store.ts#L884) | The retry warning carries a filesystem error, no transcript input. It lacks a structured chat/error field set on both stacks. |

The fence projection separately uses [cause name and code](storage/error_diagnostics.rs#L17).
The raw storage errors and deletion context above are not credited as a
complete typed-warning proof. The shared handoff/provider warning gaps are
tracked in the [CTS map](cts-coverage.md).

## Readiness (TLV5-OBS.04)

| Surface | Explicit evidence |
| --- | --- |
| [Stored replay](storage/replay_views.rs#L197) and [held anchor reads](../src/store/anchors/tests.rs#L103) | The tests await the returned page or an addressed hold, then change the committed view or frontier. Neither infers completion from identical reads. |
| [Native Reload suite](../../../integration-tests/tests/server/native-transcript-reload.test.ts#L45) | Turn terminals, a named history row, the persisted session ID, and addressed socket and page outcomes delimit reads. The bounded polling helper waits for the required assistant row, not stable pages. |
| [Reconnect suite](../../../integration-tests/tests/server/reconnect-transcript.test.ts#L344) and [continuation recording](../../parity/scenarios/chat-ledger-replay-continuation.json) | Exact subscribed frames and a returned watermark/cursor determine completion and replay scope. The recording reuses the captured numeric continuation after restart. |
| [Activity recovery](../../../integration-tests/tests/server/chat-activity-recovery.test.ts#L22) and [repeated handoff](../../../integration-tests/tests/server/repeated-agent-handoff.test.ts#L46) | Waits target actual terminal/socket observations, a durable ownership journal fact, or named history content; bounded predicate polling is not an equal-pages heuristic. |

The [core static guard](../../../scripts/__tests__/integration-assertions.test.js)
rejects the equal-page helper in the named ledger release suites, including
an aliased import. It does not certify arbitrary custom wait implementations.

## Ledger test quality

- Held reads use the [actual entry into the anchor batch](../src/store/anchors/tests.rs#L103).
  [Deleted-during-adoption coverage](storage/adoption.rs) holds the ownership
  check itself, not a scheduled approximation of it (TEST.02, TEST.04).
- The [seeded reader model](storage/view_reader/model.rs) compares chat, view
  and ordinal order, including replacement and replay. The storage
  presentation, replay and producer assertions use substrings for diagnostic
  text or sentinel exclusion, not to identify a durable occurrence (TEST.03).
- The [pinned-prefix test](storage/replay_views.rs#L259) drives explicit
  continuation and the final ownership fence; [the continuation recording](../../parity/golden/chat-ledger-replay-continuation.json)
  captures a real page, settles the append, restarts, and separately checks
  the fixed suffix and post-watermark catch-up (TEST.05).
- The pre-existing startup test polls [actual trash removal](storage/activity_startup.rs#L185)
  within a deadline. It does not use absence of change as a readiness signal.

## Ledger mutation matrix (TLV5-TEST.01)

Eight exact inverse edits were verified on the tree based on `2a8b07f73ee`.
Each edit had to compile and fail its named test at the expected assertion.
Each file was restored byte-for-byte, with a fresh timestamp, before the
next edit. The restored ledger suite and all-target Clippy passed.

| Exact inverse | Named regression | Observed failure |
| --- | --- | --- |
| [Corruption and query predicates](../src/failure_fences.rs#L129): OR becomes AND | [`sqlite_corruption_during_a_write_fences_reads_even_in_autocommit`](storage/failure_fences.rs#L142) | A read-unsafe write tries connection recovery instead of keeping the read fence. |
| [Replay watermark](../src/view_reader.rs#L156): `through < after` becomes `through <= after` | [`caught_up_replay_returns_an_empty_append_at_the_same_cursor`](storage/view_reader.rs#L70) | A watermark equal to its cursor is rejected as preceding it. |
| [Replay progress](../src/view_reader.rs#L176): `after < through` becomes `after > through` | [`replay_rejects_a_missing_page_below_the_committed_watermark`](storage/view_reader.rs#L92) | Missing rows return an empty successful append below the committed watermark. The companion mounted test was already verified in `a046084c4`. |
| [Activity read drop](../src/store/activity.rs#L88): keep cancelled rather than live tokens | [`bounds_activity_read_admission_and_reuses_a_dropped_slot`](../src/store/activity.rs#L419) | After one reader is replaced, the tenth read waits instead of rejecting. |
| [Delete rename](../src/store/cleanup.rs#L99): suppress errors other than `NotFound` | [`deletion_reports_a_rename_failure_without_losing_the_ledger`](storage/activity_startup.rs#L87) | The real rename failure is reported as success. |
| [Staging accounting](../src/staging_views/state.rs#L48): `rows += 1` becomes `rows *= 1` | [`staging_batch_diagnostics_count_each_encoded_row_and_its_utf16_units`](../src/staging_views/state.rs#L370) | Reported row count stays at zero. |
| [Staging UTF-16 cap](../src/staging_views/state.rs#L209): strict bound becomes inclusive | [`staging_yields_before_the_next_row_at_the_exact_payload_budget`](../src/staging_views/state.rs#L458) | A third row joins a full batch, so staging finishes without yielding at the cap. |
| [Producer subscription](../src/producer_lease.rs#L59): retain when closed instead of open | [`retains_binding_cleanup_until_close_and_releases_it_exactly_once`](storage/producer_lease.rs#L213) | Binding cleanup releases before close. |

Earlier warden-survivor runs verified twelve initial edits (`fc1654846`),
twenty-one additional edits (`0f6673fd2`), and the two second-sample survivors
(`a046084c4`). The fresh matrix above is a targeted recheck, not a rerun of
every variant. The [snapshot conjunction proof](unit-coverage.md) still
documents the sole equivalent survivor: both predicates observe the same
cached current view without a yield. Broader regression and mutation
inventories remain out of scope for this ledger sample.
