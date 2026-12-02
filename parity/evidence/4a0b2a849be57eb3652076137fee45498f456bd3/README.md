# Pinned lift evidence

Tested revision: `4a0b2a849be57eb3652076137fee45498f456bd3`. All cells ran serially on Bun 1.4.3.
The left stack is original/original/original. Hybrid means
rust/original/original; all-Rust means rust/rust/rust, in controller,
worker, CLI order. Cell 11 (hybrid Lightpanda) and cell 13 (hybrid Chromium)
were not required and were not run. Browser versions: Lightpanda 0.3.5
and Chromium 156.0.8078.4.

| Cell | First Report | Lane | Files | Equal | Differing | Failed Both | Skipped Both | Partial Stack | Not Compared | Trace Regression | Unstable Original |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | [server-controller-dials-hybrid](server-controller-dials-hybrid.md) | controller-dials | 167 | 162 | 4 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 0 / 0 |
| 2 | [server-controller-dials-all-rust](server-controller-dials-all-rust.md) | controller-dials | 167 | 162 | 4 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 0 / 0 |
| 3 | [server-worker-dials-hybrid](server-worker-dials-hybrid.md) | worker-dials | 167 | 161 | 5 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 0 / 0 |
| 4 | [server-worker-dials-all-rust](server-worker-dials-all-rust.md) | worker-dials | 167 | 163 | 3 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 0 / 0 |
| 5 | [server-local-hybrid](server-local-hybrid.md) | local | 268 | 222 | 4 | 0 | 0 | 0 | 36 / 4 / 13 | 0 | 2 / 5 |
| 6 | [server-local-all-rust](server-local-all-rust.md) | local | 268 | 222 | 4 | 0 | 0 | 0 | 36 / 4 / 13 | 0 | 2 / 5 |
| 7 | [restart-crash-remote-hybrid](restart-crash-remote-hybrid.md) | controller-dials | 4 | 3 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 0 / 1 |
| 7 | [restart-crash-remote-hybrid](restart-crash-remote-hybrid.md) | worker-dials | 4 | 3 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 0 / 1 |
| 8 | [restart-crash-remote-all-rust](restart-crash-remote-all-rust.md) | controller-dials | 4 | 3 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 0 / 1 |
| 8 | [restart-crash-remote-all-rust](restart-crash-remote-all-rust.md) | worker-dials | 4 | 3 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 0 / 1 |
| 9 | [restart-crash-local-hybrid](restart-crash-local-hybrid.md) | local | 9 | 7 | 1 | 0 | 0 | 0 | 1 / 0 / 3 | 0 | 0 / 1 |
| 10 | [restart-crash-local-all-rust](restart-crash-local-all-rust.md) | local | 9 | 8 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 0 / 1 |
| 12 | [lightpanda-e2e-all-rust](lightpanda-e2e-all-rust.md) | local | 76 | 76 | 0 | 0 | 0 | 0 | 0 / 0 / 0 | 0 | 0 / 0 |
| 14 | [chromium-all-rust](chromium-all-rust.md) | local | 161 | 149 | 0 | 0 | 0 | 0 | 12 / 0 / 0 | 0 | 0 / 0 |

These are the original report classifications, not a claim that all files
have parity. Not Compared lists no-paired-launch files / original-only files /
original-only titles. Unstable Original lists files classified unstable /
unstable titles, including titles in differing files. Both file-level and
title-level counts remain in each report.
The first reports preserve the original results with machine-specific path prefixes
redacted. Raw JUnit and diagnostics are not committed. Targeted repeats and
their results are indexed separately in [flakes.md](flakes.md).
The first Lightpanda invocation stopped at phase-name validation before
running any suite. The launcher was corrected and resumed on the same pin.

## Differences by cell

### Cell 1: controller-dials

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > compacts a large native-to-Direct handoff: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/queue-lifecycle.test.ts` > queue lifecycle > treats a second unique Stop after interruption as already idle: hybrid fixture marker race.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.

### Cell 2: controller-dials

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/garcon-cli.test.ts` > garcon-cli > authenticates through the runtime capability when normal auth is enabled: original-to-golden drift.
- `integration-tests/tests/server/garcon-cli.test.ts` > garcon-cli > looks up the exact current native session through the authenticated server: original-to-golden drift.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.

