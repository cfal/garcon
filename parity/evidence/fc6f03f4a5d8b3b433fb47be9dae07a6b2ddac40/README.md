# Discovery baseline

The first reports below preserve the results of the Bun 1.4.3 run at
`fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40`. Left is the original stack;
right is the all-Rust stack. This run found differences. It is not the lift
gate: its runner required launch evidence for unused roles and reported many
controller-only files as partial. Machine-specific path prefixes are redacted;
the baseline counts have not been reclassified.

| Phase | Comparisons | Equal | Differing | Failed in both | Partial stack | No compared launch | Original-only files |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Restart and crash, Local](restart-crash-local.md) | 9 | 0 | 1 | 0 | 8 | 0 | 0 |
| [Restart and crash, both dial lanes](restart-crash-remote.md) | 8 | 0 | 2 | 0 | 6 | 0 | 0 |
| [Lightpanda](lightpanda-e2e.md) | 76 | 0 | 1 | 0 | 75 | 0 | 0 |
| [Chromium](chromium.md) | 161 | 0 | 0 | 1 | 148 | 12 | 0 |
| [Server, Local](server-local.md) | 257 | 7 | 2 | 1 | 207 | 36 | 4 |
| [Server, controller-dials](server-controller-dials.md) | 156 | 15 | 2 | 1 | 137 | 1 | 0 |
| [Server, worker-dials](server-worker-dials.md) | 156 | 15 | 2 | 1 | 137 | 1 | 0 |
| **Total** | **823** | **37** | **10** | **4** | **718** | **50** | **4** |

The reports list 22 original-only test occurrences and their native
counterparts separately. The Local server phase compared all 48 recorded
broadcast tests on both stacks without a trace divergence.

| File | Lane | Original | Rust | Cause |
| --- | --- | --- | --- | --- |
| `chat-activity-recovery` | Local | pass | fail | Rust degraded valid transcript JSON with 1,100 levels. Fixed in `3086610d8`. |
| `chat-activity-recovery` | controller-dials | pass | fail | Same nested JSON limit. Fixed in `3086610d8`. |
| `chat-activity-recovery` | worker-dials | pass | fail | Same nested JSON limit. Fixed in `3086610d8`. |
| `executor-reconnect-indicator` | controller-dials fixture in Lightpanda | pass | fail | Transient shorter on Rust: the same ordered frames showed reconnecting for 11 ms versus 37 ms. Rust had resumed by a 30 ms render probe. Test made deterministic in `77c90baec`. |
| `self-handoff` | Local | pass | fail | [ADR-014](../../../docs/rust/DECISIONS.md#adr-014-only-current-version-workspaces): Rust refused the seeded v7 workspace and directed the user to 0.4.2. |
| `self-handoff` | controller-dials | pass | fail | Same ADR-014 refusal. |
| `self-handoff` | worker-dials | pass | fail | Same ADR-014 refusal. |
| `shell-review-regressions` | Local | pass | fail | Rust accepted a lone-surrogate Shell command; the original rejected it with 422 `INVALID_SETTINGS`. |
| `shell-review-regressions` | controller-dials | pass | fail | Same Shell validation difference. |
| `shell-review-regressions` | worker-dials | pass | fail | Same Shell validation difference. |
| `codex-fork-at-message` | Local | fail | fail | The runner did not put the pinned Codex CLI on PATH. Fixed in `b0933ab7c`. |
| `codex-fork-at-message` | controller-dials | fail | fail | Same runner PATH omission. |
| `codex-fork-at-message` | worker-dials | fail | fail | Same runner PATH omission. |
| `file-editor-polish` | Local Chromium | fail | fail | The long build-machine `TMPDIR` made the full title too wide at 3200 px. The test passed in [CI run 46331979819](https://github.com/cfal/garcon/actions/runs/46331979819/job/141563672391) and on both discovery stacks with `/tmp`; no font, viewport, SPA, or test change was needed. |

The `self-handoff` assertions for current-format fork and handoff naming,
duplicate replay, nested names, and gap reuse ran on both stacks before the
v7 restart. The Shell assertion stopped at the unexpected accepted command;
it did not establish whether a chat row or command effect followed.

Raw per-stack JUnit and diagnostics are not committed. The dial-lane launch
snapshots covered 310 of 312 stack runs per lane, with the paired roles for all
156 file comparisons still in each report. Follow-up observations belong to the revision actually
tested and do not replace any first outcome above.

[Targeted follow-ups at `9a06b8020`](https://github.com/cfal/garcon/blob/b9ea70abaa8c01681516c82483f000c102835d38/rust/parity/evidence/9a06b80203f2ea925b6426689d45c8fa9dd8c8ab/discovery-followups.md)
recheck the nested JSON fix, deterministic reconnect test, runner PATH fix,
and Chromium environment on both stacks.
