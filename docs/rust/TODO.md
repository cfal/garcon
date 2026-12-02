# Rust server: decisions and remaining work

This is the single list of what has been decided, what remains before the Rust
server PR merges, and what is deliberately left for later. It is updated as
work progresses. Design rationale stays in [`DECISIONS.md`](DECISIONS.md),
the port map in [`MAP.md`](MAP.md), and behavior differences in
[`parity/known-differences.md`](../../parity/known-differences.md); this file points
to them instead of repeating them.

Status values: `open`, `in progress`, `done`, `deferred`.

## Direction

Set by the owner on 2026-12-01:

- Merge this PR with the Rust implementation once the code is in a state we are
  happy with, even where it is not optimal. Other PRs are waiting on it.
- Fixes and improvements within the scope of this PR still go in;
  the freeze is on scope, not on quality.
- The owner tests three builds personally before the merge: the standalone
  controller, the combined controller and executor, and a statically linked
  executor.
- As the final step before the merge, unused TypeScript moves under `legacy/`
  and the Rust code moves out of `rust/`.
- The items under [Decisions waiting on the user](MAP.md#decisions-waiting-on-the-user)
  can be resolved after the merge.
- The owner's open concerns are robustness and reliability, code readiness and
  cleanliness, and size.

This supersedes the earlier two-step plan (make native the default with the
TypeScript server as fallback, remove TypeScript in a later change).

## Before merge

In order. An item is done only when its check is recorded here.

| # | Item | Status | Check |
| --- | --- | --- | --- |
| 1 | Gate and push the lift candidate | done | `fce0b96f3`: gate green including release-mode workspace tests and the native smoke stage |
| 2 | Baseline 12-cell evidence run and completeness census at the candidate | done | All twelve cells and the census at `fce0b96f3`. Original-side coverage is complete on every lane, with nothing stale or missing: 715 of 716 strict goldens matched on Local, 710 of 711 on controller-dials, 713 of 714 on worker-dials; the three unmatched are a golden that depended on `TMPDIR` (fixed) and one original-side race on each dial lane (declared). No difference in the run is a Rust behavior defect. Recorded in `parity/evidence/fce0b96f3473ce2268bf1bba98c0c82111f1bd97/README.md`; the twelve first reports (55,153 lines) are archived outside the repository with their checksums in that file |
| 3 | Findings from the baseline run triaged | done | Every difference of the baseline run is explained and fixed (3a to 3c); none is a Rust behavior defect, and the independent test audit agrees with each classification it checked. A re-check of the twelve flagged suites on the four-core host at `2ad8761d1`, five runs on every lane against both stacks, confirmed the fixes hold (58 of 70 cells equal in all runs) and found three new fixture races, fixed (3d). The differences of the two final runs are triaged under 14g |
| 3a | Test fixtures that race what they capture | done | Each got a barrier on observable state, not a longer timeout, and was reproduced deterministically first, on the original as well where the original can lose the race. `delegated-start-progress` and `garcon-stop-agent`: the parent tail raced the end of capture; eight unstable declarations removed. `shell-continuity`: the immediate redial raced the proxy being re-enabled and the worker could be crashed before the bulk lane was ready; the proxy now holds connections and one more declaration is removed. `codex-scripted-provider-admission`: the server was restarted while the settings broadcast was still being built, which both stacks drop at shutdown (lost in 3 of 110 Rust runs and 1 of 110 original runs pinned to four cores; 0 of 40 each after). Antigravity steering: the held model reply was released on the interrupted terminal, which can beat `session/cancel` to the agent on either stack (the original loses it on its own Local lane in 11 of 12 runs behind a logging proxy; 0 of 72 after). Claude and Antigravity probe readers parsed a log line that was still being appended. `executor-terminal-pressure`: see 3c |
| 3b | Golden gaps | done | A Local `executor-cli` golden contained a literal `/tmp` path and differed on both stacks wherever `TMPDIR` pointed elsewhere; the title now aliases its temporary root. An `executor-shutdown` title was added without a Local golden; recorded, and two declarations for lanes the suite never runs on are removed. A check that fails when a traced title has neither a golden nor a declaration needs a suite run and is listed under After merge |
| 3c | Terminal output behind a stalled link | done | The original reads the PTY into an unbounded in-process queue ahead of its link bound, so behind a stalled link its memory grows with the output and whether it detaches the subscriber depends on timing; the native worker reads through a bounded channel and detaches. The cross-stack suite keeps the writable-burst title, sized from the host TCP buffers so delivery is exact by construction; the bound is pinned by a Rust test over a real loopback link and a PTY channel test; the difference is recorded in `known-differences.md` |
| 3d | Fixture races found by the re-check | done | `executor-cli` on Local: the shell's trailing prompt arrives as its own frame on the Rust worker and lost to the test closing its client (fixed: the helper waits for the prompt). Antigravity steering and ledger titles on Local: a late `settings-changed` for the interactive start can land before teardown now that a barrier lengthens the run, on the original as well (8 of 10 original captures); the titles now wait for that publication, and ten strict entries gained the one frame. Antigravity ledger on the controller-dials hybrid: the test replays a held `session/cancel` that can land on the next prompt and cancel it (reproduced once in 65 runs on four cores, with the CLI's own log showing the cancel handled 2.5 ms after the second prompt started); the stopped turn's trailing output was committed as it should be. The test now discards its held cancel instead of replaying it (240 of 240 pinned runs match the unchanged golden). `delegated-start-progress`, crash title, in the gate's smoke stage: the test crashed without waiting for the parent's acknowledgment turn, losing its last six frames when that turn was slow (reproduced in 3 of 3 runs on both stacks by holding one reply; 36 of 36 after) |
| 4 | Robustness: panic and containment audit | done | Audit at the candidate: no panic source reachable from external input or routine environment failure was found (no `unwrap`, `todo!` or `unimplemented!` in production; 265 `expect` or `assert` sites classed as invariants); the process survives a task panic; eight Medium containment gaps and two Low |
| 4a | Robustness: independent check of the audit and of failures unwinding cannot contain | done | One High (4b). Otherwise clean by input or by reading: every recursive JSON walk at the parse limit of 3,072 levels on 2 MiB stacks, string slicing at computed offsets, indexing, time arithmetic, 104 `Drop` impls, C callbacks, 20 `unsafe` sites, allocation sized from input; 148 invariant sites read and 14 attacked with inputs. Not proven: `RefCell` re-entrancy through dynamic dispatch, wrapped integer arithmetic reaching an index, invariant sites in `garcon-runtime`, `garcon-base`, `garcon-stores`, `garcon-js` and `garcon-ledger` |
| 4b | Robustness: Code Mode parser aborts the process on deeply nested model-supplied source | done | Found by the independent check: a recursive-descent parser with no depth limit overflowed the stack on 32,767 nested brackets within the 64 KiB limit, where the original returns null and keeps serving. Now the projection runs inline when its worst-case stack need provably fits, otherwise on a short-lived thread with a reserved stack; a thread that cannot start, or a panic, yields no projection. 132 input shapes attacked at the inline threshold on 1, 2 and 8 MiB callers in release and debug with no abort; the tests also run in the Windows job |
| 4c | Robustness: explicit stack sizes | done | Each server binary runs its runtime on a thread with a fixed 8 MiB stack (`SERVER_STACK_BYTES`), as do the blocking pool, the task worker and the search workers; PTY threads have an explicit 2 MiB stack; Codex config overrides refuse more than 128 nested levels; the model catalog canonicalization grows its stack per level and is tested at the parse limit of 3,072 levels on a 2 MiB stack |
| 4d | Tests that passed without executing | done | The Shell process suite looked up shells with no `PATH` and ran 19 of its 22 tests zero times; fixed, first real run 22/22, and confirmed by breaking the code under test three ways. A workspace sweep found no second vacuous suite. CI now installs every shell family and requires them; three ignored release-only tests run in CI and the gate; six tests that re-run a child by name assert that exactly one test ran; a Windows-only test runs in the Windows job |
| 5 | Robustness: containment policy, fixes and planted-panic tests | done | The approved design (draft ADR-034) was checked against the original's catch and finally blocks and the ordering census for no added await, spawn, hop or yield, and its planted-panic tests were run with containment off, guards off and plants off. Merged: the primitive and panic hook, fatal shutdown for a dead accept loop or lease heartbeat, the task queue shutdown livelock, the request path (500 JSON on a kept-alive connection, WebSocket fault message, peer state released by a guard), the Claude provider, review scanner, metadata repair and transcript search, the shared provider layer with Pi, Amp, Factory and Shell, the Codex app-server reader and shared futures, the execution coordinator, the shared ACP runtime with Antigravity and Cursor, the link, worker CLI gateway, terminals and integration registry, and OpenCode. The independent audit switched off containment, the planted faults and every guard, one site at a time, in release builds: every new guard is pinned by a test that fails without it. Three guards the audit found untested were resolved on the evidence: one proved reachable and got its test (an abandoned ACP turn whose converter callback unwinds), and three backstops proved unreachable in a running process and were removed (the coordinator's drain re-arm and the CLI update service's two slot clears on drop) |
| 5a | Robustness: consolidation and decision record | done | One panic-log helper (`PanicReport::log_agent`, `warn_agent`) replaces the per-crate wrappers at 27 call sites; the shared `ScopeGuard` replaces two bespoke guards; four containment APIs with no production caller are deleted; `SessionRelease` is `BrowserSessionGuard` so the guard check covers it. No test fault hook was pruned: every production plant is reached by a merged test. ADR-034 records the policy as built. One deliberate difference: when a provider logger itself panics, the report goes to stderr at error level where two call paths dropped it silently |
| 5b | Robustness: shared futures that a panic would poison | done | A census found the `.shared()` futures in shipping code that do real work and were not contained. Fixed, each with a planted-panic test in which two concurrent waiters receive the same contained error and the next call succeeds: the Amp and Factory turn termination (a panic now fails every abort with the same error, as the original does, instead of poisoning the turn), the latest-version cache (a panicking lookup is forgotten instead of failing that key until restart), the CLI update service (a panic no longer leaves a stale error in its in-flight slot or a run marked running forever) and the ACP process exit. Three other sites only await channels or already-contained work and are left |
| 6 | Robustness: enforce the no-panic rule mechanically | done | Clippy denies `todo!`, `unimplemented!` and `dbg!` workspace-wide, and a structural test counts each shipping crate's `unwrap`, `unwrap_err`, `expect`, `expect_err`, `panic!` and `unreachable!` outside test code against a checked-in table that must match exactly, so each added or removed site is a deliberate table change in the same commit (`workspace_structure.rs`, `PANIC_SITES`) |
| 7 | Cleanliness review of the Rust workspace | done | Review at the candidate: four must-fix items (7a to 7d), then a follow-up simplification review whose pre-merge items are 7e and whose after-merge items are listed below |
| 7a | `garcon-server` becomes native-only | done | The front door (proxy, shadow, fallback, about 1,900 production lines) and `GARCON_RS_CONTROLLER` are deleted; launchers, packaging, Docker, CI and the replay tooling no longer name them; replay against native shows no fallback |
| 7b | Remove the "not ported" scaffolding | done | No path can answer `501 {"error":"not ported"}`; each former path answers as the original does and is pinned by a recorded case or oracle; `UnportedRequest` and `GARCON_RS_UNPORTED_LOG` are gone |
| 7c | Rewrite the entry documents for a maintainer | done | `README.md` is a workspace guide, `MAP.md` is ownership and open follow-ups, `RULES.md` has no campaign procedure, no tracked file names a home-directory path |
| 7d | Document the ordering helpers honestly | done | `microtask_hop` and `spawn_started` say which uses are contract boundaries, which are shutdown-ownership registrations and which are port-era test timing, and what new code should use instead |
| 7e | Simplification review, pre-merge items | done | The executor's RPC server answers an unknown method with the original's text instead of "is not ported yet"; admission leases release on drop and two wrappers that only released them are deleted; the Rust Docker image stops inheriting the TypeScript image; stale comments, an always-empty fixture field and three pure re-export files are removed; the image workflow triggers on Rust changes |
| 7f | Strict-matching review: defects and workarounds of the original that the port had copied | done | Reviewed at `63a257a68`: ten copied defects found, five other suspects cleared. Fixed before merge: the Amp thread export reads its child's output from a pipe instead of a temporary file (a workaround for a Bun pipe bug that also wrote transcripts to `TMPDIR`); `GARCON_LOG_LEVEL=constructor` and `__proto__` no longer silence logging (a prototype-chain accident); the unused `garcon_js::to_fixed` is deleted; the ledger no longer removes SQLite's busy wait while it configures a connection, so opening a chat database that is momentarily locked waits instead of failing; the ledger's failure fence asks the codec error type whether it is a domain error instead of comparing a JavaScript class name; CLI requests to a loopback controller or gateway never go through a proxy, in both CLIs (the owner's decision). Everything else the review found is under After merge, Strict matching |
| 8 | Statically linked executor (`x86_64-unknown-linux-musl`) | done | Packaged with the `dist` profile (49.8 MB), built and smoke-tested in CI. Proven static (`file`, `ldd`, `readelf`) and runs in an empty container; worker interop in both dial directions, the terminal, files and Git worker suites, DNS, TLS with a trusted and an untrusted CA, and `PATH` resolution all pass. One difference from the glibc build is recorded: a shebang-less executable is refused with `ENOEXEC`, as the original does, where glibc falls back to `sh` |
| 8a | Release profile for shipped artifacts | done | `dist` in `Cargo.toml`: release plus thin LTO and one codegen unit, `panic = "unwind"`, debug and strip at the release defaults (symbols kept, no line tables). Packaging, the static executor, the Docker Rust stage and the benchmark driver build or read it; the gate, CI tests and source launches stay on release; the CI `rust-dist` job runs the smoke stage and both replays against the `dist` binaries, built with the packaging script's own `--bin` selection. Chosen from `BENCHMARKS.md` (Release Profiles): server 132 to 88 MiB, idle memory 14% lower, mixed throughput; fat LTO rejected for 9% slower streaming and a 5.5 GiB link |
| 9 | Test kit for the owner | delivered; owner testing pending | Runbook verified command by command against a `dist` bundle built at `63a257a68`: standalone controller, combined controller and executor, controller with a remote static executor in both dial directions, the functional pass, the refusal of an older workspace on a copy, and running next to a TypeScript server. The kit was rebuilt after the restructure at `c277a2084` (bundle, static executor, checksums; the packaging smoke passed) and is unpacked and checksum-verified on the owner's VM. A build at the final code head `e3d5fed17` is the same kit: all four bundle binaries and the static executor are byte-identical, and of the 506 bundled files only three generated web files that carry the build's version stamp differ (`version.json`, `index.html`, `service-worker.js`). The runbook's commands were verified at `63a257a68` and not re-run against the newer kit; the packaging smoke passed on it. Remaining: the owner's testing. |
| 10 | Owner's personal testing | open | Owner's sign-off |
| 11 | Windows test stability | done | `tlv5_obs_01_test_09` child-process watchdog merged (test only); Rust Windows Smoke green on the push and pull-request runs that followed |
| 12 | Refresh `BENCHMARKS.md` and the PR description from the re-run at the candidate | done | Both stacks measured in one session at `5310f858e`; a second collector confirmed the turn rows and isolated the streaming gap |
| 13 | Make the Rust server the default | done | Linux. No selector: Garcon runs as native binaries (`cargo run --release -p garcon-server` from a checkout, the packaged binaries from a release) and needs no Bun at run time; plain `bun run start` fails with the native command and the TypeScript server starts only through the explicit `:original` scripts. Releases ship the Linux x64 bundle (four binaries, web build, `SHA256SUMS`) and the static musl executor; the Docker default is the native image without Bun or `node_modules`, arm64 cross-compiled; a bundle smoke and the Docker smoke prove startup with no Bun on `PATH`. `--help` on each binary names that binary |
| 13a | Platform coverage of the Rust default | done for Linux | Decided by the owner: Linux x64 release assets are the Rust bundle (binaries, web build, checksums) plus the static executor; no Windows asset ships until the Rust Windows build exists; macOS out of scope as before. The arm64 Docker image's binaries are cross-compiled, and the image is smoke-tested on a native arm64 runner; the suites, replays and evidence runs are x86-64 only. Windows artifacts are the first item under After merge, Platforms |
| 14 | Restructure the repository | done | Four move commits from a deterministic tool that stops on any path it has no decision for (14c to 14f), plus two review follow-ups (rustfmt output in three test files; the Rust build cache setting of three workflows and three documented commands). Reviewed against the pre-move tree: no shipping Rust source differs outside comments and one test-only include path in each of two files; the curated wire sources differ only in import specifiers and comments. The gate, both replays, the smoke stage, the unit replays and every CI workflow pass on the new layout |
| 14a | Remove compile-time dependencies of Rust on TypeScript directories | done | `codex-model-catalog.json` lives in `garcon-agent-codex` and the TypeScript side reads it from there; no other production include, build input or runtime path reaches `server/`, `server-agents/` or `cli/`. The Rust binaries need neither Bun nor Node at run time |
| 14b | Make the history-walking checks path-aware | done | `scripts/protocol-review-gate.ts` and `scripts/test-debt-gate.ts` resolve a file at whichever layout path it has in each commit, treat a pure move as unchanged, and refuse a tree that holds a moved root at both layouts. Three review rounds closed four ways to slip a wire change or an untyped test past them; per-commit decisions match the previous gate on all 2,445 commits against main, and the protocol gate is about three times faster |
| 14c | Move `rust/parity/` to `parity/` | done | One move commit from a deterministic script; include, manifest and harness paths follow it |
| 14d | Move the workspace manifest and lock file to the repository root and the crates to `crates/` | done | `native/src-tauri` stays its own workspace and is excluded from the root one; architecture tests, ignore files and unit-replay manifests updated; `cases.jsonl` files are checksummed and are not edited |
| 14e | Move `server/`, `server-agents/` and `cli/` to `legacy/` | done | About 1,950 relative imports rewritten by a deterministic codemod; the three stay Bun workspaces so the original still runs as the reference; `common/`, `web/`, `integration-tests/` and `native/` do not move |
| 14f | Update `CLAUDE.md`, `docs/file-structure.md`, the READMEs and the workflows to the new layout | done | The moves rewrote the workflows; this commit describes the tree after them |
| 14g | Final 12-cell evidence run and census on the restructured tree | run twice; lift not demonstrated | By the acceptance rule for a lift (a fully clean twelve-cell run and same-revision census): Lift not demonstrated on `9592ad775b14d1733ac9e57ebde52d16a2f43df0`. All twelve measured cells completed, but the matrix was not clean. The same-SHA original-side census matched 2,142 of 2,151 strict lane/title goldens, with nine unmatched, zero stale and exit 1. A first full run at `c277a2084` found two causes, both forced deterministically on both stacks and fixed in `9592ad775`: a test proxy whose hold mode counted only the first chunk per direction, and the original worker dropping a shell's startup output. The second run, on `9592ad775`, differed in seven classes; every difference is classified by source in `parity/evidence/9592ad775b14d1733ac9e57ebde52d16a2f43df0/README.md`, and none is a Rust behavior defect: the late startup-preferences `settings-changed` after an interactive start (both stacks; open, see After merge), search progress cadence (both stacks), the control disposition race (original), a provider CLI's or a test wrapper's grandchildren outliving a stop (both stacks alike by process capture), a browser test sampling an unsettled virtual list, the placement of a child-interrupted notice, and a dial attempt reset by the test proxy. Fixes for all but the first class were reviewed, proven by forced order or negative control, and merged after the measured revision; no lift is claimed for that later head |
| 15 | Final gate, final PR description, merge | in progress | The gate passed on the final code head `e3d5fed17be6262164b10d96ff4a52d9956629e2` (every stage, both replays 0 of 13,414 mismatching, the native smoke stage, the unit replays, no load-sensitive test recorded), and on the measured revision `9592ad775` before it; On `9592ad775`, CI on the restructured layout was green apart from one cancelled iOS simulator job on the runner side and one of the two Rust Parity runs, whose smoke stage sampled the child-interrupted notice placement on the Rust side of the Local lane, with zero assertion differences and the CI log cut off before the ordinal (the race the barrier `e31058937` removes from the test; see 14g); CI then passed on the published head `19f18f625` (43 checks passed, 8 release-only jobs skipped, none failed). A later pass removed descriptions of how the work was organised from documents, evidence and recorded metadata, changed the smoke stage script's default directory and moved ten tests' scratch directories to the standard temporary directory, with no change to shipping code; the gate passed again on `f89b69ec6`. A shipped-profile build at that head runs the same machine code as the test kit built earlier: `garcon-cli` and `garcon-controller` are byte-identical, and `garcon-server`, `garcon-executor` and the static executor have identical code and data sections and differ only in the symbol table. The pull request description is current. Remaining: the owner's own testing and the owner's decision to merge on this record (see Owner decisions) |

