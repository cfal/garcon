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
| catalog-query.test.ts | `catalog_query.rs`: explicit recorded inputs; `list-*` process cases | Audit explicit inputs against remaining assertions in the original tests. |
| catalog-selection.test.ts | `catalog_selection.rs`: original selection recording | None. |
| chat-catalog.test.ts | `chat_catalog.rs`: explicit recorded filters and formatting; `chats-*` process cases | Audit explicit inputs against remaining assertions in the original tests. |
| chat-control.test.ts | `control-*`: route order, bounded exhaustion, identities, presentation, definitive/uncertain outcomes, Stop | Original injected-delay spy has no Rust equivalent yet; cover the 50 ms delay and interruption during it. |
| chat-export.test.ts | `export-*`; `document_output.rs`: private publication, races, force, cleanup | Unsupported hard-link diagnostic and exporting to a pre-existing path before any fetch. |
| chat-fork.test.ts | `fork-*`: collision-only fresh identity, fallback consent, exact wait, and empty stdin preflight | Original target callback is internal; subprocess interruption after submission should pin the generated target. |
| chat-handoff.test.ts | `handoff-*`; `document_output.rs`: private publication, races, force, cleanup | Exercise the race and cancellation through the handoff command, not just the shared publisher. |
| chat-metadata.test.ts | `metadata-*`: parent, pin, archive, title, tags; `one-shot-*` mutation reply matrix | Assert identical desired-state payloads on repeat and add the original tag values outside creation policy. |
| chat-permission.test.ts | `chat_permission.rs`: deterministic identity; `control-permission-*` | None for command behavior; malformed HTTP reply handling is tracked under garcon-client. |
| chat-read.test.ts | `read-*`: backward/forward and empty pages, category admission, separate tool calls and results, JSON, stale and degraded history | None. |
| chat-row.test.ts | `metadata-row*`; row parser/reply cases in `args.rs` | Add content-invalid preflight and check exact output for custom presentations. |
| chat-search.test.ts | `search-*`: filters and cap, literal and prefix clauses, all read-hint roles, hidden anchors, incomplete coverage, paging, stale and missing metadata, escaping, and typed failures | Shell quoting of a custom path and explicit server in a generated read hint is otherwise covered by `connection_options.rs`. |
| chat-status.test.ts | `chat_status.rs`: recordings; `*status-*` process cases exercise snapshots with real transcript messages and permissions | Original callback identity and in-memory argument immutability are not observable in a subprocess. |
| chat-wait.test.ts | `receipt_poller.rs`: complete/failed output and missing receipts; `wait-*` and `gateway-restarted` | None. |
| cli-context.test.ts | `gateway-*`, `control-steer-uncertain`; selectors in `args.rs` | Assert project defaults explicitly against the authenticated executor. |
| connection-options.test.ts | `connection_options.rs`: recorded selectors and shell quoting | None. |
| consultation.test.ts | `consult-*`: starts, handoff, stale/uncertain admission, title update; `catalog_selection.rs` | Held catalog snapshot, minimal resume, explicit same-agent fence, failure and retention-pressure output. |
| discovery.test.ts | `discovery.rs`: recorded URLs; `gateway-*`, `selection-*`, `stale-proof`, `unsupported-schema` | Hold and replace a descriptor during a proof; exercise a config alias. |
| executor-commands.test.ts | `executor_args.rs`; `executor-*`: verbs and some failures; `stdin.rs`: bounded credential input | Applying a credential only to connection fields and exclusive file output; transient, fatal, and cancelled waits; malformed provider projection. |
| garcon-client.test.ts | `http_policy.rs`: loopback requests, selected correlation/verification paths, one-shot mutation matrix; `receipt_poller.rs` | Port remaining malformed read and command replies, interrupted bodies, timeout and Retry-After edge cases. |
| main.test.ts | `argv-*`, stdin cancellation, and command process cases | Port remaining stdin/local-path and in-flight interrupt cases. |
| mutation-outcome.test.ts | `one-shot-*` loopback reply matrix | None. |
| output.test.ts | `output.rs`: stable text, diagnostic, delivery, Stop, documents and newline branches | None. |
| receipt-poller.test.ts | `receipt_poller.rs`; `wait-*`: correlation, recovery, delay, restart and terminal outcomes | None. |
| runtime-selection.test.ts | `selection-*`: role ordering, no-fallback, invalid descriptors and assertion; `args.rs` | Refused/reset/timed-out peer and deterministic cancellation during discovery. |
| schedule-args.test.ts | `schedule_args.rs`, `schedule_definition.rs`: recorded flags and definitions; `stdin.rs`: split UTF-8, bounds, cancellation | Audit explicit inputs against remaining parser assertions in the original tests. |
| schedule-client.test.ts | `schedule-*`: HTTP verbs, revision fence, malformed reply and unavailable executor | Oversize and invalid stdin, missing live enablement, pre-dispatch vs in-flight interruption. |
| schedule-commands.test.ts | `schedule-*`: verbs, conflicts, result output | Additional correlation and history-limit cases, bounded input, and no-fetch failure paths. |
| shared-options.test.ts | `shared_options.rs`: both independent option tables | None. |
| terminal-output.test.ts | `output.rs`: terminal escapes, TTY and byte-preserving output; `chat_catalog.rs` | Escape a rename receipt while retaining its raw JSON. |
| terminal-receipt.test.ts | `terminal_receipt.rs`: recorded diagnostics and terminal-state checks | None. |
| ticket-args.test.ts | `ticket_args.rs`: recorded verbs; `args.rs` | Audit explicit inputs against remaining assertions in the original tests. |
| ticket-commands.test.ts | `ticket-*`: verbs, retry identity, conflict and malformed acknowledgements; `stdin.rs` | Phase-specific interrupts, large/invalid stdin before dispatch, mismatched targets and exact default-project sequencing. |
| ticket-output.test.ts | `ticket_output.rs`: original output recording; `stdin.rs`: split UTF-8, limits, cancellation | None. |
| transcript-search.test.ts | `transcript_search.rs`: original status formatting; `search-status*`, `search-rebuild*`, `search-enable`, `search-disable` | None. |
