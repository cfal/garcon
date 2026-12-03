# Unit coverage dispositions

The source files below are named by their repository path; Rust tests and
oracle files are relative to this directory. `Tests` counts the declarations
in the file. Every row here has the status `tests`: its last cell names the
Rust unit tests and process cases that cover the file and what remains. A
recording covers the captured calls listed in its manifest, not every test in
the source file. Process cases use `oracles/http-policy.ts` unless named
otherwise and compare requests, stdout, stderr, and exit status with the Bun
CLI. The server lanes are additional coverage, not a replacement for an
unported unit case. See `docs/rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/legacy/cli/__tests__/abortable-delay.test.ts | 2 | tests | `integration/stdin.rs`: timer completion and cancelled delay while input remains open. Remaining: Bun abort-listener introspection does not apply to Tokio cancellation tokens. |
| server/legacy/cli/__tests__/args.test.ts | 65 | tests | `args.rs`: original parser recording; `argv-*` process cases. Remaining: One approved nested parser cause difference, not visible to the CLI user. |
| server/legacy/cli/__tests__/automation-output.test.ts | 4 | tests | `cases/automation_output.rs`: original envelope recording. |
| server/legacy/cli/__tests__/catalog-query.test.ts | 13 | tests | `cases/catalog_query.rs` recordings; `list-*` process cases: execution metadata, selection label, preamble isolation, provider disambiguation and capability filters, scoped model reads. |
| server/legacy/cli/__tests__/catalog-selection.test.ts | 13 | tests | `cases/catalog_selection.rs`: original selection recording. |
| server/legacy/cli/__tests__/chat-catalog.test.ts | 6 | tests | `cases/chat_catalog.rs`: equal paths across executors, ordering, filters, pagination, and formatting; `chats-*`: read-only process cases. |
| server/legacy/cli/__tests__/chat-control.test.ts | 17 | tests | `control-*`: route order, bounded exhaustion, identities, presentation, definitive/uncertain outcomes, Stop, and the 50 ms transition delays. Remaining: The original's injected callback receives an AbortSignal by identity; Rust uses a borrowed CancellationToken. Cancellation is covered in `integration/stdin.rs` and the command process tests. |
| server/legacy/cli/__tests__/chat-export.test.ts | 6 | tests | `export-*`; `integration/document_output.rs`: private publication, preflight, races, force, cleanup; `atomic_document_output.rs`: unsupported-link errors. Remaining: The original's injected filesystem library is not a Rust port dependency. |
| server/legacy/cli/__tests__/chat-fork.test.ts | 5 | tests | `fork-*` and `interrupt-fork`: collision-only fresh identity, fallback consent, exact wait, empty stdin, and preservation of the generated target under SIGINT. |
| server/legacy/cli/__tests__/chat-handoff.test.ts | 5 | tests | `handoff-*`, `interrupt-handoff`, and `integration/document_output.rs`: private publication, preflight, races, force, abort, and cleanup. |
| server/legacy/cli/__tests__/chat-metadata.test.ts | 3 | tests | `metadata-*`: parent, pin, archive, title and tags; `one-shot-*` mutation reply matrix. |
| server/legacy/cli/__tests__/chat-permission.test.ts | 5 | tests | `cases/chat_permission.rs`: deterministic identity; `control-permission-*`. Remaining: None for command behavior; malformed HTTP reply handling is tracked under garcon-client. |
| server/legacy/cli/__tests__/chat-read.test.ts | 5 | tests | `read-*`: backward/forward and empty pages, category admission, separate tool calls and results, JSON, stale and degraded history. |
| server/legacy/cli/__tests__/chat-row.test.ts | 2 | tests | `metadata-row*`, `interrupt-row`, and `args.rs`: target lookup before submission, exact request and receipt, empty stdin preflight. |
| server/legacy/cli/__tests__/chat-search.test.ts | 19 | tests | `search-*`: filters and cap, literal and prefix clauses, all read-hint roles, hidden anchors, incomplete coverage, paging, stale and missing metadata, escaping, and typed failures. Remaining: Shell quoting of a custom path and explicit server in a generated read hint is otherwise covered by `cases/connection_options.rs`. |
| server/legacy/cli/__tests__/chat-status.test.ts | 17 | tests | `cases/chat_status.rs`: recordings; `*status-*` process cases exercise snapshots with real transcript messages and permissions. Remaining: Original callback identity and in-memory argument immutability are not observable in a subprocess. |
| server/legacy/cli/__tests__/chat-wait.test.ts | 4 | tests | `integration/receipt_poller.rs`: complete/failed output and missing receipts; `wait-*` and `gateway-restarted`. |
| server/legacy/cli/__tests__/cli-context.test.ts | 5 | tests | `gateway-*`, `control-steer-uncertain`; selectors in `args.rs`. |
| server/legacy/cli/__tests__/connection-options.test.ts | 2 | tests | `cases/connection_options.rs`: recorded selectors and shell quoting. |
| server/legacy/cli/__tests__/consultation.test.ts | 13 | tests | `consult-*`: starts, minimal resume, expected agent, captured ownership across catalog lookup, handoff, tag outcome, failed/retention-pressure output, uncertain admission, title update; `cases/catalog_selection.rs`. |
| server/legacy/cli/__tests__/discovery.test.ts | 12 | tests | `cases/discovery.rs`: recorded URLs; `gateway-*`, `selection-*`, `stale-proof`, `unsupported-schema`: proof, alias and replacement. |
| server/legacy/cli/__tests__/executor-commands.test.ts | 19 | tests | `cases/executor_args.rs`, `executor-*`, `interrupt-executor-before`, `integration/stdin.rs`: verbs, credential input and exclusive file output, readiness recovery after a reset, fatal replies, deadline and malformed provider data. Remaining: The original's throwing test callback cannot occur through the CLI: the Rust callback only sets an internal flag and returns unit. |
| server/legacy/cli/__tests__/garcon-client.test.ts | 66 | tests | `http_policy.rs`: loopback, malformed and mismatched replies, signed runtime verification, interrupted receipt body and Retry-After, authenticated and one-shot mutations, fork lineage, Stop recovery, permission rejection, and search-maintenance deadline and cancellation. Remaining: Rust does not use the original's `AbortSignal.timeout` spy; maintenance is tested with a response held beyond the normal CLI deadline. |
| server/legacy/cli/__tests__/loopback-requests.test.ts | 3 | tests | `http_policy.rs` proxy and gateway-proxy modes: a loopback controller and the executor gateway are reached with no request to a configured proxy. The loopback classification table and the direct-versus-proxied requests are covered in `garcon-outbound` (`provider_proxy::tests`, `provider_http::tests`), row for row with this file. |
| server/legacy/cli/__tests__/main.test.ts | 43 | tests | `argv-*`, `interrupt-*`, stdin cancellation, cross-executor path spelling (`tests/cases/connection_options.rs::portable_absolute_paths_match_bun`), and command process cases. |
| server/legacy/cli/__tests__/mutation-outcome.test.ts | 4 | tests | `one-shot-*` loopback reply matrix and `probe-mutations`: tag preflight, cancellation before dispatch, and truncated mutation replies. Remaining: The original's injected timeout uses a JS-only clock hook; the equivalent loss after dispatch uses a real broken response. |
| server/legacy/cli/__tests__/output.test.ts | 7 | tests | `cases/output.rs`: stable text, diagnostic, delivery, Stop, documents and newline branches. |
| server/legacy/cli/__tests__/receipt-poller.test.ts | 13 | tests | `integration/receipt_poller.rs`; `wait-*`: correlation, recovery, delay, restart and terminal outcomes. |
| server/legacy/cli/__tests__/runtime-selection.test.ts | 9 | tests | `selection-*`: role ordering, no-fallback, invalid descriptors, assertion, refused/reset/timeout; `interrupt-discovery`; `args.rs`. |
| server/legacy/cli/__tests__/schedule-args.test.ts | 5 | tests | `cases/schedule_args.rs`, `cases/schedule_definition.rs`: recorded flags and definitions; `integration/stdin.rs`: split UTF-8, bounds, cancellation; `schedule-*`: stdin definitions over HTTP. |
| server/legacy/cli/__tests__/schedule-client.test.ts | 9 | tests | `schedule-*`, `interrupt-schedule-*`: typed HTTP verbs, revision fence, malformed replies and domain failure matrix, stdin and submission-phase diagnostics. |
| server/legacy/cli/__tests__/schedule-commands.test.ts | 9 | tests | `schedule-*`: verbs, conflicts, creation/deletion/enablement acknowledgements, bounded stdin and history filtering; `integration/schedule_commands.rs`: unread definitions and rejected large prompts. Remaining: The oversized request test bypasses TS validation by replacing a parsed definition; Rust's definition fields are private and cannot be replaced by callers. |
| server/legacy/cli/__tests__/shared-options.test.ts | 2 | tests | `integration/shared_options.rs`: both independent option tables. |
| server/legacy/cli/__tests__/terminal-output.test.ts | 3 | tests | `cases/output.rs`: terminal escapes, TTY and byte-preserving output; `cases/chat_catalog.rs`; `metadata-rename-unsafe*`. |
| server/legacy/cli/__tests__/terminal-receipt.test.ts | 3 | tests | `cases/terminal_receipt.rs`: recorded diagnostics and terminal-state checks. |
| server/legacy/cli/__tests__/ticket-args.test.ts | 6 | tests | `cases/ticket_args.rs`: recorded verbs and actual stdin binding; `args.rs`: top-level dispatch; `argv-ticket-retired-issue`. Remaining: Lone UTF-16 surrogate input cannot be passed to a Rust `&str`; malformed UTF-8 is tested at the CLI stdin boundary. |
| server/legacy/cli/__tests__/ticket-commands.test.ts | 10 | tests | `ticket-*`, `interrupt-ticket-*`, and `integration/stdin.rs`: verbs, project and retry identity, assignee forms, one-shot uncertain replies, conflict, mismatched acknowledgements and stdin bounds. |
| server/legacy/cli/__tests__/ticket-output.test.ts | 6 | tests | `cases/ticket_output.rs`: original output recording; `integration/stdin.rs`: split UTF-8, limits, cancellation. |
| server/legacy/cli/__tests__/transcript-search.test.ts | 4 | tests | `cases/transcript_search.rs`: original status formatting; `search-status*`, `search-rebuild*`, `search-enable`, `search-disable`. |
