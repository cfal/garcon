# Remote restart/crash all-Rust, cell 8

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3. Right stack: release Rust controller, worker and CLI.

[First report](restart-crash-remote-all-rust.md). Four files on each lane. Controller-dials has one differing, two unstable-original (five titles), and one stale-golden file. Worker-dials has one differing, one unstable-original (four titles), and two stale-golden files. No assertion divergence outside the original-only declarations, failed-both, skipped-both, missing paired launch, partial stack, or open trace regression.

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

All six are declared original-only Bun-preload fault tests, not failed golden reproductions. The pinned comparator filters their traces only on Rust; capture enabled for the whole suite also traces the original-only cases.

## Native-side classification

Unchanged from [cell 7](restart-crash-remote-hybrid-notes.md): original-only fault injection in `chat-activity-recovery`; declared original instability in `delegated-start-progress` and `repeated-agent-handoff`; seven stale `persistence-lifecycle` goldens per lane and one stale `delegated-start-progress` golden on worker-dials. No new product difference.
