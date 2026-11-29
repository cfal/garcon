# Unit coverage dispositions

One row per original unit test file owned by `garcon-chats`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/chats/__tests__/agent-action-controllers.test.js | 17 | unreviewed |  |
| server/controller/chats/__tests__/agent-child-turn-replies.test.js | 13 | unreviewed |  |
| server/controller/chats/__tests__/agent-command-rejections.test.js | 6 | unreviewed |  |
| server/controller/chats/__tests__/agent-ownership-journal.test.js | 20 | unreviewed |  |
| server/controller/chats/__tests__/agent-start-progress.test.js | 7 | unreviewed |  |
| server/controller/chats/__tests__/agent-stop-controller.test.js | 4 | unreviewed |  |
| server/controller/chats/__tests__/chat-activity-outcomes.test.ts | 10 | unreviewed |  |
| server/controller/chats/__tests__/chat-id-allocator.test.js | 3 | unreviewed |  |
| server/controller/chats/__tests__/chat-id-discovery-controller.test.js | 11 | unreviewed |  |
| server/controller/chats/__tests__/chat-list-projector.test.js | 8 | unreviewed |  |
| server/controller/chats/__tests__/chat-order-ranking.test.js | 3 | unreviewed |  |
| server/controller/chats/__tests__/chat-parent-mutation-service.test.js | 11 | unreviewed |  |
| server/controller/chats/__tests__/chat-processing-activity.test.js | 4 | unreviewed |  |
| server/controller/chats/__tests__/chat-row-service.test.js | 5 | unreviewed |  |
| server/controller/chats/__tests__/chat-tag-mutation-service.test.js | 8 | unreviewed |  |
| server/controller/chats/__tests__/chat-transient-feed.test.js | 11 | unreviewed |  |
| server/controller/chats/__tests__/executor-persistence.test.ts | 5 | unreviewed |  |
| server/controller/chats/__tests__/fork-chat.test.js | 25 | unreviewed |  |
| server/controller/chats/__tests__/inter-agent-message-controller.test.js | 15 | unreviewed |  |
| server/controller/chats/__tests__/last-selected-chat-state.test.js | 2 | unreviewed |  |
| server/controller/chats/__tests__/late-permission-transient.test.js | 2 | unreviewed |  |
| server/controller/chats/__tests__/metadata-activity.test.ts | 7 | unreviewed |  |
| server/controller/chats/__tests__/metadata-store.test.js | 40 | unreviewed |  |
| server/controller/chats/__tests__/recent-title-icons.test.js | 8 | unreviewed |  |
| server/controller/chats/__tests__/store.test.js | 48 | unreviewed |  |
| server/controller/chats/__tests__/title-generator.test.js | 24 | unreviewed |  |
| server/controller/chats/carryover/__tests__/compaction.test.js | 27 | unreviewed |  |
| server/controller/chats/carryover/__tests__/context.test.js | 6 | unreviewed |  |
| server/controller/chats/carryover/__tests__/garbage-collector.test.js | 6 | unreviewed |  |
| server/controller/chats/carryover/__tests__/outcome.test.js | 3 | unreviewed |  |
| server/controller/chats/carryover/__tests__/page-codec.test.js | 1 | unreviewed |  |
| server/controller/chats/carryover/__tests__/prepared-store.test.js | 3 | unreviewed |  |
| server/controller/chats/carryover/__tests__/segments.test.js | 2 | unreviewed |  |
| server/controller/chats/carryover/__tests__/transcript-store.test.js | 17 | unreviewed |  |
| server/controller/chats/handoff-artifact/__tests__/projection.test.js | 5 | unreviewed |  |
| server/controller/chats/handoff-artifact/__tests__/schedule-refit.test.ts | 8 | unreviewed |  |
| server/controller/chats/handoff-artifact/__tests__/service.test.js | 4 | unreviewed |  |
| server/controller/chats/handoff-artifact/__tests__/xml.test.js | 7 | unreviewed |  |
| server/controller/chats/search/__tests__/controller-service.test.js | 6 | unreviewed |  |
| server/controller/chats/search/__tests__/controller.test.js | 33 | unreviewed |  |
| server/controller/chats/search/__tests__/settings-coordinator.test.js | 11 | unreviewed |  |
| server/controller/chats/search/__tests__/stored-tool-result.test.ts | 5 | unreviewed |  |
| server/controller/chats/shares/__tests__/agent-work-text.test.ts | 7 | unreviewed |  |
| server/controller/chats/shares/__tests__/frozen-boundary.test.ts | 1 | unreviewed |  |
| server/controller/chats/shares/__tests__/store.test.js | 26 | unreviewed |  |
| server/controller/chats/shares/__tests__/transcript.test.js | 6 | unreviewed |  |
| server/controller/chats/token-fitting/__tests__/budget.test.js | 7 | unreviewed |  |
| server/controller/chats/token-fitting/__tests__/client.test.js | 9 | unreviewed |  |
| server/controller/chats/transcript-export/__tests__/markdown.test.js | 17 | unreviewed |  |
| server/controller/chats/transcript-export/__tests__/service.test.js | 5 | unreviewed |  |
| server/controller/chats/transcript-export/__tests__/tool-result-images.test.ts | 1 | unreviewed |  |
| server/controller/chats/transcript-export/__tests__/xml.test.js | 13 | unreviewed |  |
A row identifies relevant evidence, not a claim that every original case is
ported. The coverage column names behaviors still lacking an exact counterpart.

