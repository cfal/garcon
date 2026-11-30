# Suite parity at 4a0b2a849be57eb3652076137fee45498f456bd3

Suite selectors: ["tests/server/codex-native-path-preservation.test.ts"].

Flake investigation: Codex native transcript path preservation > keeps a new cross-agent fork attached to the same transcript across restarts. Cause: ECONNRESET during restart after the old controller stopped; test exact pinned runtime with replacement logs and exit status retained.
First [report](../../server-worker-dials-hybrid.md).

Worker-dials hybrid, Rust controller and original worker/CLI: 10/10 for this title. Original side not rerun. Bun 1.4.3.
Only the scratch fixture log capture changed. The added files record both controller streams, child exit status, and spawn/readiness/exit times.

| Attempt | Outcome | Controller exit records | JUnit and logs |
| ---: | --- | ---: | --- |
| 1 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-01` |
| 2 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-02` |
| 3 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-03` |
| 4 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-04` |
| 5 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-05` |
| 6 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-06` |
| 7 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-07` |
| 8 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-08` |
| 9 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-09` |
| 10 | pass | 3/3 | `raw/server-worker-dials-hybrid/run-nNHcou/attempt-10` |