The baseline run (item 2) finds differences early, in particular in the all-Rust
and hybrid cells, which have not run in full since the ordering machinery was
removed. Product fixes and the restructuring land after it; the final run
(14g) is the one the lift verdict is given on.

## After merge

Understood and deliberately not done in this PR.

### Performance

Measured against the original at the candidate; see [`BENCHMARKS.md`](BENCHMARKS.md).

| Item | Gap | Cause | Plan |
| --- | --- | --- | --- |
| Reload of a 10,000-row chat | about 24% slower | The replacement rows are scanned a second time before the reply | Reuse the rows validated during staging for the preview fold; changes when the Reload reply is sent relative to other frames, so it needs new captures on all three lanes |
| Fork of a 10,000-row chat | about 13% slower | Row decoding builds a normalized tree and then typed rows | Single-pass decode |
| Broadcast fan-out to 64 subscribers | about 27% lower throughput | A streaming compressor per peer; the original shares a stateless one | Shared compression for identical frames |
| 2 MiB file read through a remote worker | about 15% lower throughput | On the native controller's side of the link: the original controller with the Rust worker is the fastest pairing | Profile the controller's bulk receive and HTTP reply path |
| Git comparison snapshot with more than 100 changed files | about 2x slower | Per-file path resolution | Resolve per directory or by file descriptor |
| Streaming turn of 3,000 deltas sent in one unpaced burst | 12% lower turns/s on a fresh chat, 26% on an existing one (4.6 ms median per turn); the published benchmark row shows 2% because its samples follow many chat starts | Server-sent-event decoding on the main thread | Coalesce reads and decode in batches. A real provider paces its deltas, so this is a few milliseconds on a turn that lasts seconds |
| Transcript page at 16 clients; chat list of 1,000 chats at one client; fan-out to 1 and 16 subscribers | 10 to 16% lower throughput, with lower p99 on native for paging | Not profiled | Profile after the larger items |
| Link-time optimization moves single rows by 6 to 9% in either direction | Thin: one-chat turns 6% slower, 1,000-chat list 7% faster. Fat: streaming 9% slower | Not known. Candidates: little to gain where time is in syscalls, SQLite and the allocator; code layout; over-inlining of the event decoder | Compare instructions and cycles per turn across the three binaries with hardware counters, then a symbol-level diff |