| server/controller/chats/__tests__/agent-action-controllers.test.js | 17 | tests | `tests/agent_command_controllers.rs` covers composition, schedule/refusal and acceptance gates, supplemented by `garcon-agent-commands.test.ts`, `delegated-start-progress.test.ts` and `scripted-agent-commands.test.ts`. Original per-action race and error permutations are not all independently ported. |
| server/controller/chats/__tests__/agent-child-turn-replies.test.js | 13 | tests | `tests/agent_command_replies.rs` compares reply bytes and fences; the native `garcon-controller/src/server/tests/agent_command_faults.rs` covers held/stale control. Original every-turn delivery and retry matrix is not one-for-one. |
| server/controller/chats/__tests__/agent-command-rejections.test.js | 6 | tests | `tests/agent_command_replies.rs`: `reply_and_rejection_match_original_bytes` and `fences_stale_and_discarded_rejections_and_does_not_retry`; parser-draft rejection corpus in `garcon-ledger/tests/cases/producer-publication`. |
| server/controller/chats/__tests__/agent-ownership-journal.test.js | 20 | tests | `tests/ownership_journal.rs` and `tests/ownership_format.rs`: both-writer durable decisions, intent ambiguity, offline deletion, release timeout and ledger retirement. No exact title-by-title interruption and fault matrix. |
| server/controller/chats/__tests__/agent-start-progress.test.js | 7 | tests | `tests/agent_command_replies.rs`: `records_interruption_once_and_rejects_late_phases`; `delegated-start-progress.test.ts` exercises crash, held parent acknowledgment, failed compaction and Stop. Unit-only phase regression permutations are not all named. |
| server/controller/chats/__tests__/agent-stop-controller.test.js | 4 | tests | `tests/agent_command_controllers.rs`: `rejects_non_delegated_resume_and_only_stops_a_direct_child`; `garcon-execution/src/delegated_stop_commands/tests.rs` for the command-side authorization and stop adapter. Original all denial/reply combinations are not independently mapped. |
| server/controller/chats/__tests__/chat-activity-outcomes.test.ts | 10 | tests | `tests/chat_processing.rs`: `recorded_activity_projection_matches_bun`; `tests/metadata.rs`: paced outcome and preview repair. The native controller covers held rejection, contention and view replacement in `garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`. |
| server/controller/chats/__tests__/chat-id-allocator.test.js | 3 | recording | `tests/cases/server-common/registry-codec`, replayed by `registry_codecs_and_allocator_match_bun` in `tests/registry_codec.rs`. Compares the captured allocations, not all original title permutations. |
| server/controller/chats/__tests__/chat-id-discovery-controller.test.js | 11 | tests | `tests/agent_command_controllers.rs`: `suppresses_uncorrelated_markers_after_its_control_turn`. The original recursive/disabled/definitive-forward-failure controller matrix is not fully ported. |
| server/controller/chats/__tests__/chat-list-projector.test.js | 8 | tests | `tests/metadata.rs`: `metadata_and_list_projection_match_bun_bytes_in_both_directions` with `tests/metadata_projection.rs` for projection leaves. Exact original null/metadata permutations not compared title-by-title. |
| server/controller/chats/__tests__/chat-order-ranking.test.js | 3 | tests | `tests/chat_order.rs`: `order_ranking_matches_bun`, with `chat-reorder.test.ts` covering persisted root/child ordering. |
| server/controller/chats/__tests__/chat-parent-mutation-service.test.js | 11 | tests | `tests/chat_mutations.rs` parent durability/cancellation/authorization and `tests/registry.rs` parent-cycle guard. Native `chat-parent` recording; no separate case for every domain error and event ordering permutation. |
| server/controller/chats/__tests__/chat-processing-activity.test.js | 4 | recording | `tests/cases/chat-processing`, replayed by `tests/chat_processing.rs`: `recorded_activity_projection_matches_bun`. Runtime publication ordering is also gated in the HTTP lifecycle tests. |
| server/controller/chats/__tests__/chat-row-service.test.js | 5 | tests | `garcon-ledger/tests/storage/service.rs`: `notifies_once_for_a_fresh_chat_row_and_not_for_its_exact_retry`, `chat-transcript-seeded` native recording and `garcon-cli-add-row.test.ts`. Held ownership-versus-append and all metadata failure cases still need exact tests. |
| server/controller/chats/__tests__/chat-tag-mutation-service.test.js | 8 | tests | `tests/chat_mutations.rs` tags, no-op/durability, listener errors and drain; native `chat-tags` recording. Individual original event-order cases are not asserted under every condition. |
| server/controller/chats/__tests__/chat-transient-feed.test.js | 11 | tests | `tests/chat_transient_feed.rs` (5 tests): both-writer byte projection, claimed visibility, actionability, stale server/run/occurrence and view fences. Not an exact translation of every original lifecycle test. |
| server/controller/chats/__tests__/executor-persistence.test.ts | 5 | tests | `tests/registry.rs` and `tests/registry_codec.rs`: persisted identity and both-writer registry; underlying executor config/retention tested in `garcon-stores` and `garcon-execution`. Every original normalization case is not independently mapped. |
| server/controller/chats/__tests__/fork-chat.test.js | 25 | tests | `garcon-execution/src/fork_chat/tests.rs` and native `fork-handoff` scenario: native metadata, history failure, registration order, and explicit fallback. Not all busy/refusal/cancellation permutations are isolated. |
| server/controller/chats/__tests__/inter-agent-message-controller.test.js | 15 | tests | `tests/agent_command_controllers.rs`: `fans_out_independently_and_preserves_recipient_order_in_one_partial_outcome`, held-turn queueing, provider rejection and dropped receipt waiter. Native-capable `inter-agent-messaging.test.ts` and Claude scripted counterpart for delivery; all 15 unit titles are not individually named. |
| server/controller/chats/__tests__/last-selected-chat-state.test.js | 2 | tests | `src/last_selected_chat_state.rs`: `stores_normalized_chat_ids_and_clears_on_null_or_empty` and `clears_only_the_exact_matching_id`. The `chat-read-seeded` scenario also exercises selection through HTTP. |
| server/controller/chats/__tests__/late-permission-transient.test.js | 2 | tests | `garcon-ledger/tests/storage/producer_service/cts.rs`: `commits_late_permission_facts_without_making_them_actionable`; `tests/chat_transient_feed.rs` checks retire/claim. Exact late duplicate occurrence in the composed feed remains unverified. |
| server/controller/chats/__tests__/metadata-activity.test.ts | 7 | tests | `tests/metadata.rs`: `slow_outcome_repair_neither_delays_other_previews_nor_overwrites_a_live_failure`; `garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs` has native rejection/held-view/worker pressure. Not all original repair scheduling permutations are isolated. |
| server/controller/chats/__tests__/metadata-store.test.js | 40 | tests | `tests/metadata.rs` staged metadata repair, both-writer persistence and list projection; `tests/metadata_projection.rs` persisted defaults and normalization leaves. Exact original 40-case invalidation/repair/version matrix is not ported one-for-one. |
| server/controller/chats/__tests__/recent-title-icons.test.js | 8 | recording | `garcon-execution/tests/cases/recent-title-icons`: recorded original icon recency and conversion. |
| server/controller/chats/__tests__/store.test.js | 48 | tests | `tests/registry.rs` and `tests/registry_codec.rs`: both writers, parent maps, registry entries, address allocation and injected persistence failures. The original 48 cases, especially legacy migration and nested error branches, are not all named in Rust. |
| server/controller/chats/__tests__/title-generator.test.js | 24 | tests | `garcon-execution/tests/cases/title-generator` and `garcon-controller/src/server.rs`: `title_route_generates_through_the_start_paths_title_generator`. The original response parsing, recent-icon, and provider fallback matrix is not exercised together. |
| server/controller/chats/carryover/__tests__/compaction.test.js | 27 | tests | `tests/carryover_compaction.rs` native compaction trace, selection timeout, abort, prepared context and history failure; `garcon-execution/tests/adoption_adapters/turn_runner.rs` compaction outcomes. Not every original retained-output/cancellation/resolution permutation. |
| server/controller/chats/carryover/__tests__/context.test.js | 6 | tests | `tests/carryover_compaction.rs`: exact prepared ownership, cancelled history and no planning when reads fail; `garcon-controller/src/carryover_launch_context.rs` real ledger compose test. Exact reply rollback cases not fully mapped. |
| server/controller/chats/carryover/__tests__/garbage-collector.test.js | 6 | tests | `tests/carryover_store.rs`: `sweep_keeps_shared_and_journal_roots_and_coalesces_delayed_work`; `garcon-controller/src/server.rs`: `start_sweeps_unreferenced_carryover_but_preserves_registry_roots`. The full periodic retention and failed staging matrix is not isolated. |
| server/controller/chats/carryover/__tests__/outcome.test.js | 3 | tests | `tests/carryover_compaction.rs` compares the Bun compaction and permission trace; `garcon-execution/tests/adoption_adapters/turn_runner.rs`: `runtime_compaction_matches_bun`. No dedicated replay of every pure outcome branch. |
| server/controller/chats/carryover/__tests__/page-codec.test.js | 1 | tests | `tests/carryover_page_codec.rs`: both-writer archived page bytes and damaged page/read error/cancellation distinction. |
| server/controller/chats/carryover/__tests__/prepared-store.test.js | 3 | tests | `tests/carryover_compaction.rs`: `uses_matching_prepared_context_once_and_discards_an_ownership_mismatch`. Full generations and one-shot expiry clearing not asserted separately. |
| server/controller/chats/carryover/__tests__/segments.test.js | 2 | recording | `tests/cases/carryover-segment-types`, replayed by `carryover_segment_manifests_match_bun` in `tests/carryover_segment_types.rs`. Captured segment schemas and IDs. |
| server/controller/chats/carryover/__tests__/transcript-store.test.js | 17 | tests | `tests/carryover_store.rs`: complete frozen adoption, byte/cutoff interoperability, quiescence and bounded projections. Not every 17-case composite archived read/cleanup fault is matched. |
| server/controller/chats/handoff-artifact/__tests__/projection.test.js | 5 | tests | `tests/handoff_artifact_cases.rs`: projection/XML replay, exact omitted ordinal gaps, latest source refit on Unicode boundaries. |
| server/controller/chats/handoff-artifact/__tests__/schedule-refit.test.ts | 8 | recording | `tests/cases/handoff-artifact-xml` and `tests/cases/transcript-export-redaction`, recorded from this file; `tests/handoff_artifact_cases.rs` adds fitting/Unicode boundaries. Recorded calls do not stand for every schedule-mode setup. |
| server/controller/chats/handoff-artifact/__tests__/service.test.js | 4 | tests | `tests/handoff_artifact.rs`: both ledger writers, exact artifact bytes and long render; native `handoff-artifact` recording checks route. Original per-phase injected outcome permutations are not all separately named. |
| server/controller/chats/handoff-artifact/__tests__/xml.test.js | 7 | recording | `tests/cases/handoff-artifact-xml`, replayed by `handoff_projection_and_xml_match_recorded_bun_cases`: XML artifacts and exact projection shapes. |
| server/controller/chats/search/__tests__/controller-service.test.js | 6 | tests | `garcon-controller/src/search/controller/tests.rs`: append/reopen, lazy backfill, retries and cancellation; `garcon-search/tests/schema.rs` preserves view-local failure and prune bounds. The resync-versus-fresh-catalog exclusive pruning race is not proved by a matching held Rust service test. |
| server/controller/chats/search/__tests__/controller.test.js | 33 | tests | `garcon-controller/src/search/controller/tests.rs` and `garcon-search/src/transcript_search_service/tests.rs`: committed frontier, paced adoption, reader isolation and real workers. Several original 33-case timer/resync failure permutations remain unmapped. |
| server/controller/chats/search/__tests__/settings-coordinator.test.js | 11 | tests | `garcon-controller/src/search/settings_coordinator/tests.rs`: `lifecycle_and_persistence_order_match_the_original`; recordings cover route contracts. Not every original settings observer/disabled branch is reasserted. |
| server/controller/chats/search/__tests__/stored-tool-result.test.ts | 5 | tests | `garcon-search/tests/leaves.rs`: `indexes_referenced_output_before_long_progress_without_duplicating_it`, plus recorded search leaves. Exact malformed reference and every attachment interpolation case not mapped. |
| server/controller/chats/shares/__tests__/agent-work-text.test.ts | 7 | tests | `tests/shares.rs` both-writer exact artifact and `tests/share_cases.rs` transformation replay; native `shared-representations` verifies streamed text. Output-specific visibility clauses are not audited title-by-title. |
| server/controller/chats/shares/__tests__/frozen-boundary.test.ts | 1 | tests | `tests/shares.rs` both-writer artifact, `native-transcript-reload.test.ts` immutable snapshot across Reload. Frozen count/boundary inferred from artifact equality where fixture includes it. |
| server/controller/chats/shares/__tests__/store.test.js | 26 | tests | `tests/shares.rs` (5 tests), `garcon-controller/src/server/tests/share_shutdown.rs` and native `shares-export` recording: both writers, revocation without ledger, migration, write failure and lifetime. Full repair/index/permission failure permutations still incomplete. |
| server/controller/chats/shares/__tests__/transcript.test.js | 6 | recording | `tests/cases/share-transcript` and `tests/cases/share-public-messages`, replayed by `tests/share_cases.rs`; both-writer artifacts in `tests/shares.rs`. The captured calls do not cover every original test title. |
| server/controller/chats/token-fitting/__tests__/budget.test.js | 7 | tests | `tests/token_fitting_budget.rs` plus `tests/token_fitting_worker.rs` native Bun trace: exact budget limits and minimum bridge fitting. Captured frame cases only. |
| server/controller/chats/token-fitting/__tests__/client.test.js | 9 | tests | `tests/token_fitting_worker.rs` queue, abort, close and task parity; `garcon-base/src/task_worker.rs` shared worker admission and late-result retirement. Bun-specific Worker failure events are represented by native equivalents, not marshalled event objects. |
| server/controller/chats/transcript-export/__tests__/markdown.test.js | 17 | recording | `tests/cases/transcript-export-markdown` and `transcript-export-redaction`, recorded from this file and replayed by transcript export tests. Both-writer artifacts are verified in `tests/transcript_export.rs`. |
| server/controller/chats/transcript-export/__tests__/service.test.js | 5 | tests | `tests/transcript_export.rs` both-writer artifacts, safe decode errors and worker responsiveness; native `shares-export` and `garcon-cli-export.test.ts` exercise filters and privacy. Original every backend fault is not directly ported. |
| server/controller/chats/transcript-export/__tests__/tool-result-images.test.ts | 1 | recording | `tests/cases/transcript-export-markdown`, `transcript-export-xml` and `transcript-export-redaction` are recorded from the source file and replayed in `src/transcript_export/tests.rs`. |
| server/controller/chats/transcript-export/__tests__/xml.test.js | 13 | recording | `tests/cases/transcript-export-xml` and `transcript-export-redaction` are recorded from this source and replayed in `src/transcript_export/tests.rs`. |