### Cell 3: worker-dials

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/codex-native-path-preservation.test.ts` > Codex native transcript path preservation > keeps a new cross-agent fork attached to the same transcript across restarts: hybrid restart ECONNRESET, unreproduced in 10/10 targeted repeats.
- `integration-tests/tests/server/codex-scripted-questions.test.ts` > scripted Codex synchronous questions > returns notes through the original tool request, including manual bypass: hybrid restart ECONNRESET, unreproduced in 10/10 targeted repeats.
- `integration-tests/tests/server/codex-scripted-questions.test.ts` > scripted Codex synchronous questions > returns skip through the original tool request, including manual bypass: hybrid restart ECONNRESET, unreproduced in 10/10 targeted repeats.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.

### Cell 4: worker-dials

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > defers compaction through promptless switches, switching back, and restart until Send: original-to-golden drift.
- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.

### Cell 5: local

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.03-SERVER-01] builds, searches, restarts idempotently, and prunes: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.03-SERVER-02] rejects matches from the replaced view while old index rows still exist: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.05-SERVER-01] a current view with no searchable rows is pending, failed, and indexed only at its own acknowledgement: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.06-SERVER-01] startup prunes only absent registry chats without rewriting live frontiers: both stacks drifted from the golden.

### Cell 6: local

- `integration-tests/tests/server/carryover-compaction.test.ts` > agent switch compaction > reports missing compaction configuration on Send without reverting a promptless selection: Rust carryover ordering or activity regression.
- `integration-tests/tests/server/scheduled-prompt-chat-id.test.ts` > scheduled prompt runtime variables > shares chat ID and dates between the prompt and custom title without exposing the task name: both stacks drifted from the golden.
- `integration-tests/tests/server/self-handoff.test.ts` > self handoff > shares collision-based names with forks, reuses gaps, and migrates legacy counters: intentional ADR-014 startup refusal.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.03-SERVER-01] builds, searches, restarts idempotently, and prunes: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.03-SERVER-02] rejects matches from the replaced view while old index rows still exist: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.05-SERVER-01] a current view with no searchable rows is pending, failed, and indexed only at its own acknowledgement: both stacks drifted from the golden.
- `integration-tests/tests/server/transcript-search-v9-availability.test.ts` > transcript search v9 availability > [TLV5-SEARCH.06-SERVER-01] startup prunes only absent registry chats without rewriting live frontiers: both stacks drifted from the golden.

### Cell 7: controller-dials

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.

### Cell 7: worker-dials

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.
- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > preserves Direct native history through handoffs, restart, and a point fork: original-to-golden drift.

### Cell 8: controller-dials

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.

### Cell 8: worker-dials

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.

### Cell 9: local

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.

### Cell 10: local

- `integration-tests/tests/server/repeated-agent-handoff.test.ts` > repeated agent handoff lifecycle > [TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session: both stacks drifted from the golden.

## Known findings

- **Chromium coverage:** 149 files passed with a paired controller launch;
  12 passed without one and are not stack comparisons. Those are the two
  canvas suites, file draft storage, native launcher focus, service worker
  cache, and the seven theme suites. No Chromium file differed.
- **ADR-014, self-handoff:** the original migrates a seeded v7 workspace.
  Rust refuses startup and directs the operator to 0.4.2. Current-format
  naming, duplicate replay, nested names, and gap reuse run on both sides
  before the restart. The first pass/fail stays in the comparison.
- **Second unique Stop, hybrid controller-dials:** both API reply assertions
  passed, but the next read of the fake Claude interrupt marker returned
  ENOENT. This is a fixture race with a separate ingress-order question.
  The first result is not replaced by the later single-title repeats.
- **Carryover compaction:** in the hybrid controller-dials cell, both JUnit
  cases passed but the native-to-Direct handoff first diverged at broadcast
  order index 52 (expected processing update, received chat messages).
  Missing compaction configuration first diverged at activity index 42
  (expected error, received working). The latter also appears in the
  all-Rust cell. The ordering changes are after this pin
  (`8f1d254df`, `f4cd2ee52`); confirmation is a separate follow-up.
- **Scheduled prompt golden:** the title that shares chat ID and dates
  passes on both stacks but both traces differ from the golden after
  10:00 UTC. The fixture controller is in Pacific/Kiritimati, which has
  already advanced to the next day. The pinned recorder normalized only
  UTC and its own process-local date. Recorder fix `b0dfb1fbc` is not
  applied to any first report.
- **Transcript search golden, both Local server cells:** both stacks passed
  the test assertions. The pinned golden omitted three captured titles and
  expected one fewer replacement-socket status in the startup/prune title.
  The observations are original-to-golden drift, not a Rust-only failure.
- **Repeated handoff golden, restart/crash:** both stacks captured
  the binding-boundary title that the pin's golden did not have. The hybrid
  worker-dials original also captured an extra `executors-changed` frame in
  the Direct history title. None of these trace differences is a failed
  native assertion.
- **CLI golden, unstable original pending a barrier:** “authenticates
  through the runtime capability when normal auth is enabled” and “looks
  up the exact current native session through the authenticated server”
  both pass JUnit on both sides. The original controller-dials capture
  contained a socket-2 `executors-changed` frame absent from the golden;
  the all-Rust capture matched the golden. This is original-to-golden
  drift, not a failed Rust assertion.
- **Codex restart resets, hybrid worker-dials:** the native path
  preservation fork/restart title and the scripted questions `notes` and
  `skip` manual-bypass titles pass on the original and fail with
  `ECONNRESET` on the hybrid stack. All three reset after the old
  controller shuts down, inside replacement-controller startup; the error
  occurs before the backend gets a controller handle, during fixture login
  (`POST /api/v1/auth/login`). First logs do not show the replacement
  process's output or exit status. The first observations remain in the
  checkpoint. Ten single-title repeats per case on the same pin and stack
  all passed; all 70 controller processes completed fixture login and
  exited 0. `flakes.md` links the reruns; raw JUnit and the controller streams
  and exit records are not committed.
