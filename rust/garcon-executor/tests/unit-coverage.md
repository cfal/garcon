# Unit coverage dispositions

One row per original unit test file owned by `garcon-executor`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/remote/__tests__/worker-child-environment.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/worker-cli.test.ts | 13 | unreviewed |  |
| server/remote/__tests__/worker-lifecycle.test.ts | 4 | unreviewed |  |
| server/remote/server/__tests__/executor-rpc-server.test.ts | 1 | unreviewed |  |
| server/remote/server/__tests__/history-rpc-server.test.ts | 3 | tests | Ported (3): `garcon-executor/src/history_rpc_server/tests.rs`: `opening_held_in_running_sessions_cannot_register_after_bulk_closure`, `queued_pages_and_late_batches_do_not_advance_a_closed_reader`, and `closes_unread_streams_and_yields_a_row_larger_than_the_target_on_its_own`. |
| server/remote/server/__tests__/producer-relay.test.ts | 21 | unreviewed |  |
| server/remote/__tests__/auth-rpc.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/bulk-status.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/cli-gateway.test.ts | 16 | unreviewed |  |
| server/remote/__tests__/cli-title-mutation.test.js | 1 | unreviewed |  |
| server/remote/__tests__/cli-update-rpc.test.ts | 4 | unreviewed |  |
| server/remote/__tests__/execution-lifecycle.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/executor-cli-mutation.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/executor-project-base.test.ts | 3 | unreviewed |  |
| server/remote/__tests__/files-rpc.test.ts | 6 | unreviewed |  |
| server/remote/__tests__/fork-instance.test.ts | 2 | unreviewed |  |
| server/remote/__tests__/gh-rpc.test.ts | 5 | unreviewed |  |
| server/remote/__tests__/git-dispatch-deadline.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/git-rpc.test.ts | 10 | unreviewed |  |
| server/remote/__tests__/integration-conformance.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/permission-timeout.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/producer-delivery.test.ts | 8 | unreviewed |  |
| server/remote/__tests__/provider-discovery.test.ts | 1 | unreviewed |  |
| server/remote/__tests__/reconnect-hold.test.ts | 17 | unreviewed |  |
| server/remote/__tests__/remote-deadlines.test.ts | 3 | unreviewed |  |
| server/remote/__tests__/resource-lifecycle.test.ts | 4 | unreviewed |  |
| server/remote/__tests__/terminal-pressure.test.js | 3 | unreviewed |  |
| server/remote/__tests__/terminals-rpc.test.js | 1 | unreviewed |  |
| server/remote/__tests__/usage-rpc.test.ts | 4 | unreviewed |  |
