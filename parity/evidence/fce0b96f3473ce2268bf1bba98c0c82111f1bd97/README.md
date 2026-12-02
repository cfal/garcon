# Baseline lift evidence at the pushed candidate

Tested revision: `fce0b96f3473ce2268bf1bba98c0c82111f1bd97` (`origin/rust-server`), with no
overlay or fixture change. Bun 1.4.3 throughout. This is the full baseline before the
repository restructure. It rehearses the final run, whose result is the lift verdict and
supersedes this one.

The left stack is original/original/original (controller, worker, CLI). Hybrid means
rust/original/original and all-Rust means rust/rust/rust. Cells 11 and 13 (hybrid browser
stacks) are not required.

Only this README is committed. The twelve first reports (55,153 lines, 16 MB) and the gate log
copy are in `fce0b96f3-first-reports.tar.gz` (sha256
`ade96f5ce1a9de12bc2abb912d5654611b1f88be20c82e9500e747be031dd7f5`), which the run's operator
keeps outside the repository. The archive also holds the census log and the operator notes. Raw
JSONL, JUnit, manifests and launch logs are kept with the run, outside the repository, and are
not committed.

## Hosts, binaries and gate

| Host | Machine | Cells | Binaries |
| --- | --- | --- | --- |
| Warm 8-core host | 8 vCPU, the gate machine | all-Rust server and restart cells, Chromium | `garcon-server` and `garcon-executor` copied from the gate's own build of this revision (byte-compared), `garcon-cli` built there |
| Cold 4-core host | 4 vCPU, 16 GB, freshly provisioned | hybrid server and restart cells, Lightpanda, structure checks | all three built there |

Builds are not bit-reproducible across hosts, so each host has its own hashes:

| Binary | Warm 8-core host | Cold 4-core host |
| --- | --- | --- |
| `garcon-server` | `61550ca4f96c88a13d69e1f1a9c349741ad108f62200fdb5e5f765a2cc60f9c8` | `94513324b1bbd79ba08d5f5e0ed28fc6ccb45d6a5f109bfaaaf57685f6793a98` |
| `garcon-executor` | `fe329eb455c7ac506ece7c6fb4452baaa92fa37805ae4fd48cab09ec5b827220` | `3f9f7a6d22ad807c27dfda31c648ee9c2f5568f14ecacf1588874151f9dcb1d0` |
| `garcon-cli` | `6c1b1b8ad53665bf69192267f6988d0713cbe149f87e008ccbd5aca868100b66` | `53dcf83575c8317057df7408fe94e74376827b0b95f0064048d0f699630983ba` |

Each cell checked these hashes before running. Both hosts produced identical suite manifests
(201 controller-dials, 202 worker-dials and 273 Local server suites; 4/4/9 restart suites).
Browsers: Chromium 156.0.8078.4 (pinned Playwright) and Lightpanda 0.3.5 (CI checksum).

Gate: `gate-fce0b96f3.remote.log` (130 lines, sha256
`48f886023ef65567dc7bac47e89676731e0001b8503dce28dd977a6434b5760d`). It is the complete log of
the remote gate job `manager-1424048-1796150273` on the gate machine. Release-mode workspace
tests exited 0 (line 88), the native replay matched 13,414/13,414 (line 108), native smoke
passed in 166 s (line 128) and the job ended `ALL OK` (line 130). Three local stages ran before
that job and are not in the file: the format check, the inventory test (49 passing) and the
workflow target check.

## Cells

Not Compared counts no-compared-launch files / original-only files / original-only titles.
Unstable Original and Stale Golden count files / titles. Original Matched is the strict goldens
the original side matched, out of those it compared, on that cell's lane.

