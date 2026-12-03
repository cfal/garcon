# Final lift evidence at 9592ad775: lift not demonstrated

Tested revision T: `9592ad775b14d1733ac9e57ebde52d16a2f43df0`. It is `c277a2084` plus the link-proxy hold
fix (`13647492e`, `bb03cf92d`) and the original worker's PTY startup fix (`35cbd3352`). Against `c277a2084`
it changes five files and no Rust source. Bun 1.4.3 throughout. Every host ran a clean checkout at exactly
T. Each driver checked, before every stage, that HEAD is T, that T is an ancestor of the integration
branch, that the tree is clean and that no untracked file exists outside `server/parity/evidence/**`.

The left stack is original/original/original (controller, worker, CLI). Hybrid means
rust/original/original and all-Rust means rust/rust/rust.

Verdict by the acceptance rule for a lift (a fully clean twelve-cell run and same-revision census):

> Lift not demonstrated on 9592ad775b14d1733ac9e57ebde52d16a2f43df0. All twelve measured cells completed, but
> the matrix was not clean. The same-SHA original-side census matched 2,142 of 2,151 strict lane/title
> goldens, with nine unmatched, zero stale and exit 1. The binding check passed for that measured revision
> (T = M at the time of the check). The subsequent branch head includes changes outside the five-path
> allowlist. It has not undergone a new twelve-cell run and same-SHA census; no lift is claimed for it.

