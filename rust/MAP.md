# Port map

Goal: a Garcon controller and executor worker in Rust that pass every recorded
case and every black-box suite with no fallback to the TypeScript original,
after which the fallback is removed (the lift). The SPA in `web/` stays Svelte.

Decisions are in [`DECISIONS.md`](DECISIONS.md). A session claims one unit here
before starting it and marks it done with its gate results.

Plan accepted 2026-11-27 (ADR-012 to ADR-028). A new session reads this file,
then `DECISIONS.md`, `RULES.md`, and `GLOSSARY.md`.

## Where the port stands

| Unit | State | Result |
| --- | --- | --- |
| front-door | done | ADR-001, ADR-007. Replays 683/683 with every unit sent to the original. |
| static-assets | done | ADR-004, ADR-005, ADR-011. 120 cases native; 683/683 pass. Kill switch `GARCON_RS_UNIT_STATIC_ASSETS`. |
| native controller | routes complete | ADR-012. Every route answers natively; [native replay](parity/replay-report-native.md) at `8db83bdf9` matches 13,385/13,385 cases and 127/127 disk snapshots with no fallback. The lift waits for the suites under the Rust controller and the user's review of the known differences. |

The [Transcript Ledger V5 conformance map](garcon-ledger/tests/cts-coverage.md)
has 165 covered, 32 partial, and 0 missing requirements (197 total).
This is clause-level evidence, not a release suite outcome.

## Strategy

Route-by-route migration behind the proxy stops at ADR-003: every remaining
controller domain reads state that other in-process consumers cache, so no
further route can move without hand-over glue between the two processes. The
codebase already has two process boundaries with black-box coverage, and the
port moves along those instead:

- **The executor link.** `ExecutorRpcMethods`
  (`server/remote/transport/rpc-protocol.ts`) is a complete wire contract for
  providers, Files, Git, GH, terminals, projects, and reverse CLI. A Rust
  worker (`garcon-server executor`) is verified under the unmodified TypeScript
  controller by the two remote lanes of the server suite
  (`GARCON_TEST_EXECUTION_BACKEND=remote-*`), which run about 155 of the 265
  suites by default.
- **The process boundary.** The integration fixtures start the controller by
  command line and drive it over HTTP and WebSocket. A native controller mode
  of `garcon-server`, with no fallback, is verified by the same suites
  (`GARCON_TEST_CONTROLLER=rust`), by the parity replay, and against the
  TypeScript worker on the remote lanes before the Rust runtime is complete.

The two halves share only the link crate and the contract crate, so they
proceed in parallel. The front door with its TypeScript fallback stays the
default mode until the lift; native modes are selected explicitly.

```mermaid
flowchart LR
    subgraph Oracles
        P[Parity replay<br/>HTTP and WS cases]
        S[Server suites<br/>265 files, 3 lanes]
        B[E2E and Chromium<br/>234 files]
    end
    subgraph Controller
        TC[TypeScript controller]
        RC[Rust controller<br/>native mode]
    end
    subgraph Worker
        TW[TypeScript worker]
        RW[Rust worker]
    end
    TC -- "executor link (Noise WS, RPC)" --> RW
    RC -- "executor link" --> TW
    RC -- "executor link" --> RW
    RC -- "in-process Local" --> RW
    P --> RC
    S --> TC
    S --> RC
    B --> RC
```

Progress is measured per quadrant: suites with identical outcomes
(`rust/parity/compare-junit.ts`) for TypeScript controller with Rust worker,
Rust controller with TypeScript worker, Rust with Rust on the remote lanes, and
Rust in-process. The lift requires all four at 100% of the suites that pass
under the original.

## Crates

One crate per ownership boundary, mirroring the TypeScript layout so that the
first pass is a faithful translation and parallel sessions do not share files.
The crates form three groups (ADR-022): shared (`garcon-js`,
`garcon-contract`, `garcon-interface`, `garcon-base`, `garcon-link`, in that
dependency order, ADR-024), executor (`garcon-runtime`,
`garcon-agents-common`, `garcon-agent-*`, `garcon-executor`), and controller
(the rest except the binaries). `garcon-server/tests/workspace_structure.rs`
fails on a dependency between the executor and controller groups, and on a
new crate without a role.

| Crate | Ports | Lines |
| --- | --- | ---: |
| `garcon-js` | JavaScript semantics the port relies on: number formatting, UTF-16 measures, Node path functions, the clock (no original) | new |
| `garcon-contract` | Server-side DTOs and parsers from `common/` | about 11,000 |
| `garcon-interface` | `server-agents/interface/` | 1,400 |
| `garcon-base` | `server/common/` | 1,300 |
| `garcon-link` | `@cfal/noise-ws`; `server/remote/transport/` | 4,400 |
| `garcon-runtime` | `server/runtime/` (git 8,400; gh 1,300; terminals 1,000; files 600; projects 440; hosting 670) | 12,500 |
| `garcon-agents-common` | `server-agents/common/` without search | 10,700 |
| `garcon-agent-<id>` | One per integration: claude 6,900; codex 10,700; opencode 7,300; pi 3,100; antigravity 1,500; cursor 2,400; factory 2,500; amp 2,000; shell 900; three direct 460 | 37,800 |
| `garcon-executor` | `server/remote/server/`, `worker.ts`, `worker-cli.ts`; `Executor::start`, `api`, and `serve`; the standalone `garcon-executor` binary (ADR-022) | 1,500 |
| `garcon-search` | `server-agents/common/src/search/` | 4,200 |
| `garcon-ledger` | `server/controller/ledger/` | 7,100 |
| `garcon-stores` | Auth, settings, snippets, preambles, chat boards, canvases, tickets, API providers, executor configuration, scheduled-prompt store, shares store, pull-request-review store | about 13,000 |
| `garcon-chats` | `server/controller/chats/` without shares store | 10,600 |
| `garcon-execution` | `chat-execution/`, `commands/`, `agents/`, `executors/`, `server/remote/client/` | 17,100 |
| `garcon-controller` | `server/controller/server.ts`, `config.ts`: `Controller::start(config, local)`, the composition root; the controller-only `garcon-controller` binary (ADR-023) | 1,300 |
| `garcon-http` | `routes/`, `ws/`, `server-event-wiring.ts`, `lib/http-*` | 11,500 |
| `garcon-server` | The combined binary: a controller with a Local executor, and the `executor` subcommand; the front door until the lift | existing |
| `garcon-cli` | `cli/` | 9,000 |

## Units

