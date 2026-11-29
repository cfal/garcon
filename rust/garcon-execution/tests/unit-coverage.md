# Unit coverage dispositions

One row per original unit test file owned by `garcon-execution`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/agents/__tests__/agent-handoff-service.test.js | 35 | unreviewed |  |
| server/controller/agents/__tests__/agent-start-selection-service.test.js | 11 | unreviewed |  |
| server/controller/agents/__tests__/agents-run-single-query.test.js | 6 | unreviewed |  |
| server/controller/agents/__tests__/architecture-boundaries.test.js | 11 | unreviewed |  |
| server/controller/agents/__tests__/catalog-service.test.js | 1 | unreviewed |  |
| server/controller/agents/__tests__/event-bus.test.js | 9 | unreviewed |  |
| server/controller/agents/__tests__/executor-routing.test.ts | 11 | unreviewed |  |
| server/controller/agents/__tests__/legacy-transcript-seed-bytes.test.js | 2 | unreviewed |  |
| server/controller/agents/__tests__/model-catalog-cache.test.js | 5 | unreviewed |  |
| server/controller/agents/__tests__/producer-bindings.test.js | 9 | unreviewed |  |
| server/controller/agents/__tests__/registry-session-cache.test.js | 29 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-compact.test.js | 5 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-fork.test.js | 10 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-ownership-fence.test.js | 13 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-permission-activity.test.ts | 5 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-permission-retry.test.js | 2 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-permissions.test.js | 6 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-project-path.test.js | 2 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-running-sessions.test.js | 3 | unreviewed |  |
| server/controller/agents/__tests__/runtime-router-seed.test.js | 30 | unreviewed |  |
| server/controller/agents/__tests__/session-loss-retry.test.ts | 2 | unreviewed |  |
| server/controller/agents/__tests__/session-settings-service.test.js | 17 | unreviewed |  |
| server/controller/agents/__tests__/transcript-seed.test.js | 26 | unreviewed |  |
| server/controller/chat-execution/__tests__/accepted-input-handler.test.js | 28 | unreviewed |  |
| server/controller/chat-execution/__tests__/architecture-boundaries.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-operations.test.js | 9 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-repository.test.js | 4 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-transitions.test.js | 21 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-coordinator.test.js | 59 | unreviewed |  |
| server/controller/chat-execution/__tests__/client-chat-execution-control-state.test.js | 6 | unreviewed |  |
| server/controller/chat-execution/__tests__/control-input-delivery.test.js | 9 | unreviewed |  |
| server/controller/chat-execution/__tests__/control-input-offer.test.js | 6 | unreviewed |  |
| server/controller/chat-execution/__tests__/control-run-settings.test.ts | 1 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-api-contract.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-attempt.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-ownership-suppressions.test.js | 6 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-ownership.test.js | 5 | unreviewed |  |
| server/controller/chat-execution/__tests__/queue-clear-steering.test.ts | 1 | unreviewed |  |
| server/controller/chat-execution/__tests__/queue-dispatch-receipts.test.ts | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/queue-drainer.test.js | 14 | unreviewed |  |
| server/controller/chat-execution/__tests__/queued-steer-delivery.test.js | 11 | unreviewed |  |
| server/controller/chat-execution/__tests__/steer-input-delivery.test.js | 4 | unreviewed |  |
| server/controller/chat-execution/__tests__/steering-errors.test.js | 1 | unreviewed |  |
| server/controller/commands/__tests__/agent-turn-receipt-projector.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/async-question-replies.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/chat-command-service.test.js | 247 | unreviewed |  |
| server/controller/commands/__tests__/command-ledger-waiter.test.js | 6 | unreviewed |  |
| server/controller/commands/__tests__/command-ledger.test.js | 30 | unreviewed |  |
| server/controller/commands/__tests__/executor-busy-receipt.test.ts | 1 | unreviewed |  |
| server/controller/commands/__tests__/project-path-steering.test.ts | 3 | unreviewed |  |
| server/controller/commands/__tests__/self-handoff-commands.test.js | 23 | unreviewed |  |
| server/controller/commands/__tests__/steer-commands.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/steer-error-codes.test.js | 3 | unreviewed |  |
| server/controller/executors/__tests__/cli-dispatcher.test.ts | 19 | unreviewed |  |
| server/controller/executors/__tests__/config-store.test.ts | 19 | unreviewed |  |
| server/controller/executors/__tests__/executor-readiness.test.ts | 1 | unreviewed |  |
| server/controller/executors/__tests__/manager.test.ts | 27 | unreviewed |  |
| server/controller/executors/__tests__/public-url.test.ts | 4 | unreviewed |  |
| server/controller/executors/__tests__/reference-publication.test.ts | 13 | unreviewed |  |
| server/controller/scheduled-prompts/__tests__/dispatcher.test.js | 12 | recording | `tests/cases/scheduled-prompt-dispatcher` (15 cases), replayed by `scheduled_prompts/tests.rs`: `replays_dispatch_arguments_and_outcomes_from_the_original`. Ported by title in the same file: `rejects_an_oversized_rendered_prompt_before_allocating_or_submitting`, `fails_when_the_command_service_does_not_return_the_allocated_chat_id`, `reports_the_domain_error_for_a_persisted_existing_chat_id_that_renders_over_the_limit`. |
| server/controller/scheduled-prompts/__tests__/scheduler.test.js | 37 | recording | `tests/cases/scheduled-prompt-scheduler` (6 cases), `scheduled-prompt-cron` (9) and `scheduled-prompt-run-log` (5), replayed in `scheduled_prompts/tests/scheduler.rs` and `tests.rs`. Ported by title in `tests/scheduler.rs`: `pins_literal_selections_through_creation_editing_and_store_restart`, `rechecks_time_and_agent_after_create_and_update_finish_project_inspection`, `serializes_same_chat_creation_with_http_creation_without_external_revisions_or_retry`, `rejects_malformed_schedule_in_expectations_without_creating_a_schedule`, `rejects_mismatched_captures_on_general_creation_and_unguarded_schedule_edits`, `rejects_unsupported_new_chat_effort_before_create_or_update_persistence`. The same file pins under its own names the unready executor, the replaced cron handle and the paused state after a failed registration, the run-log attribution of missed and failed occurrences, the hourly registration and the occurrence claim. Suites `scheduled-prompt-toggles.test.ts`, `scheduled-prompt-minute-recurrence.test.ts`, `scheduled-prompt-chat-id.test.ts`, `shell-schedules.test.ts` and `garcon-schedule-pipeline.test.js`, run against the Rust controller. The parity scenario `scheduled-prompts-size-limits` pins the expanded limits. Not traced to a Rust test: captures literal selections for Settings and schedule-action creation too; retains task names and title templates through create, edit, and clearing; preserves literal schedules from both user and agent admission; creates and edits existing-chat schedules without a cold executor inventory; checks conversation expansion after trimming but preserves literal source for validation; preserves a pause through editing and rejects stale revisions. Missing: `does not dispatch a registered occurrence after an uncertain schedule mutation` and `reports uncertain creation with its schedule ID after a renamed write or failed rollback` need a store whose write fails after the rename; only `garcon-stores` tests can inject that writer, and `uncertain_write_fences_all_mutations_and_retains_both_provider_references` pins the store fence they rely on. |