| Cell | First report | Host | Lane | Exit | Files | Equal | Differing | Failed Both | Skipped Both | Partial | Not Compared | New Trace Regressions | Unstable Original | Stale Golden | Original Matched | Lines | sha256 |
| ---: | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: | --- | --- | --- | ---: | --- |
| 1 | `server-controller-dials-hybrid.md` | cold 4-core | controller-dials | 1 | 201 | 167 | 1 | 0 | 3 | 0 | 1 / 0 / 1 | 1 | 29 / 60 | 0 / 0 | 697/698 | 8,676 | `3b6cde7aa430bbfc5a5ee92188021b07d3e407290b385b7eb2d0fbfa200f3fc2` |
| 2 | `server-controller-dials-all-rust.md` | warm 8-core | controller-dials | 1 | 201 | 166 | 2 | 0 | 3 | 0 | 1 / 0 / 1 | 2 | 29 / 60 | 0 / 0 | 698/698 | 8,668 | `c8e06a82d8515a4ae3749bcd99f6f0ee1e29675b4b09bc45cb7df1d07b3fe20e` |
| 3 | `server-worker-dials-hybrid.md` | cold 4-core | worker-dials | 1 | 202 | 167 | 2 | 0 | 1 | 0 | 1 / 0 / 1 | 2 | 31 / 61 | 0 / 0 | 699/700 | 8,604 | `f471cc8b57b68d58a60503a2708e191c5e0fe29f02472db768335ac34a57a21c` |
| 4 | `server-worker-dials-all-rust.md` | warm 8-core | worker-dials | 1 | 202 | 167 | 2 | 0 | 1 | 0 | 1 / 0 / 1 | 2 | 31 / 61 | 0 / 0 | 700/700 | 8,594 | `f3f44d3aa269253baca33b9339514ef3f7dc998239ef1a1b921dbdcd971548fb` |
| 5 | `server-local-hybrid.md` | cold 4-core | local | 1 | 273 | 197 | 4 | 0 | 0 | 0 | 35 / 4 / 14 | 5 | 33 / 62 | 0 / 0 | 697/698 | 9,244 | `fce51ca7961167d056747fd73043bac63a65ced6deb27f20fce531c2ae86a0d3` |
| 6 | `server-local-all-rust.md` | warm 8-core | local | 1 | 273 | 198 | 3 | 0 | 0 | 0 | 35 / 4 / 14 | 4 | 33 / 62 | 0 / 0 | 697/698 | 9,216 | `41081017897c26d24cf589c67fd9cb3ad9dcaa53ccf99502fe4a0b878490c495` |
| 7 | `restart-crash-remote-hybrid.md` | cold 4-core | controller-dials | 0 | 4 | 2 | 0 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 5 | 0 / 0 | 13/13 | 464 | `cd92576bc58e0138f65927f59845f84f19f31d6d44b2e90f76745694e0668cf2` |
| 7 | | | worker-dials | | 4 | 2 | 0 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 4 | 0 / 0 | 14/14 | | |
| 8 | `restart-crash-remote-all-rust.md` | warm 8-core | controller-dials | 0 | 4 | 2 | 0 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 5 | 0 / 0 | 13/13 | 464 | `f0d16eba75c9d741ca1d38adadf2a9ecdad084794bb6c597d36892e3dc56146f` |
| 8 | | | worker-dials | | 4 | 2 | 0 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 4 | 0 / 0 | 14/14 | | |
| 9 | `restart-crash-local-hybrid.md` | cold 4-core | local | 0 | 9 | 5 | 0 | 0 | 0 | 0 | 1 / 0 / 3 | 0 | 3 / 3 | 0 / 0 | 18/18 | 358 | `a8b7698834fb1176f6b8712d349aa70c95a755879f530b31707fb947bf01c70d` |
| 10 | `restart-crash-local-all-rust.md` | warm 8-core | local | 0 | 9 | 6 | 0 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 3 / 3 | 0 / 0 | 18/18 | 357 | `b02e45db2794bab67254bdc208e23bbbd17395fa6634804c3eb15efc71bc15d9` |
| 12 | `lightpanda-e2e-all-rust.md` | cold 4-core | local | 0 | 76 | 76 | 0 | 0 | 0 | 0 | 0 / 0 / 0 | 0 | 0 / 0 | 0 / 0 | 0/0 | 162 | `c0de84736438c267dae86d9446da86091c22dbd2533d11428f46641c7a90841a` |
| 14 | `chromium-all-rust.md` | warm 8-core | local | 1 | 162 | 150 | 0 | 0 | 0 | 0 | 12 / 0 / 0 | 0 | 0 / 0 | 0 / 0 | 0/0 | 346 | `8f335ceead0a8a550382708043ba8e9714d22310379b9ed1f544d587b54ccb80` |

