# Local restart/crash all-Rust, cell 10

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, worker and CLI.

[First report](restart-crash-local-all-rust.md). Nine files: five equal, one differing, one unstable-original, and two stale. No failed-both, skipped-both, partial stack, unpaired launch or open trace regression. `execution-worker-process` is paired and equal with the Rust worker selected.

## Original-side census

Local: 12 comparator cases, nine reproduced strict goldens, three original-only captures without a golden. Nine stale strict titles; no recorded golden failed to reproduce. Every row below is a left-side `TRACE DIFFERS` at `$` on Local ("expected absent, got a capture").

| Suite | Title |
| --- | --- |
| chat-activity-recovery | a delayed launch rejection cannot restore status after completed-run queue acceptance |
| chat-activity-recovery | held replacement recovery cannot block terminal settlement or successor admission |
| chat-activity-recovery | optional worker contention at restart leaves transcript reads and execution available |

These are the same declared original-only Bun-preload faults as in [cell 9](restart-crash-local-hybrid-notes.md). The assertions pass on Bun, and the pinned comparer suppresses the traces only on Rust.

## Native-side classification

The same declared instability and stale goldens as in cell 9: one unstable title each in `delegated-start-progress`, `persistence-lifecycle`, and `repeated-agent-handoff`; three stale titles in `delegated-start-progress` and six in `persistence-lifecycle`. No new assertion or trace difference for compared native titles.
