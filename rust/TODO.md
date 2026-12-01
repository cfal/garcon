# Rust server: decisions and remaining work

This is the single list of what has been decided, what remains before the Rust
server PR merges, and what is deliberately left for later. It is updated with
every pushed batch. Design rationale stays in [`DECISIONS.md`](DECISIONS.md),
the port map in [`MAP.md`](MAP.md), and behavior differences in
[`parity/known-differences.md`](parity/known-differences.md); this file points
to them instead of repeating them.

Status values: `open`, `in progress`, `done`, `deferred`.

## Direction

Set by the owner on 2026-12-01:

- Merge this PR with the Rust implementation once the code is in a state we are
  happy with, even where it is not optimal. Other PRs are waiting on it.
- Fixes and improvements the tech lead judges to belong in this PR still go in;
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
| 2 | Baseline 12-cell evidence run and completeness census at the candidate | in progress | Every cell recorded on first evidence; census complete, every strict golden matched on the original side, none stale, none missing; every difference explained in `parity/evidence/<sha>/README.md` |
| 3 | Findings from the baseline run triaged | open | Every difference explained or fixed; the lift verdict itself is given on the final run (14g) |
| 4 | Robustness: panic and containment audit | done | Audit at the candidate: no panic source reachable from external input or routine environment failure was found (no `unwrap`, `todo!` or `unimplemented!` in production; 265 `expect` or `assert` sites classed as invariants); the process survives a task panic; eight Medium containment gaps and two Low |
| 4a | Robustness: independent check of the audit and of failures unwinding cannot contain | done | One High (4b). Otherwise clean by input or by reading: every recursive JSON walk at the parse limit of 3,072 levels on 2 MiB stacks, string slicing at computed offsets, indexing, time arithmetic, 104 `Drop` impls, C callbacks, 20 `unsafe` sites, allocation sized from input; 148 invariant sites read and 14 attacked with inputs. Not proven: `RefCell` re-entrancy through dynamic dispatch, wrapped integer arithmetic reaching an index, invariant sites in `garcon-runtime`, `garcon-base`, `garcon-stores`, `garcon-js` and `garcon-ledger` |
| 4b | Robustness: Code Mode parser aborts the process on deeply nested model-supplied source | in progress | Found by the independent check. `garcon-agent-codex` parses a Codex `exec` tool input with a recursive-descent parser that has no depth limit; 32,767 nested brackets within the 64 KiB limit overflow the stack and abort the process, where the original returns null and keeps serving. Fixed when no input within the size limit can overflow on any calling thread, with the hostile inputs kept as a regression test |
| 4c | Robustness: explicit stack sizes | open | The server runs on the process main thread, whose stack is whatever the deployment gives it (8 MiB by default on Linux, 1 MiB on Windows), and no thread sets a stack size. Each binary runs its runtime on a thread with a fixed stack, blocking and worker threads get explicit sizes, `model_catalog_cache` stops recursing unguarded, and the depth tests are pinned to those sizes |
| 5 | Robustness: containment policy, fixes and planted-panic tests | in progress | Design approved (draft ADR-034) and split by file across lanes. A decision record states what a unit of work is and what a panic in one does. Fixed: per-chat task queue shutdown livelock, execution coordinator ownership wedge, executor RPC admission leak and missing error reply, browser WebSocket peer leak, uncontained provider publishes and shared reader deaths, orphaned provider children, poisoned shared futures and exit fence, background loops that stop silently; an HTTP or CLI-gateway panic answers 500 or 503 JSON and is logged, a WebSocket handler panic sends the fault message. Tests plant a panic at each boundary and assert the server keeps serving and state is released |
| 6 | Robustness: enforce the no-panic rule mechanically | open | Workspace lint table or check script fails the gate on a new `unwrap`, `expect`, `panic!` or unchecked index on a production path, with the reviewed exceptions annotated |
| 7 | Cleanliness review of the Rust workspace | done | Review at the candidate: four must-fix items (7a to 7d), the rest listed under "After merge" |
| 7a | `garcon-server` becomes native-only | in progress | The front door (proxy, shadow, fallback, about 1,900 production lines) and `GARCON_RS_CONTROLLER` are deleted; launchers, packaging, Docker, CI and the replay tooling no longer name them; replay against native shows no fallback |
| 7b | Remove the "not ported" scaffolding | in progress | No path can answer `501 {"error":"not ported"}`; each former path answers as the original does and is pinned by a recorded case or oracle; `UnportedRequest` and `GARCON_RS_UNPORTED_LOG` are gone |
| 7c | Rewrite the entry documents for a maintainer | in progress | `README.md` is a workspace guide, `MAP.md` is ownership and open follow-ups, `RULES.md` has no campaign procedure, no tracked file names a home-directory path |
| 7d | Document the ordering helpers honestly | done (pending merge) | `microtask_hop` and `spawn_started` say which uses are contract boundaries, which are shutdown-ownership registrations and which are port-era test timing, and what new code should use instead |
| 8 | Statically linked executor (`x86_64-unknown-linux-musl`) | in progress | Binary proven static; worker interop in both dial directions and the terminal, files and Git worker suites pass with it; packaged by `build-exe --rust` and smoke-tested in CI |
| 8a | Release profile for shipped artifacts | in progress | Today there is no `[profile]` section: opt-level 3, no cross-crate LTO, 16 codegen units. Measure default against thin and fat LTO with one codegen unit; add a `dist` profile for packaging, Docker and benchmarks (unwinding kept, line tables kept), leave plain release for the gate and CI; replays and the smoke stage run against the shipped profile |
| 9 | Test kit for the owner | open | Bundle built from the candidate with the shipped profile and a runbook: standalone controller, combined controller and executor, controller with a remote static executor in both dial directions |
| 10 | Owner's personal testing | open | Owner's sign-off |
| 11 | Windows test stability | in progress | `tlv5_obs_01_test_09` child-process watchdog merged (test only); Rust Windows Smoke green on push and pull-request runs |
| 12 | Refresh `BENCHMARKS.md` and the PR description from the re-run at the candidate | done | Both stacks measured in one session at `5310f858e`; a second collector confirmed the turn rows and isolated the streaming gap |
| 13 | Make the Rust server the default | open | One selector: `GARCON_IMPLEMENTATION` unset means Rust, `GARCON_IMPLEMENTATION=original` starts the TypeScript server while it exists. `bun run start`, the executable build, the Docker default target, the executor compose file and their smoke tests start the Rust server; done before anything moves so nothing boots out of `legacy/` |
| 13a | Platform coverage of the Rust default | open | Proposed to the owner: Linux x64 required (bundle of binaries and web build, plus the static executor as its own artifact); Windows x64 release artifacts for the controller and executor, which already build and pass tests on a Windows runner, with the combined server joining if it builds once the proxy is gone; macOS out of scope as today; a single-file controller with embedded web assets as a follow-up. The TypeScript Windows executable was cross-built and never run in CI |
| 14 | Restructure the repository | open | Plan reviewed (below); gate, both replays, the smoke stage, the unit replays and the native app build pass after each step; `git diff -M` shows no change to production Rust logic across the moves |
| 14a | Remove compile-time dependencies of Rust on TypeScript directories | open | `garcon-agent-codex` embeds `codex-model-catalog.json` from `server-agents/`; the file moves into the crate. Production Rust reads nothing under `legacy/` |
| 14b | Make the history-walking checks path-aware | open | `scripts/protocol-review-gate.ts` and `scripts/test-debt-gate.ts` resolve a file at whichever path it has in each commit and do not count a move as an addition |
| 14c | Move `rust/parity/` to `parity/` | open | |
| 14d | Move the workspace manifest and lock file to the repository root and the crates to `crates/` | open | `native/src-tauri` stays its own workspace and is excluded from the root one; architecture tests, ignore files and unit-replay manifests updated; `cases.jsonl` files are checksummed and are not edited |
| 14e | Move `server/`, `server-agents/` and `cli/` to `legacy/` | open | About 1,950 relative imports rewritten by a deterministic codemod; the three stay Bun workspaces so the original still runs as the reference; `common/`, `web/`, `integration-tests/` and `native/` do not move |
| 14f | Update `CLAUDE.md`, `docs/file-structure.md`, the READMEs and the workflows to the new layout | open | |
| 14g | Final 12-cell evidence run and census on the restructured tree | open | Run on the exact tree that merges, so the launchers, fixtures and tooling that moved are exercised end to end; verdict from the test audit |
| 15 | Final gate, final PR description, merge | open | |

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

