# Rust Workspace Map

Start with the [workspace guide](README.md) for build and test commands.
[Cargo.toml](../../server/Cargo.toml) lists every crate. The table groups them by what
they own, not by the binary that happens to link them.

## Crates

| Crate | Owns |
| --- | --- |
| `garcon-server` | The combined executable: controller plus Local executor, with a worker subcommand. Keep application policy in the role crates. |
| `garcon-controller` | Controller configuration, composition, listener lifecycle, workspace lease and shutdown. The standalone binary does not construct a Local executor. |
| `garcon-executor` | Worker composition, provider roster, RPC handlers and private local CLI gateway. Hosts the same runtime capabilities used by Local. |
| `garcon-cli` | Commands, runtime discovery, HTTP client and presentation. A direct controller request and a delegated request use the same client contract. |
| `garcon-http` | Browser HTTP routes and WebSockets, authenticated request handling, static assets, per-chat event delivery and controller-side CLI route dispatch. |
| `garcon-execution` | Turn admission and settlement, queues, executor selection and continuity, controller-side remote client, fork and handoff orchestration. |
| `garcon-chats` | Chat registry, metadata, carryover, ownership journal, chat projections and transcript presentation. |
| `garcon-stores` | Workspace stores for auth, settings, API providers, executors, snippets, preambles, boards, canvases, schedules, shares, reviews and tickets. |
| `garcon-ledger` | View identity, authoritative per-chat SQLite transcript, writer fencing, staging and read folds. Never chooses a provider. |
| `garcon-search` | Derived transcript index and query implementation; the ledger remains authoritative. |
| `garcon-runtime` | Executor-side Git/GH, files, projects, terminals, host services and integration hosting. Does not import the controller. |
| `garcon-agent-*` | One provider per crate: its launch protocol, native history, model conversion and lifecycle. The worker registers these in its [integration roster](../../server/crates/garcon-executor/src/default_agent_integrations.rs). |
| `garcon-agents-common` | Shared provider-side facilities, including ACP, provider HTTP, subprocess support and common history utilities. |
| `garcon-link` | Secure, paired primary/bulk transport, RPC protocol, connection lifecycle and continuity primitives. Does not select execution targets. |
| `garcon-contract` | Shared DTOs, protocol payloads, parsers and projections. No provider or storage ownership. |
| `garcon-interface` | Runtime capability, provider integration and producer traits. Keep provider-specific code behind these ports. |
| `garcon-ipc` | Account-private local streams, endpoint addresses and generation verification shared by the CLI client and both server roles. |
| `garcon-base` | Shared logging, process, concurrency, persistence and diagnostic primitives. |
| `garcon-js` | JavaScript-compatible JSON, numbers, strings, dates and paths where existing contracts require them. |
| `garcon-tls`, `garcon-outbound` | TLS configuration and shared outbound network primitives. |
| `garcon-cases`, `garcon-bench` | Recorded-case test support and benchmark workloads; neither is a production role. |

The controller owns durable workspace state and execution policy. The executor
owns operations on its host, including when the host is Local. Calls cross
`garcon-interface` in both cases; remote calls add the link and worker dispatch.
The [workspace structure tests](../../server/crates/garcon-server/tests/workspace_structure.rs)
check the role split and other architectural constraints.

## End-to-End Verification

