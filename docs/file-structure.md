# Server Structure And Executor Terminology

Current server layout and the executor vocabulary it uses. The 2026-09-25
refactor that introduced both was a clean cut: there are no compatibility
aliases for the former execution-node names, and persisted `nodeId` fields or
execution-node configuration are neither upgraded nor supported.

## Repository

```text
Cargo.toml, Cargo.lock     Rust workspace manifest and lock file
rust-toolchain.toml        Rust toolchain pin shared by both Cargo workspaces
target/                    Default Cargo build output (not tracked)
crates/                    Native server, controller, executor and CLI, and their libraries
parity/                    Native replay of recorded scenarios
contract/                  Shared browser/server contracts
web/                       SvelteKit and Svelte 5 frontend
integration-tests/         Black-box server, provider and browser workflows
native/                    Desktop app; native/src-tauri is its own Cargo workspace
docs/rust/                 Port decisions, map, rules, benchmarks and research
```

The native crates follow the boundaries below; [docs/rust/MAP.md](rust/MAP.md) maps
each responsibility to its crate.

`crates/garcon-execution` owns chat execution policy and embedded ticket commands.
`crates/garcon-remote-client` owns the controller's executor directory, remote
runtime adapters, reconnect handling, reverse CLI dispatch and executor reference
guards. It uses `garcon-link` without depending directly on chat state or the
transcript ledger.

Cargo commands for the shipped backend run from the repository root.
The native app uses the same toolchain but keeps its own Cargo workspace and lock file.

## Structure

### Shipped Rust Workspace (crates/)

The shipped backend is the Cargo workspace at the repository root.
[docs/rust/MAP.md](rust/MAP.md) owns the crate inventory and
[docs/rust/EVENT-LOOP.md](rust/EVENT-LOOP.md) the event loop and storage
boundary every crate keeps.

```text
crates/
  garcon-controller/             Composition, startup and shutdown, workspace lease, managed Local worker
  garcon-executor/               Worker composition, provider roster, RPC handlers, CLI gateway
  garcon-cli/                    Command-line client
  garcon-http/                   Browser HTTP routes and WebSockets, controller CLI dispatch
  garcon-execution/              Chat execution, queues, commands, schedules, handoffs
  garcon-remote-client/          Remote executor RPC client, continuity, target manager
  garcon-chats/                  Chat registry, metadata, carryover, ownership journal
  garcon-ledger/                 Authoritative per-chat SQLite transcript
  garcon-stores/                 Other workspace stores; tickets on a SQLite worker, and the workflow stores
  garcon-workflows/              Workflow call sites, turn results, journal replay and fixture-only simulation
  garcon-script/                 Stateless script stepping and host call verification
  garcon-eval-protocol/          Private evaluator messages and limits
  garcon-eval-client/            Evaluator child launch, isolation and supervision
  garcon-monty-worker/           Python evaluation library linked into both hosts
  garcon-search/                 Derived, rebuildable transcript index
  garcon-runtime/                Executor host services: files, Git, terminals, browser tabs, projects
  garcon-agent-<id>/             One provider per crate
  garcon-agent-direct/           The three direct API integrations and their runtime
  garcon-agents-common/          Shared provider-side facilities
  garcon-agents-acp/             ACP client and runtime for the ACP integrations
  garcon-link/                   Encrypted transport, RPC protocol, continuity
  garcon-contract/               Shared DTOs and protocol payloads
  garcon-interface/              Runtime capability and provider integration traits
  garcon-ipc/                    Account-private local streams and endpoint discovery
  garcon-base/                   Shared logging, process, concurrency and diagnostic primitives
  garcon-js/                     JavaScript-compatible JSON, numbers, strings, dates and paths
  garcon-tls/, garcon-outbound/  TLS configuration and outbound network primitives
  garcon-xtask/                 Cargo entry point for Linux and Windows distribution packaging
  garcon-cases/, garcon-bench/   Recorded-case test support and benchmark workloads
  garcon-test-doubles/           Shared test doubles; a dev-dependency only
  garcon-composition-tests/      Controller, managed Local and remote composition tests; never shipped
```

