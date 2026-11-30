# Discovery follow-ups at 9a06b80203f2ea925b6426689d45c8fa9dd8c8ab

Separate observations from the [first discovery reports](../fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40/README.md). Bun 1.4.3; original versus all-Rust on the same build machine.
Each row is the named baseline test in a full rerun of its file on both stacks. The reconnect file selects controller-dials internally. The Chromium file runs with `/tmp`.

| File | Runner lane | Target test | First original/Rust | Retest original | Retest Rust | Change |
| --- | --- | --- | --- | --- | --- | --- |
| `tests/server/chat-activity-recovery.test.ts` | local | restart activity recovery accepts deeply nested valid transcript JSON | pass/fail | pass | pass | 3086610d8 |
| `tests/server/chat-activity-recovery.test.ts` | controller-dials | restart activity recovery accepts deeply nested valid transcript JSON | pass/fail | pass | pass | 3086610d8 |
| `tests/server/chat-activity-recovery.test.ts` | worker-dials | restart activity recovery accepts deeply nested valid transcript JSON | pass/fail | pass | pass | 3086610d8 |
| `tests/e2e/executor-reconnect-indicator.test.ts` | local | a short executor blip keeps the running turn visible as reconnecting and completes it | pass/fail | pass | pass | 77c90baec |
| `tests/server/codex-fork-at-message.test.ts` | local | preserves resumable Code Mode prefixes across forks and reforks | fail/fail | pass | pass | b0933ab7c |
| `tests/server/codex-fork-at-message.test.ts` | controller-dials | preserves resumable Code Mode prefixes across forks and reforks | fail/fail | pass | pass | b0933ab7c |
| `tests/server/codex-fork-at-message.test.ts` | worker-dials | preserves resumable Code Mode prefixes across forks and reforks | fail/fail | pass | pass | b0933ab7c |
| `tests/chromium/file-editor-polish.test.ts` | local | keeps search, settings, and Vim usable without randomUUID on desktop and mobile | fail/fail | pass | pass | CI short TMPDIR |

### local: tests/server/chat-activity-recovery.test.ts

JUnit: `raw/discovery-followups/local/tests/server/chat-activity-recovery.test.ts/{original,rust}.xml`. Launches: original `controller:original`, Rust `controller:rust`.

Comparable tests passed in both: 3; skipped in both: 0.
- Original-only: a delayed launch rejection cannot restore status after completed-run queue acceptance; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: optional worker contention at restart leaves transcript reads and execution available; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: held replacement recovery cannot block terminal settlement or successor admission; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Assertion (rust): a delayed launch rejection cannot restore status after completed-run queue acceptance: Error: Timed out waiting for 1796022435057002 terminal turn 0ac3d357-f6d7-4a65-9409-9bdb8bd79251. | [ | { | "index": 0,
- Assertion (rust): optional worker contention at restart leaves transcript reads and execution available: Error: Timed out waiting for worker failure | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-worker-contention-1796022455396.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-5quI8o",
- Assertion (rust): held replacement recovery cannot block terminal settlement or successor admission: Error: Timed out waiting for held replacement recovery | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-replacement-held-1796022465672.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-j4dZlz",

### controller-dials: tests/server/chat-activity-recovery.test.ts

JUnit: `raw/discovery-followups/controller-dials/tests/server/chat-activity-recovery.test.ts/{original,rust}.xml`. Launches: original `controller:original, worker:original`, Rust `controller:rust, worker:rust`.

Comparable tests passed in both: 3; skipped in both: 0.
- Original-only: a delayed launch rejection cannot restore status after completed-run queue acceptance; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: optional worker contention at restart leaves transcript reads and execution available; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: held replacement recovery cannot block terminal settlement or successor admission; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Assertion (rust): a delayed launch rejection cannot restore status after completed-run queue acceptance: Error: Timed out waiting for 1796022488425002 terminal turn ef328ee8-0dcc-4be5-9525-13dc1e1304e0. | [ | { | "index": 0,
- Assertion (rust): optional worker contention at restart leaves transcript reads and execution available: Error: Timed out waiting for worker failure | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-worker-contention-1796022519019.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-0Dazrd",
- Assertion (rust): held replacement recovery cannot block terminal settlement or successor admission: Error: Timed out waiting for held replacement recovery | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-replacement-held-1796022534475.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-iIJt6g",

### worker-dials: tests/server/chat-activity-recovery.test.ts

JUnit: `raw/discovery-followups/worker-dials/tests/server/chat-activity-recovery.test.ts/{original,rust}.xml`. Launches: original `controller:original, worker:original`, Rust `controller:rust, worker:rust`.

Comparable tests passed in both: 3; skipped in both: 0.
- Original-only: a delayed launch rejection cannot restore status after completed-run queue acceptance; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: optional worker contention at restart leaves transcript reads and execution available; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Original-only: held replacement recovery cannot block terminal settlement or successor admission; Rust fail. Native: `rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`.
- Assertion (rust): a delayed launch rejection cannot restore status after completed-run queue acceptance: Error: Timed out waiting for 1796022544433002 terminal turn 4c92705f-6bbd-4e88-a8e8-d2072a2f097a. | [ | { | "index": 0,
- Assertion (rust): optional worker contention at restart leaves transcript reads and execution available: Error: Timed out waiting for worker failure | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-worker-contention-1796022565129.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-kEXrel",
- Assertion (rust): held replacement recovery cannot block terminal settlement or successor admission: Error: Timed out waiting for held replacement recovery | Integration diagnostics: /work/scratch/harness/repo/integration-tests/artifacts/server/activity-replacement-held-1796022575895.json | Directories: { | "root": "/home/build/tmp/harness-followups.gBb5ODRA/garcon-integration-kOITZb",

### local: tests/e2e/executor-reconnect-indicator.test.ts

JUnit: `raw/discovery-followups/local/tests/e2e/executor-reconnect-indicator.test.ts/{original,rust}.xml`. Launches: original `controller:original, worker:original`, Rust `controller:rust, worker:rust`.

Comparable tests passed in both: 1; skipped in both: 0.

### local: tests/server/codex-fork-at-message.test.ts

JUnit: `raw/discovery-followups/local/tests/server/codex-fork-at-message.test.ts/{original,rust}.xml`. Launches: original `controller:original`, Rust `controller:rust`.

Comparable tests passed in both: 1; skipped in both: 0.

### controller-dials: tests/server/codex-fork-at-message.test.ts

JUnit: `raw/discovery-followups/controller-dials/tests/server/codex-fork-at-message.test.ts/{original,rust}.xml`. Launches: original `controller:original, worker:original`, Rust `controller:rust, worker:rust`.

Comparable tests passed in both: 1; skipped in both: 0.

### worker-dials: tests/server/codex-fork-at-message.test.ts

JUnit: `raw/discovery-followups/worker-dials/tests/server/codex-fork-at-message.test.ts/{original,rust}.xml`. Launches: original `controller:original, worker:original`, Rust `controller:rust, worker:rust`.

Comparable tests passed in both: 1; skipped in both: 0.

### local: tests/chromium/file-editor-polish.test.ts

JUnit: `raw/discovery-followups/local/tests/chromium/file-editor-polish.test.ts/{original,rust}.xml`. Launches: original `controller:original`, Rust `controller:rust`.

Comparable tests passed in both: 9; skipped in both: 0.
