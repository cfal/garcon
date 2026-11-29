# Unit coverage dispositions

One row per original unit test file owned by `garcon-base`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/common/__tests__/abortable-wait.test.js | 3 | tests | `src/abortable_wait.rs`: pre-cancelled wait and caller-only cancellation. AbortSignal listener removal is JS-specific; Rust drops the cancellation future. |
| server/common/__tests__/bounded-text-stream.test.js | 5 | partial | `src/bounded_text_stream.rs`: split UTF-8 and bounded prefix with full drain, exact limit error without cancelling, and source failure after the cap. Missing: absent stream and exact limit for the strict reader (L16). |
| server/common/__tests__/concurrency.test.ts | 4 | partial | `src/concurrency.rs`: waits for started siblings on failure, caps workers, preserves result order and rejects invalid limits. Missing: simultaneous success and rejection in both variants (L4), valid empty input (L35). Synchronous JS throws and undefined rejections are not part of the typed Rust callback. |
| server/common/__tests__/errors.test.js | 3 | recording | `tests/cases/server-common/errors/` records message extraction, fallback, and diagnostic code/name; `tests/errors_fs_interop.rs` compares real filesystem failures. |
| server/common/__tests__/event-loop-stalls.test.ts | 3 | tests | `src/event_loop_stalls.rs`: threshold and quiet intervals, sampler shutdown, and activity attribution across a stall. |
| server/common/__tests__/http-error.test.js | 5 | partial | `src/http_error.rs`: shared envelope, all three integration validation codes, generic 500 sanitization and explicit domain policy. Missing: explicit non-500 unknown-error override (L45) and a nested cause on the domain-policy case (L54). |
| server/common/__tests__/interactive-deadline.test.ts | 1 | tests | `src/interactive_deadline.rs::reads_share_the_same_deadline_and_once_sent_use_its_remaining_grace`. |
| server/common/__tests__/json-file-store.test.js | 9 | partial | `tests/interop/json_file_store.rs`: atomic write round trip, corrupt bytes and mode, absent state vs. tombstone, concurrent quarantine. Missing: fsync order for temp and parent (L47, L53), redaction on invalid JSON (L84), non-ENOENT read failure (L122), and an equivalent architecture assertion for the shared writer (L159). |
| server/common/__tests__/keyed-lock.test.js | 3 | tests | `src/keyed_lock.rs`: deduplicated ordered acquisition, release after rejection, and cancelled waiter isolation. |
| server/common/__tests__/log.test.js | 3 | tests | `src/log.rs` ports all three: level filtering and prefix, opt-in debug, and captured configuration. |
| server/common/__tests__/path-boundary.test.js | 1 | tests | `src/path_boundary.rs::accepts_an_in_base_directory_whose_name_begins_with_two_dots`. |
| server/common/__tests__/portable-path.test.ts | 2 | recording | `tests/cases/server-common/portable-path/`: canonical paths and parent traversal across POSIX and Windows path forms. |
| server/common/__tests__/promise-timeout.test.js | 2 | not applicable | Exercises the original's Promise timer helper, not a Rust module. Lifetimes are owned by each Rust call site; for example RPC late cleanup is covered by `garcon-link/tests/rpc_regressions.rs`. |
| server/common/__tests__/server-runtime.test.js | 6 | partial | `src/server_runtime.rs`: private publication, instance-fenced deletion, actual and advertised addresses, and readiness/warning policy. `tests/runtime_interop.rs`: Rust and Bun read and remove each other's descriptors. Missing: explicit distinct workspace vs. config-root placement (L49). |
| server/common/__tests__/stored-json.test.ts | 2 | recording | `tests/cases/server-common/stored-json/`: accepts stored JSON and reports malformed state by name without its contents. |
| server/common/__tests__/unhandled-rejection-policy.test.ts | 2 | tests | `src/unhandled_rejection_policy.rs::logs_without_throwing_until_uninstalled` checks explicit detached-error reporting, no panic, and idempotent uninstall. There is no process-global rejection listener in Rust. |
| server/common/__tests__/websocket-capacity.test.js | 4 | partial | `garcon-link/src/socket_admission.rs::pending_and_each_active_lane_have_independent_capacity`: hard lane caps, pending release and promotion accounting. Missing: invalid constructor limits (L47); Rust takes unsigned counts and has no equivalent constructor check. |
| server/common/__tests__/workspace-lease.test.js | 8 | partial | `garcon-controller/src/workspace_lease.rs`: config/workspace exclusivity, same-path acquisition, and reserved storage; `tests/interop/workspace_lease.rs`: exclusion, alias and reacquisition across Bun and Rust; `src/workspace_lease.rs`: stale lock recovery. Missing: controller/worker coexistence (L21), cleanup on occupied second lock (L65), concurrently held independent workspaces (L104), and killed-holder recovery (L113). |
