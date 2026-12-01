# Remote restart/crash hybrid, cell 7

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, original worker and CLI.

[First report](restart-crash-remote-hybrid.md). Four files on each lane. Controller-dials has one differing, two unstable-original (five titles), and one stale-golden file. Worker-dials has one differing, one unstable-original (four titles), and two stale-golden files. No assertion divergences outside the original-only declarations, failed-both, skipped-both, missing paired launch, partial stack, or open trace regression.

## Original-side census

Each lane ran nine comparisons: six strict goldens reproduced, three captures without a golden. Controller-dials has seven stale strict titles; worker-dials has eight. No recorded golden failed to reproduce. Every row below is a left-side `TRACE DIFFERS` at `$` ("expected absent, got a capture").

| Lane | Suite | Title |
| --- | --- | --- |
| controller-dials | chat-activity-recovery | a delayed launch rejection cannot restore status after completed-run queue acceptance |
| controller-dials | chat-activity-recovery | held replacement recovery cannot block terminal settlement or successor admission |
| controller-dials | chat-activity-recovery | optional worker contention at restart leaves transcript reads and execution available |
| worker-dials | chat-activity-recovery | a delayed launch rejection cannot restore status after completed-run queue acceptance |
| worker-dials | chat-activity-recovery | held replacement recovery cannot block terminal settlement or successor admission |
| worker-dials | chat-activity-recovery | optional worker contention at restart leaves transcript reads and execution available |

All six are declared original-only Bun-preload fault tests, not goldens an original failed to reproduce. The pinned comparator filters original-only titles from the Rust trace only, so enabling capture for the whole suite reports the original traces as unexpected. The three original assertions pass on each lane.

## Native-side classification

**Original-only fault injection**: In `chat-activity-recovery`, the Bun preloads inject a delayed launch rejection, a held replacement recovery and reader contention. Native has a separately wired test for those faults (`rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs`). No new product difference.

**Unstable original**: `delegated-start-progress` has three declared capture-end/settings-publication titles on each lane. `repeated-agent-handoff` has one search-status cadence title on both lanes and one replacement-socket executor snapshot title on controller-dials. Exact titles and sample splits are in the first report.

**Stale**: Seven `persistence-lifecycle` goldens on each lane and one `delegated-start-progress` golden on worker-dials. They were not compared.
