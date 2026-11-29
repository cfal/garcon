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
| server/controller/chat-execution/__tests__/accepted-input-handler.test.js | 28 | recording | [Title inventory](execution-unit-coverage.md#accepted-input) maps the 28 declarations to `acceptedInputHandlerTrace` in `tests/cases/execution-helpers`, including initial settlement before release. |
| server/controller/chat-execution/__tests__/architecture-boundaries.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-operations.test.js | 9 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-repository.test.js | 4 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-control-transitions.test.js | 21 | unreviewed |  |
| server/controller/chat-execution/__tests__/chat-execution-coordinator.test.js | 59 | tests | [Title inventory](execution-unit-coverage.md#coordinator) matches `tests/execution_coordinator.rs` and coordinator or delivery recordings to specific scenarios and lists missing interleavings. |
| server/controller/chat-execution/__tests__/client-chat-execution-control-state.test.js | 6 | unreviewed |  |
| server/controller/chat-execution/__tests__/control-input-delivery.test.js | 9 | tests | `tests/execution_delivery.rs` and `controlDeliveryTrace`: captured delivery, absent or mismatched emitter, exact-attempt settlement, definite and ambiguous outcomes, cancellation and failed reservation. |
| server/controller/chat-execution/__tests__/control-input-offer.test.js | 6 | tests | `tests/execution_delivery.rs` covers the captured offer directly, including all 13 expanded cases. |
| server/controller/chat-execution/__tests__/control-run-settings.test.ts | 1 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-api-contract.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-attempt.test.js | 3 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-ownership-suppressions.test.js | 6 | unreviewed |  |
| server/controller/chat-execution/__tests__/execution-ownership.test.js | 5 | unreviewed |  |
| server/controller/chat-execution/__tests__/queue-clear-steering.test.ts | 1 | tests | `tests/support/queued_delivery_trace.rs::clear_cannot_retire_a_reserved_steer_during_delivery`, across accepted and both rejection stages. |
| server/controller/chat-execution/__tests__/queue-dispatch-receipts.test.ts | 3 | tests | `tests/support/control_operations.rs` pins the preserved receipt on discard. `queueDrainerTrace` covers blocked preamble and duplicate separately; the shared projection and manual-steer case are missing. |
| server/controller/chat-execution/__tests__/queue-drainer.test.js | 14 | recording | [Title inventory](execution-unit-coverage.md#queue-drainer) maps all declarations to `queueDrainerTrace`, replayed by `tests/execution_delivery.rs`. |
| server/controller/chat-execution/__tests__/queued-steer-delivery.test.js | 11 | recording | [Title inventory](execution-unit-coverage.md#queued-steering-delivery) maps all declarations to `queuedDeliveryTrace`, replayed by `tests/execution_delivery.rs`. |
| server/controller/chat-execution/__tests__/steer-input-delivery.test.js | 4 | tests | [Title inventory](execution-unit-coverage.md#inline-steering-delivery) maps all declarations to `tests/execution_delivery.rs`. |
| server/controller/chat-execution/__tests__/steering-errors.test.js | 1 | tests | `garcon-http/src/routes/chat_commands/steer.rs::tests::sanitizes_strict_steering_delivery_failures_without_making_them_retryable`. |
| server/controller/commands/__tests__/agent-turn-receipt-projector.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/async-question-replies.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/chat-command-service.test.js | 247 | tests | [Queue and steering title inventory](execution-unit-coverage.md#queue-and-steering-commands) reviews 54 declarations against queue command, accepted-input and file-context tests and recordings. The rest of the command-service file is outside that inventory. |
| server/controller/commands/__tests__/command-ledger-waiter.test.js | 6 | unreviewed |  |
| server/controller/commands/__tests__/command-ledger.test.js | 30 | unreviewed |  |
| server/controller/commands/__tests__/executor-busy-receipt.test.ts | 1 | unreviewed |  |
| server/controller/commands/__tests__/project-path-steering.test.ts | 3 | recording | `tests/cases/command-project-path` and `tests/cases/control-operations` cover the operations separately. Missing: the Stop/settlement barriers, guidance discard in the same command flow, and the captured steer/snapshot race. |
| server/controller/commands/__tests__/self-handoff-commands.test.js | 23 | unreviewed |  |
| server/controller/commands/__tests__/steer-commands.test.js | 4 | unreviewed |  |
| server/controller/commands/__tests__/steer-error-codes.test.js | 3 | tests | `src/steer_commands.rs::error_code_tests` checks the inline and queued status matrix. |
| server/controller/executors/__tests__/cli-dispatcher.test.ts | 19 | unreviewed |  |
| server/controller/executors/__tests__/config-store.test.ts | 19 | unreviewed |  |
| server/controller/executors/__tests__/executor-readiness.test.ts | 1 | unreviewed |  |
| server/controller/executors/__tests__/manager.test.ts | 27 | unreviewed |  |
| server/controller/executors/__tests__/public-url.test.ts | 4 | unreviewed |  |
| server/controller/executors/__tests__/reference-publication.test.ts | 13 | unreviewed |  |
