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

`crates/garcon-execution` owns chat execution policy and ticket project resolution.
`crates/garcon-controller` handles [Garcon Script](garcon-script.md) ticket operations.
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
  garcon-stores/                 Other workspace stores; tickets, reviews and workflows on SQLite workers
  garcon-workflows/              Workflow declarations, journal replay and fixture-only simulation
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
- Automatic pull request review is
  `crates/garcon-pull-request-reviews/` (the scanner, runner and
  poster) over the SQLite store in
  `crates/garcon-stores/src/pull_request_reviews/`, which runs on a private
  SQLite worker thread.
- [Workflows](workflow-engine.md) use the replay engine in `crates/garcon-workflows/`
  and the private journal in `crates/garcon-stores/src/workflows/`. The controller
  owns admission and scheduling; `garcon-execution` supplies managed turns and
  point forks. Simulation does not use these execution ports.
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

The opt-in ARM64 executor path uses `scripts/build-linux.sh` via xtask, `scripts/verify-arm64-executor.ts` for the single-executor archive inventory and ELF checks, and `scripts/smoke-rust-processes.js` for evaluation and connection checks.

The Windows x64 opt-in path runs `scripts/build-windows.sh` from xtask. The extracted bundle smoke in `scripts/smoke-rust-bundle.js` uses `scripts/windows-dist-smoke.ts` for PE checks, managed executor identity and retirement, and the Local PTY witness.