### Verification instrument

What remains to demonstrate a lift. None of it is in the Rust server.

- Startup-preferences observer. An interactive start's version-2 `settings-changed` is built and sent by a detached task after the start is accepted, on both stacks, and races the test's close of the receiving socket; the acceptance carries no settings revision, so no product fence exists. 728 server titles make such a start without the barrier of `87cbbf07ed`; on each lane about 550 strict goldens hold the frame and can lose it, and after the steering barrier six per lane still record the missed outcome (one Antigravity ledger and five Antigravity model titles). Plan: a default-on observation in the traced test client, prepared before dispatch and drained before the owning socket closes, restarts or the title ends, with a small listed set of exceptions (concurrent starts and settings writers, starts with no socket, refused starts), six forced-order checks, the re-recordings, then a three-lane run to find spills onto observers. Each full run until then samples a few titles of this class.
- A third full run and census on a revision that holds the observer, to reassess the lift.
- A general search-progress rule. The allowance covers three declared entries. A general rule cannot filter only the received side, because a golden that itself records progress frames would then fail against an identical capture. A general rule must preserve every recorded progress frame and its order.
- Fixtures with the same shape as ones fixed here, not yet exposed by a run: the `executor-rpc-continuity` silent-start title (restore followed by a link reset; no strict golden today), `executor-queue-reconnect` (its restore relies on a margin of seconds; forcing would wait for the held dial attempt), and the delayed-steer `hold-steer` shim (a provider behind an unsupervised shell pipeline, as `observe-agy` was).
- The scripted Codex Git guard is environment-based: a child that cleared its environment would bypass the transport allowlist and its audit. None does today.
- The three Claude child-start titles are still declared unstable on the dial lanes; with the barrier they took the steered branch in 9 of 9 runs per lane and stack, so the declarations can be retired after repeated captures.
- The stray-process gate fails only a Rust-side stray; identical strays on the original side are recorded and do not fail. Decide whether the original side should fail too once the fixtures above are in.

