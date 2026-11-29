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
| server/remote/__tests__/auth-rpc.test.ts | 1 | unreviewed | Related only: `garcon-execution/tests/cases/remote-client/`: shared request and response decoding. Missing (1): auth login status and validation errors survive ${backend} transport (L8). |
| server/remote/__tests__/bulk-status.test.ts | 1 | unreviewed | Related only: `garcon-execution/tests/remote_client_interop.rs`: primary unaffected by bulk loss and bulk restored on same primary. Missing (1): bulk status distinguishes initial setup, recovery, and parent loss (L16). |
| server/remote/__tests__/cli-gateway.test.ts | 16 | unreviewed | Ported (4): `garcon-executor/src/cli_gateway/tests.rs`: replacement descriptor survives cleanup, mutation not replayed after disconnect, slow reader response slots, and bulk admission isolation. Missing (12): forwards provider errors without losing retryability (L52); preserves activity status in list and snapshot responses (L73); private role descriptors prove a live endpoint and never expose the controller capability or directory (L86); forwards the parent setter unchanged and preserves permission and controller fences (L111); preserves transcript overload responses through the executor gateway (L130); forwards correlated question replies unchanged through both existing input routes (L138); existing shared-readable directories retain their modes while runtime files stay private (L158); gateway authentication, grant, method allowlist, generation and JSON fences precede raw handler dispatch (L181); controller restart behind a surviving gateway fences old invocations and allows fresh discovery (L203); encoded request limits are rejected before effects and raw exceptions stay opaque (L230); question answers respect gateway envelope overhead and smaller notes pass through unchanged (L242); HTTP cancellation reaches raw handlers without releasing unsettled controller work (L286). |
| server/remote/__tests__/cli-title-mutation.test.js | 1 | unreviewed | Related only: `garcon-cli/tests/http_policy.rs`: mutation responses; native rename request validation and persistence tests. Missing (1): title byte limits reject new writes before persistence (<case>) (L15). |
| server/remote/__tests__/cli-update-rpc.test.ts | 4 | unreviewed | Covered otherwise (1): `garcon-link/tests/cases/transport/rpc-continuity/` and `rpc-routing/` pin the status and update classifications. Related only: `garcon-link/tests/cases/transport/rpc-continuity/` and `rpc-routing/`: journaling and lane. Missing (3): CLI update status and starts cross the executor link (L35); the controller rejects a malformed CLI update status (L58); an unsupported update keeps its error code across the link (L71). |
| server/remote/__tests__/execution-lifecycle.test.ts | 1 | unreviewed | Related only: `garcon-executor/src/producer_relay/tests.rs`: replacement and launch settlement; `garcon-server/tests/remote_client_resource_retention.rs`: execution handle release. Missing (1): execution handles stay bound to one run when native session IDs are reused (L7). |
| server/remote/__tests__/executor-cli-mutation.test.ts | 1 | unreviewed | Related only: `garcon-execution/tests/executor_reference_writes.rs`: failed writes and reference retention; `remote_client_cli_dispatcher.rs`: uncertain outcomes. Missing (1): executor creation reports a post-rename failure as unknown without resubmission (<case>) (L17). |
| server/remote/__tests__/executor-project-base.test.ts | 3 | unreviewed | Related only: `garcon-execution/tests/remote_client_interop.rs`: project base, stable facade, new session and original worker instance. Missing (3): fresh sessions retain facades and execution policy (either peer dialing, literal=<case>) (L18); a root change does not permit a changed provider ${name} (L92); a superseded candidate cannot publish metadata or errors over the accepted session (L123). |
| server/remote/__tests__/files-rpc.test.ts | 6 | unreviewed | Covered otherwise (2): `garcon-link/tests/cases/transport/file-protocol/` covers inline file decoding and directory request validation. Related only: `garcon-link/tests/cases/transport/file-protocol/`: validation; `garcon-execution/tests/remote_client_interop.rs`: reads, saves and directory creation in both directions. Missing (4): rejects a %d-character save revision before accessing the RPC session (L24); directory creation failure ${phase} never blindly retries or reports success (L52); bounded inline file reads and saves with either peer dialing (L93); file save failure ${phase} never blindly retries or reports success (L137). |
| server/remote/__tests__/fork-instance.test.ts | 2 | unreviewed | Related only: `garcon-server/tests/remote_client_launch_cancellation.rs`: late materialized session discard; `garcon-execution/tests/remote_client_interop.rs`: stale runtime guard. Missing (2): fork cleanup after lost seed import stays on its instance: restart=${restart} (L62); fork admission and all expected-scope fields reject a different owner (L98). |
| server/remote/__tests__/gh-rpc.test.ts | 5 | unreviewed | Related only: Process-backed executor GitHub integration lane; worker Git/GH RPC adapters and wire recordings. Missing (5): paginated GitHub policy reads retain their detail budget on Local and remote (L9); GitHub posting rechecks preflight state and preserves delivered failures with either peer dialing (L41); GitHub queries enforce the inline result limit with either peer dialing (L92); GitHub rejects missing or mismatched payload scope even inside a valid RPC envelope (L174); cancelled GitHub status is not published as unauthenticated (L195). |
| server/remote/__tests__/git-dispatch-deadline.test.ts | 1 | unreviewed | Related only: `garcon-link/tests/rpc_regressions.rs`: parked dispatch deadlines; `garcon-execution/tests/remote_client_interop.rs`: Git quick summary. Missing (1): Git and GH retain dispatch deadlines at RPC and reconnect acquisition (L6). |
| server/remote/__tests__/git-rpc.test.ts | 10 | unreviewed | Related only: `garcon-executor/src/git_rpc_server/tests.rs`: request validation and scope; `garcon-server/tests/remote_client_git_prefetch_cancellation.rs`: prefetch admission. Missing (10): large review batches defer without exceeding the result cap on ${lane} (L11); a lost push reply directs the caller to the remote with either peer dialing (L43); incomplete review summaries fail at the remote boundary with either peer dialing (L69); Git and gh read deadlines stay typed while mutations remain uncertain with either peer dialing (L92); Git queries, review proofs and mutations use the repository host with either peer dialing (L123); lost mutation confirmation never replays a completed commit (L182); invalid Git requests never acquire a remote session (L203); rejects a ${fault} query reply without retaining a transfer (L213); oversized mutation confirmation is uncertain and never retries (L232); an invalid mutation reply is uncertain but a pre-dispatch disconnect is definite (L248). |
| server/remote/__tests__/integration-conformance.test.ts | 1 | unreviewed | Related only: `garcon-interface/tests/conformance.rs`: conformance kit; process-backed provider lanes. Missing (1): every shipped integration conforms through ${backend} (L13). |
| server/remote/__tests__/permission-timeout.test.ts | 1 | unreviewed | Related only: `garcon-server/tests/remote_client_permission_reconnect.rs`: round trip and typed permission failures. Missing (1): permission replies cap caller timeouts and reject invalid values (L9). |
| server/remote/__tests__/producer-delivery.test.ts | 9 | unreviewed | Related only: `garcon-server/tests/remote_client_permission_reconnect.rs`: row decode gap; `garcon-executor/src/producer_relay/tests.rs`: order and retention. Missing (8): completion preserves the executor's Windows cwd (L81); malformed and inherited message types remain publication gaps (L98); a steerable run reaches the controller with its run ID (L113); row batches the controller cannot decode arrive as one loss per run of them and keep the session (L127); an unreadable ${unreadable} fails its binding as an unknown outcome and keeps the session (L153); ${closed} while a replacement session installs closes through that session (L175); a listener that throws neither retires the session nor starves later listeners (L196); a listener that throws while a replacement session installs does not retire it (L216). |
| server/remote/__tests__/provider-discovery.test.ts | 1 | unreviewed | Related only: `garcon-execution/tests/catalog_services.rs`: executor selection and cache; process-backed provider routes. Missing (1): dispatches endpoint discovery on the worker when <case> dials (L5). |
| server/remote/__tests__/reconnect-hold.test.ts | 18 | tests | Ported (17): `garcon-server/tests/remote_client_reconnect_hold.rs` (16 named cases, each in both dial directions); `garcon-execution/src/remote_client/sessions/tests.rs::a_call_pinned_to_another_worker_instance_fails_as_not_dispatched_without_being_sent`. |
| server/remote/__tests__/remote-deadlines.test.ts | 3 | unreviewed | Related only: `garcon-link/src/rpc.rs`: cancellable no-deadline RPC; `garcon-server/tests/remote_client_launch_reconnect.rs`: dispatch deadlines. Missing (3): ${method} preserves ${outcome} without an implicit RPC deadline (L41); offline asynchronous facades reject through catch (L97); single query preserves its provider ${outcome} after setup (L116). |
| server/remote/__tests__/resource-lifecycle.test.ts | 5 | unreviewed | Not applicable (1): The original mutates a JavaScript provider-owned object after publication. Rust accepts owned messages, not shared mutable JS objects. Related only: `garcon-server/tests/remote_client_permission_reconnect.rs`: uncertain permission; `remote_client_history_cancellation.rs`: late close; `garcon-executor/src/history_rpc_server/tests.rs`: closed-reader fencing. Missing (3): uncertain permission delivery cannot invoke the native response twice (L7); history cancellation reaches the worker reader and closes it (L49); history keeps several pages in flight and yields them in order (L82). |
| server/remote/__tests__/terminal-pressure.test.js | 3 | unreviewed | Ported (1): `garcon-executor/src/terminal_rpc_server/terminal_pressure.rs`: reliable saturation detaches delivery but cannot stop the real PTY from draining or recording exit and replay. Missing (2): terminal output pressure reserves reliable control capacity for unrelated calls (L56); attachment cleanup bypasses RPC saturation (pending attach: ${closeBeforeReply}) (L93). |
| server/remote/__tests__/terminals-rpc.test.js | 1 | unreviewed | Related only: `garcon-execution/tests/remote_client_interop.rs`: real worker creates and terminates PTY in both directions; process-backed terminal lanes. Missing (1): terminal RPC preserves process lifetime with either peer dialing (L18). |
| server/remote/__tests__/usage-rpc.test.ts | 4 | unreviewed | Covered otherwise (1): `garcon-link/tests/cases/transport/rpc-continuity/` and `rpc-routing/` pin `usageHistory.read` as journaled bulk. Related only: `garcon-link/tests/cases/transport/rpc-continuity/` and `rpc-routing/`: method classification. Missing (3): a usage report crosses the executor link intact (L37); cancelling a usage read cancels it on the worker (L57); the controller rejects a malformed usage report (L82). |