### Code

- Second ordering pass: 84 sites that exist only to reproduce the original's
  scheduling are caught by tests and removable. Analysis is recorded with the
  port's research notes.
- From the cleanliness review, should-fix soon after the merge:
  - About 650 lines of test-only hooks (`#[cfg(test)]` thread-locals and fields) inside production modules, heaviest in the controller's chat-surface startup.
  - Crates with more than one responsibility: `garcon-execution` (chat orchestration and the remote executor client), `garcon-base` (runtime primitives and domain errors), `garcon-contract` (155 flat files mixing wire types and parsers).
  - Duplication across provider crates that belongs in `garcon-agents-common`, an estimated 1,400 to 1,800 lines (session establishment, ACP single-query boilerplate, the Amp and Factory subprocess runners, history loaders, tool-use converters).
  - Public surface wider than its users: about half of the top-level public modules are used only by their own crate's tests.
  - Six production files over 1,500 lines, each with a split proposed in the review.
  - Cheap mechanical checks with no current violations: deny `todo`, `unimplemented`, `allow_attributes` and undocumented `unsafe`; forbid `#[path]` into `tests/`; cap integration-test binaries per crate; forbid home-directory paths in tracked files; extend the protocol review gate to the Rust wire sources.
  - Wording that only makes sense during the port (the `//! Ports ...` headers, "the original" in comments) and the JavaScript error strings kept for byte-exact replay, once the TypeScript server is no longer the reference. Expected steady state is roughly 285k to 295k production lines.