### Platforms

- Windows x64 release artifacts (item 13a), about one day. A `windows-latest`
  job in `build-exe.yml` builds `garcon-controller`, `garcon-executor` and
  `garcon-cli` with `--profile dist` through rustup, and `garcon-server` if it
  builds there (unproven: the Windows smoke builds only the controller and
  executor). It packages them with `web/build` and `SHA256SUMS` as
  `garcon-v<version>-windows-x64.zip` and runs the bundle smoke made
  `.exe`-aware: checksums are already computed in JavaScript, `bun.exe`
  directories are dropped from `PATH`, and the PTY smoke already runs on
  Windows. `release-assets.js` and its tests gain the input, and the README's
  Windows recipe points at the bundle. The time goes into CI iterations of a
  cold Windows `dist` LTO build, likely 30 to 45 minutes each. Risks: the
  combined server on Windows, and LTO link memory on a 16 GB runner.

- The Windows smoke's `stalled_handoff::shutdown_disposes_local_when_producer_recovery_stalls` bounds a shutdown by a fixed 6 s and failed once in two runs on a slow runner while returning the expected error; the bound is the test's, not the server's.

### Code

- Second ordering pass: 84 sites that exist only to reproduce the original's
  scheduling are caught by tests and removable. Analysis is recorded with the
  port's research notes.
