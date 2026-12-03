# Unit coverage dispositions

One row per original unit test file owned by `garcon-base`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`docs/rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| legacy/server/common/__tests__/abortable-wait.test.js | 3 | tests | `src/abortable_wait.rs`: pre-cancelled wait and caller-only cancellation. AbortSignal listener removal is JS-specific; Rust drops the cancellation future. |
| legacy/server/common/__tests__/bounded-text-stream.test.js | 5 | tests | `src/bounded_text_stream.rs` pins all five titles: absent streams and exact bounds, split UTF-8, strict failure without cancellation, bounded prefix with full drain, and pull failure after the cap. |
| legacy/server/common/__tests__/concurrency.test.ts | 4 | tests | `src/concurrency.rs` pins three titles: simultaneous success and rejection, settling admitted siblings after failure, and bounded concurrency, result order and empty input. Not applicable: input not representable `handles synchronous and undefined rejections without losing them` [reason: `Fn(&T, usize) -> F, F: Future<Output = Result<R, E>>`; no untyped entry]. |
| legacy/server/common/__tests__/errors.test.js | 3 | recording | `tests/cases/server-common/errors/` records message extraction, fallback, and diagnostic code/name; `tests/integration/errors_fs_interop.rs` compares real filesystem failures. |
| legacy/server/common/__tests__/event-loop-stalls.test.ts | 3 | tests | `src/event_loop_stalls.rs`: threshold and quiet intervals, sampler shutdown, and activity attribution across a stall. |
| legacy/server/common/__tests__/http-error.test.js | 5 | tests | `src/http_error.rs` pins all five titles: shared envelope, three integration validation codes, sanitized 500s, explicit non-500 messages, and nested cause redaction with domain policy. |
| legacy/server/common/__tests__/interactive-deadline.test.ts | 1 | tests | `src/interactive_deadline.rs::reads_share_the_same_deadline_and_once_sent_use_its_remaining_grace`. |
| legacy/server/common/__tests__/json-file-store.test.js | 9 | tests | `src/json_file_store/tests.rs` pins temp-file and parent-directory fsync order. `tests/interop/json_file_store.rs` pins atomic round trips without temp files, corrupt bytes/mode and log redaction, absent state vs. tombstone, non-ENOENT failures and concurrent quarantine. `garcon-server/tests/workspace_structure.rs` pins the shared writer across the six persistence modules. |
| legacy/server/common/__tests__/keyed-lock.test.js | 3 | tests | `src/keyed_lock.rs`: deduplicated ordered acquisition, release after rejection, and cancelled waiter isolation. |
| legacy/server/common/__tests__/log.test.js | 3 | tests | `src/log.rs` ports all three: level filtering and prefix, opt-in debug, and captured configuration. |
| legacy/server/common/__tests__/path-boundary.test.js | 1 | tests | `src/path_boundary.rs::accepts_an_in_base_directory_whose_name_begins_with_two_dots`. |
| legacy/server/common/__tests__/portable-path.test.ts | 2 | recording | `tests/cases/server-common/portable-path/`: canonical paths and parent traversal across POSIX and Windows path forms. |
| legacy/server/common/__tests__/promise-timeout.test.js | 2 | not applicable | Exercises the original's Promise timer helper, not a Rust module. Lifetimes are owned by each Rust call site; for example RPC late cleanup is covered by `garcon-link/tests/rpc_regressions.rs`. |
| legacy/server/common/__tests__/server-runtime.test.js | 6 | tests | `src/server_runtime.rs` retains actual and advertised addresses and readiness/warning policy. Descriptor publication, instance-fenced descriptor removal and descriptor placement remain reference-only; the native IPC tests cover role placement, endpoint ownership and refusal to reuse a replaced endpoint. |
| legacy/server/common/__tests__/stored-json.test.ts | 2 | recording | `tests/cases/server-common/stored-json/`: accepts stored JSON and reports malformed state by name without its contents. |
| legacy/server/common/__tests__/unhandled-rejection-policy.test.ts | 2 | tests | `src/unhandled_rejection_policy.rs::logs_without_throwing_until_uninstalled` checks explicit detached-error reporting, no panic, and idempotent uninstall. There is no process-global rejection listener in Rust. |
| legacy/server/common/__tests__/websocket-capacity.test.js | 4 | tests | `garcon-http/src/websocket_capacity.rs` pins browser admission: hard cap, exact duplicate/confirm/release semantics, failed upgrade release, and zero limit rejection. Not applicable: input not representable `rejects invalid capacity limits` [reason: `usize`; `garcon-controller/tests/config.rs::validates_websocket_client_limits_during_initialization`]. |
| legacy/server/common/__tests__/workspace-lease.test.js | 8 | tests | `garcon-controller/src/workspace_lease.rs` pins controller/worker coexistence, reserved storage, config ownership across workspaces, and same-path and partial-acquisition cleanup. `tests/interop/workspace_lease.rs` pins second-owner rejection and reacquisition, alias contention, simultaneous independent ownership, and recovery of a stale lock left by a killed holder. |
