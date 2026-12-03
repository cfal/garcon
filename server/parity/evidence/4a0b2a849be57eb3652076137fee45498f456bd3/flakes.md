# Flake investigations

## Reruns

All three hybrid worker-dials restart resets below were unreproduced:
each title passed ten single-title repeats on the original pin and stack.
The first report still records the three failures.

- Codex native transcript path preservation > keeps a new cross-agent fork attached to the same transcript across restarts at `4a0b2a849be57eb3652076137fee45498f456bd3`. Cause: ECONNRESET during restart after the old controller stopped; test exact pinned runtime with replacement logs and exit status retained. [First report](server-worker-dials-hybrid.md); [rerun](reruns/server-worker-dials-hybrid-t85KL9/server-worker-dials-hybrid.md).
- scripted Codex synchronous questions > returns notes through the original tool request, including manual bypass at `4a0b2a849be57eb3652076137fee45498f456bd3`. Cause: ECONNRESET during restart after the old controller stopped; test exact pinned runtime with replacement logs and exit status retained. [First report](server-worker-dials-hybrid.md); [rerun](reruns/server-worker-dials-hybrid-pxsnrK/server-worker-dials-hybrid.md).
- scripted Codex synchronous questions > returns skip through the original tool request, including manual bypass at `4a0b2a849be57eb3652076137fee45498f456bd3`. Cause: ECONNRESET during restart after the old controller stopped; test exact pinned runtime with replacement logs and exit status retained. [First report](server-worker-dials-hybrid.md); [rerun](reruns/server-worker-dials-hybrid-7YlLaG/server-worker-dials-hybrid.md).