- Provider process trees. Neither stack signals a provider CLI's descendants when the provider exits or is stopped; both signal the direct child and its group only on escalation. A failed Codex start (malformed user configuration) leaves its plugin-marketplace `git ls-remote` running in the dead process's session for up to tens of seconds. Proposal, Codex first: when a provider's direct child has exited, including by itself after a failed start, signal what remains of its owned process group before the stop is reported complete, holding the group's identity until then; a Job Object on Windows. It can kill an intended survivor that did not detach and cannot reach children that create their own group, so it needs controlled-child tests per provider. Not a trivial change; the original could match it only with a supervisor.
- Between two consecutive handled producer frames (rows, run-ended) the link reader yields to the event loop, which lets timer- and I/O-woken work run where the original drains only queued microtasks. Recorded under the ADR-033 entry of `parity/known-differences.md`; revisit with the second ordering pass.
- The bundled Captain preamble's fallback still names `cli/main.ts` under a checkout; more than 100 recorded goldens embed that text, so it changes with a re-recording.
- `garcon-cli executor create` accepts `--no-tls` but its help text omits it, as in the original.
- The original's Codex login PTY installs its listeners one microtask after spawn, the defect fixed for terminals in `35cbd3352` (`legacy/server-agents/codex/src/index.ts`); legacy only.
- From the cleanliness review, should-fix soon after the merge:
  - About 650 lines of test-only hooks (`#[cfg(test)]` thread-locals and fields) inside production modules, heaviest in the controller's chat-surface startup.
  - Crates with more than one responsibility: `garcon-execution` (chat orchestration and the remote executor client), `garcon-base` (runtime primitives and domain errors), `garcon-contract` (155 flat files mixing wire types and parsers).
  - Duplication across provider crates that belongs in `garcon-agents-common`, an estimated 1,400 to 1,800 lines (session establishment, ACP single-query boilerplate, the Amp and Factory subprocess runners, history loaders, tool-use converters).
  - Public surface wider than its users: about half of the top-level public modules are used only by their own crate's tests.
  - Six production files over 1,500 lines, each with a split proposed in the review.
  - Wording that only makes sense during the port (the `//! Ports ...` headers, "the original" in comments) and the JavaScript error strings kept for byte-exact replay, once the TypeScript server is no longer the reference. Expected steady state is roughly 285k to 295k production lines.
