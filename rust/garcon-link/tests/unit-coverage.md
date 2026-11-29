# Unit coverage dispositions

One row per original unit test file owned by `garcon-link`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/remote/transport/__tests__/bulk-connection.test.ts | 11 | unreviewed |  |
| server/remote/transport/__tests__/cli-allowlist.test.ts | 1 | tests | Ported (1): `garcon-server/tests/remote_client_cli_allowlist.rs::every_rust_client_operation_is_forwarded_and_nothing_else_is_allowlisted` through the gateway and dispatcher, both dialers. |
| server/remote/transport/__tests__/connection-url.test.ts | 4 | recording | Covered otherwise (4): `garcon-link/tests/cases/transport/connection-url/` records descriptor round trip, invalid descriptors, public path/query and TLS/template validation. |
| server/remote/transport/__tests__/failure-reason.test.ts | 5 | recording | Ported (2): `garcon-link/src/failure_reason.rs`: stack frames cannot be forged by the error message; native JSON parse errors without a source position produce the generic diagnostic. Covered otherwise (3): `garcon-link/tests/cases/transport/failure-reason/` pins original stack redaction, truncation and non-error values. |
| server/remote/transport/__tests__/history-pages.test.ts | 1 | tests | Ported (1): `garcon-link/src/history_pages.rs::fills_each_page_across_small_source_batches`. |
| server/remote/transport/__tests__/lane-budgets.test.ts | 4 | tests | Ported (4): `garcon-link/src/rpc_admission.rs::shared_admission_reserves_primary_capacity_and_releases_exactly_once` and `garcon-link/src/message_session.rs`: pre-close diagnostics, bulk controls under ordinary saturation and terminal admission without primary loss. |
| server/remote/transport/__tests__/link-liveness.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/message-session.test.ts | 7 | unreviewed |  |
| server/remote/transport/__tests__/noise-tls.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/noise-transport.test.ts | 7 | unreviewed |  |
| server/remote/transport/__tests__/rpc-admission.test.ts | 2 | unreviewed |  |
| server/remote/transport/__tests__/rpc-call-bounds.test.ts | 5 | tests | Ported (5): `garcon-link/src/rpc.rs::no_deadline_remains_cancellable_and_releases_budget_before_late_cleanup`; `garcon-link/tests/rpc_regressions.rs`: invalid deadlines, refusal and the undelivered observer, and captured reply guards. |
| server/remote/transport/__tests__/rpc-continuity.test.ts | 10 | tests | Ported (10): `garcon-server/tests/remote_client_rpc_continuity.rs`: acknowledgement, nonreceipt, lost reply and running-call recovery, cancellation of one and a full budget of parked calls, adoption while installing, a second loss while reconciling, disposal and worker restart. Every case runs in both dial directions. |
| server/remote/transport/__tests__/rpc-disconnect.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/rpc-error-validation.test.ts | 2 | unreviewed |  |
| server/remote/transport/__tests__/rpc-journal.test.ts | 10 | tests | Ported (10): `garcon-link/src/rpc_journal.rs`: acknowledgement, reconciliation, offer retry, cancellation, undelivered pressure, lane isolation, and `drops_the_oldest_delivered_replies_first_under_pressure_which_then_reconcile_as_unknown`. |
| server/remote/transport/__tests__/rpc-lanes.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/rpc-late-result.test.ts | 5 | tests | Ported (5): `garcon-link/tests/rpc_regressions.rs`: bounded cleanup, normal dispatch, deadline, retirement ordering, and both late settlement kinds. |
| server/remote/transport/__tests__/rpc-output-bounds.test.ts | 4 | unreviewed |  |
| server/remote/transport/__tests__/rpc-parked-expiry.test.ts | 4 | tests | Ported (4): `garcon-link/tests/rpc_regressions.rs::parked_call_dispatch_deadlines_follow_reconciliation_outcomes`: pending and nonreceipt after expiry, pending before expiry, and replacement lost during reconciliation. |
| server/remote/transport/__tests__/rpc-redaction.test.ts | 2 | unreviewed |  |
| server/remote/transport/__tests__/rpc-routing.test.ts | 3 | recording | Covered otherwise (3): `garcon-link/tests/cases/transport/rpc-routing/` and `cli-protocol/` record RPC lane, CLI policy, and control parsing. |
| server/remote/transport/__tests__/session-backpressure.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/session-replacement.test.ts | 26 | tests | Ported (22): `garcon-server/tests/remote_client_session_replacement.rs`, with variants for malformed or ordinary provider failures, live or lost cancellation replies, setup failure causes, and held or parked closes. Covered otherwise (4), `garcon-server/tests/remote_client_launch_reconnect.rs`: `a_start_that_fails_on_its_own_after_its_session_was_lost_fails_its_turn_with_that_failure`, `lost_success_recovers_the_original_handle_and_replay_cannot_publish_twice`, `lost_start_is_sent_again_only_if_the_worker_did_not_receive_it`, and `a_turn_started_while_a_replay_drains_keeps_running_until_its_own_reply_arrives`. |
| server/remote/transport/__tests__/session-socket.test.ts | 3 | unreviewed |  |
| server/remote/transport/__tests__/session-transport.test.ts | 2 | tests | Ported (2): `garcon-link/src/session_transport.rs::transport_becomes_ready_when_the_authenticated_socket_attaches` and `retirement_before_attachment_rejects_readiness`. |
| server/remote/transport/__tests__/terminal-protocol.test.js | 4 | recording | Covered otherwise (4): `garcon-link/tests/cases/transport/terminal-protocol/` records the payload, authority, attachment, and malformed-data checks; Rust replays against immutable input. |
| server/remote/transport/__tests__/websocket-lanes.test.ts | 4 | unreviewed |  |
| server/remote/transport/__tests__/websocket-link.test.js | 29 | unreviewed |  |
