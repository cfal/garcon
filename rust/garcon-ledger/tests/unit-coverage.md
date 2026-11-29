# Unit coverage dispositions

One row per original unit test file owned by `garcon-ledger`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/ledger/__tests__/activity-worker.test.ts | 4 | unreviewed |  |
| server/controller/ledger/__tests__/adoption-architecture.test.js | 4 | unreviewed |  |
| server/controller/ledger/__tests__/adoption-revision18.test.js | 6 | unreviewed |  |
| server/controller/ledger/__tests__/adoption.test.js | 10 | unreviewed |  |
| server/controller/ledger/__tests__/agent-command-evidence.test.js | 9 | unreviewed |  |
| server/controller/ledger/__tests__/agent-command-publication.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/anchor-page.test.js | 15 | unreviewed |  |
| server/controller/ledger/__tests__/bulk-operations.test.js | 13 | unreviewed |  |
| server/controller/ledger/__tests__/clear.test.js | 26 | unreviewed |  |
| server/controller/ledger/__tests__/codec-user-presentation.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/event-fanout.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/export-fold.test.js | 6 | unreviewed |  |
| server/controller/ledger/__tests__/frozen-questions.test.js | 1 | unreviewed |  |
| server/controller/ledger/__tests__/imported-drafts.test.js | 11 | unreviewed |  |
| server/controller/ledger/__tests__/literal-final-response.test.js | 1 | unreviewed |  |
| server/controller/ledger/__tests__/lru-close-recovery.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/message-codec.test.js | 1 | unreviewed |  |
| server/controller/ledger/__tests__/native-activity-page-reader.test.js | 3 | unreviewed |  |
| server/controller/ledger/__tests__/native-activity.test.js | 5 | unreviewed |  |
| server/controller/ledger/__tests__/native-history-seed.test.js | 6 | unreviewed |  |
| server/controller/ledger/__tests__/paging-architecture.test.js | 1 | unreviewed |  |
| server/controller/ledger/__tests__/permission-codec.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/permission-occurrence.test.js | 14 | unreviewed |  |
| server/controller/ledger/__tests__/preamble-history.test.js | 17 | unreviewed |  |
| server/controller/ledger/__tests__/presentation.test.js | 3 | unreviewed |  |
| server/controller/ledger/__tests__/preview.test.js | 16 | unreviewed |  |
| server/controller/ledger/__tests__/quarantine-notice.test.js | 1 | unreviewed |  |
| server/controller/ledger/__tests__/question-codec.test.ts | 2 | unreviewed |  |
| server/controller/ledger/__tests__/read-fold-matrix.test.js | 6 | unreviewed |  |
| server/controller/ledger/__tests__/reload.test.js | 22 | unreviewed |  |
| server/controller/ledger/__tests__/run-lifecycle-restart.test.js | 2 | unreviewed |  |
| server/controller/ledger/__tests__/service.test.js | 39 | unreviewed |  |
| server/controller/ledger/__tests__/store.test.js | 65 | unreviewed |  |
| server/controller/ledger/__tests__/ticket-command-publication.test.js | 8 | unreviewed |  |
| server/controller/ledger/__tests__/ticket-source.test.js | 4 | unreviewed |  |
| server/controller/ledger/__tests__/view-reader.test.js | 24 | unreviewed |  |
| server/controller/ledger/__tests__/write-timings.test.js | 5 | unreviewed |  |
A row identifies relevant evidence, not a claim that every original case is
ported. The coverage column names behaviors still lacking an exact counterpart.