- Provider children whose exit the operating system does not confirm at
  shutdown are reported, not awaited (ADR-022). Revisit if it is ever observed.
- Eighteen tests that re-execute their own binary now share one child-process watchdog (the fix from item 11), but the Windows smoke workflow runs only two of them; run the rest on Windows before relying on them there.
- From the simplification review, ranked by value over risk: a shared runner for the Amp and Factory subprocess providers (500 to 700 lines, and both files back under 1,500); shared session establishment and ACP single-query helpers (230 to 270 lines); the OpenCode crate's private JavaScript helpers folded into `garcon-js`; 186 modules that are public only for their own tests; the remaining files over 1,500 lines. Done before merge: two single-implementation traits removed (a third, `ChatExecutionCommands`, is a deliberate API boundary and stays) and the browser socket handler's services made required.
- Indexing and string slicing are outside item 6: 715 `indexing_slicing` and 199 `string_slice` sites in production code at 63a257a68 (Clippy). Consider a lint or a table once the code settles.
- A check that forbids an uncontained `.shared()` future was measured and not added: 44 sites in shipping code, of which 25 only await a channel or a ready value and would each need a table entry. The sites that do real work are contained (see item 5b).
- The Lightpanda pin stays at 0.3.5: on 1.0.6 the same 47 end-to-end tests fail on both stacks (wait timeouts, new resource-load console errors, layout changes), so moving it means porting the suite. The download now retries and falls back to the project's image pinned by digest. The repository's Actions caches total 10.39 GiB against a 10 GB limit, so entries are evicted by size.
- The shipped agent preamble still offers a fallback to `legacy/cli/main.ts` under a source checkout, and the original's usage text names `bun legacy/server/main.ts`; both are frozen through the layout move because 197 recorded cases pin them. Update them together with re-recorded cases.
- The release build still needs Bun for packaging and the smokes (`rust-packaging.js`, `build-exe.js`, the bundle and Docker smokes, release bookkeeping). Replacing the first two with a Rust `xtask` is about half a day; the web build stays on Bun.
- Two hops in `garcon-chats` (`agent_child_turn_replies.rs`) reproduce lock-await timing and have no holding test; they belong to the second ordering pass.
- A static executor for `aarch64`: the same build shape as item 8, with its own toolchain and smoke run.
- Launches on glibc run executable text without a shebang through `sh` (the standard library falls back as `execvp` does), where the original and the static build refuse with `ENOEXEC`. Recorded as a known difference; align the glibc build with the original.
- CI now fails when a traced title on a dial lane has neither a golden nor a declaration (a coverage-only step on the eight remote server legs). The Local lane is not covered: capture there would drop the remote variants of single-run suites that no other leg runs. Add a nightly in-process run with capture; until then only the full evidence run covers Local, which is where the one missing golden was.
- The integration fixture reaps processes a test leaves behind and records them in evidence; failing the test on a Rust-side stray is opt-in (`GARCON_TEST_FAIL_ON_STRAYS=1`). A full all-Rust Local pass and the 42 highest-risk suites per dial lane showed none; run the remaining 134 suites per dial lane with it on, then make it the default. The original leaves `opencode serve` behind because its stop does not wait for the child.
- The gate's Windows stage is Clippy for the Windows target with warnings denied; CI's Windows workflow still builds and tests only the controller and executor.
- On the dial lanes the original hands `session/cancel` to the agent 3 to 21 ms before the client sees the interrupted terminal; the Rust stack does it within about 9 ms either side. Both are allowed, and the fixture no longer depends on it; measure the abort dispatch across the link if a tighter margin is wanted.
- `garcon-cli` help lists `--no-tls` only under connection updates although `executor create` accepts it, as in the original.

