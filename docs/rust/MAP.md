# Rust Workspace Map

Start with the [workspace guide](README.md) for build and test commands.
[Cargo.toml](../../Cargo.toml) lists every crate. The table groups them by what
they own, not by the binary that happens to link them.

## Crates

| Crate | Owns |
| --- | --- |
| `garcon-controller` | Controller configuration, composition, listener lifecycle, workspace lease and shutdown, and the supervisor of the managed Local worker. It never constructs an executor. |
| `garcon-executor` | Worker composition, provider roster, RPC handlers and private local CLI gateway, and the managed Local worker mode. |
| `garcon-cli` | Commands, runtime discovery, HTTP client and presentation. A direct controller request and a delegated request use the same client contract. |
| `garcon-http` | Browser HTTP routes and WebSockets, authenticated request handling, static assets, per-chat event delivery and controller-side CLI route dispatch. |
| `garcon-execution` | Turn admission and settlement, queues, executor selection, ticket commands, fork and handoff orchestration. |
| `garcon-remote-client` | Controller-side executor directory, link lifecycle and continuity, reverse CLI dispatch, reference guards and remote runtime adapters. Has no direct chat or ledger dependency. |
| `garcon-chats` | Chat registry with typed workflow run entries and the shared chat and run ID allocator, metadata, carryover, ownership journal, chat projections and transcript presentation. |
| `garcon-stores` | Workspace stores for auth, settings, the private credential store, API providers, executors, snippets, preambles, boards, canvases, schedules, shares and tickets, and workflows: `workflows.sqlite` for definitions, revisions, launch receipts and compact run summaries, plus one journal and artifacts directory per run. |
| `garcon-ledger` | View identity, authoritative per-chat SQLite transcript, writer fencing, staging and read folds. Never chooses a provider. |
| `garcon-search` | Derived transcript index and query implementation; the ledger remains authoritative. |
| `garcon-workflows` | The workflow host: immutable bundle validation, deterministic journal replay into operations and traces, and fixture-only simulation. No storage, providers, files or network; callers run it off the event loop. |
| `garcon-eval-protocol` | Private framed evaluator protocol and profile limits. |
| `garcon-eval-client` | Launches the current executable for evaluator probes and passes, supervises the child and enforces confinement. |
| `garcon-monty-worker` | Library linked into the controller and executor. Runs the Python parser, prelude and Monty runtime in a confined child. |
| `garcon-script` | Stateless Python script stepper. A step describes a typed host call, returns a value and proposed dictionary, or stages a batch of signals. No host effects, storage, files or network; callers run it off the event loop. |
| `garcon-runtime` | Executor-side Git/GH, files, projects, terminals, browser tabs, host services and integration hosting. Does not import the controller. |
| `garcon-agent-*` | One provider per crate: its launch protocol, native history, model conversion and lifecycle. `garcon-agent-direct` holds the three direct API integrations and their shared runtime. The worker registers these in its [integration roster](../../crates/garcon-executor/src/default_agent_integrations.rs). |
| `garcon-agents-common` | Shared provider-side facilities, including provider HTTP, subprocess support and common history utilities. |
| `garcon-agents-acp` | The provider-neutral ACP client and runtime used by the Antigravity, Cursor, and fx integrations. |
| `garcon-link` | Secure, paired primary/bulk transport, RPC protocol, connection lifecycle and continuity primitives. Does not select execution targets. |
| `garcon-contract` | Shared DTOs, protocol payloads, parsers and projections, including executor connection URL parsing. No provider or storage ownership. |
| `garcon-interface` | Runtime capability, provider integration and producer traits, the domain error vocabulary and the composed erased-error metadata. Keep provider-specific code behind these ports. |
| `garcon-ipc` | Account-private local streams, endpoint addresses and generation verification shared by the CLI client and both server roles. |
| `garcon-base` | Shared logging, process, concurrency, persistence, owner-only file and sensitive-value primitives, and diagnostics. |
| `garcon-js` | JavaScript-compatible JSON, numbers, strings, dates and paths where existing contracts require them. |
| `garcon-tls`, `garcon-outbound` | TLS configuration and shared outbound network primitives. |
| `garcon-xtask` | Runs Linux distribution packaging from Cargo. Excluded from shipped bundles. |
| `garcon-cases`, `garcon-bench` | Recorded-case test support and benchmark workloads; neither is a production role. |
| `garcon-test-doubles` | Shared test doubles for the workspace's ports, such as a recording agent logger and a conformance agent host. Crates take it only as a dev-dependency, which the architecture test checks. |
| `garcon-composition-tests` | Tests that run the controller with its managed Local worker and remote executors, the workspace structure tests, and the test-only binaries they spawn. Never shipped. |

The controller owns durable workspace state and execution policy. The executor
owns operations on its host, including when the host is Local. Calls cross
`garcon-interface` and, for Local as for a remote executor, the link and
worker dispatch.
The [workspace structure tests](../../crates/garcon-composition-tests/tests/composition/workspace_structure.rs)
check the role split and other architectural constraints, including that only
`garcon-executor` composes an executor.

## End-to-End Verification

| Evidence | Where to find it | What it establishes |
| --- | --- | --- |
| Native unit and table tests | Crate-local tests and `tests/cases/` | Typed results, errors, format and local invariants. Edit `cases.jsonl` directly and run the owning crate with `cargo test`. |
| Native scenario replay | [Scenario definitions](../../parity/scenarios/), [goldens](../../parity/golden/) and [native report](../../parity/replay-report-native.md) | HTTP status, contract headers, bodies, WebSocket exchanges and durable snapshots for the recorded scenarios. Run `bun run parity:replay:native`. |
| Native integration and browser suites | [Integration tests](../../integration-tests/tests/) and [workspace guide](README.md#test-and-verify) | Public behavior on Local and both executor dial directions where applicable. `GarconTestClient` checks [ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order) protocol order live. |
| Provider compatibility | [SACS](../../integration-tests/tests/sacs/) and scripted and live provider suites | Shared capabilities and provider behavior on the configured test tier, not a claim about every live provider or model. |
| Performance | [Benchmarks](BENCHMARKS.md) and `garcon-bench` | Process, request and workload measurements. Measure `dist` builds on an otherwise idle host. |

The [ledger conformance map](../../crates/garcon-ledger/tests/cts-coverage.md)
maps transcript requirements to evidence.

<a id="open-questions"></a>

## Open Follow-ups

[ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
records the accepted native behaviors and replaces the port's open decision
list. The remaining native fixes are on the roadmap:
[Windows environment and missing-HOME handling](TODO.md#platforms-and-profile-guided-performance).
