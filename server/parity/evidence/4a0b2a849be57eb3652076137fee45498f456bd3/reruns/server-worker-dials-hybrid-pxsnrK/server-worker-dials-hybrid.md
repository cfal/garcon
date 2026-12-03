# Suite parity at 4a0b2a849be57eb3652076137fee45498f456bd3

Suite selectors: ["tests/server/codex-scripted-questions.test.ts"].

Flake investigation: scripted Codex synchronous questions > returns notes through the original tool request, including manual bypass. Cause: ECONNRESET during restart after the old controller stopped; test exact pinned runtime with replacement logs and exit status retained.
First [report](../../server-worker-dials-hybrid.md).

Worker-dials hybrid, Rust controller and original worker/CLI: 10/10 for this title. Original side not rerun. Bun 1.4.3.
Only the scratch fixture log capture changed. The added files record both controller streams, child exit status, and spawn/readiness/exit times.

| Attempt | Outcome | Controller exit records | JUnit and logs |
| ---: | --- | ---: | --- |
| 1 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-01` |
| 2 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-02` |
| 3 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-03` |
| 4 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-04` |
| 5 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-05` |
| 6 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-06` |
| 7 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-07` |
| 8 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-08` |
| 9 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-09` |
| 10 | pass | 2/2 | `raw/server-worker-dials-hybrid/run-GElzMk/attempt-10` |

