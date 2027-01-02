# Modus Operandi

This is the operating model for how engineers design, implement, review, and evolve code in this repository.

## Key Directives

- If there was a design doc, ALWAYS re-read it after compaction.
- `docs/transcript-ledger-v5-design.md` is the governing transcript design; re-read it before changing transcript, ledger, history migration, provider publication, paging, replay, or transcript UX behavior.
- Before changing execution, executor services, provider configuration, or their UI, read `docs/executor/transport.md`, `docs/file-structure.md`, and the relevant contract under `docs/executor/` or `docs/providers.md`. Current contracts supersede historical executor proposals.
- Before changing `garcon-cli`, runtime discovery, or HTTP APIs used by the CLI, read `docs/cli.md` and `docs/executor/cli.md`. Executor CLI forwarding is part of the CLI contract, not optional follow-up work.
- Before changing `crates/` or a controller route the Rust server serves, read `docs/rust/README.md`, `docs/rust/RULES.md`, `docs/rust/DECISIONS.md`, and `docs/rust/MAP.md`; before anything that runs on or leaves an event loop, a SQLite call, or shutdown, also read `docs/rust/EVENT-LOOP.md`. Verify the native path with owning-crate tests, `garcon-cases`, `bun run parity:replay:native`, and native integrations as applicable.
- Rust is the behavioral authority. Implement server, provider, and CLI features and fixes in `crates/`, updating `contract/` and `web/` for shared DTOs and UI when needed.
- Always git clone dependencies into /tmp to inspect if necessary
- ALWAYS refer to Svelte 5, either docs or by cloning the repo, to make sure we're following best practices and canonical patterns
- DO NOT add to tech debt. It is CRITICAL that we keep the architecture clean and rational, even if that means taking longer to fix or refactor what we're working on.
- Use `bun` instead of `npm` or `npx`.
- From the repository root, build with `cargo build --release -p garcon-controller -p garcon-executor`, then run `target/release/garcon-controller --port 0` with a timeout to validate that the server can compile and start iff there have been code changes.
- DO NOT kill or pkill any running server processes. When testing, always start a NEW server on a different port (e.g. `--port 0` for random or a specific unused port). The user's primary server must never be disrupted.
- Run `bun run test` to validate your changes
- Put new backend, provider, and CLI unit tests in their owning Rust crates under `crates/` and black-box integration tests in TypeScript under `integration-tests/`.
- DO NOT use `sed`, remove items using tools if needed.
- DO NOT stop until the goal has been achieved
- DO NOT run git commands that modify the git tree, treat it as read-only unless instructed.
- DO NOT run tests in the background and sleep for variable amounts of time to wait for them to complete, simply run them in the foreground instead.
- DO NOT run the same tests again and again to grep for different output. Instead, forward 2>&1 and `tee` the cargo test to a /tmp file, and grep from it after.
- DO NOT consider backwards compatibility, as the server and client are always distributed together.
- DO NOT use emojis
- Never commit real transcripts or excerpts; durable transcript fixtures must replace all content and identifying values with deterministic generic content and synthetic identities while preserving only the required structure.
- Keep Garcon core lean and agent agnostic. All agent-specific runtime, dependencies, storage, native-history parsing, and translation code must stay in its own `crates/garcon-agent-<id>/` crate behind the `garcon-interface` ports, with shared provider-side facilities in `crates/garcon-agents-common/` and the shared ACP client and runtime in `crates/garcon-agents-acp/`; `crates/garcon-executor/src/default_agent_integrations.rs` is the only core provider import point. The authoritative provider-neutral transcript ledger is `crates/garcon-ledger/`, one SQLite database per chat. Provider-neutral transcript search, its separate derived workspace database, and its workers live in `crates/garcon-search/`.
- `chats.json` owns chat existence, enumeration-required configuration and current bindings, and fixed-size cross-chat relations. Each per-chat ledger owns only that chat's ordered transcript. `chat-metadata.json` is derived preview/list cache; cold or growing per-chat detail may use separate metadata only when workspace enumeration does not require it. `crates/garcon-chats/` owns the registry and the metadata cache; `crates/garcon-ledger/` owns each per-chat ledger.
- Add provider capabilities as nullable facets on `garcon_interface::integration::AgentIntegration`, like `forking`, not as optional methods on an existing facet. Optional methods force per-call guards in core and hide capability differences from the conformance kit.
- Each shipped provider lives in a provider crate: `crates/garcon-agent-claude/` and `crates/garcon-agent-codex/` are the reference integrations, alongside `crates/garcon-agent-pi/`, `crates/garcon-agent-opencode/`, `crates/garcon-agent-cursor/`, `crates/garcon-agent-antigravity/`, `crates/garcon-agent-amp/`, `crates/garcon-agent-factory/`, `crates/garcon-agent-fx/`, `crates/garcon-agent-shell/`, and `crates/garcon-agent-direct/`, which holds the three direct API integrations (OpenAI Chat Completions, OpenAI Responses and Anthropic Messages compatible) and their shared runtime.
- Cursor is a best-effort provider: unit coverage only, no scripted-model tier. Do not assume scripted or live coverage when changing it.
- OpenCode (`crates/garcon-agent-opencode/`) has pinned real-binary scripted-model coverage (the exact `opencode-ai` binary behind the shared fake Chat Completions model, fully isolated from user config, auth, and sessions; Linux-only) plus a credential-backed DeepSeek restart smoke. The runtime spawns one `opencode serve` process with a process-wide `/global/event` stream; the scripted event-stream suite checks readiness, retry ownership, and prompt-part correlation. The runtime watches the process for its lifetime. If it dies after readiness, the runtime immediately retires the cached instance, fails active turns exactly once, disarms the unavailability cooldown, and respawns on the next demand. It fences in-flight start and resume admissions by instance identity so a retired instance cannot register sessions, publish activation, or receive prompts.
- Pi is a first-class provider with a scripted-model integration tier (deterministic fake-model coverage through the real pinned Pi CLI), same class as Claude and Codex. Its transport is the long-lived Pi RPC process; steering lands at the tool-call boundary.
- Antigravity (`agy`, `crates/garcon-agent-antigravity/`) has a scripted-model integration tier: the exact pinned CLI from `scripts/install-antigravity-cli.ts` (`ANTIGRAVITY_BIN`) runs behind `FakeGeminiModel` through `GOOGLE_GEMINI_BASE_URL`, fully isolated from user config and Google sign-in. It uses one ACP stdio process per session through the shared runtime in `crates/garcon-agents-acp/`. Cancellation is cooperative (`session/cancel`), and upstream model failures arrive in-band as a marked message chunk; see `docs/antigravity.md`.
- Vercel fx uses the selected executor's native profile. Verify changes with the pinned `FX_BIN` and an isolated `FX_HOME` against the scripted model. Its ACP steering delivers input to an existing turn rather than superseding it; see `docs/fx.md`.
- Keep execution state ephemeral. Queue entries, pending user inputs, and the command ledger live only for the server process lifetime; restart intentionally starts them empty and must not replay or recover them from disk. Cross-provider ownership transfers and deletions are the durable exception, recorded in `crates/garcon-chats/src/agent_ownership_journal.rs`, not queue recovery. The per-chat SQLite transcript ledger in `crates/garcon-ledger/` is durable conversation state; the workspace-wide SQLite search index in `crates/garcon-search/` is separate, derived, and rebuildable.
- Keep the controller and worker event loops responsive. Work proportional to a whole transcript or native history (ledger staging, seeding, copying, and deletion; native-history parsing; JSONL forks; token estimation and fitting) runs in bounded steps separated by event-loop turns or on a worker; one synchronous pass over a long chat stalls every browser socket, heartbeat, and executor link. Run a pure whole-transcript transform, such as rendering an export, a share, or a handoff artifact from stored rows, on a `TaskWorker` (`garcon_base::task_worker`): feed it rows as the ledger stores them and take its output as bytes, so the loop neither decodes nor serializes the transcript. Split work that must touch loop-owned state or arrives incrementally from I/O with a named `EventLoopSteps` (`garcon_base::event_loop`), one instance per operation shared by its consecutive passes, so a step that holds the loop for 50 ms or more is logged with its operation. Both processes log event-loop stalls of 250 ms or more with the activities that were running, tracked by `ActivityTracker::track_activity` (`garcon_base::event_loop_stalls`). `integration-tests/tests/server/long-chat-responsiveness.test.ts` guards this in every execution lane. Never block either loop on a cold SQLite open or close, a multi-fsync write, a checkpoint, or an unbounded transcript scan; `docs/rust/EVENT-LOOP.md` says which work stays on the loop and which primitive owns the rest.
- Chat busy-ness has exactly two public questions: use `owns_execution` on the execution coordinator for exclusive access to a chat's transcript or view, and `ChatProcessingActivity::phase` in `garcon_chats::chat_processing_activity` for whether the user should see a turn running. Do not add an ownership boolean, public coordinator predicate, or ad hoc check combining ownership, provider running state, and reservations. Such checks previously made fork and reload guards contradict each other. If a predicate must be added or widened, update the tests in `crates/garcon-execution/tests/cases/execution_api_contract.rs` in the same change.
- Use the official Claude Agent SDK as the primary reference when changing the Claude integration. It is not a complete source of truth because Garcon adds lifecycle requirements such as provider-neutral queue ownership, but its protocol, process, control, and cleanup behavior should guide the implementation.
- When a provider's stream behavior is ambiguous, check its upstream SDK before inventing local semantics. The Python Agent SDK's inline comments and issue references document Claude CLI protocol rationale (turn versus run boundaries, task lifecycle frames versus `background_tasks_changed` snapshots), and its CHANGELOG maps each release to the bundled CLI version whose behavior it describes. Compare that against the CLI version Garcon runs.
- Clone references into /tmp pinned to a commit, and cite file plus line as permalinks at that commit in design docs, so the citation survives upstream drift:
  - https://github.com/anthropics/claude-agent-sdk-python - the readable mirror of the closed-source TypeScript SDK; its comments state where they mirror the TypeScript implementation, so treat it as authoritative for both.
  - https://github.com/openai/codex - codex-rs holds core, rollout, and app-server behavior; verify fake-server and scripted-model assumptions against the pinned clone, not memory.
  - [https://github.com/anomalyco/opencode](https://github.com/anomalyco/opencode) - SDK contained inside

## Comment Style

Agents copy whatever already exists, so a comment explaining a workaround spreads, goes stale, and is then trusted over the code. The codebase carries no comments, and agents do not add them.

- DO NOT add comments, including doc comments (`///`, `//!`, `/** */`), unless the user explicitly asks for them. Put rationale in the commit message, the PR description, or a design doc.
- Make the code say it: rename, extract, add a type, or reshape the code instead of annotating a surprise. Encode a constraint such as "do not remove" or "keep in sync with X" as a type, test, or lint, never as prose.
- When touching code, delete any comment that appears. Never restore one.
- Exceptions, and only these:
  - Legal or license headers.
  - Comments that a tool requires: `// SAFETY:` blocks (`clippy::undocumented_unsafe_blocks`), `/// # Safety` sections on `unsafe fn` (`clippy::missing_safety_doc`), `@ts-expect-error`, `eslint-disable`, `prettier-ignore`, and `svelte-ignore` directives, `/// <reference>`, bundler hints such as `@vite-ignore`, and JSDoc type tags (`@typedef`, `@type`, `@param`) in `.js` files that `checkJs` type-checks as roots of their nearest TypeScript project (selected by `files` or `include`). Prefer `.ts` for new files.
  - Suppressions keep the rationale and durable reference required by the Quality Gate and Accessibility Baseline, and are allowed only when the rule is faulty, pedantic, or style-only. Never suppress a rule that protects correctness or safety.
  - Non-obvious behavior forced by an outside dependency, platform, vendor, or protocol that cannot be reshaped, with an issue or RFC link. Surprises in our own code never qualify.
- When the user does ask for a comment, keep it concise, in third-person declarative form (eg. "Executes the provided command."), with no separator lines, emojis, or enumerated steps.

## WebSocket and API Contract Discipline

- Protocol payloads must be typed on both sender and receiver paths.
- Message type names and fields must be stable and explicit.
- Add contract tests when introducing/changing payload shape.

Required for every WS/API contract change:

- Update type definitions.
- Update sender and receiver logic.
- Add or update tests.
- Add migration note in PR description if behavior changed.
- Within a chat, `chat-messages` precede the emitting turn's terminal-driven `chat-processing-updated`, `chat-session-stopped`, and `agent-run-finished`/`agent-run-failed`; the server-event-wiring task queue enforces this, and new per-chat lifecycle broadcasts must be scheduled through it, not emitted synchronously.

## Tool Use Contract Discipline

- Normalize tool-use messages on the server side before they cross the shared boundary.
- Keep the client provider agnostic at the registry and renderer layers.
- Map generic cross-provider tools to shared canonical message types such as `bash-tool-use`, `read-tool-use`, `edit-tool-use`, `write-tool-use`, `web-search-tool-use`, and `web-fetch-tool-use`.
- When a provider emits a tool that cannot be represented cleanly as an existing generic tool-use message, add an explicit provider-specific shared message type instead of leaking the raw provider tool name into the client.
- Name provider-specific tool-use messages with an explicit provider prefix, for example `amp-oracle-tool-use`.
- Do not ship known tool behavior through `UnknownToolUseMessage`.
- Do not add or preserve client parsing or rendering paths that depend on `unknown-tool-use` for known tool families.
- Do not key frontend display behavior off `UnknownToolUseMessage.rawName`.
- Keep agent-specific translation logic inside the owning `crates/garcon-agent-<id>/` crate, behind the `garcon-interface` ports.
- Keep rendered tool-use messages, including explicit provider-specific variants, in the Rust and TypeScript versions of the shared contract.
- Keep tool display action labels in `web/src/lib/chat/tools/tool-display-registry.ts` as canonical English provider vocabulary unless a dedicated localization project changes the registry and its tests.

Required for every known tool-use addition or change:

- Update both `crates/garcon-contract/` and `contract/chat-types.ts` with the explicit message variant, including parser support and union membership.
- Update the converter in the owning `crates/garcon-agent-<id>/` crate to emit the explicit variant instead of an unknown tool-use message.
- Update frontend display contracts and registry entries to resolve by message `type`, not agent raw name.
- Add or update converter tests, shared round-trip tests, and frontend rendering tests.
- Remove any client-side aliasing or raw-name rule that the new explicit type replaces.
- Bump `EXECUTOR_PROTOCOL_REVISION` in `crates/garcon-link/src/rpc_protocol.rs`: rendered messages cross the executor link.

## Clean Code Rules (Practical)

### Server Ownership

The shipped server is the Rust workspace under `crates/`; `docs/rust/MAP.md` inventories its crates and `docs/file-structure.md` the full layout. Do not recreate the retired top-level paths.

- `crates/garcon-controller/` owns application policy, durable controller state, composition, startup and shutdown, and the workspace lease. `crates/garcon-http/` owns the HTTP APIs and browser WebSocket delivery. `crates/garcon-execution/` owns chat execution, scheduling, and controller-side orchestration of executors.
- `crates/garcon-runtime/` owns executor services; `crates/garcon-executor/` composes the worker and hosts provider integrations. Local and remote executors use the same runtime capabilities.
- Chat-facing orchestration lives in `garcon-execution` and `garcon-controller`. Provider implementations stay in `crates/garcon-agent-<id>/`, never in a core crate.
- `crates/garcon-remote-client/src/remote_client/` implements `ExecutionRuntimeApi` over RPC; `crates/garcon-executor/` dispatches onto the injected runtime; `crates/garcon-link/` owns the shared encrypted channel and wire protocol.
- `crates/garcon-base/` contains backend primitives. `garcon-runtime`, `garcon-link`, and `garcon-executor` must not import controller modules, and `garcon-base` must import none of those owners. Only `crates/garcon-executor/` composes concrete runtime services with remoting. `crates/garcon-composition-tests/tests/composition/workspace_structure/roles.rs` enforces the role split.
- Keep browser/server DTOs in sync between `crates/garcon-contract/` and the top-level `contract/` used by the web app.
- Use executor terminology for execution targets and `executorId` for their identities. Graph nodes, DOM nodes, and linked carryover nodes are unrelated concepts.

### Remote Executor Contract

Every execution, executor-service, and related UI change must account for Local and remote executors, not just Local.

- Route executor operations through the selected `ExecutionRuntimeApi` (`garcon_interface::execution_runtime`), including Local. Paths, symlinks, native sessions, executables, environment, and `localhost` belong to that executor. Repository and model-generation targets can differ.
- Qualify executor-owned resources and their caches, recents, and recovery drafts with `executorId`; scope ephemeral handles to their declared runtime/session/binding. Capture the owning panel or operation's target, not global chat selection. Fence dispatch and publication across awaits; never retarget stale work or fall back from an explicit remote to Local.
- Treat readiness and capabilities per executor, independently of browser WebSocket connectivity. An unavailable executor must not block controller startup or healthy hosts. Preserve unavailable selections and drafts; invalidate affected catalogs and revalidate execution admission on every submit path without gating controller-only actions. Empty success is not an offline result.
- Reuse the paired Noise lanes in both dial directions; a worker may have no reachable inbound HTTP endpoint. Primary owns authority, execution, producers, terminals, credentials, and Git quick summary; bulk carries Files bodies/listings, other Git/GH, history, and large-capable reverse CLI. Classify every RPC and CLI route explicitly. Bulk never falls back to primary, and bulk loss never retires healthy primary. Fence old receivers before lane-local reconciliation, bind bulk to its parent generation, and keep shared admission/queue reservations across replacements. Liveness observes authenticated progress separately per lane. Do not add channels, schedulers, or replay as incidental feature work.
- Bump `EXECUTOR_PROTOCOL_REVISION` in `crates/garcon-link/src/rpc_protocol.rs` in any change to what the controller or worker sends or accepts over the link. Builds of one release share a package version, so without the bump a mismatched controller and worker pass the handshake and fail mid-session.
- Each commit touching a curated wire source must bump the revision or include a `Protocol-Unchanged: <reason>` trailer explaining why the wire contract is unchanged. Run `bun scripts/protocol-review-gate.ts <base>` before review; a trailer is not a substitute for a required bump.
- Each disconnected socket retires its session; there is no transport replay. Continuity lives at the application layer: producer notifications and lost launch outcomes resume through the worker's producer relay (`crates/garcon-executor/src/producer_relay.rs`), journaled RPC replies through its `RpcReplyJournal` (`crates/garcon-link/src/rpc_journal.rs`), and a request is sent again only when the worker proves it never arrived: a journaled call by its per-session sequence number, a launch by its relay's record of the launches it received. Classify every new RPC method in `RpcContinuity` (`crates/garcon-link/src/rpc_protocol.rs`): resources that end with their session stay `session`, and cleanup of a resource that outlives its session, such as a fork, a path preparation, or a producer binding, is `journaled`. Timeout, cancellation, and lost replies without a journal record are not rollback or proof of non-execution. Preserve definite versus unknown outcomes; retries require the operation's existing idempotency and generation guarantees. Start/resume/compaction have no implicit RPC deadline.
- Worker processes outlive connection authority. Disconnected native turns may continue. Within the reconnect grace the executor is `reconnecting`: calls wait for the replacement session within their own deadlines, except that an interactive operation holding a chat or queue-control lock bounds its waits by one `interactiveDeadline()` (`garcon_base::interactive_deadline`) taken when it asks for the lock (its calls pass it as `dispatchDeadline`, and a turn's preparation does not count against it; read-only calls also end near it; background work passes none), runs stay active, pending permissions stay pending, Stop is delivered after resume, and the next session resumes each transcript binding from the controller's last received sequence number; retained output beyond the relay budget drops oldest rows first and surfaces as one gap notice. After the grace, or when the worker restarted, fence old publication and permissions, preserve native busy guards, report uncertainty, and retain explicit native Reload recovery. Remote PTYs survive browser/controller disconnects and restarts while the worker survives; preserve bounded terminal replay, not transport replay. Local shares the controller's process lifetime.
- Handle late success and failure against the captured operation. Clean up late remote resources only through their originating session, never a replacement; a journaled cleanup call that session loses is reconciled with the same worker instance, never another. Cancellation must not release process-owned mutation locks or admission while the underlying work remains unsettled.
- Provider profiles remain controller-owned; assignments and revisions gate execution and credential release on Local and remote executors. Derive reverse-RPC origin from the authenticated connection. CLI access is a separate, default-off workspace-wide grant. Revocation cannot erase disclosed credentials or undo admitted work.
- Reuse executor reference-publication guards when changing durable references or deletion. Retain protection through failed or uncertain writes; do not equate an in-memory change with durable removal or publish configuration grants before durability.

### CLI Forwarding Contract

Every CLI command and CLI-facing API change must account for both the controller's private CLI listener and the executor's private gateway. Working only against the controller is incomplete.

- Keep the native CLI HTTP-only over authenticated local IPC, and command logic transport-agnostic. The executor gateway forwards allowlisted requests over the existing Noise connection via `controllerCli.request` (`crates/garcon-link/src/rpc_protocol.rs`); the dispatcher invokes the same controller handlers with delegated authority. Do not require worker access to the controller's web listener, add a generic proxy, or duplicate command implementations on the worker. The gateway is `crates/garcon-executor/src/cli_gateway.rs` and the controller dispatcher is `crates/garcon-http/src/controller_cli_routes.rs`.
- When adding or changing a client HTTP operation, review `CLI_OPERATIONS` and envelope validation in `crates/garcon-link/src/cli_protocol.rs`, gateway adaptation, and controller dispatch together, and bump `EXECUTOR_PROTOCOL_REVISION` when forwarded operations or payloads change. Keep exact method/path allowlisting, typed payloads, executor-target validation, lane and mutation classification, deadlines, admission pools, and encoded request/reply bounds aligned. Reserve HTTP lane admission before reading uploads; preserve primary short-call capacity and fence both parent and actual reply lane. A new controller route is not automatically available through the gateway; never widen forwarding to arbitrary routes or settings payloads.
- Derive CLI origin from the authenticated executor link and enforce the current default-off `allowControllerCli` grant (`allow_controller_cli` on the executor configuration in `crates/garcon-stores/`). Preserve delegated-executor principals, session/authorization checks, and reply-publication guards. Never substitute Local authority, trust caller-supplied origin, or copy controller credentials to workers. The controller grants Local CLI authority only on a verified private stream, never on the browser listener.
- Keep origin separate from execution target. New starts, standalone catalogs, and native-session lookup use authenticated `defaultExecutorId`; existing-chat operations use the chat's owning/target executor and ownership fences. Resolve cwd and read stdin/write output files where the CLI runs. Do not interpret worker paths on the controller or silently replace an omitted executor with Local.
- Preserve endpoint identity, the captured controller `serverInstanceId` (`server_instance_id`), and RPC-session fencing through dispatch, polling, and operation-specific recovery. Verify peer and endpoint generation on each opened local stream before sending HTTP; keep the controller-instance header mandatory on every operation. Forward application status, JSON errors, and supported retry metadata without gateway-specific success envelopes. Disconnects, cancellation, or undeliverable mutation replies may mean unknown outcome; never add gateway replay, automatic retargeting, or retries outside the operation's existing identity guarantees.
- Discovery/configuration changes must preserve inherited config-root/role selection for controller and worker provider/PTY children, including gateway startup failure without fallback. Generated follow-up commands and explicit ticket retries must carry the resolved selector; switching from executor to controller changes authority and ticket retry identity. Update `docs/cli.md`, the executor CLI contract, and linked agent skill instructions when syntax or behavior changes.

### General

- Name by domain intent, not implementation detail.
- Keep functions small and single-purpose.
- Avoid boolean-flag overload APIs; prefer specific methods.
- Avoid duplicated business logic across components.
- Avoid "magic strings" crossing module boundaries without types/constants.
- Remove dead paths quickly.

## Quality Gate

A task is not complete until:

- Scope and ownership are clear.
- New code follows Svelte 5 canonical patterns.
- Side effects are justified and cleaned up.
- Contracts are typed and tested.
- No un-rationalized `svelte-ignore` additions.
- Validation commands pass.

### Recorded UI Acceptance

For a UI-affecting change, including server changes, add or extend a journey that demonstrates the expected result. Pair `integration-tests/tests/acceptance/<id>.test.ts` with an entry in `integration-tests/acceptance/catalog.ts`. Map the UI and server domains in `paths` and declare extra binaries. Run `bun run acceptance --scenario <id> --record` and review the clip. Include the evidence and remaining manual checks in the PR.

### Pre-Merge Checks for Chat UX

- Rapidly switch chats while queue and processing states change; verify dock and composer position remain stable.
- Verify no focus jump or scroll jump regressions on chat switch.
- Verify background-chat events still update intended caches and previews.
- Verify all submit paths (click, Enter, shortcuts) obey the same validation rules.

## Regression Tripwires

- Do not remount heavy/stateful chat UI on chat switch unless required for correctness.
- Avoid keyed remounts for composer and dock regions; prefer explicit state reset on identity change.
- Keep keyboard and button submit gates identical. If UI disables submit, Enter and shortcut paths must enforce the same predicate.
- Treat WebSocket handlers as per-socket. Guard against stale socket close/open races.
- For chat events, test the dispatcher and the handlers in `lib/chat/sync/` together.
- If adding per-chat caches/maps in UI state, define and implement explicit pruning lifecycle.
- Any change that can move layout during chat switch must include a rapid-switch manual verification note.
- Never name a local variable `state`, `derived`, or `effect` in `.svelte` files -- these shadow Svelte runes and cause silent compilation errors.

## Refactoring Policy

Refactor when:

- a file becomes multi-responsibility.
- effect logic grows hard to reason about.
- protocol assumptions are duplicated.
- regression risk increases due to complexity.

Refactoring rules:

- preserve behavior with tests.
- move in small increments.
- do not intermingle unrelated refactors with feature changes unless required for correctness.

# Rust Server Development

`crates/` is the shipped server. The lints in `Cargo.toml`, `crates/garcon-composition-tests/tests/composition/workspace_structure.rs`, and the checks at the end of this section enforce these rules. `docs/rust/EVENT-LOOP.md` explains the event loop and storage boundary, and `docs/rust/RULES.md` the Rust engineering rules.

## Single-Threaded Runtime And State Ownership

- Both `Controller` and `Executor` run on a dedicated single-threaded `current_thread` Tokio runtime with a `LocalSet`, on a thread with the 8 MiB `SERVER_STACK_BYTES` stack (`garcon_base::runtime_thread`). `garcon-controller` runs Local as a managed `garcon-executor` child process with a loop of its own (ADR-037).
- Own loop state with `Rc`, `Cell`, and `RefCell`, never with `Arc<Mutex<_>>`; `Arc` and `Mutex` are only for state shared with worker threads, the link, or FFI. Never hold a `RefCell` borrow across `.await` (`clippy::await_holding_refcell_ref` is denied). Express an async port as `#[async_trait(?Send)]` behind `Rc<dyn Trait>`.
- On Windows, hold the refcounted 1 ms `HighResolutionTimerGuard` (`garcon_base::timer_resolution`) whenever timers must stay precise: `run_on_server_thread` holds one for the life of the server thread, and `Controller::start` holds one for the controller's lifetime through shutdown and ledger retirement.

## Event-Loop Responsiveness And Storage

Never block the controller or executor loop on a cold SQLite open or close, a multi-fsync (`FULL` or `EXTRA`) SQLite write, a synchronous WAL checkpoint, an unbounded transcript or history scan, whole-transcript serialization, compression, or a synchronous directory or `PATH` walk.

- Per-chat ledgers (`garcon-ledger`, `TranscriptLedgerStore::new_managed`): warm `WAL`/`NORMAL` commits and bounded reads stay synchronous on the controller loop (`PRAGMA busy_timeout = 0`, `PRAGMA wal_autocheckpoint = 0`), so `publish()` returns committed without yielding across its commit consumers (ADR-035). Cold open and probe, idle eviction, explicit close, `.trash` deletion, abandoned-staging cleanup (`CloseStaging::DiscardAbandoned`), `HandoffFull` checkpointing, coalesced off-loop `PASSIVE` checkpointing, bounded staging batches, and `last_run_outcome` paging all run off the loop behind incarnation-keyed residency, loop-local `LedgerPin`s, and the in-memory view mirror. All four transcript scans (`last_run_outcome`, handoff `rows_after`, `read_resend_candidates` and `resend_candidates_through`, `compose_input_prompt`) must stay bounded, in `O(1)` or paged steps. External writer lock contention fails fast with `422 TRANSCRIPT_UNAVAILABLE`; never raise the warm `busy_timeout` or re-enable `wal_autocheckpoint`.
- Worker-owned SQLite stores: the singleton `FULL`-mode controller databases (`tickets.sqlite` in `garcon-stores::private_sqlite`), the derived search index (`garcon-search`), and provider native SQLite logs (`garcon-agent-shell`) run only on off-loop worker threads, with bounded admission, panic containment, and physical handle closure joined before any file or directory removal and before the workspace lease is released. The same rule governs `PATH` probes.
- Choose the off-loop primitive by the work:
  - `TaskWorker` (`garcon_base::task_worker`) for a pure CPU or serialization transform over stored rows or large payloads (exports, shares, token fitting, handoff artifacts): feed raw stored rows, return encoded bytes, and drop deep trees off the loop.
  - `EventLoopSteps` (`garcon_base::event_loop`) for an incremental I/O stream or passes that must touch loop-owned `Rc`/`RefCell` state: share one named instance across the consecutive passes. A pass of 50 ms or more is logged with its operation, and the runtime watchdog (`garcon_base::event_loop_stalls`) logs stalls of 250 ms or more.
  - `tokio::task::spawn_blocking` for a bounded synchronous operating system, filesystem, or CPU call (`canonicalize`, a `which` probe on `PATH`, asset compression). Never detach a `spawn_blocking` task that holds a workspace or chat file handle across teardown or rename.

## Ordering, Teardown And Custodial Safety

- Match the observable per-chat, per-socket contract order (ADR-033), not cross-chat scheduler interleavings. Use `microtask_hop` or `spawn_started` only where a documented contract or shutdown-registration boundary requires it; never add speculative hops.
- A mutation that must outlive its request is spawned on a `TaskTracker` owned by its service, never with a bare `spawn_local`, and is drained during orderly teardown.
- Shutdown seals admissions, drains background producers and the commit and wiring queues, physically closes and joins every SQLite writer, read-only `activity` worker, and `PASSIVE` checkpoint connection (`LedgerRetirement`), and releases the `ControllerLease` last. Withhold the lease only on unproven physical storage custody (`LedgerNotDrained`, `SearchIndexNotReleased`). On Windows, every SQLite and file handle on a chat or session directory is closed and joined before a `.trash` rename or unlink.
- Return a typed `Result` on every recoverable path (ADR-034). No `unwrap`, `expect`, `panic!`, or `unreachable!` without an update to `PANIC_SITES` in `crates/garcon-composition-tests/tests/composition/workspace_structure/panic_sites.rs`; where a reason is wanted, it goes in the `expect("...")` message. Silence a lint with `#[expect(lint, reason = "...")]`, never `#[allow]`. Every `unsafe` block carries `// SAFETY:`.

## Crate Architecture, Design Hygiene And Verification

- Keep crate edges strictly acyclic and one-way (`docs/rust/MAP.md`, `workspace_structure/roles.rs`). Keep modules and items `pub(crate)` or private unless another crate calls them. Prefer dependency injection over a `#[cfg(test)]` thread-local hook in a production module; `TEST_SEAMS` in `crates/garcon-composition-tests/tests/composition/workspace_structure/test_seams.rs` counts the `cfg(test)`, `cfg(not(test))`, and test-support seams in production code and may only fall. Confine `garcon_js` semantics (`Opaque`, `Number`, `utf16`, lone-surrogate handling) to genuine JavaScript, wire, and disk contract boundaries, not internal Rust state.
- Verify a Rust change with `cargo fmt --all --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test` for the owning crate and its dependents, including `cargo test --locked -p garcon-composition-tests --test composition workspace_structure` for manifest or boundary changes. Edit `garcon-cases` tables directly and verify that a planted regression fails its native witness.
- Run the relevant native `integration-tests` and `bun run parity:replay:native` scenarios on the pinned Bun 1.4.3 for affected public boundaries. Run `bun scripts/protocol-review-gate.ts <base>` before review and the `storage_decision_gate` with `--option-a` when controller storage residency, pragmas, scans, or loop scheduling change.

# Frontend Development

## Mission

`web/` must remain a clean, canonical Svelte 5 codebase with clear architecture, explicit contracts, and low maintenance cost.

## Non-Negotiables

- Use canonical Svelte 5 patterns.
- Preserve separation of concerns.
- Favor explicit contracts over implicit behavior.
- Optimize for maintainability over short-term speed.
- Prevent tech debt, do not defer obvious structural problems.
- Leave code better than it was found.
- Theme all UI with semantic design tokens (`background`, `foreground`, `muted`, `card`, `border`, `accent`) and avoid hard-coded color utility palettes in app surfaces.
- For domain/status/provider color accents (for example provider tags, unread indicators, warning states), define semantic intent tokens in `app.css` and consume those tokens in components instead of hard-coded palette classes.
- Use the global `transient-backdrop` class for modal, dialog, drawer, and overlay-sidebar scrims instead of local color or blur utilities; exclude interaction-only layers and opaque surfaces.
- Keep dialog and mobile-surface form controls at a computed font size of at least 16px on touch devices to prevent iPhone Safari from zooming on focus.

## What "Good" Looks Like in This Repo

- UI components are small and focused.
- Stateful behavior is isolated into stores/services with clear ownership.
- Effects exist only where side effects are unavoidable.
- Data flow is obvious from parent to child and from event to handler.
- Protocol contracts are typed and tested.
- Accessibility and keyboard behavior are first-class.
- Performance budgets are actively guarded.

## Architecture Map and Ownership Boundaries

### UI Layer

Location: `web/src/lib/components/**`

Responsibilities:

- Render state.
- Handle local interaction.
- Delegate side effects and business logic to stores/services.

Rules:

- Components do not own cross-feature business logic.
- Components do not duplicate backend mutation logic if a parent/store owns it.
- Prefer composition over one large "god component".

### State And Domain Placement

Location:

- `web/src/lib/<domain>/<concern>/**` -- reusable feature-domain state, controllers, services, and pure behavior
- `web/src/lib/stores/*.svelte.ts` -- app-wide state with no stronger dedicated domain owner
- Component-private state classes live beside their owning component

Responsibilities:

- Domain state and transitions.
- Reusable, testable logic.

Rules:

- Domain ownership determines source placement. Rune usage, root construction, or context provision does not by itself place a module in `lib/stores`.
- Once a dedicated domain home exists, keep that domain's reusable state and behavior together instead of splitting it between the domain and flat stores.
- New domains always use `lib/<domain>`. Do not create a new `lib/stores/<domain>` directory. Any surviving store-domain directory is grandfathered only until that domain migrates and must not gain new files.
- Root-owned lifetime is expressed by root construction and typed context.
- State used by exactly one component subtree stays beside that component.
- Components may import domain modules. Domain modules must not import from `lib/components`.
- Integration code stays in `lib/api`, `lib/ws`, or `lib/events`; normalize transport data before it reaches rendering components. The domain that owns the state decides what an event does.
- Large domains use stable concern directories. Do not accumulate unrelated modules in a flat domain directory. `lib/workspace/` is the workspace kernel: layout, geometry, surfaces, presentation and placement. It imports no feature domain or `lib/api` at runtime. Code that connects features to the workspace lives in `lib/app/`. Introduce concern directories when a domain spans multiple distinct user flows, as Chat and Git do, rather than retrofitting cohesive existing domains.
- Use direct module imports rather than domain barrel files.
- Name rune-backed classes by role: `State` for feature/component state, `Store` for shared stores, `Controller` for orchestration, and `Service` for reusable operations.
- Tests live in the nearest owning `__tests__` directory.
- Test doubles use `satisfies` against the production port, or a deliberate `Pick` of that port. Do not hide an incomplete double with `as never` or a double assertion. Deliberately malformed parser inputs are not test doubles.
- `bun run lint` enforces that production domain/store modules do not import the component layer, including type-only imports, and that utilities remain independent of higher layers.
- `bun run lint` also limits production code to a cyclomatic complexity of 30 and 150 lines per function, and to 300 lines per component script. `web/eslint-suppressions.json` counts the older exceptions per file and rule; do not raise a count. After shrinking one of them, run `bun x eslint . --prune-suppressions` in `web`.
- Public methods should be intention-revealing (`setProvider`, `clearAfterSubmit`, etc.).
- Hide implementation details (private fields, narrow APIs).
- Keep IO coordination out of stores unless that store explicitly owns the IO lifecycle.

### Chat Domain

`web/src/lib/chat/` is the canonical home for reusable Chat behavior and state. Its approved concerns are `actions`, `composer`, `conversation`, `file-links`, `new-chat`, `sessions`, `sync`, `tools`, and `transcript`.

- `sessions` owns the root Chat session registry and read-receipt outbox.
- `sync` owns how chat state follows the server, through event handlers, reconnect recovery and processing updates.
- `conversation` owns the active conversation lifecycle and orchestration.
- `composer` owns input, attachments, controls, and command parsing.
- `transcript` owns transcript cache, active transcript state, feed models, scrolling, and transcript-derived presentation.
- `actions` accepts only reusable cross-owner user-intent policy or navigation; it does not accept identity generators, parsers, state, or miscellaneous helpers.
- Component-private Chat state remains in `components/chat`.
- Cohesive Chat UI concerns keep components, private helpers, and tests together in `components/chat/<concern>`. The component root retains conversation composition and cross-concern controls; these UI concerns do not replace the reusable `lib/chat` owners.
- Sidebar-only selection state remains in `components/sidebar`.
- Sidebar search renderers and private helpers live in `components/sidebar/search`; reusable search policy remains in `lib/sidebar/search`.

### Git Domain

`web/src/lib/git/` is the canonical home for reusable Git and Commit behavior and state. Its approved concerns are `commit`, `history`, `pull-requests`, `review`, `surface`, `targets`, and `workbench`.

- `commit` owns both the portable Commit controller and workbench commit action.
- `pull-requests` owns GitHub pull-request list/detail state and refresh orchestration.
- `review` owns diff row models, line selection, review drafts, and virtual review.
- `targets` owns repository, branch, and worktree selection.
- `workbench` owns changed-file state and staging orchestration.
- `surface` owns cross-projection invalidation and portable surface coordination.
- Git renderers and component-private presentation state remain in `components/git`.

### Supporting Domains

- `web/src/lib/app/` owns application wiring.
- `web/src/lib/files/` owns File sessions, editor controllers, and tree state.
- `web/src/lib/i18n/` owns language selection and styled values inside messages. `hooks.client.ts` applies the language before any page loads.
- `web/src/lib/project-paths/` owns shared executor-qualified path selection, completion, validation, project resolution, and pinned-path preferences. Its renderers live in `components/project-paths`; chat mutation dialogs remain under Chat.
- `web/src/lib/components/rich-text/` owns shared Markdown, code, math, and diagram presentation. Chat-reference policy and file-navigation callbacks remain explicit caller contracts.
- `web/src/lib/terminal/` owns Terminal runtimes, input controls, theme, and sessions.
- `web/src/lib/sidebar/` owns reusable Sidebar search parsing/state, display projection/preferences/order coordination, and the project-collapse store.
- `web/src/lib/chat-map/` owns chat-lineage normalization and retained Chat Map surface state.
- `web/src/lib/chat-canvas/` owns canvas documents, layout/membership rules, undo history, save coordination, and draft recovery. `crates/garcon-stores/` persists provider-neutral documents in `chat-canvases/` independently of chats and transcript ledgers, and `crates/garcon-http/src/routes/chat_canvases.rs` serves them. Renderers and graph-engine adapters live in `components/chat-canvas`.
- `web/src/lib/tickets/` owns the global ticket catalog, detail projections, mutation drafts, and tab-scoped recovery. `crates/garcon-stores/` (`tickets.sqlite` on a dedicated off-loop SQLite worker) is the durable authority for workspace tickets, comments, relationships, attributed history, and operation results. Operation results support explicit retries only; they are never an execution queue or replayed at startup. Ticket renderers and DOM interaction state live in `components/tickets`; HTTP and WebSocket adaptation stay in the integration layer.
- Their Svelte renderers remain in the corresponding `components` directories.

### Utilities Layer

Location: `web/src/lib/utils/**`

Responsibilities:

- Pure helper functions shared across features (clipboard, classnames, etc.).

Rules:

- No reactive state. No side effects beyond the immediate operation.
- Prefer small, focused modules over a single utils barrel.

### Integration Layer

Location:

- `web/src/lib/api/**`
- `web/src/lib/ws/**`
- `web/src/lib/events/**`

Responsibilities:

- HTTP/WS transport.
- Event parsing and typed delivery. `lib/events` keeps only events that serve the whole app.
- Contract adaptation between server payloads and UI state.

Rules:

- Do not spread protocol shape assumptions through components.
- Normalize at boundaries, not in templates.
- All protocol changes must be reflected in types and tests.

## Svelte 5 Canonical Patterns

### Runes

- Use `$state` for mutable local state.
- Use `$derived` for computed state.
- Use `$derived.by(() => ...)` for multi-line/complex derivations.
- Use `$effect` only for side effects.
- Never name a local variable `state` in a `.svelte` file -- it shadows the `$state` rune and causes `store_rune_conflict` errors.

Do:

- derive presentation flags, labels, computed lists with `$derived`.

Do not:

- use `$effect` to synchronize state that can be derived.
- write "mirror state" effects unless unavoidable.

### Events and Component Communication

- Use event attributes (`onclick`, `onkeydown`) on elements.
- Use callback props for parent-child communication.

Do not:

- use `createEventDispatcher` for new code.
- use legacy `on:` directive in runes-mode components.

### Props Discipline

- Props are inputs; avoid mutating props directly.
- If two-way coupling is needed, make it explicit with callback props or `$bindable`.

### Context Discipline

- Use typed context factory wrappers in `$lib/context` (`createContext`-based).
- Prefer `getX()/setX()` helpers over raw string keys.

Do not:

- add new string-keyed `setContext/getContext` usage.

### Template Discipline

- Keep templates declarative.
- Move complex logic into script helpers/derived values.
- Avoid opaque inline logic when it harms readability.
- Wrap render-loop items that process external data in `<svelte:boundary>` with a `{#snippet failed(error)}` fallback to prevent a single bad item from breaking the entire list.

### Component Decomposition

When a `.svelte` file exceeds ~300 lines or manages complex state beyond rendering:

- Extract a companion state class into a sibling `.svelte.ts` file (e.g., `ShellRuntime`, `GitPanelStore`, `PromptComposerState`).
- The state class uses `$state` runes and getter-based derived values.
- Constructor options should use getter-backed interfaces (`get prop() { return value }`) to avoid stale prop captures in reactive contexts.
- The `.svelte` file becomes a thin rendering shell that instantiates the state class and binds the template.

## Side Effects and Async Policy

### Effect Policy

Use `$effect` for:

- DOM APIs and subscriptions
- timers
- imperative interop (editors, charts, terminals)
- controlled side-effect orchestration tied to reactive dependencies

Every non-trivial effect should answer:

- Why is this an effect instead of a derived/computed function?
- What are the dependencies?
- What is the cleanup behavior?

### Async Flow Policy

- Handle async failures at the boundary where user feedback is required.
- Await promises when UI state depends on completion (save states, loading flags, etc.).
- Keep optimistic updates explicit and reversible.

### Browser API Policy

`web` is currently SPA-mode (`ssr = false`), but code should still be intentional:

- Access browser globals in predictable places.
- Guard where ambiguity exists.
- Avoid hidden assumptions that would block future SSR work.

## Separation of Concerns Checklist

After completion of a task, verify:

- UI component contains only UI logic.
- Domain state transition lives in a store/class/module.
- API/WS shape conversion occurs in integration code, not templates.
- Parent owns shared mutations; children call callbacks.
- No duplicated flows for the same operation.

## Testing Standard

Run `bun run ci:fast` before pushing. After renaming UI text, roles or controls, also run the journeys that `bun run ci:plan` lists, because `bun run test` does not include them. See [CI guidance](docs/ci.md).

### Minimum

- `bun run check` must pass.
- `bun run test` must pass (root and `web` when applicable).
- New behavior in stores/event adapters must include tests.

### Where to test

- Store logic: unit tests near store domain.
- Event/router logic: adapter/normalization/reducer tests.
- Critical UI behavior: component-level tests for interactions and state transitions.
- Name DOM-free web tests `*.logic.test.ts` only when they avoid Svelte components, browser globals, and module mocks; these run in the shared Node threads project with `isolate: false`.

### Integration Tests

Integration coverage is mandatory when correctness crosses server, HTTP/WebSocket, persistence, provider, or SPA boundaries. Add black-box server tests under `integration-tests/tests/server` for chat lifecycle, queueing, reconnect, restart semantics (including empty execution state), provider failure, ownership-journal recovery, fork, and deletion behavior. Add Lightpanda tests under `integration-tests/tests/e2e` when the browser workflow itself is part of the contract. Every production regression in these flows must gain an integration test that reproduces it; unit tests remain required for the underlying component behavior.

A bug or flake first observed in a live suite or in production may only be closed by a change that reproduces it deterministically: extend the scripted-model fakes, add a scripted scenario, or add an interleaving test. Adjusting the failing test to tolerate the behavior is not a fix. New provider-behavior coverage goes on the scripted-model tier, not on the protocol-level fakes.

- Configure credential-backed Claude and Codex through their agent-specific `*_TESTING_KEY`, `*_TESTING_BASE_URL`, and `*_TESTING_MODEL` secrets. Never publish the live values in source, docs, logs, or uploaded diagnostics. Scripted-model tests use synthetic configuration.
- Always use the lowest supported reasoning effort in integration tests.
- Keep credential-backed agent suites under `test:live:*`, outside routine test commands.
- Never run live-agent tests locally unless actively changing those tests; rely on the PR CI live-provider gate otherwise.

### Remote Executor Coverage

- Exercise changed cross-boundary workflows through public controller/worker startup on Local and both remote dial directions. Protocol doubles alone do not establish integration correctness. Use each provider's documented test tier; reference-provider behavior requires pinned scripted coverage.
- CLI command/API changes require direct-controller and forwarded-path coverage. Keep `crates/garcon-composition-tests/tests/remote_client/cli_allowlist.rs` accounting for every `GarconClient` HTTP operation; extend gateway and dispatcher contract tests for validation, authority, response parity, and bounds. Exercise affected commands with real CLI processes in `integration-tests/tests/server/garcon-cli*.test.ts` and `executor-cli*.test.ts`, including both dial directions. Changes to discovery, grants, targeting, or recovery also need relevant provider/PTY inheritance, denial/revocation, restart, and uncertain-outcome regressions.
- Use deterministic barriers for disconnect before dispatch, side effects before reply, late settlement, session replacement, and separate controller/worker restarts. Assert no duplicate execution, false success, stale publication, or premature resource release.
- Test identical paths/IDs on different executors, partial outages, and unavailable-to-ready transitions. Browser workflows must preserve drafts and owning-panel identity across switches, reconnects, and provider revocation; click and keyboard admission must agree.
- Transport/bounds changes need slow progressing links, silent half-open connections, and mixed chat/Files/Git/PTY pressure. Assert bounded resources and process survival without claiming latency isolation.

### Regression Focus Areas

- Chat lifecycle transitions.
- Permission request/response flows.
- Queue controls and status handling.
- Editor save/diff states.
- Navigation and context wiring.

## Accessibility Baseline

- Interactive behavior must be keyboard reachable.
- Avoid non-semantic clickable containers when a button can be used.
- Use `focus-visible` instead of `focus` for focus ring styles. Keyboard users see the ring; mouse/touch users do not.
- Every `svelte-ignore` for a11y must include a rationale and a durable reference: a follow-up issue for unresolved defects, or a regression test for an intentional accessible interaction pattern.
- Do not add suppressions casually to silence lint noise.

## Performance and Bundle Discipline

- Watch chunk-size warnings and treat them as actionable.
- Split heavy features (editor/tooling/renderers) when practical.
- Prefer lazy initialization for expensive integrations.
- Avoid reactive churn from broad effects and unnecessary object recreation.
- Lazy-load heavy vendor modules (e.g., CodeMirror language packs) via dynamic `import()` rather than static imports. See `web/src/lib/highlighting/codemirror-language-registry.ts` for the established pattern.
- Vendor chunk boundaries are defined in `vite.config.ts` (`codeSplitting.groups`). When adding a new heavy dependency, add a corresponding vendor chunk entry.
- Gate expensive fetches behind user intent -- defer API calls until the UI that needs the data is actually visible or activated.

## Error Handling and UX Consistency

- Failures should surface as actionable user states.
- Avoid false-success UX (save, submit, execute).
- Keep loading/success/error states consistent across features.
- Ensure abort/cancel paths are real and contract-complete.
- Never use native `alert()`, `confirm()`, or `prompt()`. Use in-app confirmation dialogs and inline error banners.
- Differentiate HTTP errors by status code at API boundaries. Use `ApiError` for structured error propagation.
- For new API endpoints, decode from `unknown` every response that is stored or drives state; a plain acknowledgement may stay typed.
- All HTTP requests via `authenticatedFetch` carry a default timeout (30s). Pass a custom timeout only for operations known to be long-running.

## Reviewer Guidance

Concurrent editing of the same resource from multiple browser tabs is unsupported.
Lost updates, stale drafts, and last-writer-wins caused solely by that usage are
not actionable defects. Do not add tab takeover guards. Side-by-side monitoring
and existing cross-tab notification, terminal identity, authentication, logout,
and credential-revocation behavior remain supported.

Single-document races (reentrancy, lost replies, reconnect ordering, and stale
responses) and concurrent server actors (CLI, scheduled prompts, agents,
background jobs, and executors) remain in scope. Across devices or profiles the
server must preserve consistency and report conflicts; a conflict plus refresh
is acceptable without collaborative merging or draft preservation.

Reviewers should explicitly check:

- effect misuse vs derivation opportunities
- contract mismatches between frontend/backend payloads
- hidden mutable shared state
- duplicated logic and boundary leaks
- accessibility regressions
- missing tests for stateful behavior
- executor-qualified routing, authority/lifetime fences, uncertain outcomes, and Local/remote coverage
- CLI direct/gateway parity, allowlist and policy updates, executor origin versus target, and real forwarded-command coverage

## Practical Do/Don't Examples

Do:

- derive label/value from state with `$derived`.
- pass `onSave`, `onDecision`, `onSelect` callbacks from parent.
- use `createContext` wrappers from `$lib/context`.
- keep socket parsing in `lib/ws`; domains receive typed events.
- extract companion state classes when components grow beyond rendering.
- lazy-load heavy dependencies with dynamic `import()`.
- wrap list-rendered external data in `<svelte:boundary>`.

Don't:

- update computed state in `$effect` if it can be derived.
- embed backend message-shape assumptions directly in multiple UI components.
- add broad a11y ignores for convenience.
- treat tests as optional for behavioral changes.
- use `focus:ring` when `focus-visible:ring` is the correct pattern.
- call `alert()`, `confirm()`, or `prompt()` -- use component-level UI.
- statically import vendor modules that can be loaded on demand.

## Migration and Legacy Rules

- New/updated code should move toward runes-mode canonical patterns.
- Legacy style usage should be reduced when touched.
- Do not introduce new legacy idioms while migrating older code.

## Definition of Done

A task is done when:

- behavior is correct,
- architecture remains clean,
- contracts are explicit,
- tests and checks pass,
- documentation is updated where needed.

If any of these are missing, the task is not done.

## Keeping This Manifesto Useful

- Update this document when architecture/pattern decisions change.
- Prefer concrete rules over vague principles.
- Keep examples aligned with current codebase reality.
- Treat this as an engineering contract, not optional guidance.

## Translations

The app and manual ship in English, Simplified Chinese, Traditional Chinese, Japanese, Vietnamese and Spanish. English is the source.

- When changing UI text or the manual, update every translation in the same PR:
  - App text: `web/messages/<locale>.json` for each locale in `web/project.inlang/settings.json`.
  - Manual: `docs/website/src/content/docs/<prefix>/` for the same path, and `docs/website/src/content/i18n/<locale>.json` for shared labels.
  - CLI reference: `docs/cli.<prefix>.md` for `docs/cli.md`.
- Preserve message inputs, commands, code samples, heading IDs, link targets and provider tool vocabulary. Use the established terms already in that language's catalog. The manual quotes UI labels exactly as the app shows them.
- If an English edit does not change the meaning, add a `Translations-Unchanged: <reason>` trailer to the commit that makes the edit. It excuses only the messages and pages changed in that commit. `bun scripts/translation-review-gate.ts <base>` checks this in CI.
- Put visible text in messages, including accessibility labels. Keep text sent to agents, raw error details and tool display labels in English.
- Write whole sentences. For a styled value inside a sentence, use `MessageSlot` or `messageParts` instead of splitting the message.
- Call messages and create `Intl` formatters when rendering, never at module scope: shared chunks load before the language is known. Pass `formatLocale()` to `Intl` and `toLocale*` calls.
- Spanish plural messages need `one`, `many` and `other` forms. Chinese, Japanese and Vietnamese use a single form.
- Run `cd web && bun run check:translations`, and `bun run check` in `docs/website/` for the manual.

## Regenerating Paraglide

- Regenerate Paraglide message modules whenever translation keys are renamed, added, or removed.
- Run this command from the repository root:
  - `cd web && bun run i18n:compile`
- Use the script rather than calling the compiler directly. It carries the `locale-modules`
  output structure that the development server also uses, and a bare `paraglide-js compile`
  emits a different layout. Production builds use `message-modules` so each page loads only
  the messages it needs.
- After regenerating, run validation:
  - `bun run check`
  - `bun run test`