Every hash above equals the one the remote job printed when it wrote the report. After
running each cell, the driver checked the fetched report against that hash.

Structure checks at the candidate on the cold 4-core host: `workspace_structure` 17/17 (release,
`--test-threads=1`) and the parity unit-coverage test 14/14 (801 files, 7720 tests, 24 tables;
20 partial files covering 236 tests).

## Census

`traces evidence-census --commit fce0b96f3473ce2268bf1bba98c0c82111f1bd97 --lanes
local,controller-dials,worker-dials` over the twelve unchanged first reports exited 1:

| Lane | Strict goldens matched on the original | Stale | Unmatched |
| --- | --- | ---: | --- |
| local | 715/716 | 0 | `executor-cli` :: Local PTY and provider inherit the resolved controller discovery environment |
| controller-dials | 710/711 | 0 | `executor-bulk-reconnect` :: bulk mutation recovery preserves native turns and never reapplies a completed save (remote-controller-dials) |
| worker-dials | 713/714 | 0 | `executor-bulk-reconnect` :: bulk mutation recovery preserves native turns and never reapplies a completed save (remote-executor-dials) |

Original-side coverage is complete: on every lane matched plus unmatched equals the strict
total, and no golden is stale or missing. Each unmatched golden is an original-side difference
in the table below, fixed or declared after the pin.

## Differences

First evidence only: no cell was rerun for a pass. None of these is a Rust behavior
difference. Every classification was checked independently of its owner, except the CI smoke
row, which the tech lead accepted:

- The test-warden agreed with the classification and found nothing to fix in each of these
  fixes:
  - scenarios `8186b4e1a` (`delegated-start-progress` and `garcon-stop-agent`);
  - the bulk-loss declarations `2c23ae990`;
  - research `660b5d173`, citing the original's own miss (1 of 110 pinned runs) as the key
    evidence;
  - agent-acp `4148d4634`, confirming that `antigravity-scripted-ledger` "commits trailing
    output from the real agy prompt after the core Stop terminal" still covers the late-chunk
    path;
  - agent-pi `1135c0c6a`, confirming that `executor-scripted-permission-reconnect` still
    covers a refused redial;
  - the golden gaps `ef7cf933e` with `066a61f82`.
- The reviewer cleared the Claude and Antigravity probe readers (`9f7df1057`, `a89f40965`,
  `69f531a38`) and link's terminal-pressure commits (`118ac2ac0`, `3ff9a528c`), including
  their known-differences entry.

| Cell | Suite :: title | Side | Symptom | Classification | Owner | Fix |
| --- | --- | --- | --- | --- | --- | --- |
| 1, 3 | `executor-bulk-reconnect` :: bulk mutation recovery ... (both dial variants) | original | first `bulk.lastError.message` "Peer lost the bulk connection", golden "Executor connection lost" | Race in the original, declared: two detections of one bulk loss, first wins. Both values seen on both dial lanes, 4 to 1 per lane at the first loss, the alternate only on the 4-core host | foundation | `2c23ae990`, `99579d575`, `e85fcb4bd` |
| 2 | `garcon-stop-agent` :: cli delegated child can be stopped and resumed without a stop reply | Rust | child lifetime 4 of 5 frames | Fixture race | scenarios | `2b276dfcf`, `8186b4e1a` |
| 4 | `garcon-stop-agent` :: markup delegated child can be stopped and resumed without a stop reply | Rust | child lifetime 6 of 7 frames | Fixture race | scenarios | `2b276dfcf`, `8186b4e1a` |
| 2 | `shell-continuity` :: Shell output and side effects survive reconnect without replay (remote-controller-dials) | Rust | `executors-changed` 13 of 14 | Fixture race | agent-pi | `1135c0c6a` |
| 3 | `codex-scripted-provider-admission` :: preserves endpoint-bound Codex sessions ... (legacy) | hybrid | no `settings-changed` on socket 1 after the settings PUT | Fixture race on both stacks (reproduced under CPU pinning: Rust 3/110, original 1/110) | research | `660b5d173` |
| 4 | `scripted-steering-conformance` :: Antigravity ... keeps accepted guidance durable across best-effort stop | Rust | transcript 8 rows, golden 7 | Fixture race; the original loses the row on Local | agent-acp | `4148d4634` |
| 5 | `claude-scripted-ledger-input` :: [TLV5-L04.02-CLAUDE-SCRIPTED-01] commits the addressed steer ... | hybrid | probe reader JSON parse error (torn read), then a shorter `chat-activity-updated` order | Fixture torn read. Not a declared original-only failure, so ruling (2) correctly did not accept it | agent-claude | `9f7df1057` (Antigravity readers `a89f40965`, `69f531a38`) |
| 5, 6 | `executor-cli` :: Local PTY and provider inherit the resolved controller discovery environment | both | terminal output path is `$TMPDIR`, golden literal `/tmp/garcon-child-env-{{token1}}` | Golden gap: depends on TMPDIR | foundation | `d6e3cf47d` |
| 5, 6 | `executor-shutdown` :: shutdown does not wait for automatic title discovery | both | traced title with no Local golden | Golden gap: missing golden | foundation | `ef7cf933e` (orphan declarations `066a61f82`) |
| 5, 6 | `executor-terminal-pressure` :: a writable terminal link drains a burst but a stopped reader still detaches | original (cell 5: both, controller-dials) | no `terminal-backpressure` detach | Fixture assumption plus a recorded known difference: the original queues PTY output without bound behind a stalled link | link | `118ac2ac0`, `3ff9a528c` |
| CI smoke, PR run 46731157524 | `delegated-start-progress` :: stops compaction promptly and reports interruption for the accepted child | original | parent tail ends before the result-delivery turn | Capture-end race in the fixture | scenarios | `145302f71`, `8186b4e1a`, `2ad8761d1` |