### Strict matching

From the review at `63a257a68` of where the port matches the original more strictly than anyone can observe, or copies a defect. Everything here is pinned by recorded cases, unit corpora or goldens while the TypeScript server is the replay reference, so each item waits for the merge.

Copied defects to fix:

- Four routes answer a JSON `null` body with 500 `INTERNAL_ERROR` and `retryable: true` where 400 `VALIDATION_FAILED` is right: `POST /api/v1/chats/read`, `PUT /api/v1/app/saved-searches/reorder`, `POST /api/v1/chats/share` and `POST /api/v1/chats/generate-title` (`garcon-http/src/routes/`).
- `garcon_js::timer_delay` turns a delay above 2,147,483,647 ms, `NaN` or infinity into 1 ms, as `setTimeout` does; nine production files call it. Replace it with typed durations.
- The model catalog ETag strips an own `__proto__` key and sorts with the ICU collator to reproduce the original's hash (`garcon-execution/src/model_catalog_cache.rs`).
- An absolute-form request target is resolved against `Host` instead of its own authority, as Bun does (`garcon-http/src/http_request.rs`).
- The Telegram routes do not cancel their outbound long-poll when the client disconnects (`garcon-http/src/routes/telegram.rs`).

Checked and kept as the original has it:

- The ticket and pull-request review stores keep a zero SQLite busy timeout. Each database has exactly one connection in a running system, opened once by the controller under its exclusive workspace lease and used only on its thread; the CLI and workers reach the stores through controller HTTP and never open them. A live backup through the backup API or `VACUUM INTO` only reads, which does not block that connection's writes under WAL, so only an unsupported outside writer can cause `SQLITE_BUSY`, and that fences the store until restart on both stacks.
- The rate limiter refreshing an address's position on a rejected attempt, the Shell native store's zero busy timeout, and three places where the port had already declined to copy the original (bounded terminal output, the existing fork target, the Codex startup writer).

Verification to relax first, because it is what forces most of the code listed after it:

- The unit-case replay compares object key order (`first_key_order_difference` in `garcon-cases/src/replay.rs`), which the HTTP and WebSocket comparator already ignores.
- The unit-case replay compares a thrown error's JavaScript class name and engine message verbatim. Compare the category (rejected or accepted, and the domain error code) instead.
- The HTTP capture records `Content-Length`, `Content-Type` and `Content-Disposition` on 431, empty and `HEAD` responses, and compares `ETag` values literally; 18 of the 70 known-difference entries exist for these.
- The on-disk snapshot compares SQLite JSON columns as strings; 52 of the 70 known-difference entries are lone-surrogate replacements.

Code those checks force, removable afterwards (estimated 5,100 to 6,300 production lines, 1.6% to 2.0%, spread across more than 25 crates):

