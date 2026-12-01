# Shell and ticket projection 4

Source `16530b7b4` merges integration `01c4a3998`, including the producer-notification event-loop turn. Bun 1.4.3 recorded three originals per lane-file for all eight missing captures. The native comparisons used the optimized controller, executor, and CLI built from the same source.

| Suite | Lane-files re-recorded | Stamp-4 titles regenerated | Native matches | Stale goldens |
| --- | ---: | ---: | ---: | ---: |
| `garcon-tickets` | 1 | 7 | 49/49 | 0 |
| `ticket-source-navigation` | 1 | 1 | 7/7 | 0 |
| `shell-authoring` | 3 | 9 | 9/9 | 0 |
| `shell-project-path` | 3 | 3 | 3/3 | 0 |

Each ticket suite ran once on Local against its regenerated golden and three times per dial lane against the existing stamp-4 goldens. All twelve registered ticket title/lane pairs matched in all three samples (36/36). The `working` activity values now match Bun instead of becoming `null`. No dial-lane ticket expectation changed. The Shell authoring agent-command title remains declared unstable in all three lanes; its assertions passed, but it is not included in the trace counts.

All 71 native test assertions passed. Eleven comparisons had accepted interleavings under [ADR-033](../../../DECISIONS.md#adr-033-match-contract-order-not-scheduler-order). No payload, gated order, or stateless frame count differed.

The 24 original and 20 native JSONL/JUnit pairs are retained under `/home/ubuntu/tmp/scenarios/raw` with the source tag `16530b7b4`. The archive `stamp4-16530b7b4.tar.gz` preserves the recorder's original sample names for offline projection.
