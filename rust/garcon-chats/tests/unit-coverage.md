# Unit coverage dispositions

One row per original unit test file owned by `garcon-chats`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions". Rust paths are relative to this
crate unless they name another crate. A Rust test that ports an original title
carries that title in snake case, with a parameterized title's placeholder
removed. `Missing` lists the original titles that have no Rust test of that name;
a file named with its test count stands for the original file without carrying
every title by name.

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/chats/__tests__/agent-action-controllers.test.js | 17 | tests | `tests/agent_command_controllers.rs` (8 tests) stand for the file. Missing: `rejects ambiguous provider names with a correlated result and no child admission (endpoint support: %s)`, `acknowledges allocator exhaustion without admitting child work`, `inherits current path and explicit bypass permission, uses target defaults and source parentage`, `discovers the inherited remote catalog and carries the executor into child admission`, `inherits the latest locked configuration after catalog discovery`, `rediscovers a changed parent agent outside locks (old discovery fails: %s)`, `bounds rediscovery under repeated ownership changes without admitting a child`, `rejects %s before child allocation/admission`, `preserves admission failure precedence and retained-child outcomes`, `reports an inherited project that is %s without creating a child`, `schedules only the source chat with an exact action wrapper and no configuration fields`, `reports schedule failure without retry`, `${name}: rejects new requests permanently after shutdown`, `${name}: disabled, stale, deleted, discarded and shutdown sources never mutate`, `${name}: sequential same-run commands remain separate occurrences`, `${name}: notice and reply failures never repeat or compensate accepted work`, `${name}: reply delivery releases mutation ownership and is abortable`. |
| server/controller/chats/__tests__/agent-child-turn-replies.test.js | 13 | tests | `tests/agent_command_controllers.rs` (8 tests), `tests/agent_command_replies.rs` (5 tests) stand for the file. Missing: `keeps the admitted completion recipient after delegation is replaced or cleared`, `acknowledges before reporting only the exact turn and releases both locks before waiting`, `async requests register no waiter and repeated refs do not deduplicate admission`, `captures a fast child and survives held failed acknowledgment plus receipt removal`, `failed admission notice does not suppress the independent completion`, `cancels reporting, never child work: %s`, `reports public %s receipt without partial output`, `preserves empty versus missing final responses: %j`, `starts an accepted child after a parent view read fails (async: %s)`, `records acceptance, releases locks, and captures the receipt before a fast child can finish and be evicted`, `opens the accepted gate even if parent reporting is cancelled: %s`, `rejects a nondelegated edge without taking a foreign lock: %j`, `preserves the authorized child after %s`. |
| server/controller/chats/__tests__/agent-command-rejections.test.js | 6 | tests | `tests/agent_command_replies.rs` (5 tests) stand for the file. Recording `agent-delegation` (72 cases), replayed by `tests/agent_command_replies.rs`: `recorded_direct_child_checks_match`. Missing: `queues one grouped view-qualified control input without a user row, receipt, or extra notice`, `gates %s by its own feature and the master switch`, `filters disabled families out of a mixed rejection without losing source correlation`, `does not deliver after %s`, `aborts a held delivery on %s without retrying`, `a delivery failure does not retry or append a second diagnostic`. |
| server/controller/chats/__tests__/agent-ownership-journal.test.js | 20 | tests | `tests/ownership_journal.rs` (7 tests), `tests/ownership_format.rs` (1 test) stand for the file. Missing: `reloads and applies executor/path ownership without live integration discovery`, `persists the complete handoff decision and accepts an identical retry`, `retries the same decision after a post-rename failure without progressing registry ownership`, `rejects a conflicting retry without changing the durable decision`, `rolls registry ownership forward without deleting the source transcript`, `preserves the chat preamble selection and revision across the roll-forward`, `keeps durable handoffs pending at startup for ledger-aware recovery`, `rejects malformed durable handoff decisions`, `adopts an empty journal left at an earlier format version`, `rejects an earlier journal that still records a decision`, `removes registry ownership without waiting for provider release`, `does not let blocked cleanup A delay delete B`, `does not delete a recreated same-id ledger during old provider cleanup`, `retains failed controller-ledger cleanup during executor retirement (%s)`, `retains offline cleanup without blocking executor removal, then retires it when the executor is forgotten`, `retires removed-executor cleanup on restart without releasing artifacts on another executor`, `retries only the ready executor native cleanup (restart=%s)`, `retains a failed readiness cleanup and retries on the next readiness edge`, `retires cleanup queued behind an in-flight release without resurrecting the intent`, `retains delete cleanup when provider release fails`. |
| server/controller/chats/__tests__/agent-start-progress.test.js | 7 | tests | `tests/agent_command_replies.rs`: `records_interruption_once_and_rejects_late_phases`. `tests/agent_command_replies.rs` (5 tests) stand for the file. Missing: `appends persistent phase history without affecting context or the frozen seed`, `preserves a committed %s outcome when abort precedes notification`, `keeps interruption when abort precedes a later terminal commit`, `retains an actionable domain failure without leaking unknown exception details`, `does not recreate a deleted chat or publish into its replacement view`, `does not let a failed outcome write replace the startup error`. |
| server/controller/chats/__tests__/agent-stop-controller.test.js | 4 | tests | `tests/agent_command_controllers.rs` (8 tests) stand for the file. Missing: `stops with remove=%s under both locks without a reply`, `rejects an unauthorized target before acquiring a foreign lock: %j`, `revalidates after waiting for locks: %s`, `rejects self delegation and continues admitted deletion despite source cancellation`. |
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
| server/controller/chats/__tests__/inter-agent-message-controller.test.js | 15 | tests | `tests/agent_command_controllers.rs`: `fans_out_independently_and_preserves_recipient_order_in_one_partial_outcome`. `tests/agent_command_controllers.rs` (8 tests) stand for the file. Missing: `starts an offer's interactive deadline when it asks for the target's lock`, `records a disabled outcome without adopting or delivering to targets`, `delivers the exact visible-sender envelope and records target then source notices`, `hides sender identity and reports process-ephemeral queue admission honestly`, `records every recipient when one target lock fails unexpectedly`, `classifies adoption failure and provider rejection without target receipts`, `classifies project admission failure as target unavailable`, `keeps an accepted delivery successful when its target receipt cannot be stored`, `serializes separate commands to one target without deduplicating them`, `aborts source reporting without retracting target-owned accepted work`, `waits for a running turn it could not reach without holding the target lock, then queues`, `checks the target again after its running turn settles`, `keeps later messages to a target behind one waiting for its running turn`, `abandons a message waiting for a running turn when its source is discarded`. |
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
