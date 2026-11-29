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
