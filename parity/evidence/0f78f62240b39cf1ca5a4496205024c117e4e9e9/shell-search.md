# Shell search receive order

The Local inventory runs all three fixture modes. Assertions passed in all three Bun 1.4.3 rounds and the optimized native round from `0f78f6224`. None of the titles has a stable original receive order.

| Fixture mode | Original orders in three samples | Release native comparison |
|---|---:|---|
| In-process | 2 (runs 1 vs 2/3) | Accepted A3 cadence: seven rebuilding/ready pairs on native versus four in each original sample. Each stack performed the same initial resync. The extra pairs reflect the indexer reaching idle between rows, not a change to the indexed result. |
| Controller dials | 3 | Native agrees with original sample 1 on frame inventory and gated tracks. Search notices move relative to chat rows and reload, not relative to each other. |
| Worker dials | 3 | Native agrees with original sample 2 on frame inventory and gated tracks. Search notices move relative to chat rows and reload, not relative to each other. |

The command-not-found content and reload reply include a different generated command directory in each original sample as well as native. The same command, diagnostic and search assertions pass. The remote receive-order differences are independent interleaving under Section 3.2.

Foundation confirmed the same search publication rule in Bun (`transcript-search-service.ts:769-865,895-909`) and Rust (`status.rs:213-300,329-434`). Both coalesce dirty work per chat, deliver phase edges immediately, and coalesce progress within a phase for 250 ms. The extra Local pulses are ordinary queued work (`queuedJobs: 1`, `resync: null`), not extra resyncs or native-only status payloads. This is accepted under [A3](../../known-differences.md#accepted-interleaving); no open regression remains.