- Key order: the JavaScript key ordering inside `Opaque` and `serde_json`'s `preserve_order`, `ScheduledPrompt.from_definition`, the `original` fields on `TranscriptSearchStatusMessage` and `ExecutorListingEntry`, and log fields sorted in array-index order (`scoped_agent_logger.rs`).
- Error text: about 35 hard-coded JavaScript engine messages across 13 crates (one embeds a five-line TypeScript expression, in `garcon-agent-cursor/src/cursor_acp_model_config.rs`); `Failure::SyntaxError` and its stack parser, which no production code constructs (`garcon-link/src/failure_reason.rs`); JavaScript class names carried through `DiagnosticError`, with nine production branches that still compare the name string `AbortError` or `TimeoutError` (Codex runtime types, Pi auth and models, the model catalog, Direct native sessions, the search controller and route, the catalog service, the Git operation context; the ledger's `TypeError` branch is already a typed check); and most of the Node errno table.
- Lone surrogates: the byte-level JSON rewriter, the second parse and the raw-prompt plumbing across 17 callers, about 550 to 650 lines. Reject or replace uniformly at the boundary instead.
- `garcon-js`: the 512-line JavaScript date parser, where 41 of 44 callers parse only ISO-8601; the pinned ICU collator (`icu_collator = "=2.3.0"`), used mostly to sort UUIDs, ASCII identifiers, header names and timestamps; and `trim`, `math_round`, `utf16`, `path::native` and `Number` on call sites with no JavaScript-facing contract. `Clock` and `OptionalNullable` stay and move out of the crate.
- Bun HTTP quirks in `garcon-http`: the 4-second idle-timer rounding and the `HEAD`, range and file-header shapes.
- Per-crate JavaScript shims: `garcon-agent-opencode/src/js.rs`, `noise_ws::TypeError`, `acp/json_values.rs`, and `acp/timers.rs`, which disagrees with `timer_delay`.
- Ordering: about 25 to 30 of the 72 `microtask_hop` sites reproduce scheduler timing only; they belong to the second ordering pass listed under Code.

### Repository

- Remove `legacy/` and the comparison tooling that needs it, once the original
  is no longer wanted as a reference.
- Recorded data is about 85% of this PR by line count (trace goldens about
  3.0M lines, recorded cases and corpora about 0.8M). Decide whether it stays
  in the tree, moves to a separate repository or artifact store, or is trimmed
  to regression baselines for the Rust server alone.

### Owner decisions

The items under
[Decisions waiting on the user](MAP.md#decisions-waiting-on-the-user), including
the refusal of older workspaces (ADR-014) and the review of the known
differences.

Recommendation: merge. The gate and CI are green, 13,414 recorded cases replay identically on both servers, and across the baseline and two full final runs no difference has been a Rust behavior defect; what remains unclean is the test instrument and the TypeScript reference's own races, and closing the largest class is a migration of the test client. This recommendation is separate from the lift verdict, which remains not demonstrated.

The "Server Ownership" and related sections of `AGENTS.md` still describe the TypeScript tree under `legacy/` as the architecture to work in. Rewriting them around the Rust workspace changes the standing instructions for every contributor and agent, so it is the owner's to direct.

Signals: the native server handles only SIGTERM and SIGINT, so SIGHUP, SIGQUIT or an abort (a double panic, a stack overflow) end it without the orderly shutdown that reaps provider children such as `opencode serve`, leaving them behind as SIGKILL does. The options are an orderly shutdown on SIGHUP and SIGQUIT, which is cheap but a recorded difference from the original (which also dies on them), and a parent-death signal on each child, which needs a pre-exec hook and so takes launches off `posix_spawn`, the fast path the turn benchmark depends on. Recommended: the first.

## Decisions taken

These decisions stand unless the repository owner revises them.

| Decision | Where recorded |
| --- | --- |
| Native must match the original in per-chat, per-socket order a client relies on, in what a response or frame claims, and in anything that loses or changes data; it need not match cross-chat interleaving, which concurrent request wins a lock, or a late but delivered broadcast | ADR-033 |
| After shutdown returns, no task writes, publishes or starts a process, except a child whose exit the operating system would not confirm, which is reported | ADR-022 |
| A strict golden counts as verified when the original side of the evidence run matches it on its lane; goldens are not re-recorded only to attach a launch proof | `parity/README.md` |
| CLI requests to a loopback controller or gateway never use a proxy, in both CLIs (owner, 2026-12-02) | `docs/cli.md` |
| A defect copied from the original is fixed before merge only where no recorded case pins it or the owner decides so; the rest wait until the TypeScript server stops being the replay reference | After merge, Strict matching |
| Comparator tolerances, each audited by mutation with no leniency found: Pi compaction token counts within 64 with the same sign; a second terminal for a turn that already has one is dropped on original captures only; an unchanged processing re-publication is dropped only immediately after chat deletion; long strings stored as digest and length | `parity/README.md` |
| The branch head carries reviewed fixture and comparator fixes made after the measured revision; it was gated and ran CI, had no new twelve-cell run, and no lift is claimed for it (2026-12-02) | `parity/evidence/9592ad775b14d1733ac9e57ebde52d16a2f43df0/README.md` |
| A reproduced fixture race is fixed in the fixture by a barrier on observable state, not declared; a declaration is used only for a class both stacks produce validly, as narrowly as the evidence supports (2026-12-02) | `parity/search-rebuild-progress.json`, `parity/trace-unstable.json` |
| A defect of the original that makes the reference unreliable is fixed in `legacy/` at its cause when a unit test can force it (the worker's PTY listener ordering, `35cbd3352`) | `parity/evidence/9592ad775b14d1733ac9e57ebde52d16a2f43df0/README.md` |
| A rejected start that reuses a chat ID publishes the committed terminal | `parity/known-differences.md` |
| Codex steer timing is a known difference | `parity/known-differences.md` |
| Evidence acceptance wording for rows that launch no changed role, for native captures rejected on declared original-only titles, and for original-only titles without a native trace | `parity/evidence/<sha>/README.md` of the run |
| The Chromium cell's runner exit of 1 is accepted when its only cause is the 12 browser-only files that have no native counterpart | same |
| Performance is not a reason against the Rust server: turns, settings, startup and memory are better than the original at the candidate; the remaining gaps are listed above and deferred | `BENCHMARKS.md` |
| The shipped profile is thin LTO with one codegen unit; unwinding stays on because task-level panic containment depends on it | item 8a |
| Every contained-panic log line carries `error`, `location` and `backtrace`, then the site's context fields; a contained panic is logged at error level even where the original logged a listener's throw at warn | ADR-034 when written |
| A child-process guard fires only on unwind; every cooperative close path (terminate and wait, cancel, drain) behaves as before | ADR-034 when written |
| Native's redial schedule is not changed to imitate the original's 1 ms timer clamp; the test that raced it is made deterministic | item 3a |
| The bulk-loss error message is not compared on the dial lanes: the original reports whichever of two detections arrives first | `parity/trace-unstable.json` |
| Code Mode: native projects every program up to the size limit where the original gives up at a depth that depends on its JIT state; a regular expression with more than 4,096 brackets is not projected; Codex config overrides nested more than 128 levels are refused | `parity/known-differences.md` |
| Proposed layout for item 14: `server/`, `server-agents/` and `cli/` under `legacy/`; Rust crates under `crates/` with the workspace manifest at the repository root; `web/`, `common/` and `integration-tests/` stay | owner to confirm |