The gate passed on T. The differences of the measured run are listed below with their classifications;
fixes made after T, and their targeted evidence, are listed separately in
[Fixes after T](#fixes-after-t-and-their-targeted-evidence).

Only this README is committed. The twelve first reports, census and gate logs, run notes,
raw JSONL, JUnit, manifests, launch logs and triage captures are not committed.

## What this run exercised for the first time

- Stray gate: every all-Rust cell ran with `GARCON_TEST_FAIL_ON_STRAYS=1`, which fails a title when a Rust
  side leaves a process carrying the fixture's configuration root after a graceful stop. Strays left by
  the original are recorded, not failed.
- Trace coverage: after each server and restart cell, `traces coverage` ran per lane over the cell's own
  original captures and left JUnit. Every lane of every cell reported 0 gaps.
- New suites: `executor-terminal-shell` and `garcon-cli-loopback-proxy` ran on all three lanes, and
  `executor-cli-loopback-proxy` on Local, the only lane its manifest selects. None of them differed.
- Per-host facts were recorded before any cell, below.

## Hosts, binaries and gate

| Host | vCPU allocation | CPU | vCPUs | Memory | OS, kernel | TCP rmem / wmem (min default max) | Cells |
| --- | --- | --- | ---: | --- | --- | --- | --- |
| A | Shared | Intel Skylake (IBRS), 2 threads per core, Hyper-V | 8 | 31 GiB | Ubuntu 24.04.5, 6.8.0-149 | 4096 87380 33554432 / 4096 87380 33554432 | server-worker-dials-hybrid, chromium-all-rust |
| B | Shared | Intel Skylake (IBRS), 2 threads per core, Hyper-V | 4 | 15 GiB | Ubuntu 24.04.5, 6.8.0-149 | 4096 87380 33554432 / 4096 87380 33554432 | lightpanda-e2e-all-rust, structure, census |
| C | Shared | Intel Skylake (IBRS), 2 threads per core, Hyper-V | 8 | 31 GiB | Ubuntu 24.04.5, 6.8.0-149 | 4096 87380 33554432 / 4096 87380 33554432 | restart-crash-local-all-rust, server-local-all-rust |
| D | Dedicated | AMD EPYC-Milan, 2 threads per core, KVM | 8 | 30 GiB | Ubuntu 24.04.5, 6.8.0-151 | 4096 131072 6291456 / 4096 16384 4194304 | restart-crash-remote-all-rust, server-controller-dials-all-rust |
| E | Dedicated | AMD EPYC-Milan, 2 threads per core, KVM | 8 | 30 GiB | Ubuntu 24.04.5, 6.8.0-151 | 4096 131072 6291456 / 4096 16384 4194304 | restart-crash-local-hybrid, server-local-hybrid |
| F | Shared | AMD EPYC-Genoa, 1 thread per core, KVM | 16 | 30 GiB | Ubuntu 24.04.5, 6.8.0-151 | 4096 131072 6291456 / 4096 16384 4194304 | restart-crash-remote-hybrid, server-controller-dials-hybrid |
| G | Shared | Intel Skylake (IBRS), 2 threads per core, Hyper-V | 8 | 31 GiB | Ubuntu 24.04.5, 6.8.0-149 | 4096 87380 33554432 / 4096 87380 33554432 | server-worker-dials-all-rust (after the gate) |

Every host also had `net.core.{r,w}mem_default` and `_max` 212992, cargo and rustc 1.99.1 and git 2.43.0.

On host A, 15 `opencode serve --hostname=127.0.0.1 --port=0` processes were
present before this run started. They were between 8 and 18 hours old and idle. No cell of either run
added to them.

The three release binaries were built on every host at T and came out **bit-identical on all seven hosts**:

| Binary | sha256 |
| --- | --- |
| `garcon-server` | `bf93f160013aa08108466ad3d1705a116ba52797b2bdc4d97ac0ff4e51893e04` |
| `garcon-executor` | `6e703e5c382deb95b6e0240749b9dd5762405a54a52dca7d2b5dbc941606209e` |
| `garcon-cli` | `1a479995300e70249fb8aef22558fb9af0877d709fecff07c205c6bcdf2a4ab8` |

Each cell checked these hashes before running. Browsers: Chromium 156.0.8078.4 (pinned Playwright),
whose check ran again in a fresh preflight on A just before its Chromium cell, and Lightpanda 0.3.5 (the CI
checksum). Suite manifests: 203 controller-dials, 204 worker-dials and 276 Local server suites; 4/4/9
restart suites.

Gate on exactly T: `gate-9592ad775.log` (113 lines, sha256
`e764d1e850face3760310535cb32fa94c2e63eb1f5e800db574201bfd3452969`). It passed at 14:33 UTC in 3,085 s:
every stage, both replays 0 of 13,414 mismatching, the native smoke stage and the unit replays, with no
PARALLEL or RELEASE LOAD-SENSITIVE marker.

## Cells

Columns follow the first report's lane row. Equal, Differing, Failed both, Skipped both, Partial,
No compared launch, Original-only files and Original-only tests are file or test counts. Original matched
is the number of strict goldens the original side matched, out of those it compared, as the audit counts it.

| Cell | First report | Host | Lane | Exit | Equal | Differing | Failed both | Skipped both | No compared launch | Original-only tests | New or stale trace regressions | Unstable original files / titles | Original matched | Lines | sha256 |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | ---: | --- |
| 1 | `server-controller-dials-hybrid.md` | F | controller-dials | 1 | 170 | 2 | 0 | 3 | 1 | 1 | 5 | 27 / 60 | 696/698 | 8,671 | `ca3c90a318a6e4c49a4f8e336708013825452ae3ad6ecc21b05945c50e8c6789` |
| 2 | `server-controller-dials-all-rust.md` | D | controller-dials | 1 | 168 | 5 | 0 | 3 | 1 | 1 | 5 | 26 / 60 | 696/698 | 8,708 | `3d9af016267e4b05c48a77e831a9e1d2c9d6d8a7c1236977db5de368c4d896e0` |
| 3 | `server-worker-dials-hybrid.md` | A | worker-dials | 1 | 171 | 1 | 0 | 1 | 1 | 1 | 1 | 30 / 60 | 700/701 | 8,604 | `b49e1522622eee8dbf06f5cfeeb8b68b6cf7d9bbfb4940763f7ed7433c114187` |
| 4 | `server-worker-dials-all-rust.md` | G | worker-dials | 1 | 171 | 1 | 0 | 1 | 1 | 1 | 0 | 30 / 60 | 701/701 | 8,604 | `75825aab54f411997d1000bd2b32edd345e9c0fe0432d731e2c1134d239db685` |
| 5 | `server-local-hybrid.md` | E | local | 1 | 201 | 3 | 0 | 1 | 35 | 14 | 5 | 32 / 61 | 696/700 | 9,283 | `bcf67f49d092c62407203649c7ac3909ca39d072791a7086b5a738db9e9704c3` |
| 6 | `server-local-all-rust.md` | C | local | 1 | 202 | 1 | 0 | 1 | 35 | 14 | 1 | 33 / 61 | 700/700 | 9,246 | `b91db9939fdbe79686b621ab2a5f3f633cb45174d4c69bbf7adc280d32ea7af8` |
| 7 | `restart-crash-remote-hybrid.md` | F | controller-dials | 0 | 3 | 0 | 0 | 0 | 0 | 3 | 0 | 1 / 2 | 16/16 | 572 | `8c1c60f12a8c1098f2b8b1b21efb4dceb1a869e67ac070ec7afcfaa85557773d` |
| 7 | | | worker-dials | | 3 | 0 | 0 | 0 | 0 | 3 | 0 | 1 / 1 | 17/17 | | |
| 8 | `restart-crash-remote-all-rust.md` | D | controller-dials | 0 | 3 | 0 | 0 | 0 | 0 | 3 | 0 | 1 / 2 | 16/16 | 572 | `0844339bbb64f2acea515eb04266d5cea3077a498975e009ea3f2f62d0742f33` |
| 8 | | | worker-dials | | 3 | 0 | 0 | 0 | 0 | 3 | 0 | 1 / 1 | 17/17 | | |
| 9 | `restart-crash-local-hybrid.md` | E | local | 1 | 5 | 1 | 0 | 0 | 1 | 3 | 1 | 2 / 2 | 18/19 | 385 | `8b9cae0e704738fd8263b5ec900c91a8552f9ef2eb71a6f5aa061c2013b8e610` |
| 10 | `restart-crash-local-all-rust.md` | C | local | 0 | 7 | 0 | 0 | 0 | 0 | 3 | 0 | 2 / 2 | 19/19 | 380 | `6685fccb8bd3b54dd68785ea23f76c23520746b2a66271fd19aefbd4ebe02317` |
| 12 | `lightpanda-e2e-all-rust.md` | B | local | 1 | 75 | 1 | 0 | 0 | 0 | 0 | 0 | 0 / 0 | 0/0 | 164 | `79df1f6a37cd8dfb3090ac1153adf51826db417a815876cec2b504aed51563b4` |
| 14 | `chromium-all-rust.md` | A | local | 1 | 150 | 0 | 0 | 0 | 12 | 0 | 0 | 0 / 0 | 0/0 | 346 | `512e960fe7cca6b69b1d021ecf0a3a30c428c7c5f41703e8d4daec068d81cb00` |

Every hash above equals the one the remote job printed when it wrote the report. After each cell, the
driver checked the fetched report against that hash.

Chromium's raw runner exit 1 is accepted. It comes only from the twelve listed browser-only files, which have
no compared launch, as ruling (1) of the earlier evidence allows. The audit reported no problems, and the cell
had 150 equal and 0 differing. The census's exit 1, below, is not accepted: it reflects unmatched
original-side goldens.

Strays: the all-Rust cells left none outside the two titles listed under Differences. On the original side,
the opencode and Codex git processes the fixture reaped are recorded in the reports' STRAYS lines.

Structure checks at T on host B: `workspace_structure` 26/26 (release, `--test-threads=1`) and the parity
unit-coverage test 14/14, which includes the unit-coverage row the PTY fix added.

## Census

`traces evidence-census --commit 9592ad775b14d1733ac9e57ebde52d16a2f43df0 --lanes
local,controller-dials,worker-dials` ran on host B over the twelve unchanged first reports, each
byte-compared with the fetched copy. It exited 1:

| Lane | Strict goldens matched on the original | Stale | Unmatched |
| --- | --- | ---: | --- |
| local | 714/719 | 0 | `chat-activity-recovery` :: restart activity recovery accepts deeply nested valid transcript JSON; `claude-turn-correlation` :: fails an active turn on malformed CLI output; `scripted-agent-commands` :: claude accepts a child start with explicit selection ...; `scripted-agent-commands` :: claude accepts a child start with inherited selection ...; `transcript-corruption-isolation` :: bounds failed-chat search details while preserving the complete failure count |
| controller-dials | 711/714 | 0 | `antigravity-scripted-model` :: resumes the native session after a server restart; `antigravity-scripted-model` :: stops a running turn and continues the session; `executor-rpc-continuity` :: a settings change stops waiting for a reconnecting executor in time for a Stop queued behind it (remote-controller-dials) |
| worker-dials | 717/718 | 0 | `antigravity-scripted-model` :: fails only the rejected model turn and continues the same chat |

The census log has 12 lines, sha256 `69801fce681876aeb3a8d3a1d5dbbfd02d7ffe8802e2925f4e430b4f428dd092`.
Original-side coverage is complete: on every lane matched plus unmatched equals the strict total, and no
golden is stale. Each unmatched golden is an original-side difference in the table below.

## Differences

First evidence only: no cell was rerun for a pass. Classifications are by source, and some are reproduced
under a forced order, as marked. Neither these classifications nor the fixes made after T turn any
first-report mismatch at T into a pass.

| Cell | Suite :: title | Side | Symptom | Classification |
| --- | --- | --- | --- | --- |
| 9 | `chat-activity-recovery` :: restart activity recovery accepts deeply nested valid transcript JSON | original | socket 1 has 1 `settings-changed`, golden 2 | Startup-preferences snapshot race (see below). The raw original trace has version 1 at order 11 and no version 2; `restartGarcon` closes the socket after the terminal at order 29 |
| 3 | `antigravity-scripted-model` :: fails only the rejected model turn and continues the same chat | original | 1 `settings-changed`, golden 2 | Startup-preferences snapshot race |
| 1 | `antigravity-scripted-model` :: resumes the native session after a server restart; stops a running turn and continues the session | original and hybrid | 1 `settings-changed`, golden 2 | Startup-preferences snapshot race |
| 2 | `antigravity-scripted-model` :: resumes the native session after a server restart (original); runs an approved command on Default and resumes the same session with another model (Rust) | original and Rust | 1 `settings-changed`, golden 2 | Startup-preferences snapshot race |
| 5 | `claude-turn-correlation` :: fails an active turn on malformed CLI output | original | 1 `settings-changed`, golden 2 | Startup-preferences snapshot race |
| 6 | `antigravity-scripted-steer` :: attributes a delayed steer: success without usage | Rust | 2 `settings-changed`, golden 1 | Startup-preferences snapshot race; one of the nine titles whose golden froze the missed outcome. |
| 5 | `transcript-corruption-isolation` :: bounds failed-chat search details while preserving the complete failure count | **original** and hybrid | global `transcript-search-status` 5, golden 4 | Search-status cadence on both stacks. This is the original-side sample of the same intermediate behavior (report `bcf67f49d092c62407203649c7ac3909ca39d072791a7086b5a738db9e9704c3`). |
| 2 | `transcript-corruption-isolation` :: (same title); `garcon-cli-search` :: preserves identifier punctuation through HTTP paging and CLI forwarding | Rust | global `transcript-search-status` 5, golden 4 | Search-status cadence (see below) |
| 5 | `scripted-agent-commands` :: claude accepts a child start with explicit selection / inherited selection ... through its real binary | original | `chat-activity-updated` for chat 1: 5, golden 2 | The control disposition race recorded in `server/parity/known-differences.md:456` (see below) |
| 2 | `executor-rpc-continuity` :: a settings change stops waiting for a reconnecting executor in time for a Stop queued behind it (remote-controller-dials) | original | global `executors-changed` 7, golden 6 | Fixture race on either stack, forced on both (see below) |
| 1 | `garcon-child-results` :: reports chat-deleted for the exact delegated child turn | hybrid | the parent's interrupted agent-start-outcome notice stored at ordinal 7, golden 8 | Unordered notice against the acknowledgment turn, on either stack (see below) |
| 2 | `codex-scripted-ledger` :: [TLV5-L07.07-CODEX-SCRIPTED-01] keeps the established Codex source when another native start fails | Rust (stray gate) | `git`, `git`, `git-remote-https` reaped after the stop | The original left the identical three processes in the same run. Captured on both stacks: `git ls-remote https://github.com/openai/plugins.git HEAD`, the plugin-marketplace startup sync of the deliberately failed Codex start, already orphaned (ppid 1, its own session) before the stop. Unkilled lifetimes after the stop: original 279 ms to 27,990 ms, Rust 3 ms to 2,063 ms. Neither worker owns it; the stray gate fails Rust strays only |
| 4 | `antigravity-scripted-ledger` :: ends a start interrupted before its session fact without a session row | Rust (stray gate) | `agy`, `bun` reaped after the stop | Not a Rust direct child. Both stacks run the same tree: the worker's direct child is the fixture's `/bin/sh observe-agy` wrapper, whose children `agy acp` and the probe are reparented to init when the stop ends the wrapper, then exit on their own. The Rust stop returns about 30 ms after the wrapper dies and the original remote stop about 600 ms after; the survivors live 273 ms to 1,042 ms (18 captured runs). The original's Local controller returns as early as Rust and leaves the same survivors |
| 12 | `git-virtual-demand-lifecycle` :: continues loading far visible rows after the retained Git surface is hidden and restored | Rust | before-sample first index 62, after 63 | Sampling race on the virtual window, forced on both stacks (see below) |

**Startup-preferences snapshot race.** The source classification found that the missing or extra frame is
always the interactive start's version-2 startup-preferences snapshot. A detached task builds and sends it
after the start is accepted (legacy `server-event-wiring.ts:650-666` with `remote-snapshot.ts:57-69`; Rust
`settings_broadcast.rs:45-53, 91-117`), and it races the test's close of the receiving socket: a restart, a
disconnect or the end of the title. Both stacks are exposed, and no product fence exists, since the
acceptance carries no settings revision. At this revision 728 server titles make an interactive start
without the barrier of `87cbbf07ed`. On each lane about 550 strict goldens hold the frame and can lose it,
and nine per lane froze the missed outcome (one Antigravity ledger, five Antigravity model and three
Antigravity steering titles). The sizing is in `interactive-start-census-9592ad775.tsv`,
`interactive-start-counts-9592ad775.json` and `startup-preferences-observer-plan.md`, kept outside the
repository. Each incident above is recorded as an instance of this class: it is consistent with the
mechanism reproduced at `87cbbf07ed` and was not individually forced. This class remains open.

**Search-status cadence.** From the raw captures, every extra frame is a same-rebuild intermediate
snapshot: fixed total, valid accounting, monotone, one ready, the three streams aligned. That holds for 20 of
22 frames in `transcript-corruption-isolation` and 7 of 16 in `garcon-cli-search` on the Rust side. None is an
idle re-entry or an identical pulse. Over the 14 retained captures per stack of the two titles, Rust shows the
extra frame in 4 and the original in 1, which is not distinguishable. On the 22-chat title, progress at the
timer is 19 to 20 of 22 on both stacks, so there is no evidence that the Rust rebuild is slower.

**Control disposition race** (`server/parity/known-differences.md:456`). The child-start acceptance is steered into
the running parent turn or, when that turn ends before the steering target is captured, queued as a new turn:
two parent turns and five collapsed activity items (legacy `chat-execution-coordinator.ts:464-472`, Rust
`chat_execution_coordinator.rs:990-1045`). It was declared for these titles on the dial lanes and sampled on
Local here for the first time. The fixture barrier holds the fake model's final stream events until the
acceptance row and the delivery are observed. It gave 9 of 9 strict Local replays on each stack and 9 of 9 on
each dial lane, with the goldens unchanged. The queued branch was then forced on both stacks through a
transparent wrapper around the pinned Claude CLI: 54 of 54 runs (9 per lane per stack), each delivering
exactly one private result to the parent with the expected child selection. With the plain early release,
Rust's queued branch remains unobserved: 0 of 27.

**Reconnecting-executor settings race** (`executor-rpc-continuity`). The extra frame keeps availability and
changes only `lastError` from `HANDSHAKE_TIMEOUT` to `TRANSPORT_ERROR`. The test's `proxy.restore()` followed
by `proxy.disconnect()` (test lines 122-123) resets a dial attempt that happens to be in flight in the
blackhole. The restore and the dialer's third attempt are both anchored about 20 s after the same disconnect,
so it is a close race on either stack. Both controllers publish a link failure only when its message differs
(legacy `executors/manager.ts:278-282`; Rust `executor_manager/remote.rs:327-341`). It was forced on both
stacks by restoring while the proxy shows an attempt open and silent, which gives 7 frames with
`TRANSPORT_ERROR`.

**Delegated child notice order** (`garcon-child-results`). The parent's interrupted agent-start-outcome notice
was stored at ordinal 7, before the acknowledgment turn's terminal row, where the golden has 8. Payloads,
counts and every other order are identical, and 11 of 12 samples across both runs have 8. Neither coordinator
orders the notice against the acknowledgment turn (legacy `agent-child-turn-replies.ts:40-46`; Rust
`agent_child_turn_replies.rs:106-133`). It was forced on the controller-dials lane, 36 of 36 runs: three per
stack on original, all-Rust and hybrid, for both interruption titles. With the acknowledgment held the
notice lands at 6; with the acknowledgment finished first it lands at 8. The exact 7 cannot be forced with the
suite's holds, because the worker publishes the acknowledgment row and run-ended back to back, and no original
7 was demonstrated in this title. The original controller does store this notice class at 7 in
`garcon-stop-agent` on both dial lanes (ADR-033's example). Between two handled producer frames the Rust
reader yields to the event loop where Bun drains queued microtasks, so the window is wider on Rust. The sample
is consistent with that window, not proof that it fired or that the rates differ.

A second Rust-side sample exists outside the measured run. Of the two CI runs of the Rust Parity workflow on
T, the pull-request run failed its native smoke stage on this title, on the Local lane, on the Rust side, at
the same path (`$.chatOrder.viewNotices["1"]["{{chatId1}}"][1].det…`), with zero assertion differences and
with the shipped-profile binaries; the push run of the same workflow on the same commit passed. The log shows
the difference at that notice path and is cut off before the stored ordinal, so the record is one confirmed
Rust-controller sample at 7 and a second Rust-side failure at the same notice path, consistent with 7; no
original sample at 7 exists in this title at T. On the Local lane the executor is in-process, so that second
sample does not involve the link reader: the notice and the acknowledgment turn's terminal are unordered in
the controller itself, as the forced-order runs show, and neither sample is a basis for estimating a rate.
The barrier in `e31058937` removes the race from the test on every lane; the reader's yield between producer
frames is recorded separately under the ADR-033 entry of `server/parity/known-differences.md`.

**Lightpanda forced order.** The source classification: the first rendered virtual row is the visible start
minus an overscan of 3, from estimated heights, since Lightpanda does not measure rows. When file-000's first
body lands after the first scroll, scrollTop snaps to 0 and the batch that would load file-002 is aborted.
The row under the viewport is then the file-002 placeholder: 62 with 7 rows, 63 once file-002 is applied
(27 rows). A triage probe holds the real requests in the test's own fetch gate, each identified by its files
and purpose: file-000's navigation body, the first scroll's batch (aborted by the snap) and the second
scroll's file-002 request.

On host B it ran 3 times per stack, at the barrier's first commit `fdfd864957` with T's binaries:
- Frozen sampling gave [62, 7] then [63, 27] in every run.
- The barrier gave [63, 27] twice and did not resolve while file-002 was held.
- Controls, all unforced: 40 runs of the frozen title at T (20 per stack, all [63, 63]) and 20 runs of the
  barrier's own test (10 per stack). All 60 passed.

**Stray captures.** The two stray-gate titles were rerun on host D: 18 Antigravity runs (3 per stack per
lane) and 12 Codex runs (3 per stack on controller-dials and Local). The fixture recorded ps (pid, ppid,
pgid, sid, start time, state, full arguments) for every process carrying the fixture's configuration root
at three points: before the stop, after the controller stop and after the worker stop. A 20 ms watch
recorded each reparenting and exit during the stop, and survivors were left unkilled and timed. These
were triage patches, not committed.

## Fixes after T and their targeted evidence

These commits were made after T and are not part of the measured run. Each was reviewed. Each is test support
or parity tooling only, with no Rust source change. Each was validated by the targeted evidence below, not by
a third full run, so none of them changes a result at T.

| Difference | Commit | Change | Targeted evidence |
| --- | --- | --- | --- |
| `antigravity-scripted-steer` (startup-preferences race, frozen missed outcome) | `24a071256` | Steering barrier | The nine strict entries gain exactly the version-2 frame; 36 of 36 |
| Search-status cadence | `4add37c03`, then `10767255f` | Scoped allowance, now three entries: Local for `transcript-corruption-isolation`; controller-dials for both titles. Socket 1, same-rebuild progress only | Re-comparing the 2,732 kept sides of both runs changes exactly the two newly declared verdicts |
| `scripted-agent-commands` (control disposition race) | `4da715fa6` | Fixture barrier: the fake model holds the stream's final events until the acceptance row and the delivery are observed | 9 of 9 strict Local replays on each stack and 9 of 9 on each dial lane, goldens unchanged; queued branch forced on both stacks, 54 of 54 |
| `executor-rpc-continuity` | `79899347a` | Drops the redundant `proxy.disconnect()` after `proxy.restore()` | The witness (restore plus disconnect while the proxy's own state shows a dial attempt open and silent) gives 7 frames with `TRANSPORT_ERROR`, 3 of 3 per stack; the fixed test gives the golden's 6 with an attempt held at the restore, 3 of 3 per stack, and with none in flight, 3 of 3 per stack; identical consecutive dial failures stay unpublished on both stacks; worker-dials is not exposed (the listener publishes no dial failure); the committed test matched 8 of 8 unforced |
| `garcon-child-results` | `e31058937` (`07e69c47c` plus the abort-timer correction and the ADR-033 note) | Both interruption titles wait for the acknowledgment turn to finish; a note under the ADR-033 entry in `server/parity/known-differences.md` | All six lane and title pairs store the notice at 8; three unstable-original declarations retired |
| `codex-scripted-ledger` stray | `790f12d0d` | Git transport file-only, with a Trace2 audit that fails teardown; plugins off on the malformed-config probe | The negative control fails on both stacks, naming the URL; the 24-file Codex scripted matrix matched 376 titles on both stacks and all three lanes, no golden changed |
| `antigravity-scripted-ledger` stray | `2d4e79c11` | Probe pipeline supervision | 98 of 98 strict ledger results, no strays |
| `git-virtual-demand-lifecycle` | `fdfd864957`, `d9de0beb7` | Settled-body barrier after the second scroll and after the restore; the second commit also settles file-000's body before the first scroll | Forced order 3 of 3 per stack; 20 of 20 unforced |

The startup-preferences class has no fix here beyond the steering barrier. It remains open.

## The diagnostic run at c277a2084

The first final run was measured at `c277a20843a2c9c9ecbb865e16c0d31de84fb5f8`, from 12:32 UTC. Its first
differences meant a lift could not be demonstrated there. Its completed reports are labelled with that hash
as diagnostics only.

| Cell at `c277a2084` | Host | Exit | Result | sha256 |
| --- | --- | ---: | --- | --- |
| `lightpanda-e2e-all-rust` | B | 0 | 76/76 equal | `8f7c181368beda37ec40dc0c0ce827bcf5e0b6c34a28d83132526ca97c4c3db2` |
| `chromium-all-rust` | A | 1 | 150 equal; only the browser-only set (12 files) | `6480515f7318ca285d72aebeee0e5963c4cf89a5c5fa6b5bd98ff4a53c6934cb` |
| `server-local-all-rust` | C | 1 | 201 equal, 2 differing: `executor-bulk-isolation` (Rust), `antigravity-scripted-steer` (original, startup-preferences race) | `ea3c2d97149f8b469ec08faf3c5570d955efe0b6da40c122fec0e491cc17208a` |
| `server-local-hybrid` | E | 1 | 201 equal, 3 differing: `executor-git-concurrency` (hybrid), `scripted-agent-commands` ×3 (original, control disposition race), `transcript-corruption-isolation` (hybrid, search-status cadence) | `f8e15c3d3034d180fedb8fedd6657772325e304023ffb3787e3034408df9aac6` |
| structure | B | 0 | `workspace_structure` 26/26, unit-coverage 14/14 | |

These cells were stopped by the twenty-minute rule when 9592ad775 was named, and are incomplete:
- `server-controller-dials-hybrid` on F, at 160 of 201 suite pairs. It included an original-side
  `executor-git-concurrency` failure.
- `server-worker-dials-hybrid` on C, at 82 pairs.
- `server-worker-dials-all-rust` on A, before any suite had run.

The two fixes in 9592ad775 come from this diagnostic run. Each was reproduced at `c277a2084` under a
forced order on both stacks, and then challenged with the same schedule:

- **Link-proxy hold** (`13647492e`, `bb03cf92d`).
  - Mechanism: in hold mode the proxy counted one chunk per direction and then paused the socket. A link
    heartbeat crossing first therefore left `waitForBytes(+100)` unreachable.
  - Forced order: the first post-hold bulk chunk was identified as a heartbeat. It was exactly one complete
    WebSocket frame, and the sender's own link log recorded a bulk heartbeat send 0 to 1 ms before the
    proxy received it. Only then were the bulk requests admitted.
  - At `c277a2084`: 3 of 3 per stack timed out identically, with deltas of 38 or 42 bytes on the paused,
    still-connected direction.
  - The fix at both commits: 3 of 3 per stack under the same schedule reached every pending-bulk,
    primary-progress and restore assertion. 3 of 3 per stack also passed unforced.
  - Unforced controls at `c277a2084`: Rust 20/20 and original 10/10 passed.
- **Original worker PTY startup** (`35cbd3352`).
  - Mechanism: bun-pty queues its first read in a microtask inside spawn, and the original worker installed
    its data listener only after an await. A prompt already present at the first read was lost.
  - Forced order: the prompt bytes were made ready for bun-pty's first read. In the read-loop microtask,
    the first read waits, without yielding, until the child's real output exists. The witness is a tap on
    bun-pty's data fire.
  - At `c277a2084`: on all-original and on hybrid, 3 of 3 runs fired "$ " with 0 listeners, had an empty
    replay at sequence 0, and the title timed out.
  - With the fix: 3 of 3 runs fired the same bytes with the terminal manager's listener installed. The bytes reached
    the browser in the replay, and the title passed.
  - Unforced at `c277a2084`: all-original failed 7 of 10 and hybrid 5 of 10. The fix passed 10 of 10
    unforced.

## Binding record

- T: `9592ad775b14d1733ac9e57ebde52d16a2f43df0`. The gate passed on exactly T; its log hash is above.
- M at the time of the check: freshly fetched `origin/rust-server` = `9592ad775b14d1733ac9e57ebde52d16a2f43df0`.
- Allowlist (sha256 `4f42ccac57e2d71d1000ed2d693b06aee3bce8feb56fe309d2586fc7ac02b39a`):
  - `server/parity/evidence/9592ad775b14d1733ac9e57ebde52d16a2f43df0/README.md`, which may only be added;
  - `docs/rust/TODO.md`;
  - `server/parity/replay-report.md`;
  - `server/parity/replay-report-native.md`;
  - `server/parity/load-sensitive-tests.md`, which may gain only one appended row naming T.
- Result of the check at that M: M was T itself, so it passed trivially.
- The branch's final head does NOT satisfy this binding. Commits made after T change paths outside the
  allowlist; see [After this run](#after-this-run).

## After this run

Verdict by the acceptance rule for a lift (a fully clean twelve-cell run and same-revision census):

> Lift not demonstrated on 9592ad775b14d1733ac9e57ebde52d16a2f43df0. All twelve measured cells completed, but
> the matrix was not clean. The same-SHA original-side census matched 2,142 of 2,151 strict lane/title
> goldens, with nine unmatched, zero stale and exit 1. The binding check passed for that measured revision
> (T = M at the time of the check). The subsequent branch head includes changes outside the five-path
> allowlist. It has not undergone a new twelve-cell run and same-SHA census; no lift is claimed for it.

The commits made after T are listed in [Fixes after T](#fixes-after-t-and-their-targeted-evidence). Each was
reviewed, and each is test support or parity tooling only, with no Rust source change. Together they answer
the differences of the two runs. They were validated by targeted evidence, not by a third full run, and they
do not turn any first-report mismatch at T into a pass.

- Code head of the fixes: `e3d5fed17be6262164b10d96ff4a52d9956629e2`. The commit that added this file and updated `docs/rust/TODO.md` sits directly on top of it.
- Later commits, up to `f89b69ec6fb531f507991e1a77ab94db7c81c52d`, remove descriptions of how the work was organised from documents, evidence and recorded metadata, change the smoke stage script's default binary directory, and move ten tests' scratch directories to the standard temporary directory. They change no shipping code: in Rust sources only comments and test code differ. The commit that records this sits directly on top of `f89b69ec6` and changes only this file and `docs/rust/TODO.md`.
- Commits after T in the final code head, seven merges, 37 files against T, none of them Rust, web or shared source:
  - `d1515f905`: the scoped search rebuild progress allowance (`10080b5c6`, `4c71f8c51`, `4add37c03`, `10767255f`);
  - `96d22ff13`: the settled sampling of the Git virtual viewport test (`fdfd864957`, `d9de0beb7`);
  - `664275d44`: the Claude child-start disposition barrier (`9ceee9b26`, `4da715fa6`);
  - `bafec2651`: the scripted Codex Git transport isolation (`790f12d0d`);
  - `969a1645c`: the Antigravity startup-settings barrier and probe supervision (`24a071256`, `2d4e79c11`);
  - `569229dba`: the delegated child interruption barrier (`07e69c47c`, `e31058937`); its one conflict, two adjacent rows of `server/parity/known-differences.md`, was resolved by taking each side's changed row;
  - `e3d5fed17`: the settings-change reconnect test's restore without a second link reset (`79899347a`).
- Two test-only corrections followed (`0b75e36df`, `61422b43f`), for a search status test and a controller shutdown test that rejected correct behavior in CI; the gate and CI were repeated on the head that carries them.
- Gate on `f89b69ec6`: passed at 19:40 UTC in 3,475 s: every stage, both replays 0 of 13,414 mismatching, the native smoke stage and the unit replays, with no PARALLEL or RELEASE LOAD-SENSITIVE marker. Log `gate-f89b69ec6.log`, 139 lines, sha256 `17493c3b3a056988e593e479c2447f90a2c20c80a8492fff7cb2126809f9fd2b`.
- Gate on the code head of the fixes: passed on exactly `e3d5fed17` at 17:25 UTC in 2,808 s: every stage, both replays 0 of 13,414 mismatching, the native smoke stage and the unit replays, with no PARALLEL or RELEASE LOAD-SENSITIVE marker. Log `gate-e3d5fed17.log`, 113 lines, sha256 `ba504fc626ead59ab271e5cf48ed5fdd6739504e56b9be6550c619e1bd0c5fe4`.
- CI passed on `19f18f625575c3a120c8227ed41a11c3d6d6e6c0`, the first published head that contained this file: 43 checks passed, 8 release-only jobs skipped, none failed. CI on later heads follows their commits and is on the pull request, not here.

The startup-preferences class remains open. A third run cannot be clean until the traced client's observer
is in place.

## Driver incidents

- Host C's cells in run 2 started about 20 minutes late. An additional diagnostic cell at
  `c277a2084` had already started and was stopped; it is listed above as incomplete.
- Host C lacked the Chromium browser's system libraries. Its preflight stopped at the Chromium launch, before
  any cell. `chromium-all-rust` moved to host A, where a fresh preflight confirmed the pinned Chromium.
- B's structure stage runs a release `cargo test` of `garcon-server` in the same target directory after
  B's cells, which replaces the `garcon-server` binary. B's cells had verified the binary before running,
  and every later triage use rebuilt the release binaries and re-verified them against the recorded hashes.
- The Lightpanda cell's untracked e2e diagnostics JSON was lost during synchronization on host B.
  The cell's raw JUnit and test log were preserved.
- No cell was rerun for a pass, and no cell ran twice.
