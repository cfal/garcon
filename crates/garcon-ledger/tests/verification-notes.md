# Ledger verification notes

These checks cover the ledger owner. They do not claim that provider,
controller, search, or browser diagnostics and waits have been audited here.

## Permanent warnings (TLV5-OBS.01)

| Site | Context and privacy check |
| --- | --- |
| [Native adoption](../src/adoption.rs#L374), [original adoption](../../../legacy/server/controller/ledger/adoption.ts#L153) | Source failure reports chat, provider, phase and diagnostic code/name, not the provider message or native source contents. A listener failure uses a fixed notification-failure code. [The adoption storage test](../src/tests/storage/adoption.rs#L444) injects a source failure and verifies the warning metadata. |
| [Native permission projection](../src/presentation.rs#L57) | The omitted-request warning includes only chat, view and ordinal. [The projection test](../src/presentation.rs#L246) asserts the exact warning for a malformed requested tool. |
| [Native slow writes](../src/write_timings.rs#L137), [original slow writes](../../../legacy/server/controller/ledger/write-timings.ts#L40) | The staging context contains only chat, view, first ordinal, row count and UTF-16 payload length; promotions carry chat and view only. Neither logger gets rows from those callers. The native test feeds a private notice through the real staging context and compares the complete emitted diagnostic at the threshold. |
| [Native storage](../src/store.rs#L686), [original storage](../../../legacy/server/controller/ledger/store.ts#L939) | Failed eviction and passive checkpoint warnings contain the chat and storage error. Neither warning echoes the seeded private row in the paired probe. It uses an actual open SQLite statement and authorizer refusal on Rust, and Bun method faults at the same operations; raw storage error text is not guaranteed code-only. |
| [Native discard](../src/staging_views/state.rs#L284), [original discard](../../../legacy/server/controller/ledger/staging-views.ts#L139) | An actual SQLite trigger refuses staging-row deletion on both stacks. Both warn once and preserve the staged row without printing its body; Bun also logs the trigger's raw text from the fence cause, which Rust omits. An abandoned generation is not a cleanup warning. |
| [Native deletion](../src/store/cleanup.rs#L123), [original deletion](../../../legacy/server/controller/ledger/store.ts#L884) | A deterministic overlong path at the filesystem boundary reaches the retry warning. Bun logs the path as well as the OS error; Rust logs only the OS error. The warning does not read transcript bodies and lacks a structured chat/error field set. |
| [Native generic history error](../../garcon-http/src/routes/transcript_history_error.rs#L80), [original generic history error](../../../legacy/server/controller/routes/transcript-history-error.ts#L21) | A synthetic unexpected failure passed to the route error boundary is echoed by both the history and generic HTTP loggers. Both public 500 replies omit its text. This is a shared forwarding gap, not proof that ordinary fenced reads leak. |

The fence projection separately uses [cause name and code](storage/error_diagnostics.rs#L17).
The [paired storage probe](../src/store/close_tests/diagnostic_tests.rs)
executes the [Bun oracle](oracles/storage-warning-privacy.ts). The
[native generic history probe](../../garcon-http/src/routes/transcript_history_error.rs)
exercises the same route error boundary. The two operator-visible log content
differences are pending in [known differences](../../../parity/known-differences.md#release-and-transport-behavior).
The raw errors above are not credited as a complete typed-warning proof;
the shared generic history and handoff warning gaps remain in the [CTS map](cts-coverage.md).

## Readiness (TLV5-OBS.04)

| Surface | Explicit evidence |
| --- | --- |
| [Stored replay](../src/tests/storage/replay_views.rs#L197) and [held anchor reads](../src/store/anchors/tests.rs#L103) | The tests await the returned page or an addressed hold, then change the committed view or frontier. Neither infers completion from identical reads. |
| [Native Reload suite](../../../integration-tests/tests/server/native-transcript-reload.test.ts#L45) | Turn terminals, a named history row, the persisted session ID, and addressed socket and page outcomes delimit reads. The bounded polling helper waits for the required assistant row, not stable pages. |
| [Reconnect suite](../../../integration-tests/tests/server/reconnect-transcript.test.ts#L344) and [continuation recording](../../../parity/scenarios/chat-ledger-replay-continuation.json) | Exact subscribed frames and a returned watermark/cursor determine completion and replay scope. The recording reuses the captured numeric continuation after restart. |
| [Activity recovery](../../../integration-tests/tests/server/chat-activity-recovery.test.ts#L22) and [repeated handoff](../../../integration-tests/tests/server/repeated-agent-handoff.test.ts#L46) | Waits target actual terminal/socket observations, a durable ownership journal fact, or named history content; bounded predicate polling is not an equal-pages heuristic. |

The [core static guard](../../../scripts/__tests__/integration-assertions.test.js)
rejects the equal-page helper in the named ledger release suites, including
an aliased import. It does not certify arbitrary custom wait implementations.

## Provider stream applicability (TLV5-L07.04)

The audit covered the 12 providers in both the
[Bun roster](../../../legacy/server/runtime/agents/default-agent-integrations.ts)
and [Rust roster](../../garcon-executor/src/default_agent_integrations.rs).
Only OpenCode exposes one provider stream for multiple managed chats. Its
[original](../../../legacy/server-agents/opencode/src/agents/opencode/global-event-listener.ts)
and [native](../../garcon-agent-opencode/src/agents/opencode/sdk_client.rs)
consumers read `/global/event` from the active OpenCode instance.

| Other provider sources | Why they are outside the shared-stream clause |
| --- | --- |
| Claude, Codex, Pi | Each managed session has its own CLI, app-server client, or RPC subprocess. Concurrent sessions in one runtime do not share that provider stream. |
| Antigravity, Cursor | The [ACP runtime](../../garcon-agents-common/src/acp/agent_runtime.rs#L608) creates a transport per managed session. |
| Amp, Factory | Output belongs to the invoking child, not a shared runtime feed. |
| Direct Chat Completions, Responses, Anthropic | Each response body belongs to its own HTTP request even when the client reuses a TCP connection. |
| Shell | Output belongs to one execution invocation. |

The pinned OpenCode 1.19.6 case (`50dad86b74d`, dial fix `73f37511e`)
passed 4/4 on original and native debug, both dial directions: two live
sessions in the same directory share one stream, complete in reverse order,
and produce equal replies at separate live and durable addresses. Pinned
OpenCode [allocates assistant IDs](https://github.com/anomalyco/opencode/blob/f4e363c8295fa90a03dddc451882fffe8fbce357/packages/opencode/src/session/prompt.ts#L1186)
and uses [instance-wide primary keys](https://github.com/anomalyco/opencode/blob/f4e363c8295fa90a03dddc451882fffe8fbce357/packages/core/src/session/sql.ts#L68).
Two live sessions cannot store independent messages under the same ID.
Both stacks' collision units inject equal IDs and fail when routing uses
only provider IDs, then pass after byte-identical restoration. That is
unit-tier collision evidence, not a claim about authentic duplicate IDs.

## Ledger test quality

- Held reads use the [actual entry into the anchor batch](../src/store/anchors/tests.rs#L103).
  [Deleted-during-adoption coverage](../src/tests/storage/adoption.rs) holds the ownership
  check itself, not a scheduled approximation of it (TEST.02, TEST.04).
- The [seeded reader model](../src/tests/storage/view_reader/model.rs) compares chat, view
  and ordinal order, including replacement and replay. The storage
  presentation, replay and producer assertions use substrings for diagnostic
  text or sentinel exclusion, not to identify a durable occurrence (TEST.03).
- The [pinned-prefix test](../src/tests/storage/replay_views.rs#L259) drives explicit
  continuation and the final ownership fence; [the continuation recording](../../../parity/golden/chat-ledger-replay-continuation.json)
  captures a real page, settles the append, restarts, and separately checks
  the fixed suffix and post-watermark catch-up (TEST.05).
- The pre-existing startup test polls [actual trash removal](../src/tests/storage/activity_startup.rs#L185)
  within a deadline. It does not use absence of change as a readiness signal.

## Ledger mutation matrix (TLV5-TEST.01)

Eight exact inverse edits were verified on the tree based on `2a8b07f73ee`.
Each edit had to compile and fail its named test at the expected assertion.
Each file was restored byte-for-byte, with a fresh timestamp, before the
next edit. The restored ledger suite and all-target Clippy passed.

| Exact inverse | Named regression | Observed failure |
| --- | --- | --- |
| [Corruption and query predicates](../src/failure_fences.rs#L129): OR becomes AND | [`sqlite_corruption_during_a_write_fences_reads_even_in_autocommit`](storage/failure_fences.rs#L142) | A read-unsafe write tries connection recovery instead of keeping the read fence. |
| [Replay watermark](../src/view_reader.rs#L156): `through < after` becomes `through <= after` | [`caught_up_replay_returns_an_empty_append_at_the_same_cursor`](../src/tests/storage/view_reader.rs#L70) | A watermark equal to its cursor is rejected as preceding it. |
| [Replay progress](../src/view_reader.rs#L176): `after < through` becomes `after > through` | [`replay_rejects_a_missing_page_below_the_committed_watermark`](../src/tests/storage/view_reader.rs#L92) | Missing rows return an empty successful append below the committed watermark. The companion mounted test was already verified in `a046084c4`. |
| [Activity read drop](../src/store/activity.rs#L88): keep cancelled rather than live tokens | [`bounds_activity_read_admission_and_reuses_a_dropped_slot`](../src/store/activity.rs#L419) | After one reader is replaced, the tenth read waits instead of rejecting. |
| [Delete rename](../src/store/cleanup.rs#L99): suppress errors other than `NotFound` | [`deletion_reports_a_rename_failure_without_losing_the_ledger`](../src/tests/storage/activity_startup.rs#L87) | The real rename failure is reported as success. |
| [Staging accounting](../src/staging_views/state.rs#L48): `rows += 1` becomes `rows *= 1` | [`staging_batch_diagnostics_count_each_encoded_row_and_its_utf16_units`](../src/staging_views/state.rs#L370) | Reported row count stays at zero. |
| [Staging UTF-16 cap](../src/staging_views/state.rs#L209): strict bound becomes inclusive | [`staging_yields_before_the_next_row_at_the_exact_payload_budget`](../src/staging_views/state.rs#L458) | A third row joins a full batch, so staging finishes without yielding at the cap. |
| [Producer subscription](../src/producer_lease.rs#L59): retain when closed instead of open | [`retains_binding_cleanup_until_close_and_releases_it_exactly_once`](../src/tests/storage/producer_lease.rs#L213) | Binding cleanup releases before close. |

Earlier mutation runs verified twelve initial edits (`fc1654846`),
twenty-one additional edits (`0f6673fd2`), and the two second-sample survivors
(`a046084c4`). The fresh matrix above is a targeted recheck, not a rerun of
every variant. The [snapshot conjunction proof](unit-coverage.md) still
documents the sole equivalent survivor: both predicates observe the same
cached current view without a yield. Broader regression and mutation
inventories remain out of scope for this ledger sample.

## Search workload evidence (TLV5-SEARCH.10, TLV5-TEST.08)

| Gate | Original | Strict native | Limits |
| --- | --- | --- | --- |
| [Production-shape cold start](../../../integration-tests/tests/search-gate/transcript-search-v9-scale-gate.test.ts#L195), source `afa3884ec4f` | 1/1, 206 assertions; 60.60 s wall; 213588 KiB peak RSS | 1/1, 206 assertions; 59.47 s wall; 194036 KiB peak RSS | Bun 1.4.3 and a fresh native release build. Private fixture roots, 32 GiB address space, 4096 descriptors, 2 GiB per file, 700 CPU seconds per process and a 940 s outer wall limit; no exclusive CPU reservation. Load at launch was 1.03 and 0.57. Both exited zero and left no fixture directories. |
| [Near-cap mounted compact prefix, HTTP only](../../../integration-tests/tests/search-gate/transcript-search-v9-scale-gate.test.ts#L720), suite `e082558df` and native release `5ec25939680` | 1/1; 50.41 s wall; 207424 KiB peak RSS | 1/1; 56.80 s wall; 219732 KiB peak RSS | Two-CPU affinity, 32 GiB address space, 1024 descriptors, 2 GiB per file, 300/315 CPU seconds and 330 s outer wall. Both exited zero with no artifacts. Not an exclusive CPU reservation. |
| [Near-cap mounted prefix with shared-client revalidation](../../../integration-tests/tests/search-gate/transcript-search-v9-scale-gate.test.ts#L720), native release rebuilt at base `1312687f0c8` | 1/1, 33.79 s test duration | 1/1, 36.09 s test duration | Bun 1.4.3; both Local under two-CPU affinity, 32 GiB address space, 1024 descriptors, 2 GiB per file, 300 CPU seconds and 330 s outer wall. Private temporary roots had no residue. Both revalidations sent one authenticated request carrying the client abort signal, parsed the mounted response and committed 500 one-snippet results in under 4.5 s. No browser scheduling claim. |
| [Tier M endurance](../../../integration-tests/tests/search-gate/transcript-search-v9-endurance.test.ts#L20), suite `e082558df` and native release `5ec25939680` | 1/1, 202 assertions; 941.24 s wall; 206416 KiB peak RSS | 1/1, 202 assertions; 942.04 s wall; 127980 KiB peak RSS | Both run the full 15-minute churn, settle backlog without worker restarts and reopen with identical state stamps and chunk IDs. One stack at a time, private roots and 1024 descriptors; no CPU or address-space reservation. |

Cold start retained the existing query, startup, restart and resource
thresholds. The earlier shared-machine sample failed the converged p50
threshold on both stacks (180.5 ms original, 161.5 ms Rust; start loads
4.79 and 4.74). That observation remains separate from the successful
bounded run. Peak RSS here is the runner's process measurement, not a
sum over child processes. The in-process Bun prefix and client gates
(GATE-04/05) passed 2/2 with 58 assertions before sharing the client oracle
with GATE-07. GATE-05 passed again after the extraction. The full heavyweight
isolation policy remains open.