| Evidence | Where to find it | What it establishes |
| --- | --- | --- |
| Unit tests and recorded calls | Crate-local tests, `tests/cases/` and `tests/unit-coverage.md` | Typed results, errors, format and local invariants for the tested inputs. The coverage tables link reference titles to evidence or name gaps. |
| Public scenarios | [Scenario definitions](../../server/parity/scenarios/), [goldens](../../server/parity/golden/) and [parity CLI](../../server/parity/cli.ts) | HTTP status, contract headers, bodies, WebSocket exchanges and durable snapshots for the recorded scenarios. |
| Shared integrations | [Server and browser suites](../../integration-tests/tests/), [suite runner](README.md#test-and-verify) | Assertion outcomes and launch evidence for the roles exercised, on Local and both executor dial directions where applicable. |
| Provider compatibility | [SACS](../../integration-tests/tests/sacs/) and scripted provider suites | Shared capabilities and provider behavior using deterministic fixtures; not a claim about every live provider or model. |
| Strict traces | [Lane goldens](../../server/parity/suite-traces/), [provenance guide](../../server/parity/README.md), [unstable original registry](../../server/parity/trace-unstable.json), [search rebuild progress allowances](../../server/parity/search-rebuild-progress.json) | Payloads and required order per chat and socket for the titles with strict goldens. A stale golden or an excluded title is not a match. |
| Original-only tests | [Exact title registry](../../server/parity/suite-original-only.json) and [native counterparts](../../server/parity/suite-native-counterparts.json) | What depends on reference-only injection and which Rust tests cover it. A counterpart is not a matching two-stack run. |
| Verification limits | [Coverage gaps](../../server/parity/coverage-gaps.md), [load-sensitive cases](../../server/parity/load-sensitive-tests.md), [known differences](../../server/parity/known-differences.md) | What remains unverified, which checks are timing-sensitive, and which differences have a recorded disposition. |
| Performance | [Benchmark driver](../../server/parity/bench.ts) and `garcon-bench` | Process, request and workload measurements, not a parity check. Compare `dist` builds on an otherwise idle host. |

[Archived reports](../../server/parity/evidence/) apply to the source and build recorded
in each report. They are not a substitute for tests of a current change.
The [ledger conformance map](../../server/crates/garcon-ledger/tests/cts-coverage.md) maps the
transcript contract's individual requirements to their evidence.

## Open Follow-ups

[TODO.md](TODO.md) tracks remaining work and decisions. Use the evidence
inventories above to find coverage gaps and known differences.

<a id="open-questions"></a>

## Decisions waiting on the user

1. **Provider output:** Keep [early typed validation](../../server/parity/known-differences.md#open-questions-from-map) of malformed Claude arrays, Codex usage totals and ACP session IDs, or carry unchecked values to the shared parser? The recommendation is to keep typed validation.
2. **Existing fork target:** [Bun deletes an existing target after exclusive creation fails](../../server/legacy/server-agents/common/src/forking/fork-jsonl.ts#L479); [Rust takes ownership only after creation succeeds](../../server/crates/garcon-agents-common/src/forking/fork_jsonl.rs#L628). Keep the native behavior and decide whether to correct Bun too.
3. **Older workspaces (ADR-014, ADOPT.09):** Confirm [refusal with a one-time upgrade through Garcon 0.4.2](DECISIONS.md#adr-014-only-current-version-workspaces) instead of porting old migrations. The [current-format adoption evidence](../../server/crates/garcon-ledger/tests/cts-coverage.md#L394) is in place; this closes ADOPT.09.
4. **Allocator:** No server-level stall was observed. Keep the allocator and run the [fork timing test](../../server/crates/garcon-agent-claude/src/fork_transcript/tests/long.rs#L126) in its own process; the [mounted long-chat check](../../integration-tests/tests/server/long-chat-responsiveness.test.ts#L23) covers server responsiveness.
5. **View rotation (L02.05):** Amend the [catalog](../transcript-ledger-v5-cts.md#L317) to name manual native Reload and explicit Clear as the only rotation paths. [Both rotate; in-place handoff does not](../../server/crates/garcon-ledger/tests/cts-coverage.md#L284).
6. **Same-view restart (A07):** Approve resetting the shared SPA's resend opt-out after a confirmed restart even when the view ID is unchanged. The [server test](../../integration-tests/tests/server/persistence-lifecycle.test.ts#L325) shows both controllers already recompute the candidates.
7. **Redaction on both stacks (OBS.01, TEST.09):** [Handoff compaction](../../server/crates/garcon-ledger/tests/cts-coverage.md#L546) echoes prompt text in warnings and the 502; the [generic history-read log](../../server/crates/garcon-ledger/tests/verification-notes.md#permanent-warnings-tlv5-obs01) echoes its cause. The audit found raw error text at 50 of 119 warning paths on at least one stack; both rows stay partial pending the redaction decision.
8. **Unowned Codex completions (L07.05):** Both stacks [drop raw unowned completions silently](../../server/crates/garcon-ledger/tests/cts-coverage.md#L311). Decide whether to add a pinned, content-free warning to both.
9. **Known differences:** Review [JSON depth, 3,072 versus 40,000](../../server/parity/known-differences.md#L50), the [audit-row lone surrogate](../../server/parity/known-differences.md#L89), and the [two rejected-upload 413 behaviors, ACP exit drain, and ledger staging/deletion log detail](../../server/parity/known-differences.md#release-and-transport-behavior).
    Rust allows ACP up to 100 ms to drain where Bun never waits; an exact Unix drain is possible, but Windows would need a separate mechanism.
10. **Test rigor (OBS.04, TEST.01-05, TEST.08):** Non-blocking for the port unless an audit exposes a native difference. [TEST.03](../../server/crates/garcon-ledger/tests/cts-coverage.md#L540) still has 27 browser-suite content-identity assertions to convert.
11. **Process:** Allow a scratch branch for [Windows CI](../../.github/workflows/rust-windows.yml) iteration under the [worktree policy](DECISIONS.md#adr-025-each-session-works-in-its-own-worktree)? Rename ["planted bug"](RULES.md#tests) to "mutation check"?
