# Garcon ticket commands receive order

On production base `0f78f6224`, all 21 lane/title pairs agreed in three original captures each after the relationship-notice reload waited for both idle activity publications. Release-native assertions passed 7/7 on each lane.

- Local: all seven contract traces match. In five titles, acknowledgment activity and the asynchronous notice-only batches move relative to the finish receipt. Section 6.2 C1 does not gate those notices against a turn terminal; provider and terminal rows still precede the finish receipt, ordinals are contiguous, and activity values and their same-type order are unchanged.
- Both dial directions: five titles on each lane replace one or more acknowledgment/terminal `working`, `complete`, `complete` activity sequences with `null`, `null`, `null`. Those are open payload differences on the same-type track (Section 6.1). They reproduce the pattern in [ticket-source-navigation](ticket-source-navigation.md); no ticket payloads, invalidations, or transcript rows are missing.
- The two other remote titles match receive order and payloads. In remote parse feedback, the notice-only position change is independent of the open activity payload difference.