Controller crates and executor crates never depend on each other; only
contracts, primitives and the link are shared. The provider roster is
registered once, in `crates/garcon-executor/src/default_agent_integrations.rs`.

## Names And Boundaries

- Product/configuration term: executor. Local is the built-in executor label.
- `garcon-executor` hosts the runtime API and provider integrations; its command line, which runs a remote worker or the managed Local worker, is its only public entry.
- `ExecutionRuntimeApi` is the service-facing contract implemented by the runtime and remote proxy.
- `RemoteExecutorClient` implements that contract over RPC.
- `ExecutorRpcServer` dispatches requests on the worker; `ExecutorRpc` carries the typed agent and executor-service protocol.
- Controller configuration uses `ExecutorManager`, `ExecutorConfigStore`, executor snapshots/targets, and executor-specific reference guards.
- `executorId` identifies execution targets across persistence, APIs, RPC, resource scopes, UI, CLI, fixtures, and tests. Generic graph/DOM nodes, Node.js imports, linked carryover nodes, and provider-native node concepts retain their names.
- Commands, routes, storage, events, errors, and environment vocabulary use executor consistently: `garcon-executor`, `garcon-cli --runtime executor`, and `GARCON_RUNTIME=executor`.

Controller, worker, CLI, and browser must run the same revision: command selectors, configuration filenames, persisted fields, URLs, events, and RPC names change together.

Dependency direction:

```mermaid
flowchart TD
    controller[garcon-controller] -. spawns Local .-> executor[garcon-executor]
    controller --> remote[garcon-remote-client]
    executor --> runtime[garcon-runtime]
    executor --> providers[Provider crates]
    controller --> interfaces[garcon-interface]
    executor --> interfaces
    remote --> link[garcon-link]
    executor --> link
```

Runtime and transport/client/server adapters must not import controller modules. Remote proxies must not import concrete runtime implementations for incidental helpers. Common must not import runtime, remoting, or controller policy. Provider factory composition is shared at an explicit composition boundary, not hidden inside a controller dependency. [The workspace structure tests](../crates/garcon-composition-tests/tests/composition/workspace_structure.rs) enforce these production dependency directions.

The controller owns chats, ledgers, queues, schedules, provider configuration/credential policy, executor configuration, HTTP authentication, browser delivery, and reverse CLI command admission. The runtime owns integrations, filesystem/Git operations, PTYs, and executor-local discovery.

## Domain Navigation

- Chats and carryover are `crates/garcon-chats/`: carried-context planning,
  prepared context and segment codecs in `crates/garcon-chats/src/carryover/`,
  share paging and presentation in `crates/garcon-chats/src/shares/`, and
  bounded token estimation and fitting in
  `crates/garcon-chats/src/token_fitting/`. Published share storage is
  `crates/garcon-stores/src/shares/`. The current transcript authority is
  `crates/garcon-ledger/`, which also owns native history seeding, adoption and
  the rollback of a failed staged view.
- Pull request views are read-only. The browser calls `GET /api/v1/gh/status`,
  `GET /api/v1/gh/pull-requests` and `GET /api/v1/gh/pull-request` for the
  selected executor and project, and `ExecutionGhService` in
  `crates/garcon-runtime/src/gh/` runs `gh` on that executor. Garcon stores no
  repository connection, scan or review state, starts no review, and writes
  nothing to GitHub.
- Stored reusable credentials (provider API keys, private provider headers and
  the Telegram bot token) are `crates/garcon-stores/src/credentials/`, one
  namespace per owning settings store under `<config-dir>/credentials/v1/`.
  Owner-only directory and file primitives and the Windows owner-only ACL
  helpers are `crates/garcon-base/src/private_file/`; non-cloneable,
  zeroizing secret holders are `crates/garcon-base/src/sensitive.rs`.
