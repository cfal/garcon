# Original CLI Unit Coverage

The source files below are relative to `cli/__tests__/`; Rust tests and oracle
files are relative to this directory. A recording covers the captured calls
listed in its manifest, not every test in the source file. Process cases use
`oracles/http-policy.ts` unless named otherwise and compare requests, stdout,
stderr, and exit status with the Bun CLI. The server lanes are additional
coverage, not a replacement for an unported unit case.

| Original file | Coverage in the Rust port | Remaining or not applicable |
| --- | --- | --- |
| abortable-delay.test.ts | `stdin.rs`: timer completion and cancelled delay while input remains open | Bun abort-listener introspection does not apply to Tokio cancellation tokens. |
| args.test.ts | `args.rs`: original parser recording; `argv-*` process cases | One approved nested parser cause difference, not visible to the CLI user. |
| automation-output.test.ts | `automation_output.rs`: original envelope recording | None. |
| catalog-query.test.ts | `catalog_query.rs` recordings; `list-*` process cases: execution metadata, selection label, preamble isolation, provider disambiguation and capability filters, scoped model reads | None. |
| catalog-selection.test.ts | `catalog_selection.rs`: original selection recording | None. |
| chat-catalog.test.ts | `chat_catalog.rs`: equal paths across executors, ordering, filters, pagination, and formatting; `chats-*`: read-only process cases | None. |
| chat-control.test.ts | `control-*`: route order, bounded exhaustion, identities, presentation, definitive/uncertain outcomes, Stop, and the 50 ms transition delays | The original's injected callback receives an AbortSignal by identity; Rust uses a borrowed CancellationToken. Cancellation is covered in `stdin.rs` and the command process tests. |
| chat-export.test.ts | `export-*`; `document_output.rs`: private publication, preflight, races, force, cleanup; `atomic_document_output.rs`: unsupported-link errors | The original's injected filesystem library is not a Rust port dependency. |
| chat-fork.test.ts | `fork-*` and `interrupt-fork`: collision-only fresh identity, fallback consent, exact wait, empty stdin, and preservation of the generated target under SIGINT | None. |
| chat-handoff.test.ts | `handoff-*`, `interrupt-handoff`, and `document_output.rs`: private publication, preflight, races, force, abort, and cleanup | None. |
| chat-metadata.test.ts | `metadata-*`: parent, pin, archive, title and tags; `one-shot-*` mutation reply matrix | None. |
| chat-permission.test.ts | `chat_permission.rs`: deterministic identity; `control-permission-*` | None for command behavior; malformed HTTP reply handling is tracked under garcon-client. |
| chat-read.test.ts | `read-*`: backward/forward and empty pages, category admission, separate tool calls and results, JSON, stale and degraded history | None. |
| chat-row.test.ts | `metadata-row*`, `interrupt-row`, and `args.rs`: target lookup before submission, exact request and receipt, empty stdin preflight | None. |
| chat-search.test.ts | `search-*`: filters and cap, literal and prefix clauses, all read-hint roles, hidden anchors, incomplete coverage, paging, stale and missing metadata, escaping, and typed failures | Shell quoting of a custom path and explicit server in a generated read hint is otherwise covered by `connection_options.rs`. |
| chat-status.test.ts | `chat_status.rs`: recordings; `*status-*` process cases exercise snapshots with real transcript messages and permissions | Original callback identity and in-memory argument immutability are not observable in a subprocess. |
| chat-wait.test.ts | `receipt_poller.rs`: complete/failed output and missing receipts; `wait-*` and `gateway-restarted` | None. |
| cli-context.test.ts | `gateway-*`, `control-steer-uncertain`; selectors in `args.rs` | None. |
| connection-options.test.ts | `connection_options.rs`: recorded selectors and shell quoting | None. |
| consultation.test.ts | `consult-*`: starts, minimal resume, expected agent, captured ownership across catalog lookup, handoff, tag outcome, failed/retention-pressure output, uncertain admission, title update; `catalog_selection.rs` | None. |
| discovery.test.ts | `discovery.rs`: recorded URLs; `gateway-*`, `selection-*`, `stale-proof`, `unsupported-schema`: proof, alias and replacement | None. |
| executor-commands.test.ts | `executor_args.rs`, `executor-*`, `interrupt-executor-before`, `stdin.rs`: verbs, credential input and exclusive file output, readiness recovery after a reset, fatal replies, deadline and malformed provider data | The original's throwing test callback cannot occur through the CLI: the Rust callback only sets an internal flag and returns unit. |
| garcon-client.test.ts | `http_policy.rs`: loopback, malformed and mismatched replies, signed runtime verification, interrupted receipt body and Retry-After, authenticated and one-shot mutations, fork lineage, Stop recovery, permission rejection, and search-maintenance deadline and cancellation | Rust does not use the original's `AbortSignal.timeout` spy; maintenance is tested with a response held beyond the normal CLI deadline. |
| main.test.ts | `argv-*`, `interrupt-*`, stdin cancellation, cross-executor path spelling, and command process cases | None. |
| mutation-outcome.test.ts | `one-shot-*` loopback reply matrix and `probe-mutations`: tag preflight, cancellation before dispatch, and truncated mutation replies | The original's injected timeout uses a JS-only clock hook; the equivalent loss after dispatch uses a real broken response. |
| output.test.ts | `output.rs`: stable text, diagnostic, delivery, Stop, documents and newline branches | None. |
| receipt-poller.test.ts | `receipt_poller.rs`; `wait-*`: correlation, recovery, delay, restart and terminal outcomes | None. |
| runtime-selection.test.ts | `selection-*`: role ordering, no-fallback, invalid descriptors, assertion, refused/reset/timeout; `interrupt-discovery`; `args.rs` | None. |
| schedule-args.test.ts | `schedule_args.rs`, `schedule_definition.rs`: recorded flags and definitions; `stdin.rs`: split UTF-8, bounds, cancellation; `schedule-*`: stdin definitions over HTTP | None. |
| schedule-client.test.ts | `schedule-*`, `interrupt-schedule-*`: typed HTTP verbs, revision fence, malformed replies and domain failure matrix, stdin and submission-phase diagnostics | None. |
| schedule-commands.test.ts | `schedule-*`: verbs, conflicts, creation/deletion/enablement acknowledgements, bounded stdin and history filtering; `schedule_commands.rs`: unread definitions and rejected large prompts | The oversized request test bypasses TS validation by replacing a parsed definition; Rust's definition fields are private and cannot be replaced by callers. |
| shared-options.test.ts | `shared_options.rs`: both independent option tables | None. |
| terminal-output.test.ts | `output.rs`: terminal escapes, TTY and byte-preserving output; `chat_catalog.rs`; `metadata-rename-unsafe*` | None. |
| terminal-receipt.test.ts | `terminal_receipt.rs`: recorded diagnostics and terminal-state checks | None. |
| ticket-args.test.ts | `ticket_args.rs`: recorded verbs and actual stdin binding; `args.rs`: top-level dispatch; `argv-ticket-retired-issue` | Lone UTF-16 surrogate input cannot be passed to a Rust `&str`; malformed UTF-8 is tested at the CLI stdin boundary. |
| ticket-commands.test.ts | `ticket-*`, `interrupt-ticket-*`, and `stdin.rs`: verbs, project and retry identity, assignee forms, one-shot uncertain replies, conflict, mismatched acknowledgements and stdin bounds | None. |
| ticket-output.test.ts | `ticket_output.rs`: original output recording; `stdin.rs`: split UTF-8, limits, cancellation | None. |
| transcript-search.test.ts | `transcript_search.rs`: original status formatting; `search-status*`, `search-rebuild*`, `search-enable`, `search-disable` | None. |