| server/controller/ledger/__tests__/activity-worker.test.ts | 4 | tests | `src/store/activity.rs`: `activity_captures_the_ordinal_before_queueing_and_close_retires_pending_reads` and `bounds_activity_read_admission_and_reuses_a_dropped_slot`; `tests/storage/activity_startup.rs`: deep outcome parsing and secondary-schema failure. No exact counterpart for a successful read after a held SQLite lock is released. |
| server/controller/ledger/__tests__/adoption-architecture.test.js | 4 | tests | `tests/architecture.rs`: the legacy/native facet and lossless source guards. `garcon-server/tests/workspace_structure.rs` guards dependency direction; the original Direct-provider string/prefix denylist and Direct capability matrix are not fully ported. |
| server/controller/ledger/__tests__/adoption-revision18.test.js | 6 | tests | `tests/storage/adoption.rs`: `tlv5_adopt_01_empty_sources_and_unbound_chats_do_not_need_native_history`, `tlv5_adopt_02_04_10_a_failed_source_is_retryable_and_quarantine_skips_the_prefix`, `tlv5_adopt_03_genesis_order_and_existing_cache_repair_match_between_runtimes`. No standalone legacy iteration fails mid-stream case. |
| server/controller/ledger/__tests__/adoption.test.js | 10 | tests | `tests/storage/adoption.rs` (5 tests): both-writer stored order, retry and safe warnings, empty sources, cache repair, named source abort and ownership change. Concurrent first opens, notification ordering/failure and both deletion races are not individually asserted. |
| server/controller/ledger/__tests__/agent-command-evidence.test.js | 9 | tests | `tests/storage/producer_publication.rs`: `command_evidence_stays_private_on_ledgers_written_by_either_runtime`; `tests/producer_publication_cases.rs` and `tests/imported_drafts_cases.rs`. Large/carriage-return reply data and publish failed-append dispatch suppression are not each ported. |
| server/controller/ledger/__tests__/agent-command-publication.test.js | 2 | recording | `tests/cases/producer-publication`, replayed by `producer_publication_matches_committed_command_evidence_and_dispatch`, checks malformed envelopes, grouped rejection, and durable addresses. Not every command variant is represented. |
| server/controller/ledger/__tests__/anchor-page.test.js | 15 | tests | `tests/storage/anchor_cases.rs` replays `tests/cases/anchor`; `tests/storage/anchor_views.rs` exercises hidden ranges and oversized rows, `src/store/anchors/tests.rs` held old-view/generation fences. Original missing-ordinal matrix and every split-point pause are not separately enumerated. |
| server/controller/ledger/__tests__/bulk-operations.test.js | 13 | tests | `tests/storage/bulk_views.rs` (9 tests), `replay_views.rs` pinned bounded prefix, `src/store/bulk/tests.rs` commit fault. Tests hold individual seed/discard/cleanup boundaries; no full operation-by-read matrix or timing assertion for every batch size. |
| server/controller/ledger/__tests__/clear.test.js | 26 | tests | `tests/storage/clear.rs` (4 tests) and native `chat-clear-seeded` recording: full/partial stored-byte parity, admission rechecks, post-cutover unknown and drop retention. Several fault and receipt permutations, preview restart and live queue-race titles remain unported. |
| server/controller/ledger/__tests__/codec-user-presentation.test.js | 2 | recording | `tests/cases/codec` and `tests/cases/input` record encoded user-row identity, presentation, and submission parsing. Those cover captured values; original presentation-presence conflict combinations are not all named. |
| server/controller/ledger/__tests__/event-fanout.test.js | 2 | tests | `garcon-http/src/server_event_wiring/lifecycle/tests.rs`: `command_projection_waits_for_prior_commit_fanout_but_not_later_commits` and `committed_message_fanout_precedes_terminal_processing_and_finished_event`. No matching test asserts notifications around every lifecycle-only commit. |
| server/controller/ledger/__tests__/export-fold.test.js | 6 | tests | `tests/storage/presentation_views.rs`: `read_folds_match_bun_on_ledgers_from_both_writers`; `tests/cases/presentation` for category/filter cases; `garcon-chats/tests/transcript_export.rs` for private metadata elision and exact artifacts. |
| server/controller/ledger/__tests__/frozen-questions.test.js | 1 | recording | `tests/cases/presentation` and `tests/cases/imported-drafts` cover frozen projection values. The original source-object mutation assertion has no exact Rust counterpart. |
| server/controller/ledger/__tests__/imported-drafts.test.js | 11 | tests | `tests/imported_drafts_cases.rs` replays `tests/cases/imported-drafts`: stored command/control evidence, frozen switch and warning, user/assistant inputs. A standalone long-history tick/diagnostics test is missing. |
| server/controller/ledger/__tests__/literal-final-response.test.js | 1 | tests | `src/service/producer.rs`: `keeps_complete_literal_final_stdout_including_empty_output_and_garcon_envelopes` ports all literal and parsed variants; `tests/storage/producer_service.rs` compares the producer trace and confirms the final response is not stored. |
| server/controller/ledger/__tests__/lru-close-recovery.test.js | 2 | tests | The close tests in `src/store.rs` exercise a real SQLite statement held across eviction, fence release on retry, and explicit close. Deletion with a still-busy evicted handle has no exact counterpart. |
| server/controller/ledger/__tests__/message-codec.test.js | 1 | recording | `tests/cases/codec`, replayed by `codec_cases_match_bun`: malformed provider rows and JS inherited-property inputs. |
| server/controller/ledger/__tests__/native-activity-page-reader.test.js | 3 | tests | `garcon-chats/src/native_activity_page_reader.rs`: `only_successful_newest_activation_reads_schedule_probes_after_returning`; no corresponding static scan of all native scheduling call sites. |
| server/controller/ledger/__tests__/native-activity.test.js | 5 | tests | `tests/storage/native_activity.rs`: provider evidence and watermark oracle; `garcon-chats/src/native_activity.rs`: coalescing, exact eligibility and five-second deadline. Complete repeatability and every superseded field are not separately asserted. |
| server/controller/ledger/__tests__/native-history-seed.test.js | 6 | tests | `tests/preamble_sanitation_cases.rs` and `tests/storage/reload.rs` receipt validation and pre-cutover failure, with `garcon-execution/src/fork_chat/tests.rs` selected-source rollback. The carried-context prefix and provider metadata offset permutations are not each ported. |
| server/controller/ledger/__tests__/paging-architecture.test.js | 1 | tests | `tests/architecture.rs`: `tlv5_page_08_store_static_01_derives_continuation_from_the_bounded_row_query_without_an_existence_query`. |
| server/controller/ledger/__tests__/permission-codec.test.js | 2 | tests | `tests/codec_store_interop.rs`: durable schema-v1 incarnation round trip through Bun; `tests/cases/codec` covers requested permission reasons. |
| server/controller/ledger/__tests__/permission-occurrence.test.js | 14 | tests | `tests/storage/producer_service.rs` and `tests/storage/producer_service/cts.rs`: exact capability, view replacement, and inert late requests. Terminal cancellation/expiry, restart actionability and close/delete/retire matrix not fully ported. |
| server/controller/ledger/__tests__/preamble-history.test.js | 17 | recording | `tests/cases/preamble-history` and `tests/cases/preamble-sanitation` replay the captured receipt adjacency, cutoff, signature and persistence-lag cases. They are not a count of all original titles. |
| server/controller/ledger/__tests__/presentation.test.js | 3 | tests | `tests/presentation_cases.rs` replays `tests/cases/presentation` for visible rows, permission reason/UUID, CLI presentation and omitted lifecycle. Both-writer fold case checks addressed byte equality. |
| server/controller/ledger/__tests__/preview.test.js | 16 | tests | `tests/storage/activity_startup.rs`, `src/store/activity.rs` and `tests/storage/presentation_views.rs`: native worker/capture, bounded preview and old-view fences. Full interruption and worker admission/corruption permutations, and 32 MiB cold-tier responsiveness are not separately ported. |
| server/controller/ledger/__tests__/quarantine-notice.test.js | 1 | tests | `tests/imported_drafts_cases.rs`: typed quarantine is preserved in frozen rows; `tests/storage/reload.rs` verifies retention. Complete model/search/preview matrix of the same warning is not asserted. |
| server/controller/ledger/__tests__/question-codec.test.ts | 2 | recording | `tests/cases/codec` and `tests/cases/presentation`: recorded legacy provider/permission decoding and question DTO projection. Exact original source-object identity check does not apply to owned Rust inputs. |
| server/controller/ledger/__tests__/read-fold-matrix.test.js | 6 | tests | `tests/storage/presentation_views.rs` both-writer fold oracle and `tests/presentation_cases.rs` recorded projections; `garcon-chats/tests/shares.rs` and `transcript_export.rs` snapshot/export. Not a single full equivalent with all search/native-evidence/permission fanout assertions. |
| server/controller/ledger/__tests__/reload.test.js | 22 | tests | `tests/storage/reload.rs`: both-writer frozen prefix, receipt reconstruction and rejected source; `native-transcript-reload.test.ts` native-capable suite. Full held flush, replacement, cancellation, queue, and cleanup-fault matrices are not ported one-for-one. |
| server/controller/ledger/__tests__/run-lifecycle-restart.test.js | 2 | tests | `tests/storage/producer_service/cts.rs`: `tlv5_l05_05_core_restart_01_does_not_synthesize_a_run_ended_row_for_a_run_lost_with_the_process`, `restores_a_failed_run_detail_exactly_without_restoring_an_active_run`. |
| server/controller/ledger/__tests__/service.test.js | 39 | tests | `tests/storage/service.rs`, `producer_service.rs`, `producer_service/cts.rs`, and `producer_lease.rs` cover idempotent appends, synchronous terminal/session delivery, literal stdout, notice/marker filtering, permission occurrences, and isolated write failure and restart. Empty/malformed final responses, session-cache listener timing, and several prepared-input/preamble permutations are not isolated. |
| server/controller/ledger/__tests__/store.test.js | 65 | tests | `tests/storage/store_behavior.rs`, `bulk_views.rs`, `failure_fences.rs`, `replay_views.rs`, and `src/store.rs` close tests: canonical SQL interop, dense addresses, duplicate submits, separate fences and checkpoint injection. Not all store/load and preamble receipt permutations are matched title-for-title. |
| server/controller/ledger/__tests__/ticket-command-publication.test.js | 8 | tests | `tests/storage/producer_publication.rs` and `tests/cases/producer-publication`: addressed evidence and typed outcomes; `tests/cases/imported-drafts` replays archived imports. Full private-result sentinel/failed-append dispatch matrix is not separately named. |
| server/controller/ledger/__tests__/ticket-source.test.js | 4 | tests | `tests/storage/view_reader.rs`: `ticket_source_resolution_does_not_adopt_a_missing_or_replaced_view`; `tests/storage/connection.rs` lazy migration parity; `garcon-controller/src/server.rs`: `finds_the_correlated_ticket_outcome_through_the_mounted_reader`. Explicit tie-breaking and cancellation versus corruption remain incomplete. |
| server/controller/ledger/__tests__/view-reader.test.js | 24 | tests | `tests/storage/view_reader.rs` (5 direct tests plus seeded address model) and `src/view_reader/shutdown.rs`: both-writer page/replay, captures, anchor validation, fences, stale tickets and cancellation reason. Not every original read-vs-adopt/close permutation is individually covered. |
| server/controller/ledger/__tests__/write-timings.test.js | 5 | tests | `src/write_timings.rs`: fast and slow reporting, phase accounting, and panicking diagnostics after success or failed rollback; `tests/storage/failure_fences.rs` checks rollback diagnosis. Not every commit-failure timing is pinned. |