- [Workflows](workflow-engine.md) use the replay engine in `crates/garcon-workflows/`
  and the stores in `crates/garcon-stores/src/workflows/`.
  `workflows.sqlite` holds saved definitions, revisions, scheduling, launch
  receipts and compact run summaries for history. Each execution owns
  `workflow-runs/<id>/journal.sqlite` with an `artifacts/` directory beside it.
  `crates/garcon-chats/` registers workflow runs beside chats as typed entries
  in `chats.json`, and one allocator issues the 16-digit IDs of both. The
  controller owns admission and scheduling in
  `crates/garcon-controller/src/workflows/`, and `garcon-execution` supplies
  managed turns and point forks. Simulation does not use these execution ports.
- Script and CLI permission contracts live in
  `crates/garcon-contract/src/script_permissions/`. A remote executor's rules
  are saved with its configuration in `crates/garcon-stores/src/executors/`.
  Local's rules and the initial rules for new executors are saved by
  `crates/garcon-stores/src/settings/script_permissions_store.rs` in
  `project-settings.json`. `crates/garcon-controller/src/script_permissions/`
  resolves the rules for each chat operation and owns approvals.
- `garcon-contract::script` defines the versioned step request, indexed typed
  calls and answers, and terminal replies. The controller and executor each
  launch a fresh copy of their own executable in
  [private evaluator mode](cli.md#python-evaluator) for each pass. `garcon-script` verifies that earlier
  calls match the answer prefix.
  Interactive scripts can return zero or one value; an explicit None return is distinct
  from silence. Emit-only scripts have no interactive calls or dictionary and
  return a staged batch only on success. The evaluator does not authorize
  calls, write dictionaries, or deliver results.
- Executor Git operations, including review patch bodies and pull-request diff
  projection, are `crates/garcon-runtime/src/git/`.
- Share HTTP adaptation lives in `crates/garcon-http/src/routes/shares.rs`.
- [Git service and runtime tests](../crates/garcon-runtime/src/git) sit alongside
  the operations; [workbench route tests](../crates/garcon-http/src/routes/git/workbench_tests.rs)
  cover the controller boundary.

Use direct module imports. Keep tests and private fixtures beside their owning
concern rather than introducing barrel modules or compatibility re-exports.

## Workflow Storage

Inside the controller workspace, each store has one owner.

| Store | Owner of data |
| --- | --- |
| `chats.json` | Typed chat and workflow execution entries, identity, project, parent and enumeration fields |
| `chat-metadata.json` | Rebuildable previews and recent activity |
| `project-settings.json` | Shared manual order, pins and archived ordering, and Local and initial Script and CLI rules |
| `workflows.sqlite` | Definitions, revisions, scheduling, launch receipts and cross-run coordination |
| `workflow-runs/<id>/journal.sqlite` | Frozen source and configuration, steps, attempts, events, decisions, signals, checkpoints, recovery and final results |
| `workflow-runs/<id>/artifacts/` | Execution-owned files |
| `workflows-previous/v<version>/` | An older `workflows.sqlite`, its remaining side files and `workflow-runs/`, set aside intact before an empty database is opened |
| Existing chat directories | Each chat's own transcript ledger |

A run journal commits a step's result and progress together. History is
enumerated from the compact rows in `workflows.sqlite`, so listing runs never
opens every journal. The layout replaced the former shared execution journal in
one clean cutover with no migration or dual writes. Chat IDs and ledgers are
unchanged. [Workflow engine](workflow-engine.md#storage-and-identity) covers
recovery. Archived runs stay until a user deletes them.

The opt-in ARM64 executor path uses `scripts/build-linux.sh` via xtask, `scripts/verify-arm64-executor.ts` for the single-executor archive inventory and ELF checks, and `scripts/smoke-rust-processes.js` for evaluation and connection checks.

The Windows x64 opt-in path runs `scripts/build-windows.sh` from xtask. The extracted bundle smoke in `scripts/smoke-rust-bundle.js` uses `scripts/windows-dist-smoke.ts` for PE checks, managed executor identity and retirement, and the Local PTY witness.
