# Integration Tests

Run `bun run setup:integration` from the repository root to install the exact Claude Code, Codex, OpenCode, and Pi versions in [package.json](./package.json). Normal Garcon setup skips these test dependencies. CI runs the real CLIs against scripted models: a PR that updates a pin and [lockfile](./bun.lock) tests the new version, while an upstream release alone does not. [Antigravity](../scripts/install-antigravity-cli.ts) and [Vercel fx](../scripts/install-fx-cli.ts) have separately pinned installers.

Integration fixtures default to Rust and fail if the binaries are missing. Build the controller, executor and CLI before running the suites. The controller and executor each launch their own [evaluator child](../docs/cli.md#python-evaluator).

```sh
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
cargo build --locked --release -p garcon-cli --example ipc-restart-probe
export GARCON_TEST_RUST_CLI_PROBE="$PWD/target/release/examples/ipc-restart-probe"
```

To run only the pinned fx conformance cases on Linux x86_64, use the built binaries above:

```sh
export FX_BIN="$(bun scripts/install-fx-cli.ts)"
GARCON_SACS_DRIVERS=fx bun run --cwd integration-tests test:sacs
```

Set `GARCON_TEST_EXECUTION_BACKEND` to `remote-controller-dials` or `remote-executor-dials` to exercise an executor link instead of managed Local. The fixture supplies its own fx profile and model endpoint; it does not use your login.

This suite validates Garcon across real process and transport boundaries. It starts an isolated Garcon server, drives its HTTP and WebSocket contracts through a typed client, and uses deterministic OpenAI-compatible and Anthropic Messages fake providers. The E2E lane adds the production SPA and Lightpanda; the Chromium lane owns rendered layout and browser geometry.

Integration coverage is required, not optional, when a change can fail only after multiple owners interact. Queueing, transcript stability, reconnect, restart recovery, command idempotency, concurrent chats, provider failures, forks, and deletion all belong here. A focused unit test should still cover the underlying component behavior.

## Choose The Test Layer

| Behavior | Location |
| --- | --- |
| Pure logic, parsers, stores, reducers, adapters, and isolated components | A unit test beside the owning production module |
| Server behavior spanning HTTP, WebSocket, provider IO, persistence, process lifecycle, or multiple server services | `tests/server/` |
| User behavior whose contract includes SPA routing, rendering, dialogs, browser events, or client/server coordination | `tests/e2e/` |
| User behavior whose contract depends on rendered layout, measurement, scrolling, focus, or selection geometry | `tests/chromium/` |
| Focused WebKit engine compatibility for login, chat delivery and draft reload on desktop/touch viewports | `tests/webkit/` |

Prefer the lowest layer that can reproduce the failure, but do not mock away the boundary under test. Cross-boundary production regressions generally require both a focused unit test and a regression test in this package. Lightpanda tests complement server integration tests; they do not replace them.

## Structure

```text
integration-tests/
  support/
    integration-fixture.ts   Isolated server, provider, directories, restart, and diagnostics
    garcon-process.ts        Garcon child-process lifecycle
    garcon-client.ts         Typed HTTP and WebSocket test client
    fake-openai-server.ts    Strict OpenAI-compatible provider double and response plans
    fake-anthropic-server.ts Strict Anthropic Messages provider double and response plans
    chat-assertions.ts       Shared transcript assertions
    e2e-fixture.ts           Server fixture plus Lightpanda and production SPA
    spa-driver.ts            Reusable user-level SPA actions and waits
    lightpanda-process.ts    Isolated Lightpanda CDP lifecycle
    chromium-fixture.ts      Server fixture plus real Chromium and failure diagnostics
  tests/
    server/                  Black-box server integration tests
    e2e/                     Lightpanda SPA workflows
    chromium/                Rendered-browser geometry and interaction workflows
  artifacts/                 Failure diagnostics; generated and gitignored
```

Keep scenario policy in the test and reusable mechanics in `support/`. Extend `GarconTestClient` for a new typed API operation instead of scattering raw `fetch` calls. Extend `SpaDriver` when multiple browser tests need the same user action. Add a shared helper only when it has a clear owner and removes real duplication.

## Server Test Pattern

Use `withIntegrationFixture` so every test receives fresh config, workspace, project, home, server, WebSocket client, and both fake-provider states. Direct helpers take an explicit agent configuration; use `fixture.directAgents.openAi` or `fixture.directAgents.anthropic` so protocol selection is visible at each call site.

Controllers bind `0.0.0.0` with authentication enabled. Each fixture seeds random credentials before startup, and its HTTP, WebSocket, and browser clients authenticate automatically. Use `fixture.client.fetch()` for raw controller requests; plain `fetch()` remains unauthenticated for negative tests. Controller restarts preserve the fixture's signing secret so existing browser tokens remain valid.

For additional Chromium contexts, call `authenticateChromiumContext(context, integration)` before navigation. Playwright `page.request` calls do not inherit browser local storage; use the authenticated fixture client or pass `Authorization: Bearer ${integration.garcon.authToken}` explicitly. Raw WebSocket upgrades must pass `webSocketProtocolsForAuth(integration.garcon.authToken)` from `contract/ws-auth.ts`.

```ts
test('preserves the invariant', async () => {
  await withIntegrationFixture('descriptive-artifact-name', async (fixture) => {
    const chatId = fixture.newChatId();
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'unique-input' });
    const eventCursor = fixture.client.markEvents();

    const accepted = await fixture.client.startDirectChat({
      chatId,
      content: 'unique-input',
      projectPath: fixture.dirs.project,
      agent: fixture.directAgents.openAi,
    });
    await held.received;
    held.releaseEcho();

    await fixture.client.waitForTurnTerminal(chatId, accepted.turnId, {
      afterIndex: eventCursor,
    });
  });
});
```

Register provider holds or failure plans before sending the command. Mark the WebSocket event cursor before the action that should emit events. Await terminal state by exact chat and turn identity. Assert the externally observable contract across the relevant HTTP response, WebSocket events, provider requests, transcript, queue, and durable state rather than reaching into server internals.

Use `restartGarcon()` for graceful restart behavior and `crashAndRestartGarcon()` for abrupt-loss recovery. Make concurrency deterministic with provider holds and explicit release order, not timing guesses.

Await IO before asserting on it. Bun 1.4.2's pending `.resolves`/`.rejects` matchers synchronously re-enter its event loop, which can lose subprocess pipe events or WebSocket frames and close a healthy socket with code 1002. Use `expect(await operation())` for success, `expect(await rejectionOf(operation()))` for an exact rejection value, or `expect(await throwingRejectionOf(operation())).toThrow(...)` for a thrown-error matcher. The rejection helpers fail on unexpected success. A source guard rejects promise matchers throughout this package; do not reconnect, retry, or relax assertions to hide this runtime bug.

## Executor Parity

`support/server-suite-inventory.ts` is the shared Local and remote suite inventory. New server suites run in all three lanes by default: `local` (the controller's managed Local worker), `remote-controller-dials`, and `remote-executor-dials`. Explicit, reasoned exceptions run once for controller-only behavior, test infrastructure, or suites that already own their backend matrix. CI runs four shards each for Local and controller-dials and three for executor-dials, assigned longest-first from per-file durations in `scripts/suite-durations.json` with the lane median for unmeasured suites. Refresh those durations from a successful main run with `bun scripts/refresh-suite-durations.ts --run <run-id>`. SACS runs separately in all three modes. The Server Tests workflow typechecks the entire integration suite, including browser tests. No live credentials are needed.

```bash
GARCON_TEST_EXECUTION_BACKEND=remote-controller-dials bun run --cwd integration-tests test:server:lane
GARCON_TEST_EXECUTION_BACKEND=remote-executor-dials bun run --cwd integration-tests test:server:lane --shard=1/3
bun run --cwd integration-tests test:server:lane --list
```

Selecting a backend alone does not prove remote coverage:

- Chat helpers target `client.executorId`. Raw executor-service requests must explicitly carry that identity; the fixture never rewrites arbitrary HTTP bodies.
- Use `executionDirs` for native files, home and project paths, and `dirs` for controller configuration and ledgers. `prepareWorkspace` prepares the execution host; `prepareControllerWorkspace` seeds controller-owned storage. Prefer `projectRoots: 'separate'` for routing assertions.
- Inspect provider logs through `executionLogs`, not controller logs. OpenCode supervisor checks use `readExecutionSupervisorStates` to identify children of the selected runtime across restarts.
- CLI workflows use `withCliFixture` and `cliConnectionArguments`. Remote lanes explicitly grant CLI access and connect through the worker gateway, rather than exercising controller HTTP with a remote chat. Grant denial and revocation remain in the dedicated executor CLI suite.
- Shared Files, Git and Terminal runtime contracts also run against both real Noise adapters in their owning unit suites. Filesystem fault injection and deterministic PTY doubles remain available behind the adapter. Pure parsers, provider translations and internal algorithms still run once.

Keep transport loss, late completion, session replacement and authority tests in their dedicated remote matrices. Keep real-worker and browser acceptance alongside the adapter contracts; in-process doubles do not establish process isolation or UI recovery. Mixed-pressure/channel topology is separate work, not an additional parity gate.

## E2E Test Pattern

Use `withE2eFixture` and `SpaDriver`. Open the SPA and wait for its WebSocket before interacting.

```ts
await withE2eFixture('descriptive-e2e-name', async (fixture) => {
  const app = new SpaDriver(fixture.page, fixture.integration);
  await app.open();
  await fixture.waitForSpaWebSocket();

  await app.startOpenAiDirectChat('unique-ui-input');
  await app.waitForText('echo:unique-ui-input');
  fixture.assertNoBrowserErrors();
});
```

Perform the behavior under test through the SPA. The typed client may prepare state or make authoritative server assertions, but it must not bypass the browser action being tested. Wait for a transition that could not already be true before the action, such as a changed chat ID, a correlated provider request, or a new WebSocket event. Do not treat pre-existing transcript text as proof that a click completed.

Lightpanda validates DOM, routing, events, and browser/server coordination. It does not validate pixel layout or screenshots; use an appropriate rendered-browser workflow for visual assertions.

Lightpanda 0.3.5 logs uncaught timer exceptions without emitting CDP `pageerror` events. Its fixture enforces reported console/page errors, but Chromium's injected-error contracts own verification of real uncaught exceptions, including sibling pages and additional contexts.

## Determinism And Cleanliness

- Never use arbitrary sleeps. Wait on a correlated event, provider request, route change, DOM predicate, process state, or durable API result.
- Never depend on test order, fixed ports, the developer's Garcon data, external network services, or real provider credentials.
- Use `fixture.newChatId()`, unique message text, and generated request identities. Do not invent invalid or wall-clock-sensitive identifiers.
- Assert exact chat, turn, request, and queue-entry identities when races are possible. Count duplicate-sensitive transcript rows explicitly.
- Keep each test focused on one invariant. Split unrelated workflows instead of building a long scenario that obscures the failing boundary.
- Use the fixture wrappers for teardown. Do not manually kill Garcon or Lightpanda processes.
- On Linux, fixture teardown reaps and reports processes left behind. Rust-side strays after graceful shutdown fail the test by default; `GARCON_TEST_FAIL_ON_STRAYS=0` disables failure, not reaping or reporting. Original-side strays and strays that may belong to a deliberately crashed process are reported only.
- Consume every fake-provider response plan and release or explicitly abort every hold. Cleanup intentionally fails on unused plans, protocol violations, leaked holds, or unexpected process exits.
- Both browser fixture wrappers reject unexpected page exceptions and console errors after successful scenarios. Keep mid-scenario `assertNoBrowserErrors()` checks where useful. For deliberate outages or revocations, wrap only the fault/recovery operation in `withExpectedConsoleErrors(messages, run)`, using exact console messages or full-message regexes. The operation must assert recovery independently; zero or repeated matching diagnostics are allowed, since network failures do not map one-to-one to browser logs. Prior errors, page exceptions, unrelated diagnostics, and later errors remain fatal. When logging itself is the contract, `consumeExpectedBrowserErrors(messages)` validates an exact batch, including duplicates. Chromium also observes sibling pages. Register additional contexts with `fixture.watchBrowserErrors(context)` before creating pages. Do not swallow protocol, cleanup, or shutdown failures.
- Do not commit generated files under `artifacts/`. Successful runs remove their temporary directories automatically.

Set `KEEP_INTEGRATION_ARTIFACTS=1` to retain isolated non-credential fixture directories for investigation. Credential-backed fixtures always remove their temporary provider homes and transcripts. Failed server tests write diagnostics under `artifacts/server/`; failed E2E tests write the DOM snapshot, browser errors, Lightpanda logs, server exchanges, WebSocket events, and provider requests under `artifacts/e2e/`.

## Running Tests

From the repository root:

```bash
bun run typecheck
bun run test:integration:server

CLAUDE_TESTING_KEY=... \
CLAUDE_TESTING_BASE_URL=... \
CLAUDE_TESTING_MODEL=... \
bun run test:live:claude
CODEX_TESTING_KEY=... \
CODEX_TESTING_BASE_URL=... \
CODEX_TESTING_MODEL=... \
bun run test:live:codex
DEEPSEEK_TESTING_KEY=... bun run test:live:opencode

bun run build
LIGHTPANDA_BIN=/path/to/lightpanda bun run test:integration:e2e
bun run test:integration:chromium
bun run test:integration:webkit

bun run check
bun run test
```

`bun run test:integration` runs the deterministic server integration lane but not the credential-backed live-provider or Lightpanda lanes. The root `bun run test` command runs the server and web unit suites, so run the integration commands explicitly while developing cross-boundary changes. Credential-backed suites use the separate `test:live` and `test:live:<provider>` commands; do not run them locally unless actively changing those tests, and rely on the PR CI live-provider gate otherwise. The live Claude and Codex lanes use agent-specific secrets, low effort, and their pinned test-only CLIs. Claude requires `CLAUDE_TESTING_KEY`, `CLAUDE_TESTING_BASE_URL`, and `CLAUDE_TESTING_MODEL`; Codex requires `CODEX_TESTING_KEY`, `CODEX_TESTING_BASE_URL`, and `CODEX_TESTING_MODEL`. Store these values as repository secrets, not public workflow literals, variables, or documentation. Codex appends `/responses` to its configured API base URL through the pinned CLI's credential proxy, which receives the key only on stdin and keeps it out of Codex's environment and files. CI masks all configuration values and blocks diagnostic uploads that contain them. Scripted-model tests inject synthetic configuration and require no live secrets. The live OpenCode lane requires `DEEPSEEK_TESTING_KEY` and defaults to the pinned test-only OpenCode binary with `deepseek/deepseek-v4-flash`; `OPENCODE_TESTING_PROVIDER=openai` (with `OPENAI_TESTING_KEY`) and `OPENCODE_TESTING_MODEL` select another supported provider or model. All live lanes use a temporary provider home without changing the user's CLI login and redact failure diagnostics that omit provider content and server logs. The E2E fixture requires a current production build at `web/build/index.html` and an executable `LIGHTPANDA_BIN`. CI pins the Lightpanda binary in `.github/workflows/integration-tests.yml`: it downloads the pinned release asset, falls back to the same binary in the project's `lightpanda/browser` image pinned by digest when that download fails, and verifies the pinned SHA-256 on either path, including a cached copy.

Focused runs are useful while iterating:

```bash
cd integration-tests
bun test --max-concurrency=1 --timeout=30000 tests/server/queue-lifecycle.test.ts
bun test --max-concurrency=1 --timeout=60000 tests/e2e/queue-workflow.test.ts
bun test --max-concurrency=1 --timeout=120000 tests/chromium/transcript-virtualization.test.ts
```

Keep the configured single-test concurrency. The suites exercise process lifecycle and ordered race scenarios deliberately.

When a proxy is set in your environment, Bun tests still reach `127.0.0.1`, `localhost` and `::1` directly. Cargo tests do too, through a default `NO_PROXY`; if you set your own, include those addresses in it.

CI splits Chromium files across three runners by measured duration in `scripts/suite-durations.json` (unmeasured files get the median; refresh with `bun scripts/refresh-suite-durations.ts --run <run-id>`), retaining a separate Bun process per file and serial tests within each runner. Run one shard locally with `bun run test:integration:chromium --shard=1/3`; omit `--shard` to run the full suite.

The separate WebKit CI lane installs Playwright WebKit with its system dependencies and runs a focused desktop/touch-viewport smoke. Install it locally with `bunx playwright install --with-deps webkit` from `integration-tests/`. This checks another browser engine on Linux, not native Safari, iOS, or macOS. Chromium remains the full rendered-geometry lane.

`scripts/__tests__/test-inventory.test.js` reconciles repository test filenames with primary discovery commands. Backend matrices and browser shards subdivide those lanes; live and endurance commands remain separate.

Transcript inventory supports direct `test`/`it`/`describe` registrations, `each`, `skipIf`/`runIf`, and `concurrent`/`serial`. Titles may use literal strings, template fragments, and literal object tables in `for...of` loops. Keep case IDs in those forms: registration aliases, computed titles, arbitrary function bodies, focused/inverted tests, and statically skipped declarations do not count. Platform conditions and nonliteral loop bounds are not evaluated. This is a source-inventory guard, not a JavaScript interpreter or proof that every matrix case executed; runtime suites own that evidence.

## UI acceptance

Install the root and integration dependencies, install Playwright Chromium from
`integration-tests/` and run `bun run build` at the root. From the root, use
`bun run acceptance --list` to find a journey.

```sh
bun run acceptance --scenario chat-send --scenario queue-edit --record
bun run acceptance --all
```

These Bun tests use isolated Chromium sessions and synthetic models. The catalog
lists extra binaries per journey. Install Git and Node on PATH for scenarios that
need them. The pinned provider CLIs come from the integration dependencies.
OpenCode runs on Linux and uses ripgrep from the Codex package. The phone journey uses a
390 × 844 Chromium viewport. Recording starts after setup and replaces the
catalog's previous WebMs and `report.json` in `integration-tests/artifacts/acceptance/`.
Without `--record`, the same checks run without video or review pauses.

For a failure, check the Bun assertion and local Chromium diagnostics. The
report includes only a safe error summary. Share only the intended clips and
report. To exercise the video validator against good and damaged clips, run
`bun integration-tests/acceptance/check-clips.ts` at the root. To add a journey, pair an entry in `acceptance/catalog.ts` with
`tests/acceptance/<id>.test.ts`. Prepare data before `show`, then drive the UI
and assert the observable result inside it. Use synthetic data and aim for a
10–45 second clip. Map the relevant UI directories, contracts and server modules
in `paths`. Declare extra tools in `binaries`. Check coverage from the root with
`bun test scripts/__tests__/acceptance-catalog.test.ts`. Review the clip before
sharing it. Describe the expected result and outstanding manual checks in the PR.

## Bombadil Exploration

`bun run test:bombadil` is a separate Linux-only, credential-free lane. Install
integration dependencies and Playwright Chromium, then build the production SPA:

```bash
bun install --frozen-lockfile
cd integration-tests
bun install --frozen-lockfile
bunx playwright install chromium
cd ..
bun run build
bun run test:bombadil
GARCON_TEST_EXECUTION_BACKEND=remote-controller-dials bun run test:bombadil
GARCON_TEST_EXECUTION_BACKEND=remote-executor-dials bun run test:bombadil
```

On hosts that cannot run Chromium's sandbox, explicitly set
`BOMBADIL_NO_SANDBOX=1`. Use a disposable runner, not a privileged host with
private mounts. On RAM-backed `/tmp` hosts, set `TMPDIR` to an existing directory
on disk. Missing dependencies fail the lane; they are never silently skipped.

The exact-pinned Bombadil **0.7.10 release** drives its own Chromium using the
Playwright executable. Every invocation gets fresh Garcon, provider, browser,
home and project state. The private document-start bootstrap seeds auth once,
only on the fixture's exact origin, without headers or credential-bearing argv.
Generated source is mode 0600 and removed even when fixture retention is enabled.

Campaigns seed eight turns per chat and force authenticated A/B/A navigation,
browser reload and measured transcript scroll movement before bounded random
chat switching and nested scrolling. Additional campaigns exercise Send,
Enter, held output, queue edit/removal, Stop and post-stop submission, and the
`active` campaign mixes chat switching, persisted composer drafts on both
chats, queue add and edit, a reload while a held turn is running, Stop after
reload, fresh draft persistence and paused-queue resume on both the 1440x900
desktop viewport and a 390x844 narrow phone viewport. The phone viewport
exercises responsive layout and mobile drawer chat switching at phone width;
it is not device or touch emulation. Only allowlisted controls are used;
clicks and typing revalidate visibility, disabled state, hit testing and
command-panel ownership (the intended chat) at execution time. They invoke DOM
clicks, not trusted pointer events. Typing and Enter use Bombadil's native
actions; focus can change between observation and dispatch. Settings,
terminals, files, Git, native-history reload, deletion and executor
administration are not explored. Source composer coverage does not establish
formatted-editor parity.

The wrapper rejects violations, action failures, cancellation, missing or
malformed traces, unfinished workflows and leaked processes. Each run has a
bounded startup allowance (`startupSeconds`, 15s in runner canaries) measured up
to Bombadil's `starting test` boundary, then a separate observation budget
(`seconds`); startup time never consumes the observation window, exceeding
either budget fails the run without retries, and a non-replay exit code 0
before the observation budget finishes fails as an early exit. Canonical
presentation rows, view identity, provider counts, correlated terminal outcomes,
queue settlement and selected executor/project are independently checked after
browser exit. Completion requires a healthy final browser observation, not an
earlier checkpoint. Both remote dial directions run with separate project roots.
This is selected-executor/primary
path coverage, not executor fault injection or native-history bulk coverage.

The first campaigns disable coverage rewriting; a separate compatibility run
enables it. Production service-worker behavior stays enabled. Neither mode
claims complete network, service-worker or branch coverage. The passive fetch
observer checks same-origin API response statuses, not every browser request.
It retains only chat, turn and committed-input identities from UI turn acceptances
to correlate successful terminal events with canonical rows; it never records
request bodies, headers or credentials.
WebSocket close codes and capture gaps are diagnostic observations, not grounds
for suppressing failures or changing heartbeat settings.

Failures retain `trace/trace.jsonl`, screenshots, bounded output, a versioned
manifest and synthetic fixture diagnostics under `artifacts/bombadil/` (or the
step's `BOMBADIL_ARTIFACT_DIR`). Successful runs print capture/action counts,
write their summary and remove raw traces and artifacts. Never upload private
bootstrap files, browser profiles or arbitrary fixture directories. `bun run
test:bombadil` runs both contracts and product campaigns locally. The nightly
and manual workflow prepares Rust binaries, the production SPA and Chromium
once, runs runner and bootstrap contracts once, then runs
`tests/bombadil/campaigns.test.ts` and native launch verification for each of
Local and both remote dial directions with its own launch log, artifact
directory and step time limit. A failing backend fails the job without stopping
later backends, and setup failure or cancellation stops dependent steps.
Campaign and contract steps start Bun with `exec bun test` so step timeout and
cancellation signals reach the test process directly, and each campaign step
first runs a leftover-process check that fails before starting if processes
from earlier steps are still alive. Each backend appends a bounded table to the
job summary covering backend, campaign, instrumentation, states, actions and
action mix, distinct transitions, violations, largest capture gap, final
completion, duration and pass/fail result. Failed runs carry the parsed trace
summary counts when a trace could be read; values are `n/a` when no summary is
available. Distinct transitions use state transition hashes when present and
otherwise observed stage/chat transitions (`n/a` if neither exists). The
workflow retains failed manifests, traces, screenshots and diagnostics for
seven days and keeps successful raw traces ephemeral. It is deliberately not a
required PR check; test failures still fail the job.

### Replaying a failed campaign

Use the one-command replay tool to download a nightly failure artifact with
`gh` and replay it on a fresh isolated fixture through `BOMBADIL_REPRODUCE`:

```bash
bun run bombadil:replay --run <run-id> --backend local --campaign navigation
bun run bombadil:replay --run <run-id> --backend remote-controller-dials --campaign active --instrument
```

`--campaign` accepts `navigation`, `submission`, `queue` or `active`. Pass
`--instrument` to select the instrumented variant. `--backend` is `local`,
`remote-controller-dials` or `remote-executor-dials`. `--repo owner/name`
defaults to `cfal/garcon`. Run it from a checkout of the original failure
commit with the production SPA built for that commit (`bun run build`) and Rust
test binaries for that revision (for example through `GARCON_TEST_RUST_*`).
Replay never switches your checkout or rebuilds Rust for you.

The command runs `gh run view` to confirm the run's workflow is `Bombadil
Exploration` and `gh run download <run> --repo <repo> --name bombadil --dir
<private temp dir>` to download and unpack the artifact. It reads only
`run.json`, `fixture.json` and `trace/trace.jsonl` of the single directory
matching backend, campaign and instrumentation. Each file must be a regular
non-symlink file (`lstat`) under its size limit; JSON must parse with the needed
fields and the trace must parse cleanly and contain actions. Nothing else in
the download is opened and nothing from it is executed. Replay runs the one
matching campaign test from `tests/bombadil/campaigns.test.ts` in a bounded
`bun test` subprocess on a new fixture with `BOMBADIL_REPRODUCE` pointing at the
extracted trace, then removes its temporary directory.

The recorded and replayed failures use three replayable categories:
property violation (`exitCode` 2 or recorded violations), unfinished workflow
(`required workflow` failure message) and campaign assertion (post-run
assertion failure with exit 0 and no runner failure message). Any other
recorded failure is runner-only.

Standard output prints the original commit, Bombadil and Chrome versions,
fixture recipe, web build hash and original failure, then `Reason:` and a final
line `Outcome: <outcome>`. Every outcome exits non-zero (`bun run` also prints
its own exit message on stderr; run `bun integration-tests/bombadil/replay.ts`
directly to avoid that extra line):

- `reproduced` (exit 1): replay failed in the same category and, for a property
  violation, with at least one shared violated property. The failure still
  reproduces; it is not fixed.
- `diverged` (exit 2): everything else, including a passing replay, a timeout
  or a replay failure in another category. Never counts as fixed and cannot
  clear the original failure.
- `incompatible` (exit 3): wrong workflow, a malformed, missing, symlinked or
  oversized file, or a recorded commit, Bombadil version, Chrome version or web
  build hash that differs from the local checkout (or run `headSha`).
- `expired` (exit 4): GitHub has no such run or artifact any more.
- `runner-only` (exit 5): the recorded failure is not a property violation, an
  unfinished workflow or a campaign assertion.

Replay is best-effort against pinned Bombadil **0.7.10**: `Wait` loop counts and
asynchronous readiness can diverge even for real regressions, so `diverged`
means inconclusive on replay, never fixed. You can also invoke
`BOMBADIL_REPRODUCE` manually from `integration-tests/` with the exact test
title and matching backend:

```bash
cd integration-tests
BOMBADIL_REPRODUCE=/absolute/path/to/retained/trace \
  bun test --max-concurrency=1 --timeout=180000 tests/bombadil/campaigns.test.ts \
  --test-name-pattern='^seeded navigation preserves canonical transcripts and dispatch counts$'
```

Use the original revision, backend, production build and browser version. Do
not use `fuzz`, automatic `shrink`, the upstream Action, or development-main
binary-trace tools with this release, and do not run code supplied in an
artifact.

### Turning a finding into a deterministic test

1. Reproduce with `bun run bombadil:replay` on the original commit. Treat only
   `reproduced` as confirmation that the failure signature came back on a fresh
   fixture. Investigate `runner-only` failures in the runner or fixture harness
   first, and treat `diverged` as inconclusive rather than evidence that a
   product bug is absent or fixed.
2. Classify ownership as a product regression (server/controller, executor or
   UI) or a harness/runner defect. Use `run.json`, `fixture-diagnostics.json` and
   the action sequence in `trace/trace.jsonl` to find the shortest prefix that
   leads to the violated property. Replace every identifier and prompt with
   deterministic synthetic values; never copy real transcripts, tokens or
   browser profiles into fixtures.
3. Put the smallest deterministic regression in the suite that owns the
   behavior, using the repository's existing deterministic barriers instead of
   sleeps or retries:
   - Server policy, state machines, storage or prompt rules: owning Rust crate
     tests (and `garcon-cases` tables where applicable); Rust behavior is the
     authority for server logic.
   - HTTP/WebSocket lifecycle, queue edits, Stop, reconnect, drafts committed on
     the server, provider counts or terminal ordering: a black-box test under
     `integration-tests/tests/server/` using `withIntegrationFixture` and
     fake-provider holds or scripted responses.
   - Composer drafts in browser storage, focus, visibility, drawer layout or
     geometry at phone width, pointer and keyboard behavior: a Playwright test
     under `integration-tests/tests/chromium/` (or `tests/webkit/` for
     engine-specific behavior). Bombadil DOM clicks do not establish trusted
     pointer behavior. User-journey acceptance coverage belongs in the owning
     acceptance scenario suite when a PR acceptance check applies.
4. Run the new deterministic test against the unfixed code and confirm it fails
   for the expected assertion **before** applying the product fix, then verify
   it passes with the fix. Keep the original test (including the original
   Bombadil campaign) when fixing the product; never delete a failing test to
   make the failure disappear. Confirmed product failures belong in blocking
   deterministic suites, while random-walk Bombadil campaigns stay a nightly
   exploratory lane.

## Provider Scope

The deterministic lane exercises `direct-openai-compatible` and `direct-anthropic-compatible` through separate protocol fakes. Both providers are present in every fixture and remain alive across Garcon restarts. The Anthropic fake covers the Messages HTTP and SSE contract; it is not a fake Claude Code process or Claude Agent SDK. Together the fakes prove Garcon's multi-agent routing, lifecycle, queue, transcript, persistence, search, and SPA behavior without spending credentials or depending on external availability. They do not prove the native behavior of Claude, Codex, Pi, OpenCode, Factory, Amp, Cursor, or other provider binaries.

Credential-backed provider suites remain isolated from the deterministic required lane and must be explicit about cost, rate limits, cleanup, and supported environments. The live Claude lane receives its DeepSeek testing key and Anthropic-compatible endpoint configuration only in the temporary Garcon process environment. Do not weaken or replace fake-provider coverage with live-provider tests.

Missing live configuration fails trusted CI runs. Fork and Dependabot pull requests may skip when credentials are unavailable; a green workflow on those PRs does not establish live-provider coverage.

Credential-backed Claude assertions may require visible assistant output, but must not require exact model text or a model-selected tool call. Exact queue, fork-point, native graph, permission, tool-result, and persistence semantics belong in the real-CLI scripted Claude tier, where model behavior is deterministic.

The live Claude lane covers real Claude CLI and network transport, consecutive queue dispatch, native reload idempotence, restart/resume, whole-chat fork isolation, streaming interruption, and post-cancellation recovery.

## Change Checklist

- Places the test at the layer that owns the failing boundary.
- Reproduces every relevant production regression before the fix.
- Uses typed clients, structured provider plans, and stable identities.
- Synchronizes on authoritative state rather than elapsed time.
- Covers duplicate, retry, failure, restart, or concurrency behavior when applicable.
- Leaves no process, hold, response plan, artifact, or mutable global state behind.
- Passes the focused lane, integration typecheck, `bun run check`, and `bun run test`.
