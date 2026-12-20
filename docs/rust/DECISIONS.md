# Decisions

> **Historical record.** These ADRs document the Rust port. Once the front
> door is removed, ADR-001, ADR-004, ADR-005 and ADR-007 no longer describe
> request handling. The phased handover, front-door fixture wiring, proxy
> shadowing, relay implementation and dual-mode startup in ADR-003, ADR-006,
> ADR-009, ADR-010 and ADR-012 are historical too. ADR-023 describes role
> composition, not the complete binary list. The reference-runtime pin in
> [ADR-026](#adr-026-bun-143-is-the-reference-runtime) still applies to
> retained test tooling. [ADR-036](#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
> supersedes the requirement to maintain and compare two implementations.
> Automatic pull request reviews and their store were removed. Their mentions
> in ADR-016, ADR-033 and ADR-035 are historical.
> See the [workspace guide](README.md)
> and [engineering rules](RULES.md) for current practice.

Architecture decisions for the Rust rewrite. ADRs are numbered in order and
never renumbered; a changed decision gets a new ADR that supersedes the old one.

## ADR-001: A Rust front door with the TypeScript original as fallback

Status: accepted (2026-11-26)

Context: The backend is roughly 165,000 lines of TypeScript across `server/`,
`server-agents/`, `contract/`, and `cli/`, with live behavior that must not
regress while the port is in progress: chat execution, provider processes, the
encrypted executor link, PTYs, and browser WebSockets. A rewrite delivered in
one step could not be verified or reviewed.

Decision: The Rust binary owns the public listener from the start and proxies
every request it does not serve natively, including WebSocket and executor-link
upgrades, to the original running on an ephemeral loopback port. Units move to
Rust one at a time. The original is removed only when the replay passes with no
fallback (rust-anything's "lift").

Consequences: The application keeps working at every step, and the fallback
rate measures progress. Until the lift, Garcon runs two processes. The original
still writes `runtime.json`, but publishes the front door's origin in it
(`--runtime-origin`): advertising its own ephemeral loopback port broke
`garcon-cli` restart detection in the end-to-end suite, because the port
changes on every restart. Executor CLI forwarding is unaffected because it does
not use HTTP.

## ADR-002: Record and replay from the outside

Status: accepted (2026-11-26)

Context: rust-anything proves a rewrite by recording the original's observable
behavior and replaying it against the port
([whole-app guide](https://github.com/erkamyaman/rust-anything/blob/1f84dc4d17d5276880900ba5b34b1721095c97ff/docs/whole-apps.md)).
Its `app record --http` cannot seed Garcon's credentials, authenticate, drive
the WebSocket protocol, or isolate config, workspace, project, and home
directories per run.

Decision: `parity` implements the same model for Garcon: two recording
runs per scenario, run-to-run differences as wildcards, stable placeholders for
per-start and volatile values, generated trap variants, and deterministic
reports. Instead of rust-anything's source fingerprint, CI replays the original
against its own recordings, which detects stale recordings by behavior. The
equivalence bar is the HTTP status, the contract headers, and the decoded body;
JSON object key order is not compared.

Consequences: Any build that accepts the controller's arguments can be
replayed, including the original itself, which must always pass. Behavior that
no scenario exercises is not verified; coverage gaps are found by planting
mutations (see README).

## ADR-003: A unit moves with the state it owns

Status: accepted (2026-11-26)

Context: Almost every controller store loads its file once and serves it from
memory without watching it (`auth.json`, `auth-sessions.json`, `chats.json`,
`project-settings.json`, provider and executor configuration, snippets, and
others). Some writes are deferred by up to a second. A second process reading
or writing those files would observe stale state or lose writes.

Decision: Rust serves a route natively only when it needs no controller state
or when Rust owns that state outright, together with every in-process consumer
of it. Shared mutable files between the two processes are not allowed.

Consequences: Stateless edges move first. Stateful domains move as whole
vertical slices, and a domain with many in-process consumers (chats, auth)
needs an explicit hand-over design before it can move. See MAP.md.

## ADR-004: Native units claim only canonical requests

Status: accepted (2026-11-26)

Context: The original's routing has behavior that follows from Bun's router and
Node's `path.resolve` rather than design: a trailing slash after a file name
still serves the file, doubled leading slashes are routed at the root mount but
not under a base path, and percent-encoded file names are never decoded, so a
file whose name has a space or non-ASCII character returns 404.

Decision: A native unit claims a request only when its path is canonical: no
empty, `.` or `..` segments, no percent escapes, no trailing slash, and only
unreserved and sub-delimiter characters. Everything else goes to the original.

Consequences: Edge cases keep the original's exact behavior without being
reimplemented, and the replay covers them through the fallback. They must be
ported, or deliberately changed in both implementations, before the lift.

## ADR-005: Range requests stay with the original until the lift

Status: accepted (2026-11-26)

Context: The original implements single byte ranges by slicing a stream. Bun
then decides between `Content-Length` and chunked framing based on how the
stream is consumed: `bytes=0-99` arrives with a length, `bytes=2000-` and range
requests answered with the full body arrive chunked. Reproducing that would
mean reproducing Bun's stream timing.

Decision: Requests with a `Range` header fall back to the original.

Consequences: The SPA does not send range requests for its assets, so the
native share of real traffic is unaffected. The lift needs a deliberate
decision on range framing.

## ADR-006: Recordings use a fixed web build

Status: accepted (2026-11-26)

Context: `web/build` changes with every build: asset names are content hashes
and the shell embeds them. Recordings taken from it would fail after any
rebuild.

Decision: The controller reads the asset root from `GARCON_WEB_BUILD_DIR`,
defaulting to `<install>/web/build`, and the front door honors the same
variable. The harness points both at `parity/fixtures/web-build`, a small
committed build covering the shell template, the manifest, and every asset
type and cache rule.

Consequences: Static recordings are stable across machines and builds. The
fixture must keep the runtime base-path token and title markup that the shell
renderer requires.

## ADR-007: The front door owns the client address

Status: accepted (2026-11-26)

Context: The login rate limiter keys on the client address. Behind a proxy
every client would share the proxy's loopback address unless the original
trusts forwarded headers, and trusting them unconditionally would let clients
choose their own key.

Decision: Unless `--trust-proxy` or `GARCON_TRUST_PROXY` is set, the front
door replaces `X-Forwarded-For` with the connection's address, removes
`X-Real-IP`, and starts the original with `--trust-proxy`. With either set, an
upstream proxy's headers pass through unchanged. The front door passes this,
and `--runtime-origin`, as flags rather than environment variables: the
original's terminal and provider children inherit its environment, so a Garcon
started from a Garcon terminal would otherwise trust forwarded headers from any
client.

Consequences: Rate limiting behaves as it does without the front door, and the
`spoofed-forwarded-for` case in `api-session` guards it. The original's
loopback port also accepts forwarded headers from local processes, which can
already reach it directly.

## ADR-008: hyper without a web framework, pure-Rust dependencies

Status: accepted (2026-11-26)

Context: The front door needs exact control over framing, headers, and protocol
upgrades for transparent proxying, and must build wherever Garcon builds.

Decision: Use hyper and hyper-util directly. Compression uses flate2 (gzip,
zlib-framed deflate) and ruzstd (zstd), with no C compiler required. Revisit a
routing framework when native routes outgrow a match on path prefixes.

Consequences: Encoders differ from Bun's byte for byte, which the harness
tolerates by comparing decoded bodies and the `Content-Encoding` header.

## ADR-009: Shadow the end-to-end suites, not only recorded scenarios

Status: accepted (2026-11-26)

Context: Anthropic's Rust migration of its API passed about 98% of its tests
while matching only about a quarter of production inputs, and was verified by
shadowing: the same traffic to both implementations, nondeterministic model
output recorded once and replayed to both, and each divergence fingerprinted by
where it begins and the length difference
([Migrating the Claude API to Rust](https://www.anthropic.com/research/migrating-api-to-rust)).
Garcon has no production traffic to shadow, but its server and Chromium suites
generate realistic traffic against deterministic scripted providers.

Decision: The integration fixtures can start the controller behind the front
door (`GARCON_TEST_CONTROLLER=front-door`). In shadow mode
(`GARCON_RS_SHADOW_LOG`) the front door sends each natively served request to
the original as well and logs a fingerprinted comparison. A unit is verified by
three loops: the scenario replay, the end-to-end suites with identical
outcomes under both controllers, and zero shadow divergences across them.

Consequences: Shadow mode doubles the work of native requests and is for
verification only. It applies to idempotent native units; a unit with side
effects needs a different comparison before it can be shadowed.

The first full run justified the third loop: the scenario replay and 76,091
shadowed asset responses all matched, yet three Chromium suites failed only
behind the front door. Its sockets left Nagle's algorithm on, so small
WebSocket and API writes waited for acknowledgements that a direct connection
to Bun never waits for. Content comparison cannot see latency; suite outcomes
can.

## ADR-010: The relay enforces the browser socket budget

Status: accepted (2026-11-26)

Context: The original drops a browser socket when more than
`GARCON_WS_BACKPRESSURE_LIMIT` bytes are queued in Bun for it. In
`websocket-backpressure.test.ts` (`direct replies drop a slow browser`), a
paused client sends 64 large pings. Connected directly, the original
terminates it after 42 to 47 of them. Behind a plain relay, every ping was
accepted, the client resumed reading, received all 16.8 MB of replies, and was
never dropped: the original passed 5 of 5 runs and the front door 0 of 5. The
relay hop absorbs the backlog in kernel buffers, so the original's queue never
exceeds its budget. Clamping those buffers did not change the outcome.

Decision: The relay applies the original's budget where the client's socket
is. For the browser socket (`<base path>/ws`) it reads the original's replies
eagerly, as Bun does for a direct client, and when more than the budget waits
for the browser it resets the connection, as Bun's `terminate()` does. The
original then sees the connection close and runs its usual disconnect
handling. Executor links keep plain backpressure, because the original does
not drop them at that budget either. This was chosen over accepting later
slow-client detection, because it keeps the original's guarantee and adds no
latency: the original is never blocked by a slow browser.

Consequences: The backpressure suite passes 5 of 5 under both controllers.
Memory per browser socket in the front door is bounded by the budget plus one
read chunk. The budget moves to Rust with the WebSocket unit when browser
delivery is ported.

The investigation also fixed two relay defects with unit tests: a client that
kept sending could hold a connection open after the original ended it, and both
directions shared one lock.

## ADR-011: Cache web build files and their encodings in memory

Status: accepted (2026-11-26)

Context: The original reads every static asset from disk and compresses it on
every request. For the largest application chunk (1.4 MB) that is about 22 ms
of CPU per request; the first native implementation did the same with a
slower encoder and served 60% fewer requests than the original.

Decision: The static-assets unit keeps each file it serves, and each encoding
it produces, in memory, keyed by path, size, and modification time, within a
128 MB budget. Built assets are content-addressed, so a rebuild produces new
paths or new versions and stale entries are never served. Files beyond the
budget are served uncached. Compression uses zlib-rs, a pure-Rust deflate.

Consequences: Responses are unchanged, so the scenario replay and shadow
comparison still match. Large compressed assets are served about 40 to 50
times faster with about 1% of the CPU (BENCHMARKS.md); the front door holds the
cached build in memory.

## ADR-012: Port along the executor link and the process boundary

Status: accepted (2026-11-27)

Context: After static assets, every remaining controller domain reads state
that other in-process consumers cache, so ADR-003 allows no further route to
move without hand-over glue between the two processes. Two boundaries already
have a complete contract and black-box coverage: the executor link
(`ExecutorRpcMethods`, exercised by the two remote lanes of the server suites)
and the controller's process boundary (the integration fixtures start it by
command line and drive it over HTTP and WebSocket).

Decision: The worker and the controller are ported as two programs behind
those boundaries. `garcon-server executor` in native mode is verified under the
unmodified TypeScript controller. The native controller mode has no fallback,
answers unported routes with a marked 501, and is verified by the same suites,
by the parity replay, and against the TypeScript worker on the remote lanes.
The front door with its fallback stays the default mode until the lift.

Consequences: Supersedes the unit order implied by ADR-001; the front door,
ADR-003, and the lift criteria stand. Progress is measured per quadrant of
controller and worker implementation instead of by fallback rate. No state is
handed between the two controllers at run time.

## ADR-013: Every integration is ported to Rust

Status: accepted (2026-11-27)

Context: The integrations depend on no provider SDK that requires JavaScript:
they supervise CLIs and speak JSON streams, HTTP, and SSE. Keeping them in
TypeScript would keep Bun as a runtime dependency after the lift.

Decision: Each integration becomes a crate behind the `AgentIntegration`
contract, in the order direct, Claude and Codex, Pi, OpenCode, Antigravity,
shell, then cursor, amp, and factory. Claude, Codex, Pi, OpenCode, and
Antigravity are verified through their pinned scripted-model suites; cursor,
amp, and factory have no scripted tier and are verified by ported unit tests
and recorded converter cases, as best-effort providers are today.

Consequences: Live conformance is added only where a scripted tier cannot
reach the behavior in question. Codex code mode needs a JavaScript parser
crate in place of `acorn`.

## ADR-014: Only current-version workspaces

Status: accepted (2026-11-27)

Context: `legacy/server/controller/migrations/` (3,300 lines), the legacy history
import facets, and the `migration.*` RPC methods exist to upgrade workspaces
written by earlier releases.

Decision: The Rust controller opens a workspace only at the version the last
TypeScript release writes. An older workspace is refused at startup with a
message naming that release, which upgrades it when it opens it once.
`--rollback-carryover-migration` is not ported.

Consequences: The migration ladder is not ported. The version marker, its
check, and the on-disk formats of the current version are, and both
implementations must read each other's files.

A first startup that is interrupted before the marker is renamed into place
leaves a workspace without a marker, which is not an older format. Such a
workspace is fresh when it holds no data: only the assignments seed or an
interrupted prefix of it, a marker temporary file, and empty directories.
Anything else unversioned is refused. The original's integration cases that
restart from workspaces of earlier versions therefore fail against the Rust
controller by design and are listed for the user at the lift.

## ADR-015: Accidental behavior becomes a listed difference

Status: accepted (2026-11-27)

Context: Some recorded behavior follows from Bun and not from design: the
routing accidents of ADR-004 and the range framing of ADR-005.

Decision: The port does not reproduce them. Each case that then differs is
listed in `parity/known-differences.json` with its reason and the Rust
result; the replay passes such a case only with exactly that result, and fails
once it no longer differs. The list is reviewed by the user at the lift.
Everything else keeps the bar of ADR-002, including error codes and error
text.

Consequences: Supersedes the open question in ADR-004 and ADR-005. A new entry
needs the user's approval; never add one just to make a case pass.

## ADR-016: A C toolchain at build time

Status: accepted (2026-11-27)

Context: The ledger, tickets, pull-request reviews, and transcript search use
SQLite, the search index needs FTS5, and executor links need TLS.

Decision: The workspace may depend on crates that compile C: rusqlite with
bundled SQLite and FTS5, and a TLS provider.

Consequences: Supersedes the pure-Rust constraint of ADR-008 for these
dependencies; hyper without a web framework stands. Builds need a C compiler;
the binary still has no runtime dependency on system libraries beyond libc.

## ADR-017: One core thread

Status: accepted (2026-11-27)

Context: The original's invariants assume one event loop: code between two
awaits runs to completion, and admission fences, queue transitions, and
ordered broadcasts depend on that. `bun:sqlite` calls are synchronous on that
thread, and work proportional to a transcript runs on Workers or in bounded
steps.

Decision: Controller logic and worker logic each run on one single-threaded
runtime, with state shared without locks as the original shares it. Blocking
and transcript-sized work (compression, rendering, token fitting, search,
long SQLite passes) runs on other threads and returns over channels, where the
original uses a Worker or `EventLoopSteps`.

Consequences: The first pass is a faithful translation and adds no races the
original does not have. Throughput is bounded by one core, as it is today;
revisit in the reshape pass after the lift. See
[ADR-035](#adr-035-bounded-synchronous-controller-storage) for the post-lift
bounded-synchronous storage boundary on this thread.

## ADR-018: One contract crate; the CLI is ported last

Status: accepted (2026-11-27)

Context: `contract/` is the contract shared by the server, the CLI, the web
client (100 modules through `$shared`), and the integration tests. `cli/`
depends on nothing else.

Decision: `garcon-contract` holds the Rust form of every DTO, parser, and
validator the server, worker, or CLI needs, one module per `contract/` module
with the same name. `garcon-cli` is ported in the last wave and depends on
`garcon-contract` and `garcon-base` only. Until then the TypeScript CLI runs
unchanged against the Rust server. `contract/` stays where it is as the web
client's and the integration tests' contract; modules only the server used are
removed with the original.

Consequences: After the lift the contract exists in two languages. The
recorded cases of ADR-020 are the guard against drift: both the Rust tests and
`contract/__tests__` run them. The shipped artifact needs no Bun once the CLI
is ported.

## ADR-019: Targets

Status: accepted (2026-11-27)

Decision: Linux x64 is verified on every unit. Code stays portable: no
Unix-only API without a `cfg` and a counterpart where the original supports
Windows. macOS arm64 and Windows x64 are built and smoke-tested in CI at the
lift, as `build-exe:smoke` does today.

## ADR-020: Three levels of recorded behavior

Status: accepted (2026-11-27)

Context: The port must mirror the original's responses exactly. rust-anything
proves that by recording the original and replaying the port at each level
where behavior is observable: the unit's exported functions, and the app's
edge. Passing tests alone is weaker evidence (ADR-009).

Decision: Behavior is recorded from the original and replayed against the
port at three levels, with the same rules at each: two recording runs,
run-to-run differences as reviewed wildcards, a mismatch fixed in the port and
never in the recording, and ADR-015 for differences that stand.

- Unit cases: for a module of pure functions, every call its TypeScript unit
  tests make to its exports, plus generated trap inputs, is recorded as
  `{fn, args, result}` and replayed by the Rust crate's tests.
- Edge cases: the scenarios of ADR-002 for every route group.
- Suite traces: the integration test client records every HTTP exchange and
  every reply to its own WebSocket requests while a suite runs; the trace of
  the original is the golden for the same suite under the Rust controller.
  Broadcasts are compared per chat and event type where the original's two
  runs agree.

The rust-anything CLI itself is not used: its bridge and recorder assume Node
and cannot seed, authenticate, or isolate Garcon (ADR-002), and Garcon's
modules import Bun APIs.

Consequences: A unit is not done on green tests alone; its recorded cases must
match N of N. Recordings are committed and replayed in CI against both
implementations, so a TypeScript change to recorded behavior fails until it is
recorded again.

## ADR-021: Verify each unit before integration

Status: accepted (2026-11-27)

Decision: Keep changes scoped to their owning crates. Coordinate edits to
shared integration files: the workspace manifest, `garcon-server`, `MAP.md`,
and this record. Integrate a unit only after its verification passes.

## ADR-022: The controller and the executor are separate crate graphs

Status: accepted (2026-11-27); the in-process Local executor and the combined
`garcon-server` binary are superseded by
[ADR-037](#adr-037-spawned-managed-local-executor-over-loopback-websocketlink)

Context: The original instantiates the same `ExecutionRuntime` in two places:
`ExecutorManager` for the Local executor and `worker.ts` for a remote one. Its
dependency direction (runtime and remoting never import controller modules) is
held by a lint test over imports. Local and remote behavior differ by design:
Local shares the controller's lifetime and has no relay, journal, or reconnect
states.

Decision: `garcon-executor` is the executor's only public entry.
`Executor::start` builds the runtime services and integrations around the host
its owner supplies; `api()` returns the `ExecutionRuntimeApi` handle; `serve`
adds the RPC server, producer relay, reply journal, and CLI gateway over a
link. A remote executor is a thin main that parses arguments, starts, and
serves. The Local executor is the same `start`, called by the binary that
composes the controller, which passes the handle to `Controller::start`.
Controller crates never depend on executor crates, nor the reverse; only
contracts, primitives, and the link are shared. The executor ships two ways
from one function: the `executor` subcommand of `garcon-server`, which the
fixtures and documentation use, and the standalone `garcon-executor` binary,
which contains no controller code.

Local is not routed through the link. That would give one code path, but it
would change recorded Local behavior (ADR-020); the ported transport
abstraction keeps it possible after the lift.

Consequences: `garcon-server/tests/workspace_structure.rs` fails when a
workspace crate has no role, when a dependency crosses the boundary, or when
the executor's main grows beyond a call into its library. The composition
root moves out of the binary into `garcon-controller`, so the `garcon-server`
main is a dispatch between the two at the lift.

### Shutdown ownership

After an owner's close returns, its tasks may no longer write, publish, or
start a process. Shutdown seals admission and settles admitted writes and
child exits before releasing the workspace lease. The accepted residual is
a child whose exit the OS cannot confirm: the drain still waits for every
other child, and the executor logs the provider and the failed exit
observation at error level. An unconfirmed exit is not a successful reap.

## ADR-023: Three binaries

Status: historical (accepted 2026-11-27; superseded by
[ADR-037](#adr-037-spawned-managed-local-executor-over-loopback-websocketlink),
which retired `garcon-server`; `garcon-controller` runs Local as its managed
`garcon-executor`)

Context: With ADR-022 the controller and the executor are libraries joined
only by a composing binary, so which roles a binary contains is a choice of
main function.

Decision: The workspace builds three binaries from thin mains:

- `garcon-server`: the controller with a Local executor, as today. It keeps
  the `executor` subcommand that the fixtures and documentation use.
- `garcon-executor`: an executor only, with no controller code.
- `garcon-controller`: a controller only, with no executor code; every
  execution target is a remote executor.

`Controller::start` receives the Local executor by injection and never
constructs one, so the controller-only binary needs no conditional
compilation.

Consequences: The first two mirror the original and are verified against it.
A controller without a Local executor does not exist in the original: its
behavior is new, cannot be recorded, and is specified and tested as its own
unit after the core milestone (MAP.md, unit `controller-only`). Until that
unit is done the third binary is not built.

## ADR-024: The shared crates mirror the original's packages

Status: accepted (2026-11-27)

Context: The plan put `legacy/server/common` in `garcon-base` below a
`garcon-contract` that held both `contract/` and the agent interface. In the
original the dependency runs the other way: `contract/` imports nothing,
`legacy/server-agents/interface` imports `contract/`, and ten of the 28 `legacy/server/common`
modules import one or both (`domain-error`, `http-error`,
`executor-disconnect`, and others). The planned layering was a crate cycle.

Decision: One shared crate per original package, depending in the original's
direction: `garcon-js` (the JavaScript-semantics helpers of RULES.md, which
have no original), `garcon-contract` (`contract/`), `garcon-interface`
(`legacy/server-agents/interface`), `garcon-base` (`legacy/server/common`), `garcon-link`.
A module's path is its package's crate plus its file name in snake case.

Consequences: Supersedes the part of ADR-018 that placed the agent interface
in `garcon-contract`; the CLI depends on `garcon-contract` and `garcon-js`,
and may use `garcon-base`. No `legacy/server/common` module is split from its
directory. `garcon-js` depends on no async runtime: the tokio-backed
performance clock lives in `garcon-base`. ICU collation and the JavaScript
date parser stay in `garcon-js`, because `garcon-contract` calls both and
every other crate depends on `garcon-contract`, so moving them out would
remove them from no binary.

<a id="adr-025-each-session-works-in-its-own-worktree"></a>

## ADR-025: Isolate uncommitted changes in separate worktrees

Status: accepted (2026-11-27)

Context: Concurrent edits in the same worktree could capture unrelated
failing tests in a commit, leave a crate uncompilable, or collide on the
Git index.

Decision: Isolate concurrent uncommitted changes in separate worktrees.
Verify the integrated tree before merging, including shared files such as
`lib.rs` when concurrent changes add modules to one crate.

Consequences: Worktree isolation does not replace the crate boundaries and
verification requirement in ADR-021.

## ADR-026: Bun 1.4.3 is the reference runtime

Status: historical (accepted 2026-11-28; superseded by ADR-036 for native tests)

Context: CI and the release build pin Bun 1.4.3. The original behaves
differently on 1.4.5: a refused WebSocket
upgrade reports another close code to its client, a project path ending in a
backslash is found on 1.4.5 and not on 1.4.3, and `bun:sqlite` differs in
twelve probed behaviors, among them the SQLite version and the range of
integers bound as INTEGER. Recordings made on 1.4.5 failed two cases in CI.
Decision: The behavior to mirror is the original on the Bun that CI and the
release build pin. Recordings, replays, and oracle tests run with that
version.

Consequences: A recording that differs between Bun versions is rerecorded on
the pinned one, and the difference is noted where a port could meet it. When
the pin moves, the recordings are replayed on the new version before it is
adopted.

## ADR-027: Each integration is a crate of its own, held to the compatibility suite

Status: accepted (2026-11-28)

Context: The original keeps every provider integration in its own package
behind `@garcon/server-agent-interface`, with one import point in core, and
holds them to the Server Agent Compatibility Suite (SACS) at two tiers:
interface conformance, which runs against every shipped integration, and
black-box modules under `integration-tests/tests/sacs`, which run unchanged
against each registered scripted driver in every execution lane.

Decision: Each integration is a crate `garcon-agent-<id>` that implements the
`AgentIntegration` contract of `garcon-interface`. It may depend on the shared
crates and on `garcon-agents-common` only: not on another integration, not on
the runtime services, and not on the executor. `garcon-executor` names the
shipped integrations in one roster, as `default-agent-integrations.ts` does,
and nothing else names one. Both tiers of the suite carry over:

- Conformance: `garcon_interface::testing` is the port of the conformance
  kit. Every integration crate runs it in its own tests, and a roster test in
  `garcon-executor` fails when a shipped integration does not.
- Black box: the SACS modules and their scripted drivers stay as they are,
  since they drive a running server from outside. They run against each
  integration through the Rust executor under the unmodified TypeScript
  controller (`GARCON_TEST_WORKER=rust`), which tests an integration without
  the Rust controller, and again under the Rust controller. The suite gains a
  way to run the modules for one driver, so one integration can be tested
  alone.

Consequences: An integration can be built and tested with
`cargo test -p garcon-agent-<id>` and held to the suite before the others
exist. `garcon-server/tests/workspace_structure.rs` fails on a dependency an
integration may not have. An integration unit is done only when conformance
and every SACS module registered for its driver pass in the worker quadrant.

<a id="adr-028-the-manager-approves-known-differences-that-are-clear-bugs"></a>

## ADR-028: Document known differences that are clear bugs

Status: accepted (2026-11-28)

Context: ADR-015 requires the user's approval for every known difference.
Recording at the unit level, with trap inputs, surfaces many small ones: a
lookup that reaches inherited Object properties for the key `__proto__`, a
string with a lone surrogate, which a Rust string cannot hold.

Decision: A clear bug or an accident of JavaScript that the port cannot or
should not reproduce may be accepted after review. Its known-difference entry
records why. Anything that is not clearly a bug still requires the user's
approval: a behavior a client could rely on, a difference in an error a user
sees, or a choice between two defensible behaviors.

Consequences: Supersedes the approval rule of ADR-015; the rest of it stands.
Every known difference is listed for the user's review at the lift.

## ADR-029: Three differences from the original are accepted

Status: accepted by the user (2026-11-28)

Context: Three differences were listed provisionally because none is a bug in
the original, so ADR-028 did not cover them.

Decision: They stand.

- The native listener's own 431 response carries `Content-Length: 0`; the
  original's listener sends no such header. Listed for the 18 cases of the
  `runtime` scenario under the `native` build label only.
  For HEAD with a Range request that falls back to the full representation, Bun sends `Transfer-Encoding: chunked`, Hyper omits it, and neither sends a body.
- `validateHiddenBashCommandPattern` validates with `regress`, unoptimized and
  bounded, and differs from JavaScriptCore on 16 recorded patterns. Its parser
  is not ported.
- Han characters sort by code point (ICU4X's compiled collation data), where
  the original sorts them by radical and stroke.

Consequences: The entries name the user's acceptance. A new pattern or pair
that differs for the same cause joins its list without a further decision; a
difference with another cause does not.

## ADR-030: A controller without a Local executor lists Local as unavailable

Status: accepted by the user (2026-11-28)

Context: ADR-023 introduced a controller-only binary, which the original does
not have.

Decision: Local stays in the executor list and is reported unavailable with a
fixed reason. Starting a chat requires a remote executor. No new paths: the
existing handling of an unavailable executor applies.

Consequences: the controller accepts an optional Local runtime. If it is
absent or starts offline, the executor manager lists `local` as offline
without fetching runtime information. The snapshot has no instance ID,
project base path, or capabilities, and its error is `UNAVAILABLE` with the
message "Local executor is unavailable". Requests for its services fail
through the manager's existing unavailable-executor check; they never
fall back to a remote.

## ADR-031: Provider requests identify as Garcon and never cross origins

Status: accepted by the user (2026-11-28)

Context: The original's requests to model providers go through Bun's fetch.
They carry `User-Agent: Bun/1.4.3`, and on a redirect to another origin they
drop `Authorization` but forward `x-api-key` like any other header, so a
provider endpoint that redirects elsewhere hands that key to the new origin.

Decision: The port departs from the original in both.

- Provider requests carry `User-Agent: Garcon/<version>`, the release version
  of the build, built in one place in `garcon-agents-common`.
- A provider request does not follow a redirect to a different origin
  (scheme, host, or port). It fails as a provider failure whose message names
  the two origins and nothing else. Same-origin redirects are followed as
  before.

Consequences: The byte comparison of provider requests with the original
excludes the `User-Agent` value. A provider configured behind a redirecting
front that changes origin stops working until its endpoint is corrected, and
says why.

## ADR-032: Keep provider ports independent of one another

Status: accepted by the user (2026-11-28)

Context: The worker hosts registered integrations through completed contract
crates. Each integration has its own crate (ADR-027) and compatibility suite.

Decision: Keep CLI-backed integrations independent behind the provider
contract. Port shared leaves from `legacy/server-agents/common` before
their consumers, with one change owning each shared module. Keep registration
in the worker and direct integrations behind the same contract.

Consequences: Each integration can be verified independently. Conformance and
every SACS module registered for its driver must pass in the worker quadrant
(ADR-027), along with the recorded-case replay required by ADR-020.

## ADR-033: Match contract order, not scheduler order

Status: accepted by the user (2026-11-30)

Context: The Bun 1.4.3 WebSocket oracle sent two messages in one TCP read.
In 20 of 20 trials for each of the Bun server, Bun client, and binary Noise
client listener, the first callback's queued microtasks and promise
continuations, three settled awaits deep, drained before the second callback.
That is a real runtime difference, not a guarantee that independent work
will run in the same order across executions.

The Local strict pilot (`parity/evidence/458d54ebcf1a07a68e59c596ffda0e9420bd4505/local-receive-order-pilot.md`)
found 29 stable and 4 unstable original titles. Native reordered 28 of the
29 stable titles while the default projection matched. The release follow-up at
`2d5b424dd` (`parity/evidence/458d54ebcf1a07a68e59c596ffda0e9420bd4505/local-receive-order-2d5b424dd.md`)
matched 27 of 29 without changing the goldens. Across the seven-suite
Local and remote survey, Bun itself changed order in 52 of 123 lane/title
pairs. The [seven-suite integration snapshot](https://github.com/cfal/garcon/commit/1920bb3ec210696f79ff37e9e86c552dd52b4f29)
had 94 strict goldens after scoped fixture barriers and exclusions, not 94
native passes. Separately, the [release recheck at `2e12c8c69`](https://github.com/cfal/garcon/commit/4b367d2612b48169d2b4506553f8c6045b7ad0ec)
ran three samples of each of 22 open native pairs: all 22 differed at least
once, 16 reproduced the recorded signature, six had a different first
mismatch, and eight signatures were intermittent. These are observations,
not counts of contract defects.

Decision: Keep the order the client relies on within one chat on one socket.
Payloads, status, and required delivery must match. Preserve the original's
first `await` boundary where a caller or client can observe it under this
rule, not elsewhere.

### Original WebSocket order guarantees

The original [serializes ledger fanout by chat](https://github.com/cfal/garcon/blob/9beca918c98929b226b8b4cc1aa1e6fb01ceb95a/server/controller/server-event-wiring.ts#L179-L191).
The strict comparer gates the following tracks rather than the full
`receiveOrder`, which remains diagnostic:

- Transcript and processing: keep ordinal continuity within a view,
  turn rows and processing in their recorded order relative to the run
  outcome, and replacement boundaries for durable rows, notices, and
  transient permission revisions. Failures without turn-row evidence stay
  payload-checked but are not turn-order anchors. A Stop acknowledgment may
  precede trailing provider rows.
- Session lifetime: keep creation before the recorded provider outcomes
  when there is one creation and no relocation. Check deletion and the
  recorded frames that follow it.
- Reload: keep progress in order before the correlated reply or error;
  the reply and the separate view-replacement broadcast may interleave.
- Same-type tracks: keep title, project path, activity, executor state,
  and search status in order within their chat or socket scope.
- Terminals: keep attach, replay-truncation, status, takeover, termination,
  and detaching errors in their contract order per socket, terminal, and
  attachment. Authentication expiry ends the socket's terminal stream.
  Takeover permits a later status or termination, not new output or replay.
  Plain attach replay and live output compare as one byte stream with
  contiguous sequence numbers; chunk boundaries and the replay/live split
  are free. Fragmented delivery and replay batches keep their wire tracks.

**Independent interleavings.** Different chats and unrelated frame types
may interleave. Pong, reconnect snapshots, operational notices, and socket
faults are not anchors for live chat rows or processing. Broadcasts ending in
`-invalidated`, execution-control updates, list refreshes, read receipts,
subscription replies, and settings changes do not impose arrival order.
Every retained broadcast still pairs with one frame of the same payload.
Which concurrent request wins a lock may vary; its reply must describe the
state that actually won.

**HTTP turn acceptance (diagnostic only).** The fixture records when it
parses the HTTP reply to start, run, fork-run, handoff-run, or plan approval
relative to the same socket's finished, failed, and processing-idle frames.
Turn or request IDs tie outcomes to the reply; an untagged idle counts only
in an unambiguous processing span. This is not wire order or production
browser scheduling. In particular, HTTP response compression can finish
after the socket delivers a terminal, so late replies are not a parity
difference or a golden field. The browser must fence a late acknowledgment
by turn ID instead of marking a terminal turn running again.

**Re-publication.** Processing and activity collapse consecutive equal
values per socket and chat, including a repeated processing value across a
run end. A repeat after the outcome can be dropped, but the first copy before
the outcome cannot be dropped if that moves the transition past the outcome.
Moving an equal repeat between chats is indistinguishable from one chat
omitting it and the other independently publishing it.
The deletion track omits and reports consecutive processing frames immediately
after the deletion only while their full payload equals the last pre-deletion
processing payload for that chat on that socket. The first different payload
or other frame ends the exception; that frame and everything following it
stay strict. Codex's rejected cold start repeats idle immediately after the
deletion on Bun; both tails leave the web client in the same state.

Reload progress collapses identical heartbeats only before the
correlated reply. Payload comparison requires the whole frame to match, not
just phase or row count. Order-free repeats collapse anywhere in the scope
only for identical execution-control or settings snapshots and revisioned
board, chat-preamble, ticket, and review invalidations. Stateless invalidations
and read receipts retain their full multiplicity.

**Original late launch failure.** An original controller's `agent-run-failed`
is diagnostic after a terminal for the same correlated turn on the same chat and
socket. It is reported with the turn and error, and left out of all projections
before recording or comparing. A first failure or a second `agent-run-finished`
stays compared. Rust must not publish the extra failure; the accepted
one-terminal contract was recorded in `parity/known-differences.md#release-and-transport-behavior`.

**Search status (A3).** The first same-phase change arms a 250 ms timer.
Later changes replace its pending value without resetting it. A phase
edge publishes immediately and cancels the timer. An immediately repeated
identical two-frame pulse with `resync: null` is diagnostic. The first
occurrence of each payload, distinct transitions, and final state still
match. This can hide a missed wake when two mutations would produce the
same pulse, so pulse count alone does not establish an index wake.

Separately, two histories may differ in the samples inside a matching,
complete, healthy fixed-catalog resync. Check serial accounting on each
eligible side even if its anchors do not match the other side's. Only
this rule can remove a resync sample from a comparison view. Entry and
exit payloads and their receive tuples, partial tails, and observed
checkpoints stay strict. A span is eligible only on one observed socket
without a replacement, or under a named declaration identifying a
separate observer outside that span. Other sockets stay compared;
ambiguous lifetimes and recipients are not inferred. This compares the
captured histories, not timer cadence or delivery to an unobserved peer.
A required checkpoint must have an executable fixture assertion or stay
in a strict span.
If the original captures disagree and no literal strict representative
matches them all, leave the previous recording untouched.

**Non-turn notice placement.** A contiguous notice-only batch without a turn
may cross an independent row. Both sides must deliver the same notices in the
same relative order, with no ordinal gaps, duplicates, or reversals. Turn
rows keep their relative order; unlisted notices keep their stored position.
The notice cannot cross its triggering transcript row or the next turn's
rows. A child outcome names its request ordinal; for the untagged classes the
preceding assistant row or, for inter-agent delivery, the private command row
anchors the window. Without an anchor the ordinal
stays strict. Replay of the same view keeps already observed notice offsets.
The list is explicit:

- `inter-agent-message-outcome`: [immediate self-send](https://github.com/cfal/garcon/blob/f0f3cd561fc89d47e676088734ee740f7de0b800/rust/parity/suite-trace-regressions.json#L67) puts the notice on opposite sides of the terminal row in the dial captures.
- `chat-id-disclosure`: [Claude immediate-steer](https://github.com/cfal/garcon/commit/de250c89cdef3377968e9e57a67d02ad26f8276b) places it before the tool row on Local Bun and after it on dial-lane Bun.
- `agent-start-outcome`: `garcon-stop-agent` stores it at ordinal 8 after the parent terminal on Local Bun and at 7 before that terminal on dial-lane Bun.
- `agent-resume-outcome`: the `garcon-stop-agent` `remove=false` title stores it at ordinal 14 after the parent terminal on Local Bun and at 13 before that terminal on dial-lane Bun, in all three originals per lane.

`pull-request-reviews-invalidated` is the only revisioned invalidation whose intermediate revisions are free. Both the [Bun microtask](https://github.com/cfal/garcon/blob/01c4a39987a1ff1feb9002ec682e6d63a519e367/server/controller/pull-request-reviews/setup.ts#L143-L152) and the [Rust task](https://github.com/cfal/garcon/blob/01c4a39987a1ff1feb9002ec682e6d63a519e367/rust/garcon-controller/src/pull_request_reviews/setup.rs#L198-L219) send the latest revision when they run. The review suite's originals sent 17/16/17 frames in process, versus 15 on native, and final revisions varied between originals. After identical re-publications are removed, revisions must strictly increase and every other payload field must match. A full HTTP trace checks the last invalidation against its own final GET revision; a broadcasts-only trace cannot make that check and relies on the suite's HTTP assertions for final state.

### Recording and consequences

A strict golden names the projection that recorded it in
`projection`. The comparer refuses a golden with an older or missing stamp and
reports `stale-golden` for that suite and lane. That is neither a match nor a
difference: the file is listed for re-recording, because a native capture
projected later carries tracks the golden never had. `traces record --strict`
writes stamped goldens, and `GARCON_PARITY_RAW_TRACES` keeps each recorded and
compared sample's raw capture under a directory so a golden can be projected
again without a new run.

Strict recording checks reply payloads, gated tracks, and broadcast payloads
before merging. Structure, counts, status values, revisions and coordinates
cannot become wildcards. Only explicitly listed volatile scalar fields, such as
opaque provider IDs, timestamps, measured durations and generated chat titles,
may vary. The recorder verifies the merged expectation against every original
sample and reports each wildcard. Fixture markers are correlated aliases, not
wildcards.

When strict recording finds a differing string, it can retry with a token
binding learned from corresponding original paths. Only recognized fixture
tokens that vary between originals are replaced: the surrounding text and
any fixed token still compare literally. Aliases are assigned in the
projection's traversal order, shared across broadcasts and replies, and
distinct aliases cannot independently bind the same native token. Hex and
UUID forms retain their observed case class. Deliberate case variants bind
their exact spellings to the same underlying value. Fixture and provider
suffixes keep their literal stems and protocol suffixes. Canonical base64
binds by the hash and length of its exact encoded string, including padding,
in image data or text; the media type stays literal. Binding addresses
refer to the gated, notice-lifted projection, with order-free peers
aligned by their literal structure and token shapes. Excluded or ambiguous
frames do not establish a binding. The golden stores the addresses and
shapes, not the raw tokens. A stamp lift for a title without bindings changes
only its stamp.

For Claude fixture task output paths, comparison aliases the SDK's UID
and dash-encoded temp root on both sides. The fixture nonce, session and
task identities, and surrounding tool result text remain compared.

In `opencode-scripted-model`, comparison treats the temp-root component
left before a fixture alias in a slashless `apply_patch` result path as part
of the alias. The fixture identity, relative file path, and result text stay exact.

In the Pi provider-failures and scripted-model suites, `chat-messages`
compaction rows require non-negative integer `preTokens` and `postTokens`.
Both estimates may include cwd text in Pi 1.6.0; 256 characters of path
can shift the estimate by 64 tokens. Recording requires all captured pairs
to be within 64 tokens per field with the same sign of `preTokens - postTokens`
and keeps the first sample's literal values. Comparison applies both checks
against the stored values, so exchanging the estimates fails even within
the tolerance. The exception is keyed to the two suite names, the compaction
row type, and these fields. New Pi suites needed an explicit entry in
`parity/src/pi-compaction-estimates.ts`; other
suites compare the estimates exactly. Only broadcast rows are aligned.
A compaction row in a reload reply would compare exactly; no golden records
one today.

The JavaScript-ordered executor will not be built. At `1920bb3ec` (2026-11-30),
the estimate was about 400 lines for a two-queue executor on top of Tokio,
but the implementation would also touch 299 production local spawn sites in
163 files across 19 crates and 4,383 Tokio
tests. The proposal also needed message-dispatch
boundaries and a temporary `LocalSet` fallback for tests; the executor alone
could not separate callbacks that currently run in one transport poll. That
reach is not justified for reproducing orders the contract does not require
and the original itself does not consistently produce. Keep Tokio and fix
contract failures at their owning boundaries.

Consequences: Strict receive-order traces remain a discovery tool alongside
ADR-020's existing checks. Fix contract failures rather than setting per-title
parity requirements for harmless variations. The historical comparison recorded
those variations in `parity/known-differences.md#accepted-interleaving`.
Passing a strict sample does not prove
that other schedules preserve the contract; use held tests for the required
order where possible.

## ADR-034: Contain a panic where the original catches its error, and release state by guards

Status: accepted (2026-12-02)

Context: The robustness audit at `fce0b96f3` found no panic reachable from
external input or routine environment failure. It did find eight Medium gaps
and two Low where the original catches a thrown error at a boundary and keeps
serving, but the port could hang, wedge state, orphan a child process, or
drop a client with an unexplained EOF. With `panic = "unwind"` a panic ends
only its task, so whatever that task held stays held unless something
releases it as the stack unwinds or the task is dropped.

Decision: A panic is caught at the boundary where the original catches a
thrown error, logged once with its location and backtrace, and answered as
the original answers that error. State the unit of work held is released by
guards.

### The primitive

`garcon_base::panic_containment` provides:

- `contain_sync` and `contain_future`. A contained future is polled in place:
  the wrapper adds no await, spawn, hop or yield. After its poll panics, the
  inner future is dropped inside a boundary of its own, and a panic from that
  drop is logged too.
- `spawn_contained` and `spawn_started_contained`, for a task whose body is
  the boundary.
- `spawn_supervised_loop`, with `LoopPolicy::ContinueNextTick` or
  `RestartWithBackoff`, for a loop that restarts. Stopping it drops the
  iteration in flight, so a loop whose admitted iteration must finish during
  shutdown contains each callback in its own loop instead; the scheduled
  prompt timer does.
- `ScopeGuard` (`defer`), whose `disarm` takes `&self`, so a guard shared
  through an `Rc` or moved into a closure can be disarmed.
- `PanicReport::log`, `log_with`, `log_agent` and `warn_agent`, described
  under logging below.
- `test_fault::maybe_panic`, a planted panic for tests, compiled only into
  `garcon-base`'s own tests and builds with the `test-support` feature.

### Boundaries and answers

- HTTP request: `500` with the original's unhandled-route JSON on the
  connection, which stays open. The worker's CLI gateway answers a panicked
  dispatch with `503 CLI_OUTCOME_UNKNOWN`.
- Browser WebSocket message: a `WsFault` with "WebSocket operation failed";
  the socket stays open. `BrowserSessionGuard` releases the peer and its
  client slot however the session ends.
- Per-chat server event task: its settlement guard removes the task, runs
  the fanout continuations and wakes the chat's next task; the next wait for
  idle reports the panic once.
- Incoming executor RPC: an error reply; the admission lease is released on
  drop.
- Execution coordinator: chat ownership, direct and snapshot reservations,
  and stop tasks are released by guards, so a panicked turn neither leaves a
  chat processing nor blocks the next one.
- Provider event publication: a panic is logged without unwinding into
  the reader; it neither fails the turn nor kills the child process.
- Provider output reader: a panic fails the turn or the transport and kills
  the child process.
- `TaskWorker` job: the job fails with the panic's message, its thread is
  retired, and a fresh thread serves the next job.

Loops:

- The controller's HTTP accept loop and the workspace lease heartbeat are
  fatal. The controller cancels its fatal-shutdown token, runs its existing
  orderly shutdown (ADR-022) and exits non-zero. A heartbeat with no
  compromise handler exits with status 1, as explicit lock loss does.
- The worker's executor link listener restarts with backoff; when the
  restarts are exhausted the worker returns an error through its own
  shutdown path.
- The event-loop stall monitor and terminal pruning continue on the next
  tick. The review scanner, metadata repair, transcript search and the
  scheduled prompt timer contain each tick or callback where it runs.
- A per-connection or per-session loop (a browser socket, a Noise link, a
  provider's output reader) ends only its own connection or session, which
  is retired rather than reused.
- The shared ACP runtime closes its sessions through its shutdown owner,
  `AcpShutdown`, which fences process launches and joins pending native
  work; its guards cover only a turn that unwinds or is dropped.

### Guards

A guard releases when it is dropped and is disarmed when its work
completes, so it releases alike on a panic and when its task is simply
dropped. Cooperative closes (a terminate signal and its grace period, a
drain, a normal exit) are unchanged: a guard acts only on unwind or drop.
Four rules apply:

1. State is released by a guard (`defer` or a domain `Drop`), never by code
   that runs after an await or after a call into an injected logger, clock
   or callback. Wrapping the future in a boundary is not enough when the
   cleanup follows it.
2. State claimed before a spawn is guarded right after the claim, and the
   guard moves into the task. A guard built inside the task body does not
   exist until the first poll, so a task dropped unpolled would strand the
   state (`spawn_started` polls once synchronously).
3. Logging a contained panic never unwinds. The `PanicReport` methods
   contain the logger call; if the logger panics, the line and that panic go
   to stderr and the caller's cleanup still runs.
4. A guard never asks `std::thread::panicking()`. A contained future is
   dropped after `catch_unwind` has returned, when that reports false, and a
   dropped task is not panicking either.

A `Drop` body cannot fail: no `expect`, no `?`-propagated emit, nothing that
awaits; cleanup that must await is handed to an owner that runs it. A child
process whose owner is abandoned is killed by `ChildKillGuard` (its process
or its process group on Unix, `TerminateProcess` on Windows); the reaper
disarms it through a `ChildKillDisarm` handle when it observes the exit.
Where one task owns the `tokio::process::Child` itself, `kill_on_drop(true)`
is enough.

`AssertUnwindSafe` at the boundaries is sound on the single core thread
(ADR-017): `RefCell` does not poison, `clippy::await_holding_refcell_ref` is
denied so no borrow spans an await, and state that spans an await is held by
a guard.

### Logging

Every panic log line is a message followed by JSON fields: `error` (the
report's summary), `location` (or null) and `backtrace`, then the site's
context fields, which cannot replace those three. `log` and `log_with` write
through a `Logger`; `log_agent` and `warn_agent` write through a provider's
`AgentLogger`. `warn_agent` logs at warn level where the original logs a
caught error, with the bare panic message as `error`, as the original's
line carries the thrown message. A report is never lost because its logger
failed: if the logger itself panics, the line and the logger's own panic go
to stderr at error level whatever `GARCON_LOG_LEVEL` says, and the caller
continues. Before the consolidation Claude's turn publisher and the
transcript search service dropped such a report silently, and the shared
provider events wrote it at the configured level.

One process panic hook is installed in each server binary's startup setup
(`garcon-server`, the controller and the executor), before any thread
starts. Inside a boundary it records the location and backtrace
and prints nothing, so the boundary logs the panic once. An uncontained
panic prints at error level whatever `GARCON_LOG_LEVEL` says. A panic that
escapes a destructor during a contained unwind prints both panics before
the process aborts.

### Stacks

Each server binary runs its runtime on a thread with a fixed 8 MiB stack
(`SERVER_STACK_BYTES`), as do the blocking pool, the task worker and the
search workers. An uncontained panic on that thread exits with 101 after
one log line. PTY threads copy bounded chunks without recursing and keep a
fixed 2 MiB stack (`PTY_THREAD_STACK_BYTES`), which leaves room to capture a
contained panic's backtrace. Deep JSON values are written and copied with
a stack that grows per level, so their depth does not depend on the
thread's stack.

### Constraints every change held to

1. Nothing changes when nothing panics. A wrapper polls in place and adds no
   await, spawn, hop or yield; a change of task structure is named in its
   commit with the file and line, for the ordering census (ADR-033).
2. Fatal means orderly: the existing shutdown path and a non-zero exit, with
   no `exit` or abort from a guard.
3. `Drop` bodies cannot fail.
4. No Clippy ban over every spawn site; the structure checks below instead.
5. Tests are part of each fix. A planted panic asserts what the client
   observes, that the state is released, and that the next unit of work
   succeeds; each such test fails with containment removed, with its guard
   removed, and with its plant removed.

Consequences: The workspace structure test rejects a production type named
for a lease or guard that has no `Drop`, unless it is listed with the field
that releases it (`ProducerLease` is listed because core closes it
explicitly); it rejects `std::thread::panicking()` in production code; and
it keeps `test-support` a dev-dependency feature, so no plant reaches a
release binary. Every plant left in production code is reached by a merged
test. Some failures are outside this record and end the process: stack
overflow, allocation failure, a panic escaping a destructor during
unwinding, a panic crossing a foreign function boundary, and fatal signals.
They are left to process supervision and to the crash recovery of the
durable stores.

## ADR-035: Bounded-synchronous controller storage

Status: accepted by the user (2026-12-05)

Context: On the single controller thread ([ADR-017](#adr-017-one-core-thread)),
`publish()` validates and commits a ledger transaction synchronously so every
commit consumer (browser fanout, metadata, search, session registry, remote
producer frontier and acknowledgement, permission actionability, run-end and
queue transitions, and inline embedded commands) can rely on durability without
yielding across awaits. Direct measurements across Linux native ext4, Linux
bind mounts, and native Windows showed warm `WAL`/`NORMAL` single-row appends
have `p99` below `0.2 ms`, whereas automatic WAL checkpoints on the warm writer
(5-28 ms roughly every 168 rows), cold opens, closes, handoff
`wal_checkpoint(FULL)`, competing external writers at a 5,000 ms busy timeout,
singleton `FULL`-mode database fsyncs, and whole-view scans (`last_run_outcome`,
handoff `rows_after`, `read_resend_candidates`, and `compose_input_prompt`) can
block for hundreds of milliseconds or grow linearly with transcript depth
(roughly `435-438 ms` median on Linux and `595-600 ms` on Windows at 100,000
literal rows, and >25 ms idle-notice fanout tails by ~3,700 unstopped
notice/literal rows on both stock and managed controllers). Separately,
cancelling `last_run_outcome` on the shipped unmanaged store could detach its
read-only `spawn_blocking` SQLite connection across workspace lease release.

Decision: Adopt bounded-synchronous storage (Option A) rather than a
multi-threaded runtime, an alternate async I/O driver (`compio`/`io_uring`),
speculative write-behind, or commit-first asynchronous `publish()`:

- Keep current-thread Tokio with `LocalSet`, loop-owned controller state, and
  synchronous committed warm SQLite reads and writes on installed per-chat
  ledgers. Provider-owned SQLite stores, such as the Local shell provider's
  native store in `garcon-agent-shell`, follow the same rule: in combined
  `garcon-server` mode and on the executor they execute on an off-loop worker
  rather than blocking the shared or executor loop. The boundary and its
  primitives are described in [EVENT-LOOP.md](EVENT-LOOP.md).
- Host `tickets.sqlite` and the pull-request-reviews store on dedicated FIFO
  worker threads with bounded admission, panic containment, and ordered drain
  before workspace lease release.
- Move per-chat ledger cold open and probe, idle eviction, explicit close,
  trash deletion, handoff `wal_checkpoint(FULL)` verification, and bounded
  staging batches off the loop behind incarnation-keyed residency, loop-local
  pins, and an in-memory current-view mirror. Keep managed residency disabled
  in production startup until Phase 2 repairs, the shutdown reader join,
  bounded resend/input composition, and the Phase 3A warm-writer policy pass
  the unchanged paired Linux and native Windows serving gate (`p99 < 25 ms` per
  trial and probe family, expected in-hold progress, zero unexpected failures)
  together with scenario replays, Local and both remote dial lanes, restart,
  and long-chat suites. The activation change makes
  `TranscriptLedgerStore::new_managed` the production startup constructor.
- Seal and physically join `last_run_outcome` read-only workers and confirm
  physical writer closure before releasing the workspace lease on both
  unmanaged and managed paths, including when callers are cancelled or startup
  unwinds. Withhold lease release only for unproven physical storage custody,
  not for already-joined failed JSON or metadata flushes.
- Bound all four transcript scans so none walks proportional to full history on
  the serving loop: `last_run_outcome` pages on a read-only worker; handoff
  `rows_after` streams bounded pages while decoding every tail row; and
  `resend_candidates` / `compose_input_prompt` bound work across presentation
  notices, literal inputs, and overtaken `through_ordinal` watermarks while
  preserving exact candidates, order, view semantics, and read vs write failure
  fences. Where a warm connection-local resend-tail cache avoids re-querying
  SQLite on idle fanout and prompt composition, external on-disk corruption of
  an already-cached skipped row is not re-decoded during the warm hit; it is
  detected indirectly after cold reopen (off-loop pre-hydration leaves corrupt
  tails uncached rather than installing an open fence, so the next read/compose
  fails closed), on page/replay reads, or on rehydration.
- Under Phase 3A warm-writer settings, disable automatic checkpointing
  (`PRAGMA wal_autocheckpoint = 0`) on the installed warm writer in favor of
  coalesced off-loop `PASSIVE` checkpoints on a separate connection (physically
  retired and joined before `Delete`, `HandoffFull`, `Close`/`EvictIdle`, and
  `Shutdown`), and scope `PRAGMA busy_timeout = 0` to the installed warm loop
  writer (retaining bounded waits on off-loop cold open, `HandoffFull`, and
  read-only `activity` scans, and restoring warm pragmas before returning a
  checked-out writer). Keep external writer lock contention (`422
  TRANSCRIPT_UNAVAILABLE` write fence under WAL `BEGIN IMMEDIATE`, read+write
  fence under `EXCLUSIVE`, with zero added retries) and pinned-reader WAL
  growth (structured lag warning and recovery log, best-effort close-time
  `PASSIVE`, no write refusal or hard WAL quota) explicit and verified before
  enabling those warm-writer pragmas.

Consequences: Preserves synchronous commit-to-consumer ordering, remote ACK
safety, and `ADR-034` panic/guard boundaries without migrating callers to an
asynchronous offer protocol. Accepted residuals: an OS-stalled warm SQLite read,
write, or fsync still pauses the controller loop for its duration; no timeout
bounds filesystem I/O; an external reader holding a WAL snapshot can grow that
chat's WAL; and once zero busy timeout is enabled on the warm writer, an
unsupported external writer lock fences the affected chat with non-retryable
`422` instead of blocking every socket.

## ADR-036: Freeze the TypeScript Reference and End Differential Parity

Status: accepted

Rust (`crates/`) is the sole product implementation and behavioral authority.
`legacy/server`, `legacy/server-agents`, and `legacy/cli` are frozen. Implement
and verify new features, provider capabilities, routes, and bug fixes in Rust,
with `contract/` and `web/` changes where needed. No TypeScript reference
counterpart, `parity:record` run, or original-side replay is required.

The integration CI cutover precedes this freeze. Server integration, browser
E2E, live conformance, search scale and endurance, and Bombadil CI exercise
`garcon-server`, `garcon-controller`, `garcon-executor`, and `garcon-cli` as
applicable. `GarconTestClient` verifies [ADR-033](#adr-033-match-contract-order-not-scheduler-order)
WebSocket protocol order live, rather than requiring the same scheduler order.

Maintain the `cases.jsonl` unit corpora directly as Rust table tests
through `garcon-cases`. Expected results, including native error outcomes
and deterministic ordering, live in each row without recorder manifests
or overlays. Pure specification checks use fixed expectations; external
Bun peers exercise the live wire or transport without exact-version guards.
Keep the 129 black-box HTTP, WebSocket, and
disk scenarios active through `bun run parity:replay:native`. The
[committed baseline](../../parity/replay-report-native.md) records 13,409
matching cases and 129 matching disk snapshots. Extract the remaining live
dependencies before physically deleting `legacy/` and differential `parity/`.

### Canonical Native Behavior

- RFC 9112 absolute-form HTTP targets use the target authority; invalid
  authority is rejected with 400. Rejected uploads use bounded 413 discard.
- ACP drains stdout for up to 100 ms after child exit. Ledger staging and
  deletion warnings are narrower, and event-loop stall logs report RSS.
- OpenCode recovers after a transient missing binary. Codex, OpenCode, Claude,
  Pi, Amp, Factory, and the ACP agents clean up their owned Unix process groups.
- JSON is limited to 3,072 container levels. Malformed provider arrays, usage
  totals, and ACP `sessionId` are rejected at the typed boundary.
- A fork target collision preserves the existing target. Only manual native
  Reload and explicit Clear rotate the view; in-place handoff does not.
- [ADR-014](#adr-014-only-current-version-workspaces) stands: open pre-v10
  workspaces once with Garcon v0.4.2 before opening them in Rust.

### Native Fixes Still Required

The following differences are not accepted as-is. The
[roadmap](TODO.md) tracks their native fixes:

- Redact handoff compaction prompts and warning cause chains (OBS.01/TEST.09).
- Make Linux glibc refuse shebang-less executable text with `ENOEXEC`, as
  static musl does.
- Unify Windows controller and worker environment lookup to be
  ASCII-case-insensitive, and refuse missing HOME consistently.
- Reset the SPA resend opt-out on a confirmed server restart, even if the
  view ID is unchanged.

## ADR-037: Spawned Managed-Local Executor Over Loopback WebSocketLink

Status: accepted (2026-12-09)

Context: [ADR-022](#adr-022-the-controller-and-the-executor-are-separate-crate-graphs)
kept Local in process because routing it through the link would have changed
recorded Local behavior under
[ADR-020](#adr-020-three-levels-of-recorded-behavior).
[ADR-036](#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
froze the TypeScript reference and ended differential parity, so that reason
no longer holds. The combined `garcon-server` binary (94.33 MiB in the `dist`
build) duplicates the controller and the executor to compose Local, and Local
shares the controller's core thread
([ADR-017](#adr-017-one-core-thread)), address space and descriptor table. A
killed server also leaves behind the process groups its providers started.

Decision: The controller spawns `garcon-executor --managed-local` for Local
and reaches it through the existing `WebSocketLink` on `127.0.0.1:0`, without
TLS and with a fresh executor secret for each controller start. Both lanes,
the relay and the journal work as for a remote executor. The only wire
addition is each integration manifest's generation defaults, which automatic
generation reads from Local's catalog.

- Stdin carries one bootstrap line, `{"url","secret"}` of at most 4,096 bytes,
  and then stays open for the child's lifetime. A native watcher thread stops
  the worker at end of input, so the worker shuts down in order whenever the
  controller exits, including by `SIGKILL`. Stdout carries no protocol.
- Framing the link over stdin and stdout was rejected: providers, the logger
  and C libraries write to stdout; one pipe puts bulk replies ahead of aborts
  and PTY input unless a new multiplexer is written; Tokio's stdio reads run on
  the blocking pool and cannot be cancelled at shutdown; and Windows anonymous
  pipes cannot use overlapped I/O.
- A second executor thread in one process was rejected: the `garcon-interface`
  traits are `?Send` and hold `Rc` facets, so crossing threads still needs the
  RPC boundary over an in-memory stream, a third transport in `garcon-link`,
  and the combined binary, without fault isolation.
- The managed worker keeps Local custody: executor ID `local`; integration
  storage in the controller's workspace directory, so Shell and Direct
  sessions stay under `<workspace-dir>/agent-data/`; no workspace lease,
  because the controller holds it; no CLI gateway; and children that inherit
  `GARCON_CONFIG_DIR` and `GARCON_RUNTIME=controller`, so `garcon-cli` reaches
  the controller's listener as the Local principal. It writes no lifecycle
  frames to stdout.
- The executor snapshot for `local` is unchanged, including `bulk: null`.
  `EXECUTOR_PROTOCOL_REVISION` goes from 74 to 75 for the manifest's
  generation defaults.
- `garcon-controller` starts the managed worker by default
  (`--with-local-executor`). `--without-local-executor`, or
  `GARCON_LOCAL_EXECUTOR=false` without either flag, keeps the
  [ADR-030](#adr-030-a-controller-without-a-local-executor-lists-local-as-unavailable)
  controller without Local. The worker binary is `--executor-binary`,
  `GARCON_EXECUTOR_BINARY`, or `garcon-executor` beside the controller;
  `PATH` is never searched, and a missing binary fails startup.
- Shutdown keeps the [ADR-035](#adr-035-bounded-synchronous-controller-storage)
  custody order: the controller closes the link and the child's stdin, sends
  `SIGTERM`, waits a bounded grace, escalates to `SIGKILL`, and confirms the
  child's exit before it releases the workspace lease. If the exit cannot be
  confirmed, the lease is not released. When the child exits unexpectedly, the
  controller ends the link's reconnect grace at once, fails the bindings the
  worker lost, and respawns with backoff and a crash limit.

Consequences: Local costs a second process, with more idle memory, a slower
cold start and a supervision state machine in the controller. Local calls pay
link framing and encryption, Local reverse credential calls take the RPC
deadline, and Local replies take the primary lane's size limits. Stages D2a
and D2b added the executor manager slot and the controller supervisor. Stage
D3 moved the `garcon-server` composition tests into the test-only
`garcon-composition-tests` crate, where they start the controller with its
managed worker, and removed the binary: the workspace ships
`garcon-controller`, `garcon-executor` and `garcon-cli`. Only
`garcon-executor` composes an executor, and production controller code accepts
no runtime object for Local; the workspace structure tests enforce both. See
[LOCAL-EXECUTOR-DECOUPLING.md](LOCAL-EXECUTOR-DECOUPLING.md).

## ADR-038: Isolate Python evaluation in a fourth binary

Superseded by [ADR-039](#adr-039-run-the-evaluator-in-a-child-of-each-host).

The controller owns workflow replay and the executor owns chat script steps.
Both invoke a matching `garcon-monty-worker` for one bounded pass over private
stdio. Parsing and evaluation share the child process so a timeout or allocator
failure can end the pass without taking down the host. The host checks each
proposal and owns permissions, effects and durable evidence. No interpreter
snapshot crosses a wait. The [installation contract](../cli.md#python-evaluator)
requires a sibling executable even on standalone executor hosts. Failure to
establish readiness disables dependent work without changing execution target.

## ADR-039: Run the evaluator in a child of each host

Shipping a separate evaluator required operators to keep a matching executable
beside every controller and executor. Both hosts now link `garcon-monty-worker`
as a library. At startup each host canonicalizes the path returned by
`std::env::current_exe()` and registers it once. Each pass launches that
same path with `--script-worker` as the only argument. The CLI has no
evaluator role.

The child handles one bounded pass over private stdio under confinement.
The parent retains permission checks, host effects, cancellation and child
cleanup. The controller owns workflow evaluation and the executor owns
script steps. The executor link and browser contracts are unchanged.
See the [operator guide](../cli.md#python-evaluator) for readiness checks.