State is `open`, `claimed by <session> <date>`, or `done` with gate results.
Lines are TypeScript outside tests. The oracle is what must pass before the
unit is done, in addition to the [gate](#gate).

### Wave 0: foundation

Six sessions: harness (unit-cases, harness-modes, suite-traces,
known-differences), foundation (base, contract-core), interface, research
(port-rules), scenarios (edge-scenarios), and the link unit of wave 1. The other wave 1 units
wait for base and contract-core.

| Unit | Scope | Oracle | State |
| --- | --- | --- | --- |
| harness-modes | `GARCON_TEST_CONTROLLER=rust` and `GARCON_TEST_WORKER=rust` in `integration-tests/support`; a quadrant report built on `compare-junit.ts` | Original still passes its own lanes; the launch selection is unit-tested | done: f2705b0ba. The launch selection is unit-tested; a Rust-worker run of the compatibility suite for one driver starts the fetched `garcon-executor`, fails clearly while it is unported (5/16 against 16/16), and `compare-junit.ts` lists the 11 differences |
| edge-scenarios | Edge recordings (ADR-020) for every route group of the `edge` and `stores` units, against the original only | Each scenario replays every case under the original; every wildcard reviewed | done: 52 scenarios added, 58 in all with 12,231 cases, replaying on Bun 1.4.3 under the original and through the front door; gaps in `parity/coverage-gaps.md` |
| unit-cases | ADR-020 unit level: a recorder that captures every call the TypeScript unit tests make to a pure module's exports, adds trap inputs, and writes `{fn, args, result}` JSONL from two runs; a Rust test helper that replays it N of N | Recorded and replayed for one `common/` parser; a planted bug fails; an edited case file fails | done: 1b7e68b1f. 81 harness tests; the demonstration module replays 83/83; planted bugs and an edited case file fail |
| suite-traces | ADR-020 suite level: the integration test client writes every HTTP exchange and every reply to its own WebSocket requests; normalization and wildcards reuse `rust/parity/src`; a comparer reports the first difference per test | The original matches its own trace on a second run for ten varied suites, with every wildcard reviewed | done: f2705b0ba. Eleven varied suites reproduce on a third run of the original, 45/45 traced tests; all 68 wildcards are reply clock values; exclusions are three queue-lifecycle paths, one chat-boards path and two broadcast groups, and two chat-lifecycle tests, each with its cause in `trace-unstable.json`; `preambles` is left out (alias order race) |
| known-differences | ADR-015: `rust/parity/known-differences.json` honored by the edge replay and the trace comparer | A listed case passes only with exactly the listed result and fails once it no longer differs | done: f2705b0ba. A listed case passes only with the listed result and is stale once it stops differing, also under a wildcard ancestor; entries can be scoped to build labels |
| base | `garcon-js` helpers; `garcon-base`: logging, domain errors, keyed lock, JSON file store, private files, workspace lease (same on-disk lock as `proper-lockfile`), path boundary, runtime descriptor | Ported unit tests; a TypeScript process and a Rust process exclude each other on one workspace | claimed by foundation 2026-11-27 |
| contract-core | `garcon-contract`: identifiers, error codes, `chat-types`, WebSocket protocol and events, executors, agents, settings | Recorded cases for every parser and codec; JSON round trip with the TypeScript encoders | done: all 148 `common/` modules merged (the last two, `ws_events` and `ws_protocol`, at 9e53ea309 in the gate), each with recorded cases replayed N of N on Bun 1.4.3 and a planted bug; the key-order audit over every recorded case is at zero with three scoped pass-through exceptions in `executors` |
| interface | `garcon-interface`: the integration and runtime contracts as traits; the `common/` domain modules its signatures need (git, gh, terminal, files, tickets, attachments, API providers, usage, and the rest) in `garcon-contract` | Every type that crosses the executor link serializes to the JSON the original sends; recorded cases for the parsers | done pending the roster test: every contract of `server-agents/interface` merged with byte-level wire fixtures from Bun, the transcript seed complete, and the conformance kit `garcon_interface::testing` (ten behavior and negative fixtures; a missing literal-execution exclusion fails it) merged at 2d291e970 |
| port-rules | `GLOSSARY.md` (TypeScript term to Rust name), `RULES.md` (mapping rules and corrections), `research/` notes for each dependency listed under [dependencies](#dependencies) | Reviewed by the manager | done: 20 notes under `research/` and `GLOSSARY.md` |

### Wave 1: independent leaves

Parallel. Each needs only wave 0.

| Unit | Scope | Oracle | State |
| --- | --- | --- | --- |
| link | Noise PSK WebSocket in both dial directions, sessions, framing, RPC, lanes, reply journal, admission budgets, file, git, terminal, and CLI protocols | noise-ws test vectors; Rust client with TypeScript server and the reverse; ported transport tests | claimed by link 2026-11-27; all 24 transport modules and the review fixes merged at 238714bfd (138 crate tests, 791/791 recorded cases in ten directories, interoperation with the TypeScript link in both directions); under review |
| runtime-projects-files | `ProjectService`, `FilesService`, directory creation | Ported unit tests; golden cases; the TypeScript and the Rust service compared over the same generated directory tree | merged: 89969af78 (link). 38/38 crate tests; recorded cases directory-reader 10/10, errors 12/12, file-revision 3/3, file-mentions 7/7; the TypeScript and Rust services agree over the same tree (collation, symlinks and loops, unreadable entries, invalid UTF-8 names, large directories, revisions after writes by each side, ticket-default trees); removing ctime from the revision hash fails it; Windows compile-checked only. Open from review: the abort error loses its name once erased |
| runtime-git | `GitRuntime`: status, diff engine, comparisons, history, worktrees, stashes, review documents; `gh` | Ported unit tests against real repositories from `git-fixture` | done: Git (06a535591) and gh (980c966aa: 886 recorded, a byte oracle over status, reads, and the comment lifecycle against a fake gh), both by harness. The worker serves Git (45 methods) and GH (6 methods) RPC (link). Under the TypeScript controller the 18 Git and GH suite files give 62 of 65 in each dial direction with `executor-gh` 3 of 3; the three differences are roster gaps (`git-name-generation` needs Amp; the two remote `pull-request-reviews` variants need shell), open against agent-pi\x27s units |
| runtime-terminals | PTY runtime, replay buffer, terminal framing | Ported unit tests with a real shell | merged by link 2026-11-28 (c2ba5c4d5, in the gate): 60/60 crate tests with three real-shell cases; terminal identity 16/16 and replay buffer 9/9 recorded; stale attachment generations, missing UUID validation, and a UTF-16 replay budget each fail it; ConPTY compile-checked only |
| agents-direct | `garcon-agents-common` execution, producer adapter, direct runtimes and session store; the three direct integrations | Ported unit tests against `fake-openai-server` and `fake-anthropic-server`; the integration conformance kit | claimed by link 2026-11-28. Merged: `garcon-agents-common` adapters, catalog, settings, lifecycle, migration, the direct session store and native session, and the runtime integration host, registry, and migration store. Open: the turn runtime, the three protocol runtimes on a shared HTTP client, the three integration crates with the conformance kit, the roster |
| edge | Arguments and environment, lease, runtime descriptor, the native mode (`GARCON_RS_CONTROLLER=native`) that answers unported routes with a marked 501 and logs them, router with `wrapRoutes` semantics, auth store, service, tokens and rate limiter, WebSocket upgrade, session, and delivery budget, SPA shell | Parity: `api-session`, `auth-logout`, `settings-shell`, `websocket-session`, `static-assets*` native | done: 29255b2fb (scenarios). Configuration (176 cases), native start, listener, routes, static assets, runtime routes, leases, the seven auth methods, and the browser WebSocket (upgrade, permessage-deflate, authentication and revocation fences, ping, reconnect, request validation, write budget). Native replay with no fallback: 5,144 of 12,238 cases match, 6,485 answer the unported marker, 605 are blocked behind those, 4 mismatch (settings-shell title cases, waiting on the settings store); `websocket-session` 31 matched and 1 unported; 223 route methods unported. Seven review findings on the WebSocket layer open |
| stores | Settings and its sub-stores, snippets, preambles, chat boards, canvases, saved searches, folders, tickets, API providers and assignments, Telegram settings, executor configuration | New parity scenarios per route group on an empty and a seeded workspace; ported unit tests; files written by one implementation read by the other | claimed by scenarios 2026-11-28. Merged: the settings store and stored title, Telegram settings, tickets, executor configuration with the native connection export, API provider stores with management reads and the endpoint resolver, preamble and snippet catalogs with their native reads and the startup short-name check, precise per-field surrogate handling for username and ticket writes (native replay 6,428 matched, 0 mismatching). In progress: settings reconciliation with the registry, canvases, boards. Mutation routes of API providers, preambles, and snippets wait for the executor reference guard and the project inspector; then saved searches and folders |
| ledger | Store, codec, service, views, staging, paging, anchors, native activity, clear and reload | `docs/transcript-ledger-v5-cts.md`; ported unit tests; ledgers written by one implementation read by the other | done except the controller adapters and routes (foundation). Row codec and contracts, connection, schema, migrations, fences, the store with staged views, promotion, and bounded retirement; presentation, preview, frozen conversation, and export folds; `TranscriptViewReader`; the producer lease and service; adoption (`TranscriptAdoptionService`, registry and integration adapters by research); orphan cleanup, `last_run_outcome`, and `native_activity_state`; Clear and Clear-before; Reload with the native history seed importer and preamble sanitation. 87 crate tests and about 350 recorded cases with three approved differences; stored bytes, public reads, and notification traces equal in both writer directions. Open: the Clear and Reload controller adapters (research), the carryover adapter for adoption (interface), and the routes (harness, chat-surface) |
| search | FTS5 schema, indexer, query, worker pair as threads | Ported unit tests; the search corpus fixtures; same index readable by both | done except search-surface: 06a535591 (interface). 41 crate tests; 22 queries return the same bytes from indexes built by the Bun writer and by the Rust writer thread; one writer and two reader threads with a supervised service |
| execution-state | The pure state machines of `chat-execution/` (control transitions, operations, ownership) and `commands/command-ledger.ts` | Golden cases from the TypeScript transition tests | done: 76f5bb47c (research, in the gate). Control state and projection, transitions, the in-memory repository, turn identity, attempts, the finalization tracker, ownership, control operations, and the command ledger in `garcon-execution`: 42 Rust tests and 214 recorded cases; concrete error types reach callers; no cancellation point between commit and `input_accepted`; the API contract test pins the ownership booleans, and its coordinator half waits for wave 2 |

### Wave 2: assembly

| Unit | Needs | Scope | Oracle | State |
| --- | --- | --- | --- | --- |
| agent-conformance | interface | `garcon_interface::testing` (the conformance kit), the roster test in `garcon-executor`, and a way to run the SACS modules for one driver (ADR-027) | The kit passes against the direct integrations and fails a planted facet-shape bug; the SACS registry test still locks the roster | kit merged (interface, 2d291e970); the per-driver compatibility suite command for the Rust worker exists (harness); the roster test and the run against the direct integrations wait for agents-direct (link) |
| worker | link, runtime-*, agents-direct | `garcon-executor`: `Executor::start`, `api`, `serve`; RPC dispatch, `ProducerRelay`, CLI gateway, executor arguments, listener secret | `executor-*` and `git-*` suites, TypeScript controller with Rust worker, both dial directions | claimed by link 2026-11-28. Merged: `Executor::start`, `api` (the shared `ExecutionRuntimeApi`), `serve`, listener secret, handshake, project, files, and terminal services, the CLI gateway, bulk history, the producer relay, and the roster with the first direct integration (31d673492, in the gate). Under the TypeScript controller in both dial directions, `executor-files`, `executor-terminals`, and `executor-cli*`: 26 of 27 with the Rust worker and 26 of 27 with the original, identical outcomes on all 27 (the one failure in both is a missing Claude binary on the test machine). Open: the Responses and Anthropic registrations, the compatibility suite and the direct scripted suites through the Rust worker, the git RPC server; the Git RPC server (45 methods on the process-owned `GitRuntime`, 13 recorded cases) is merged, GH RPC next |
| agent-claude | worker | Claude CLI transport, protocol, steering, history, forking | `claude-*` and `scripted-*` suites and the SACS modules for its driver through the Rust worker; conformance kit | registered in the worker roster (agent-claude). Worker parity: equal to the original on 28 suite files and, with the full roster, on the five multi-provider scripted files (34 of 34 cases) in both dial directions |
| agent-codex | worker | App-server client, runtime, converter, history, code-mode parser | `codex-*` suites and the SACS modules for its driver through the Rust worker; conformance kit | registered in the worker roster (agent-codex). Worker parity: SACS equal on 5 files and codex-fork-at-message equal in both dial directions (Codex 0.171.0); open: codex-producer-routing (a fixture that reads Bun's log formatting; link) and codex-optional-cli (waits for the Shell registration) |
| agent-pi | worker | Pi RPC runtime | `pi-*` suites | registered in the worker roster (agent-pi). Worker parity: equal to the original on 19 suite files in both dial directions (Pi 1.6.0) |
| agent-opencode | worker | `opencode serve` supervisor, event stream, permissions | `opencode-*` suites | registered in the worker roster (link). Worker parity: equal to the original on 22 suite files in both dial directions (OpenCode 1.19.6), after a teardown fix (stop waits for process settlement) and a fixture that decodes both log formats |
| agent-antigravity | worker | Shared ACP runtime, Antigravity converter | `antigravity-*` suites | registered in the worker roster (agent-acp). Worker parity: equal to the original on all SACS modules, scripted steer, steering conformance, and the scripted-model suite in both dial directions (agy 1.5.13). The spawn-pressure fixture uses a real ETXTBSY (Linux-only) |
| agent-shell | worker | Shell agent and its native store | `shell-*` suites | registered in the worker roster (agent-pi, in the gate). Worker behavior equal to the original on the nine shell suites in both dial directions, including the refusal of an ill-formed prompt through the prompt fact set by the worker's decode |
| agents-best-effort | worker | cursor, amp, factory | Ported unit tests and golden converter cases only; no scripted tier exists | cursor registered (agent-acp; 554 recorded cases, unit and conformance only), factory and amp registered (agent-pi; unit and conformance only) |
| chats | stores, ledger | Registry, metadata index, list projector, ownership journal, identifiers, tags, parents, order | Ported unit tests; registry files read by both | claimed by interface 2026-11-28. Merged (in the gate): the registry with its v6 codec and ID allocator (230 recorded; files written by each implementation read by the other), the metadata index with paced preview repair, the list and summary projector (228 recorded; controller bytes compared with Bun), order ranking (66 recorded), tag and parent mutation services. Open: the ownership journal and its cross-writer gate; routes and the concrete ledger, board, and archive adapters belong to chat-surface |
| agents-registry | chats, agents-direct | `AgentRegistry`, runtime router, directory, catalog, session settings, producer bindings, `ExecutorManager` with the in-process Local runtime | Ported unit tests | done except follow-ups (research): the registry, router, manager, availability wiring, the transcript bridge, adoption and Clear and Reload adapters, session settings, the six runtime ports, and the production composition (`garcon_controller::execution`: read phase and full runtime binding) are on origin. Open: compact, the project-path update, and queries requested by the mounts |
| execution | execution-state, agents-registry | Coordinator, queue drainer, steering, accepted input, start, session, steer, queue, and fork commands | Ported unit tests | claimed by research; commands on origin: queue, direct run, steer (inline and queue entry), fresh start, delegated start selection, stop, interrupt and send, permission decisions; in the gate: delete and the shared command services on `ExecutionHandles`. Fork, fork-run, continuation, and handoff commands by foundation; scheduled start and send by agent-acp; delegated resume and stop by agent-pi. Open: compact, project-path update |
| chat-surface | execution, edge | Chat routes, command routes, snapshots, rows, browser chat handler, `server-event-wiring` | **Core milestone:** generic server suites pass in-process on the native controller with direct providers | claimed by harness. Native on origin: all read routes, replay, reconnect, activation, with browser fanout through the registry bridge. Command handlers (queue, run and receipt, steer, start, stop, permissions, Clear, Reload) are written and recorded; mounting started with the production runtime binding now on origin (e702e54ca) |
| remote-client | link, agents-registry | `RemoteExecutorClient`, remote integration and service proxies, CLI dispatcher | Remote lanes, Rust controller with TypeScript worker | claimed by interface 2026-11-28, in `garcon-execution/src/remote_client/`. Merged: the reverse CLI dispatcher (71 recorded) and the client itself (executor client, held sessions, wire shaping, integration facets, producers with replay and settlement, bounded history paging, Files, Git, and terminal proxies; 196 wire cases). The Rust client passes against the Bun worker and the Rust worker in both dial directions (inventory, project, Git quick summary, file read, save, and create, PTY create and terminate, independent bulk recovery, primary reconnect). Open: composition with `ExecutorManager` (research), GitHub mutations and a model turn through a worker, and the remote lanes under the native controller |

### Wave 3: features around the core

Parallel after the core milestone.

| Unit | Scope | Oracle | State |
| --- | --- | --- | --- |
| service-routes | Files, Git, GH, terminal routes, terminal stream, git generation, project resolution | `git-*`, `executor-files`, `executor-terminals` suites on all lanes | claimed by harness 2026-11-28. Native: Files and project resolution, GH reads; in the gate: Git reads and mutations (native replay 6,845 matched, 0 mismatching, with deterministic Git and fake-gh scenario fixtures). Open: Git generation (waits for the shared generation modules of catalog-surface), terminal HTTP and stream, the Local and remote suites once executor CRUD and chat commands are native |
| carryover | Carryover store, compaction, token fitting, garbage collection | `carryover-*` suites; token estimates equal to `tokenx` on golden inputs | in progress: store, notices and token fitting worker merged (foundation); native compaction admission 4c30d94b9 (research). The carryover-* suites under the Rust controller are not yet run (interface) |
| fork-handoff | Fork, agent handoff, handoff artifact, self-handoff | `fork-*`, `cross-executor-handoff`, `self-*` suites | routes mounted (foundation 4adb1f021, 029d069d3): fork, fork-run, handoff-run and agent-handoff answer natively behind the shared command projection barrier; live handoff cancellation 3733bc646 (research). Suites under the Rust controller pending the quadrant baseline |
| shares-export | Share snapshots and pages, Markdown and XML export, rendering off the core thread | Suites for shares and export; `long-chat-responsiveness` | claimed by foundation 2026-11-28: the `TaskWorker` supervisor first (also used by token fitting), then transcript rendering, export (Markdown, XML), shares (snapshot, page, store), and handoff-artifact rendering. Plan requested |
| search-surface | Search controller, settings coordinator, routes | `search-*` suites; search gate | in progress (agent-acp): search routes mounted natively; search gate pending |
| schedules | Scheduled-prompt scheduler, dispatcher, run log, routes | `scheduled-*`, `garcon-schedule-*` suites | routes mounted (agent-acp c434dbb18): the seven schedule routes answer natively, 926/926; schedules and reviews share one allocator. The shell and CLI schedule suites under the Rust controller are next |
| agent-commands | Inter-agent messages, start, resume, stop, schedule, and ticket commands, replies | `garcon-agent-*`, `delegated-*` suites | in progress (agent-pi): the command controllers are ported in garcon-chats but not yet composed into the controller, so an agent's command gets no acknowledgment under the native controller (found on ticket-source-navigation). Composition and the garcon-agent-*, delegated-* and schedule command suites under the Rust controller are next |
| pull-request-reviews | Scanner, runner, poster, routes | `pull-request-reviews` suite | routes mounted (agent-opencode 6a653d709), 17/17 native; start-before-listen and subscription ownership fixes in progress |
| notifications | Telegram notifier, attention tracker | Ported unit tests | routes mounted (agent-opencode 428c8538a): Telegram 164/164 native with app settings; one Telegram store owned by the controller |
| catalog-surface | Agents, models, API-provider, usage, CLI-update, prompt-refinement routes, title generation | `provider-*`, `usage-*`, `agent-*` suites | routes mounted (agent-claude, scenarios, agent-opencode): agents, models, provider utility, generation, provider profile and assignment mutations, saved searches, folders, archive, chat order, session name, Git generation, commands, snippets, preambles, app settings. Provider DELETE is the last one (scenarios); catalog suites pass under the Rust controller on Local and both dial directions except four workspace-migration cases refused by design (ADR-014) |
| controller-only | The `garcon-controller` binary (ADR-023): a controller whose Local executor is absent. New behavior with no original to mirror; its semantics need the user's confirmation before the unit starts (see open questions) | New server suites for startup, chat admission, catalogs, and the SPA with only remote executors | claimed by interface 2026-11-29; semantics in ADR-030 with its consequences (an unavailable Local is a full runtime handle; the manager lists it from availability) |

### Wave 4: lift

| Unit | Scope | State |
| --- | --- | --- |
| quadrants | Four quadrants at 100%; E2E and Chromium identical under the Rust controller; parity replay native with no fallback; restart and crash suites | superseded by the lift gate below: reported area results came from hand runs with a comparer that counted failed-in-both, skipped-in-both and TypeScript-only in-process files as equal, so they are indications, not evidence |
| known-differences | Every remaining difference listed with its reason and accepted or fixed | inventory in rust/parity/known-differences.md with a completeness test (link d6940e047); each owner is checking whether its entries can be removed instead of listed; the user's review is pending |
| remove-fallback | Delete the proxy, the shadow mode, and the kill switches; native becomes the only mode | planned (link): native-only garcon-server, the seven front-door modules deleted, single-threaded AssetCache, fixtures and replay without fallback. Kept on a private branch until the quadrants are at 100% and the user approves the lift |
| packaging | `build-exe`, Docker, `scripts/start.js`, CI lanes, benchmarks rerun | in progress (link): opt-in Rust bundle, launcher, Docker target and native CI replay lane e803cf2b3; native static assets through the asset cache with compression off the core thread fe3f3f63e. Docker build not run (no daemon on the build host); benchmark rerun waits for a quiet window |

### Wave 5: CLI

| Unit | Scope | Oracle | State |
| --- | --- | --- | --- |
| cli | `garcon-cli` in Rust | `garcon-cli*` and `executor-cli*` suites with real CLI processes; the 38 CLI unit test files ported | claimed by agent-codex 2026-11-28; plan requested |

## Workstreams

Each lane is one session at a time, owns its crates, and works in its own
worktree and branch (ADR-025). Lanes report a commit to the manager, who
verifies it, merges it into `rust-server`, and pushes; only the manager edits
the workspace manifest, `garcon-server`, and this file.

| Lane | Order of work |
| --- | --- |
| A. Link and worker | link, worker, remote-client |
| B. Runtime services | runtime-projects-files, runtime-terminals (link); runtime-git and its `gh` half (harness); service-routes |
| C. Worker and direct providers | agents-direct, the roster, the git RPC server (link) |
| D. CLI-backed providers, one session each (ADR-032) | shared leaves, agent-pi, agent-shell, then factory and amp (agent-pi); agent-claude with shared forking and CLI login (agent-claude); agent-codex with shared CLI update and usage (agent-codex); agent-opencode (agent-opencode); the shared ACP runtime, agent-antigravity, cursor (agent-acp) |
| E. Ledger and search | ledger, search, search-surface, shares-export, carryover |
| F. Edge and stores | edge, stores, chats, catalog-surface, schedules, notifications |
| G. Core execution | execution-state, agents-registry, execution, chat-surface, fork-handoff, agent-commands, pull-request-reviews |

Lane A starts with wave 0. Lanes B, C, E, F, and G start when base and
contract-core land; lane D started on 2026-11-28 with the roster. Eleven
porting sessions and a reviewer run at once (ADR-032).

## Gate

A unit is done when all of these hold, and its row records the numbers:

1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
   `cargo test` pass for its crate.
2. No `todo!`, `unimplemented!`, or stubbed branch. No `unwrap`, `expect`, or
   `panic!` on a path where the original returns or throws an error; a state
   the original also treats as impossible carries `// INFALLIBLE: <why>`.
3. Its recorded unit cases match N of N (ADR-020), and its ported unit tests
   pass. Tests that only mock the original's internals are not ported; tests
   that pin observable behavior are. No recorded result is written into the
   code, and no case file is edited by hand.
4. Its oracle in the tables above passes, and `bun run parity:replay` still
   passes for the original.
5. A planted bug in the unit fails the oracle on the expected field; a
   surviving mutant means a case is missing.
6. On-disk and wire formats it owns are read and written identically by both
   implementations, shown by a cross-implementation test.

A contract mismatch is fixed in the port, never in the recording or the
suite. Strict receive-order differences are classified under ADR-033;
accepted interleavings are documented once as a class. Other differences
that should stand go to the manager, who takes them to the user (ADR-015).
After three changes in a row that gain no matching case, stop and report the
remaining mismatches to the manager instead of editing further.

## Session rules

- Read this file, `DECISIONS.md`, `GLOSSARY.md`, `RULES.md`, and the research
  note for each dependency the unit uses before writing code. Read the contract
  documents that `CLAUDE.md` names for the domain.
- Translate faithfully first: the original's structure, types, error codes, and
  error text. Make it idiomatic only after the gate passes, and run the gate
  again.
- Controller logic runs on one core thread, as it runs on one event loop today.
  Short bounded SQLite transactions stay on it where the original runs them
  synchronously; SQLite work proportional to a transcript, rendering, token
  fitting, search, and compression run in the original's bounded steps or off
  it.
- Compile no Rust on the development machine; build and test on the build
  machine (ADR-026, `RULES.md` "Build"). Never kill a server you did not
  start; start test servers on port 0.
- Work in your own worktree and branch (ADR-025) and commit there when a part
  is complete and green. Never push, rebase, or touch another worktree; the
  manager merges your reported commit into `rust-server` and pushes.
- Do not edit another lane's crate. Report a needed change to the manager.
- Turn every correction into a rule in `RULES.md` so the next unit keeps it.

## Dependencies

| Original | Rust | Trap to research |
| --- | --- | --- |
| `Bun.serve` HTTP and WebSocket | hyper; `yawc` 0.5 (MPL-2.0, zlib) for the browser socket, since the original negotiates permessage-deflate and neither tungstenite 0.30 nor soketto can match it; tungstenite stays for the executor link | Idle timeouts, payload limit, backpressure budget (ADR-010), close codes; an upgrade over HTTP/1.0 is refused (the original accepts it) |
| `bun:sqlite` | rusqlite with bundled SQLite and FTS5 | Needs a C compiler at build time; WAL and pragma defaults; statement caching |
| `@cfal/noise-ws` | The fixed Noise state machine on RustCrypto primitives | Vectors and the Go interop program in the package |
| `bun-pty` | portable-pty | Resize, exit codes, Windows ConPTY |
| `Bun.password` bcrypt cost 12 | bcrypt | Hash format accepted by both |
| `jsonwebtoken` | jsonwebtoken | Claims, expiry strings such as `30d` |
| `proper-lockfile` | Own implementation | Lock directory and mtime heartbeat compatible with the original |
| `tokenx` | Own port | Estimates must be equal, not close |
| `emoji-regex` | Unicode tables | Sequences and ZWJ |
| `shell-quote` | Own port | Quoting and parse results as the original |
| `acorn` (Codex code mode) | A JavaScript parser crate | AST shape the command parser reads |
| `@opencode-ai/sdk` | HTTP and SSE client | Event framing and reconnect |
| `jsonc-parser` | A JSONC crate | Comment and trailing-comma tolerance |
| `mime-types` | Existing table in `static_assets.rs` | Already matched |
| `localeCompare`, `Intl.Collator` | ICU4X `icu_collator` behind `garcon_js::collation`, pinned to the Unicode version of Bun 1.4.3 | The default locale is `en-US` whatever `LANG` says; Bun orders Han by radical and stroke, ICU4X's compiled data by code point (accepted, ADR-029) |
| `String.prototype.normalize` | ICU4X `icu_normalizer`, same pin | Unicode version |
| `Date.parse`, local dates, `Intl` time zones | `garcon_js::date_parse` on `tz-rs` and `tzdb` | Bundled IANA data is newer than Bun 1.4.3's ICU (America/Vancouver from 2026-11-01); the three-letter aliases are case-sensitive |
| `new RegExp` on user input | `regress`, unoptimized, for validation | Not JavaScriptCore's parser: 16 listed syntax differences (accepted, ADR-029); matching differences in `research/regexp.md` |
| Bun `Worker` | Threads | Message ordering, shutdown |

## Recording coverage

| Scenario | Cases | Covers |
| --- | ---: | --- |
| static-assets | 367 | Shell routes, every asset type and cache rule, compression negotiation, byte ranges, 404s, method routing |
| static-assets-base-path | 77 | The same under `/tools/garcon`, the bare-mount redirect, requests outside the mount |
| api-session | 196 | Auth status, login failures and the rate limiter, workspace reads and writes, query parameters, unknown routes, the CLI controller fence, forwarded-address spoofing |
| settings-shell | 7 | Settings writes reflected in the shell and manifest, HTML escaping of the title |
| auth-logout | 4 | Session revocation over HTTP and WebSocket |
| websocket-session | 32 | Subprotocol negotiation, ping, reconnect state, request errors, refused upgrades |

The `edge-scenarios` unit has added 38 scenarios for the route groups of the
`edge` and `stores` units (runtime, workspace, snippets, preambles, saved
searches, folders, chat boards, chat canvases, chat tags, tickets, API
providers, executors, scheduled prompts, Telegram, usage, and auth), for 44
scenarios and 9,992 cases in all; [`parity/replay-report.md`](parity/replay-report.md)
lists each with its case count. Each `service-routes` route group adds a scenario. Chat lifecycle,
queueing, permissions, executor links, PTYs, and restart behavior are verified
by the server suites, which already drive them deterministically with the
scripted providers; the parity replay covers the HTTP and WebSocket edge those
suites do not enumerate.

Some server suite files inject their faults inside the TypeScript process
(patched methods, Bun preloads, in-process construction) and so cannot drive a
Rust binary. They stay untouched as the original's coverage. The Rust files
below are compiled only for tests; file-level links do not imply scenario
parity. See the [remote executor title audit](parity/remote-executor-scenarios.md)
for the individual barriers and remaining gaps:

| Original suite file | Rust counterpart |
| --- | --- |
| `executor-git-prefetch-cancellation`, `executor-history-cancellation`, `executor-launch-cancellation`, `executor-launch-reconnect`, `executor-permission-reconnect`, `executor-project-cancellation`, `executor-resource-retention`, `executor-scheduler-isolation` | `garcon-server/tests/remote_client/<name>.rs` |
| `executor-session-setup` | `garcon-link/src/websocket_link/tests/session_setup.rs` |
| `executor-terminal-pressure` | `garcon-executor/src/terminal_rpc_server/terminal_pressure.rs` |
| `executor-cli-response-limits` | `garcon-server/tests/remote_client/cli_response_limits.rs` |
| `chat-activity-recovery` (delayed launch rejection, startup contention, held replacement) | foundation 26204d896 |
| `chat-canvases-durability` (directory sync fault on POST, PUT, DELETE retries) | foundation fce79e288 |
| `delegated-start-interleavings`, `garcon-agent-command-reload` | agent-pi ba063a7d1 |

## End-to-end verification

Use the [shared suite runner](README.md#harness-modes) on the build machine
with Bun 1.4.3, comparing `original,original,original` against
`rust,rust,rust` (controller, worker, CLI). Run Lightpanda E2E and Chromium
on Local, and the restart and crash suites on Local and both dial directions.
Run each file and stack serially. Start with the server dial lanes and pull
each completed phase as a checkpoint. Pass `--evidence <full SHA>` and commit
the Markdown reports under `parity/evidence/<SHA>/`; keep raw JUnit and
failure logs untracked. The first report and JUnit are retained unchanged.
Rerun with the same report name, `--rerun-test <test name>` and
`--rerun-cause <cause>`; `flakes.md` lists the test, SHA, cause, and the separate
report with its own raw artifacts. A passing retry does not erase the first
failure. Shared failures, skips, partial stack launch evidence, and
TypeScript-only counterparts are not full-stack matches.

Restart/crash pilot at `9390533ae`: 14 of 17 file/lane comparisons had
matching test outcomes (not a claim of per-role coverage). The only
divergence was the same test in all three lanes: the original recovers a
valid transcript with 1,100 levels of JSON nesting; Rust reports degraded
history. The nesting regression was fixed in `3086610d8`. No shared failures
or incomplete runs; three Bun-preload-only cases per lane were listed with
their native counterparts. The [lift gate](#lift-gate) tracks the current run.

### Verification limits

- **WebSocket receive order.** The [default projection](parity/src/traces.ts)
  compares broadcast payloads in order within each `(socket, chat, type)`
  group. Its separate cross-type order per socket and chat covers only
  `chat-messages`, `chat-processing-updated`, `chat-session-stopped`,
  `agent-run-finished`, and `agent-run-failed`. It missed native
  `chat-session-created` arriving after, rather than before, the second
  processing/activity pair in the Local preamble trace. The harness's
  [opt-in receive-order projection](https://github.com/cfal/garcon/commit/458d54ebcf1a07a68e59c596ffda0e9420bd4505)
  compares received broadcasts and correlated replies on each socket; goldens
  must opt in. Neither projection orders across sockets. Strict traces find
  differences; [ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order)
  defines which need a fix.
- **First-await boundaries.** Preserve Bun's synchronous prefix and first
  `await` [where the contract depends on them](RULES.md#concurrency-adr-017).
  `microtask_hop` preserves a local suspension, not an atomic drain against
  queued I/O. `8db83bdf9` covered direct admission, per-chat control loads,
  and Pi's cached runtime; `04c921e55` added terminal and provider boundaries
  and the cooperative-budget fix. `2d5b424dd` added store and route boundaries
  and the Local session-created fix. `2e12c8c69` fixed the site 62 settings
  publication and removed the two preamble trace regressions. The blanket
  sweep stops; remaining ordering work is driven by contract evidence.

## Decision index

| ADR | Decision |
| --- | --- |
| 001 | Rust front door with the TypeScript original as fallback |
| 002 | Record and replay from the outside |
| 003 | A unit moves with the state it owns |
| 004, 005 | Canonical requests and range requests; resolved for the lift by 015 |
| 006 | Recordings use a fixed web build |
| 007 | The front door owns the client address |
| 008 | hyper without a web framework; its pure-Rust constraint is superseded by 016 |
| 009 | Shadow the end-to-end suites |
| 010 | The relay enforces the browser socket budget |
| 011 | Cache web build files and their encodings |
| 012 | Port along the executor link and the process boundary |
| 013 | Every integration is ported to Rust |
| 014 | Only current-version workspaces |
| 015 | Accidental behavior becomes a listed difference |
| 016 | A C toolchain at build time |
| 017 | One core thread |
| 018 | One contract crate; the CLI is ported last (interface placement superseded by 024) |
| 019 | Targets |
| 020 | Three levels of recorded behavior |
| 021 | The manager integrates and commits (shared worktree superseded by 025) |
| 022 | The controller and the executor are separate crate graphs |
| 023 | Three binaries |
| 024 | The shared crates mirror the original's packages |
| 025 | Each session works in its own worktree |
| 026 | Bun 1.4.3 is the reference runtime, and Rust builds leave the development machine |
| 027 | Each integration is a crate of its own, held to the compatibility suite |
| 028 | The manager approves known differences that are clear bugs |
| 029 | Three differences are accepted: the native 431 framing, regular-expression syntax validation, Han collation |
| 030 | A controller without a Local executor lists Local as unavailable |
| 031 | Provider requests identify as Garcon and never follow a redirect to another origin |
| 032 | Provider integrations are ported in parallel sessions, on a second build machine |
| 033 | Match contract order, not scheduler order; strict receive-order traces are for discovery |

## Lift gate

An independent test audit at aaefa1e62 (2026-11-29) found the HTTP edge of
stores and catalogs and the on-disk formats well evidenced, and the execution
core's asynchronous behavior (broadcasts and their order, reconnect, uncertain
outcomes, restart, effects after a reply) without reproducible evidence: the
replay proves each recorded response on a fresh server and nothing else. The
lift waits for all of the following, with artifacts committed under
`rust/parity/evidence/<commit>/`:

| Check | Owner | State |
| --- | --- | --- |
| Native replay of every recorded case without `--allow-unported`, as a required CI job with the report diffed; the Rust-worker interop test and one parallel `cargo test` in CI | link | [Linux parity](../.github/workflows/rust-parity.yml) and [Windows smoke](../.github/workflows/rust-windows.yml) green at [`4a0b2a849`](https://github.com/cfal/garcon/commit/4a0b2a849be57eb3652076137fee45498f456bd3); Windows green again at [`28fddbd60`](https://github.com/cfal/garcon/commit/28fddbd60ec3a59038260648905fef6450caa525). |
| Suite runner counts failed-in-both, skipped-in-both and in-process (TypeScript-only) files separately, never as equal; outcome reports committed | harness | The [runner](README.md#harness-modes) records paired launches for each required role and keeps noncomparable outcomes separate. The [discovery baseline](parity/evidence/fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40/README.md) is committed, not a lift result. |
| All server suite files on three lanes for the Rust controller with the original worker and for the all-Rust stack, plus e2e and Chromium on Local: comparable tests pass with zero contract differences; every in-process file has a reviewed Rust counterpart covering each titled scenario | harness, every owner | At [`4a0b2a849`](https://github.com/cfal/garcon/commit/4a0b2a849be57eb3652076137fee45498f456bd3), ten of twelve checkpoints have reports, not all passing; all-Rust worker-dials and Chromium are still outstanding in that run. Follow-ups planned at [`13d12abb8`](https://github.com/cfal/garcon/commit/13d12abb8ee1b719c928730bcd1a062e6bbad9fd). |
| Replay compares a workspace and SQLite snapshot after each scenario and supports a restart step; recorded cases for the Git mutation routes and more for the chat execution routes | scenarios | Disk snapshots match in all 127 scenarios at `8db83bdf9`; 28 scenarios restart on the same directories. Every `/api/v1` route has recorded cases. Limits: snapshots follow a graceful stop, and directory modes and empty directories are not recorded yet (scenarios). |
| Broadcast traces recorded from the original and compared with the Rust controller on the core suites; strict receive order used to find contract failures, not to gate independent interleavings | harness, foundation, research, agent-acp, agent-pi | At `f0f3cd561`: 169 [Local](parity/suite-traces/local), 177 [controller-dials](parity/suite-traces/controller-dials), and 176 [worker-dials](parity/suite-traces/worker-dials) golden titles; 71, 38, and 38 opt into strict receive order. These are inventory counts, not pass totals. The [trace registry](parity/suite-trace-regressions.json) has 23 recorded differences to review under ADR-033, not 23 established defects. [Accepted interleaving](parity/known-differences.md#accepted-interleaving) and [verification limits](#verification-limits) are tracked separately. |
| A disposition table per domain mapping every original unit-test file to its Rust tests, recording, suite, or a reason, with a checker that fails on a missing row; missing reconnect, event-wiring and ledger conformance tests written | agent-codex (checker), every owner | The audit covered 801 original files (7,720 tests) and found 304 rows admitting gaps and 69 unreviewed. The checker now rejects missing and duplicate rows, resolves cited tests and suites, and enforces `partial` for recognized gap text. `08f7a070d` widened the check and reclassified 20 rows (236 tests). Valid statuses are not proof that missing titles have been ported. |
| Mutation sample on ledger, execution, link and stores with every survivor killed or justified | test-warden, owners | first sample at 90669c3ff: viable mutants surviving their own crate's tests: ledger 36 of 165, execution 29 of 127 (coordinator 21 of 43), link 35 of 123, stores 44 of 141. Since then killed by named tests: link 35 of 35, ledger 33 planted variants with one documented as equivalent, stores 18 plus 23 ticket mutations, execution 8 with 21 rows remaining. A rerun of the sample at the current state by the warden is pending |
| Protocol review gate covers the Rust wire sources; protocol revision equality test; Rust counterpart of the CLI allowlist accounting test | link, interface | done: `scripts/protocol-review-gate.ts` lists the Rust wire sources, `garcon-link/tests/protocol_revision.rs` asserts revision equality, and the garcon-server remote client suite enumerates every `GarconClient` method against `CLI_OPERATIONS`. Residual: the wire source list is fixed, so a new wire module must be added to it |

After the lift: Windows and macOS smoke beyond the CI job, broader mutation
and coverage trends, pinning the Bun version of the live oracle tests.

## Architecture review follow-ups

Two read-only architecture reviews (2eb812ba1 and 6356d14f9, 2026-11-29)
found the controller and executor wall, provider isolation, the
single-threaded runtime discipline, off-thread heavy work, and the oracle
layout sound. Their findings are split by when they are paid.

Before the lift, each as its own commit with no behavior change:

| Item | Owner | State |
| --- | --- | --- |
| Linear controller startup, startup rollback, tracked startup tasks, bounded shutdown waits | research | done |
| One cleanup shared by startup rollback and shutdown in `server.rs`; every subscription in `garcon-controller` and `garcon-http` held as a `Subscription` | research, agent-opencode | in progress |
| One `ListenerSet` returning a must-use `Subscription` for the hand-rolled listener registries; one reference-retention type; runtime handles embedded in `ExecutionHandles` | research | after the last mounts |
| The native static route serves through `AssetCache`; no response compresses on the core thread | link | done |
| The process environment is installed once in `main` before any thread exists; `run_native` is safe | link | done |
| Convenience edges removed: `garcon-runtime` to `garcon-agents-common`, `garcon-contract` to `async-trait` and `tokio-util`, `garcon-stores` to `garcon-link`, `rustls` out of `garcon-base`; one Zstandard implementation in `garcon-http` | link | in progress |
| One implementation each of JavaScript truthiness, timer delay clamping, URI component encoding, abort and timeout errors | agent-pi | done |
| One process-group termination helper and logger adapter; unused `garcon-base` modules deleted; every production `expect` carries its `INFALLIBLE` reason | agent-pi | in progress |
| `garcon_interface::testing` compiled only for tests | interface | done |
| `ChatId` parsed from `&str` without a throwaway JSON value; one typed chat topic constant | interface | in progress |
| One JSON body reader and one unknown-error reply in `garcon-http` in place of the per-route copies | foundation | in progress |
| Half-wired seams: reviews started before the listener with failures propagated, tickets with the chat predicate, weak socket captures in catalog publishers | agent-opencode, agent-codex, agent-claude | in progress |

A third review (825a9f52e) confirmed the route set, the dependency edges, the
shared retention type, the embedded handles, the test-only conformance kit and
the JSON route helpers as complete, and found these still open before the lift:

| Item | Owner |
| --- | --- |
| Pull-request reviews, attention delivery and the settings broadcast run undrained detached tasks | agent-opencode |
| Carryover sweep and provider cleanup not awaited at shutdown; chat stores leak on a failed startup step | research |
| Share rendering closed before in-flight share writes, outside the bounded phase | foundation |
| The combined binary rejects `executor` in native mode; the link's TLS connector is built on the core thread | link |
| Listener registrations not yet on `ListenerSet` in the Codex, ACP and Shell crates, the coordinator and the RPC link | agent-codex, agent-pi, research |
| Fault-injection hooks reachable in production paths must be test-only | agent-opencode, research, foundation |

Children still inherit the process environment rather than receiving it
through `ChildEnvironment`, as the reviews proposed: most provider launchers
read the process environment directly, the original relies on the same
inheritance, and threading a snapshot through every launcher is reshape work.

In the reshape pass after the lift, because each moves code that sessions are
still mounting into:

- Typed errors across crates in place of `Box<dyn Error>` with a downcast table in `garcon-base` and per-route `downcast_ref` ladders. Pulled forward only if a remaining route fails its replay on an unmapped domain error.
- `garcon-controller` back to a composition root: pull-request reviews, search, Telegram and attention tracking into their own crates; `remote_client` out of `garcon-execution`; Git generation and the terminal controller out of `garcon-http`; shares in one crate.
- Module visibility: the review found about 260 modules made `pub` for
  standalone `tests/*.rs` binaries. Reassess after test consolidation.
- Single-implementation traits without a test double, the carryover type parameter threaded through the ledger, chat identifiers passed as `&str` in signatures.
- At `remove-fallback`: the seven front-door modules of `garcon-server` go, and `AssetCache` becomes single-threaded.

A structure review at ed2c7afb3 (303,000 production lines, 193,000 test lines,
284 test binaries) adds to that pass, with the test layout rule in
`RULES.md` applying to new files now:

- Before the lift: the remote-client scenarios now share one `garcon-server` test binary, and session setup runs in `garcon-link`'s WebSocket link tests (interface). The remaining tests that write an executable in the test process use `garcon_cases::fixtures::write_executable` (link, agent-codex); raw evidence logs are ignored (harness).
- At the lift, with the front door: the remaining unsupported-request markers, the front-door replay report, and the benchmark's front-door mode.
- After the lift: finish consolidating the remaining standalone test binaries to at most two per crate; one shared Bun oracle helper in `garcon-cases` in place of 165 copies of the spawn; the four thread-local test hooks replaced by constructor hooks; `garcon-agent-opencode`'s nested `src/agents/opencode` flattened; 57 `mod.rs` files converted; the crates grouped into role directories that match the structure test; the seven sidecar coverage inventories retired in favour of the tables.

<a id="open-questions"></a>

## Decisions waiting on the user

1. **Provider output:** Keep [early typed validation](parity/known-differences.md#open-questions-from-map) of malformed Claude arrays, Codex usage totals and ACP session IDs, or carry unchecked values to the shared parser? The recommendation is to keep typed validation.
2. **Existing fork target:** [Bun deletes an existing target after exclusive creation fails](../server-agents/common/src/forking/fork-jsonl.ts#L479); [Rust takes ownership only after creation succeeds](garcon-agents-common/src/forking/fork_jsonl.rs#L628). Keep the native behavior and decide whether to correct Bun too.
3. **Older workspaces (ADR-014, ADOPT.09):** Confirm [refusal with a one-time upgrade through Garcon 0.4.2](DECISIONS.md#adr-014-only-current-version-workspaces) instead of porting old migrations. The [current-format adoption evidence](garcon-ledger/tests/cts-coverage.md#L394) is in place; this closes ADOPT.09.
4. **CLI loopback proxy:** Both stacks currently honor `HTTP_PROXY` unless `NO_PROXY` excludes loopback, bearer included ([HTTP policy oracle](garcon-cli/tests/oracles/http-policy.ts#L1659)). Recommend bypassing proxies for controller and gateway loopback requests.
5. **Allocator:** No server-level stall was observed. Keep the allocator and run the [fork timing test](garcon-agent-claude/src/fork_transcript/tests/long.rs#L126) in its own process; the [mounted long-chat check](../integration-tests/tests/server/long-chat-responsiveness.test.ts#L23) covers server responsiveness.
6. **View rotation (L02.05):** Amend the [catalog](../docs/transcript-ledger-v5-cts.md#L317) to name manual native Reload and explicit Clear as the only rotation paths. [Both rotate; in-place handoff does not](garcon-ledger/tests/cts-coverage.md#L284).
7. **Same-view restart (A07):** Approve resetting the shared SPA's resend opt-out after a confirmed restart even when the view ID is unchanged. The [server test](../integration-tests/tests/server/persistence-lifecycle.test.ts#L325) shows both controllers already recompute the candidates.
8. **Redaction on both stacks (OBS.01, TEST.09):** [Handoff compaction](garcon-ledger/tests/cts-coverage.md#L546) echoes prompt text in warnings and the 502; the [generic history-read log](garcon-ledger/tests/verification-notes.md#permanent-warnings-tlv5-obs01) echoes its cause. The audit found raw error text at 50 of 119 warning paths on at least one stack; both rows stay partial pending the redaction decision.
9. **Unowned Codex completions (L07.05):** Both stacks [drop raw unowned completions silently](garcon-ledger/tests/cts-coverage.md#L311). Decide whether to add a pinned, content-free warning to both.
10. **Known differences:** Review [JSON depth, 3,072 versus 40,000](parity/known-differences.md#L50), the [audit-row lone surrogate](parity/known-differences.md#L89), and the [two rejected-upload 413 behaviors, ACP exit drain, and ledger staging/deletion log detail](parity/known-differences.md#release-and-transport-behavior).
    Rust allows ACP up to 100 ms to drain where Bun never waits; an exact Unix drain is possible, but Windows would need a separate mechanism.
11. **Test rigor (OBS.04, TEST.01-05, TEST.08):** Non-blocking for the port unless an audit exposes a native difference. [TEST.03](garcon-ledger/tests/cts-coverage.md#L540) still has 27 browser-suite content-identity assertions to convert.
12. **Process:** Allow a scratch branch for [Windows CI](../.github/workflows/rust-windows.yml) iteration under the [worktree policy](DECISIONS.md#adr-025-each-session-works-in-its-own-worktree)? Rename ["planted bug"](RULES.md#tests) to "mutation check"?

## Out of scope

- The SPA in `web/` and the native client in `native/`.
- Removing the TypeScript original from the tree; it stays as reference until
  the user decides otherwise.
- Wiring `cargo-mutants`; mutation checks stay manual per unit.
