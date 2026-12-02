# Ticket source navigation receive order

On production base `0f78f6224`, all three Bun captures per lane were stable and the optimized native run passed the navigation assertions on all three lanes. The ticket invalidation and the retained outcome's identity and content match.

- Local: the outcome notice and its activity publication reach the socket before the finish receipt on native and after it on Bun. This is an asynchronous notice without a turn ID, not a provider or run-ended row (Section 6.2 C1). The contract tracks and payloads match.
- Both remote lanes: the first chat's socket-1 activity values at indices 21, 23 and 25 are `working`, `complete`, `complete` on Bun and `null` on native. This is an open status payload difference on the same-type activity track, not acceptable notice interleaving.
- On both remote lanes, the outcome notice also swaps positions with the run-ended row, without changing the notice content, its request ordinal, or the ability to navigate to it. The ordinal sequence stays contiguous and the run-ended row still precedes the finish receipt. This position change is independent under ADR-033.