The first captures of that delegated-start title in this run show the golden shape in 10 of
12 (two sides × three lanes × two hosts). The exceptions are the controller-dials original and
hybrid captures on the 4-core host.

## Rulings applied

1. Browser-only early-run set: Chromium exited 1 only because of the 12 files with no server
   role launched on either side. This is the same set as at `669db7685`, and the audit accepted
   it.
2. Native assertion-rejected captures: the audit accepted them only for declared
   original-only failures whose other titles passed, with paired launch and trace digests.
   Accepted samples:
   - `self-handoff` (migrates legacy fork counters from a version 7 workspace): every server
     cell on its lane.
   - `agent-settings-migration` (the Amp settings refresh titles): cells 5 and 6.
   - `chat-activity-recovery` (its declared restart titles): every restart cell and lane.

   The rejected Claude probe sample in cell 5 is not a declared failure. The audit refused it,
   and it is counted as a difference.
3. Startup refusal without raw: `carryover-bootstrap-migration` on Local, in each of cells 5
   and 6. The suite has five titles, one of them parameterized and run twice, giving six
   occurrences over six launches. The audit verified one refusal and exit before readiness per
   launch, no served-content assertions, no extra trace errors and full matching original
   receipts.

Every cell's audit validated `TRACE NOT COMPARED` against the candidate's 16 declarations and
17 occurrences.

Standing gap, not applicable to the native stack: 13 TypeScript-only fixture self-tests report
`Native: none` on Local, the same set as at `669db7685`. They are `codex-fixture`,
`fake-chat-completions-model`, `fake-claude-model`, `garcon-schedule-pipeline`, `git-fixture`,
`live-claude-protocol-probe`, `live-codex-credential-proxy`, `live-codex-protocol-probe`,
`opencode-supervisor`, `persisted-chat-support`, `pi-model-discovery`, `reload-helper` and
`server-suite-inventory`. They test fixtures, not either server.

`long_transcript_render_responsiveness_matches_bun` (garcon-chats) asserts output equality
with Bun on 30,000 rows and only prints its event-loop gap. The name overstates what it
guards; renaming is left to the cleanup pass.

## Driver incident

Both local drivers were started as session background tasks and were killed at that limit
(about 21:53 and 21:54 UTC). Their remote jobs are detached and finished their first cells
intact: cell 2 at 21:37, cell 1 at 22:14. The drivers were relaunched fully detached at
22:42. The remote script then took its recovery path and archived each existing first report
without rerunning it, and each recovered report hashes to the value its job printed at
completion. The warm host lost about 65 minutes and the cold host about 28. No cell ran twice.
