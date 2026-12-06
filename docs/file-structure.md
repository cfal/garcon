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
parity/                    Record and replay harness: the native build against the reference
legacy/
  server/                  TypeScript reference server (bun run server:original)
  server-agents/           TypeScript reference provider integrations
  cli/                     TypeScript reference CLI (bun run cli:original)
contract/                    Browser/server contracts shared by the web app and the reference
web/                       SvelteKit and Svelte 5 frontend
integration-tests/         Black-box server, provider and browser workflows
native/                    Desktop app; native/src-tauri is its own Cargo workspace
docs/rust/                 Port decisions, map, rules, benchmarks and research
```

The native crates follow the boundaries below; [docs/rust/MAP.md](rust/MAP.md) maps
each original module to its crate.

`crates/garcon-execution` owns chat execution policy and embedded ticket commands.
`crates/garcon-remote-client` owns the controller's executor directory, remote
runtime adapters, reconnect handling, reverse CLI dispatch and executor reference
guards. It uses `garcon-link` without depending directly on chat state or the
transcript ledger.

Cargo commands for the shipped backend run from the repository root.
The native app uses the same toolchain but keeps its own Cargo workspace and lock file.

## Structure

The TypeScript reference server, under `legacy/`:

```text
legacy/server/
  main.ts                    Public executable entrypoint and mode selection
  controller/                Application orchestration and controller-owned state
    executors/               Configured targets, admission, references, reverse CLI dispatch
    agents/                  Chat-facing provider-neutral orchestration
    routes/                  Authenticated HTTP APIs
    ws/                      Browser WebSocket adaptation
    chats/, ledger/, ...     Other controller domains
  runtime/                   Concrete execution, shared by Local and remote workers
    execution-runtime.ts     ExecutionRuntime
    agents/                  Provider-neutral integration hosting and lifecycle
    files/, git/, gh/        Executor-owned operations
    terminals/, projects/    PTYs and executor-local project services
    providers/               Endpoint discovery from the executor
  remote/
    client/                  RemoteExecutorClient and service proxies
    server/                  ExecutorRpcServer, operation dispatch, ProducerRelay, CLI gateway
    transport/               Noise link, sessions, RPC, framing, wire contracts
    worker.ts                Runtime plus RPC server process composition
    worker-cli.ts            Public executor startup arguments
    listener-secret.ts       Shared secret for a worker that accepts controller connections
  common/                    Shared backend primitives, not application domains
```

Agent-specific integrations remain in `legacy/server-agents/<id>/`. Browser/server contracts remain in top-level `contract/`; integration/runtime contracts remain behind the `@garcon/server-agent-interface` package. Do not move executor service implementations into common merely because Local and a worker both instantiate them.

## Names And Boundaries

- Product/configuration term: executor. Local is the built-in executor label.
- `ExecutionRuntime` owns concrete executor services and provider integrations.
- `ExecutionRuntimeApi` is the service-facing contract implemented by the runtime and remote proxy.
- `RemoteExecutorClient` implements that contract over RPC.
- `serveExecutionRuntime` returns an `ExecutorRpcServer`; `ExecutorRpc` carries the typed agent and executor-service protocol.
- Controller configuration uses `ExecutorManager`, `ExecutorConfigStore`, executor snapshots/targets, and executor-specific reference guards.
- `executorId` identifies execution targets across persistence, APIs, RPC, resource scopes, UI, CLI, fixtures, and tests. Generic graph/DOM nodes, Node.js imports, linked carryover nodes, and provider-native node concepts retain their names.
- Commands, routes, storage, events, errors, and environment vocabulary use executor consistently: `garcon executor`, `garcon-cli --runtime executor`, and `GARCON_RUNTIME=executor`.

Controller, worker, CLI, and browser must run the same revision: command selectors, configuration filenames, persisted fields, URLs, events, and RPC names change together.

Dependency direction:

```text
controller -> runtime                  Local execution
controller -> remote/client            Remote execution
remote/server -> runtime contracts     Runtime injected by worker composition
runtime, remote, controller -> common  Backend primitives
```

Runtime and transport/client/server adapters must not import controller modules. Remote proxies must not import concrete runtime implementations for incidental helpers. Common must not import runtime, remoting, or controller policy. Provider factory composition is shared at an explicit composition boundary, not hidden inside a controller dependency. `scripts/__tests__/server-structure.test.js` enforces these production import directions.

The controller owns chats, ledgers, queues, schedules, provider configuration/credential policy, executor configuration, HTTP authentication, browser delivery, and reverse CLI command admission. The runtime owns integrations, filesystem/Git operations, PTYs, and executor-local discovery.

## Domain Navigation

Paths are relative to `legacy/server/`.

- `controller/chats/carryover/` owns carried-context planning, prepared context,
  segment readers/codecs, and artifact collection. Conversion and rollback stay
  in `controller/migrations/carryover/`; the current transcript authority stays
  in `controller/ledger/`.
- `controller/chats/shares/` owns published snapshot storage, paging, and
  presentation. HTTP adaptation remains in `controller/routes/shares.ts`.
- `controller/chats/token-fitting/` owns bounded token estimation and fitting
  shared by carryover and handoff artifacts. Transcript rendering and export
  retain their existing concern directories and Worker boundaries.
- `controller/pull-request-reviews/` owns automatic pull request review: the
  SQLite store, the scanner, the runner that starts and settles review chats,
  and the poster. See [Pull request reviews](./pull-request-reviews.md).
- `runtime/git/review-patch.ts` constructs compact patch bodies;
  `runtime/gh/pull-request-diff.ts` projects GitHub pull-request diffs.
- Git operation tests live in named suites under `runtime/git/__tests__/`;
  `git-service.test.js` checks service assembly. Controller Git generation and
  HTTP error tests live in `controller/git/__tests__/`.

Use direct module imports. Keep tests and private fixtures beside their owning
concern rather than introducing barrel modules or compatibility re-exports.
