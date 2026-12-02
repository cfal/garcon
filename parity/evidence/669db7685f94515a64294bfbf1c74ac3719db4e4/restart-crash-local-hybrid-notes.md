# Local restart/crash hybrid, cell 9

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right selection: release Rust controller (embedded Local runtime), original worker and CLI.

[First report](restart-crash-local-hybrid.md). Nine files: four equal, one differing, one unstable-original, two stale, and one without a paired launch. No failed-both, skipped-both, partial stack or open trace regression.

## Original-side census

Local: 12 compared titles, nine reproduced strict goldens, three original-only captures without a golden. Nine stale strict titles. No recorded golden failed to reproduce. Every row below is a left-side `TRACE DIFFERS` at `$` on Local ("expected absent, got a capture").

| Suite | Title |
| --- | --- |
| chat-activity-recovery | a delayed launch rejection cannot restore status after completed-run queue acceptance |
| chat-activity-recovery | held replacement recovery cannot block terminal settlement or successor admission |
| chat-activity-recovery | optional worker contention at restart leaves transcript reads and execution available |

As in cell 7, these three are declared original-only Bun-preload faults. The pinned comparator filters them from the native side only. The original assertions all pass.

## Native-side classification

**Original-only and unpaired**: The three Bun-preload faults account for `chat-activity-recovery`'s only diagnostics. `execution-worker-process` has no paired launch of a changed component in hybrid; the worker is unchanged by design and the native counterpart is `rust/garcon-server/tests/remote_client/worker_process.rs`.

**Unstable original**: One title each in `delegated-start-progress` (capture-end activity), `persistence-lifecycle` (complete vs null activity on reconnect), and `repeated-agent-handoff` (search-status cadence). The persistence file is counted as stale because it also contains uncomparable goldens.

**Stale**: Three `delegated-start-progress` and six `persistence-lifecycle` titles. No new assertion or trace difference for compared native titles.