- Provider children whose exit the operating system does not confirm at
  shutdown are reported, not awaited (ADR-022). Revisit if it is ever observed.
- Fifteen other tests re-execute their own binary under a 10-second bound and
  could show the Windows slowness fixed in item 11.
- One terminal link test fails with a debug-build worker in the worker-dials
  direction; it is release-only there. Scale its bounds or declare that.
- Make native replay apply its label itself, so a run without `--label native`
  cannot report approved differences as failures.
- The pinned Lightpanda 0.3.5 release asset returned 404 from its upstream URL on 2026-12-01. The end-to-end job relies on its Actions cache for that file; mirror the binary or move the pin before the cache is evicted.
- Two hops in `garcon-chats` (`agent_child_turn_replies.rs`) reproduce lock-await timing and have no holding test; they belong to the second ordering pass.
- A static executor for `aarch64`: the same build shape as item 8, with its own toolchain and smoke run.
- The static executor does not run executable text without a shebang through `sh`, as the glibc build does (musl returns `ENOEXEC`). Accepted and recorded as a known difference; revisit only if a provider ships such a script.

### Repository

- Remove `legacy/` and the comparison tooling that needs it, once the original
  is no longer wanted as a reference.
- Recorded data is about 85% of this PR by line count (trace goldens about
  3.0M lines, recorded cases and corpora about 0.8M). Decide whether it stays
  in the tree, moves to a separate repository or artifact store, or is trimmed
  to regression baselines for the Rust server alone.

### Owner decisions

The twelve items under
[Decisions waiting on the user](MAP.md#decisions-waiting-on-the-user), including
the refusal of older workspaces (ADR-014) and the review of the known
differences.

## Decisions taken

Made by the tech lead unless marked; each can be overturned by the owner.

| Decision | Where recorded |
| --- | --- |
| Native must match the original in per-chat, per-socket order a client relies on, in what a response or frame claims, and in anything that loses or changes data; it need not match cross-chat interleaving, which concurrent request wins a lock, or a late but delivered broadcast | ADR-033 |
| After shutdown returns, no task writes, publishes or starts a process, except a child whose exit the operating system would not confirm, which is reported | ADR-022 |
| A strict golden counts as verified when the original side of the evidence run matches it on its lane; goldens are not re-recorded only to attach a launch proof | `parity/README.md` |
| Comparator tolerances, each audited by mutation with no leniency found: Pi compaction token counts within 64 with the same sign; a second terminal for a turn that already has one is dropped on original captures only; an unchanged processing re-publication is dropped only immediately after chat deletion; long strings stored as digest and length | `parity/README.md` |
| A rejected start that reuses a chat ID publishes the committed terminal | `parity/known-differences.md` |
| Codex steer timing is a known difference | `parity/known-differences.md` |
| Evidence acceptance wording for rows that launch no changed role, for native captures rejected on declared original-only titles, and for original-only titles without a native trace | `parity/evidence/<sha>/README.md` of the run |
| The Chromium cell's runner exit of 1 is accepted when its only cause is the 12 browser-only files that have no native counterpart | same |
| Performance is not a reason against the Rust server: turns, settings, startup and memory are better than the original at the candidate; the remaining gaps are listed above and deferred | `BENCHMARKS.md` |
| Proposed layout for item 14: `server/`, `server-agents/` and `cli/` under `legacy/`; Rust crates under `crates/` with the workspace manifest at the repository root; `web/`, `common/` and `integration-tests/` stay | owner to confirm |
