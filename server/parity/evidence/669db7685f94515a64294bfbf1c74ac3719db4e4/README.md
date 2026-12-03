# Pinned lift evidence

Tested revision: `669db7685f94515a64294bfbf1c74ac3719db4e4`. All cells ran serially on Bun 1.4.3.
pin 669db7685 + suite-native-counterparts.json from da557f2d3, runner metadata only
This is the early-detection run, not the binding final candidate run. It uses the normal lane inventories; the binding run must also select every suite with a strict golden on its lane.
The left stack is original/original/original. Hybrid means
rust/original/original; all-Rust means rust/rust/rust (controller, worker, CLI).
Cells 11 and 13 (hybrid browser stacks) are not required.

Browser versions: Lightpanda 0.3.5 and Chromium 156.0.8078.4.

| Cell | First Report | Lane | Files | Equal | Differing | Failed Both | Skipped Both | Partial Stack | Not Compared | Trace Regression | Unstable Original | Stale Golden | Original Compared | Original Golden Not Reproduced |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: | --- | --- | --- | --- |
| 1 | [server-controller-dials-hybrid](server-controller-dials-hybrid.md) | controller-dials | 171 | 101 | 15 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 17 / 49 | 37 / 274 | 413 / 408 | 11 / 10 |
| 2 | [server-controller-dials-all-rust](server-controller-dials-all-rust.md) | controller-dials | 171 | 101 | 15 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 17 / 49 | 37 / 274 | 413 / 408 | 10 / 10 |
| 3 | [server-worker-dials-hybrid](server-worker-dials-hybrid.md) | worker-dials | 171 | 96 | 14 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 20 / 61 | 40 / 286 | 395 / 390 | 12 / 10 |
| 4 | [server-worker-dials-all-rust](server-worker-dials-all-rust.md) | worker-dials | 171 | 96 | 14 | 0 | 0 | 0 | 1 / 0 / 0 | 0 | 20 / 61 | 40 / 286 | 395 / 390 | 13 / 10 |
| 5 | [server-local-hybrid](server-local-hybrid.md) | local | 273 | 158 | 14 | 0 | 0 | 0 | 36 / 4 / 13 | 0 | 25 / 62 | 36 / 262 | 465 / 461 | 11 / 11 |
| 6 | [server-local-all-rust](server-local-all-rust.md) | local | 273 | 158 | 14 | 0 | 0 | 0 | 36 / 4 / 13 | 0 | 25 / 62 | 36 / 262 | 465 / 461 | 10 / 10 |
| 7 | [restart-crash-remote-hybrid](restart-crash-remote-hybrid.md) | controller-dials | 4 | 0 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 5 | 1 / 14 | 9 / 6 | 0 / 0 |
| 7 | [restart-crash-remote-hybrid](restart-crash-remote-hybrid.md) | worker-dials | 4 | 0 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 1 / 4 | 2 / 16 | 9 / 6 | 0 / 0 |
| 8 | [restart-crash-remote-all-rust](restart-crash-remote-all-rust.md) | controller-dials | 4 | 0 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 2 / 5 | 1 / 14 | 9 / 6 | 0 / 0 |
| 8 | [restart-crash-remote-all-rust](restart-crash-remote-all-rust.md) | worker-dials | 4 | 0 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 1 / 4 | 2 / 16 | 9 / 6 | 0 / 0 |
| 9 | [restart-crash-local-hybrid](restart-crash-local-hybrid.md) | local | 9 | 4 | 1 | 0 | 0 | 0 | 1 / 0 / 3 | 0 | 1 / 3 | 2 / 18 | 12 / 9 | 0 / 0 |
| 10 | [restart-crash-local-all-rust](restart-crash-local-all-rust.md) | local | 9 | 5 | 1 | 0 | 0 | 0 | 0 / 0 / 3 | 0 | 1 / 3 | 2 / 18 | 12 / 9 | 0 / 0 |
| 12 | [lightpanda-e2e-all-rust](lightpanda-e2e-all-rust.md) | local | 76 | 75 | 1 | 0 | 0 | 0 | 0 / 0 / 0 | 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| 14 | [chromium-all-rust](chromium-all-rust.md) | local | 162 | 150 | 0 | 0 | 0 | 0 | 12 / 0 / 0 | 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

Not Compared counts no-paired-launch files / original-only files / original-only titles.
Unstable Original and Stale Golden count files / titles. The first report counts
stale titles on both sides; each cell note gives the original-only stale count.
A stale golden is not evidence of equality. Original Compared and Original
Golden Not Reproduced count all comparator cases / strict titles on the left
only. The restart comparator cases include original-only captures with no golden;
they are not failed reproductions.
The first reports preserve the original results with machine-specific path prefixes
redacted. Raw diagnostics are not committed.

## Cell Notes

- Cell 1: [server-controller-dials-hybrid](server-controller-dials-hybrid-notes.md)
- Cell 2: [server-controller-dials-all-rust](server-controller-dials-all-rust-notes.md)
- Cell 3: [server-worker-dials-hybrid](server-worker-dials-hybrid-notes.md)
- Cell 4: [server-worker-dials-all-rust](server-worker-dials-all-rust-notes.md)
- Cell 5: [server-local-hybrid](server-local-hybrid-notes.md)
- Cell 6: [server-local-all-rust](server-local-all-rust-notes.md)
- Cell 7: [restart-crash-remote-hybrid](restart-crash-remote-hybrid-notes.md)
- Cell 8: [restart-crash-remote-all-rust](restart-crash-remote-all-rust-notes.md)
- Cell 9: [restart-crash-local-hybrid](restart-crash-local-hybrid-notes.md)
- Cell 10: [restart-crash-local-all-rust](restart-crash-local-all-rust-notes.md)
- Cell 12: [lightpanda-e2e-all-rust](lightpanda-e2e-all-rust-notes.md)
- Cell 14: [chromium-all-rust](chromium-all-rust-notes.md)

## Main Findings

- The rejected-start terminal is missing in multiple server cells. `d960d327a` fixes this after the pin.
- The original-side tables distinguish goldens not reproduced from original-only traces with no golden. Stale goldens were never compared.
- Lightpanda reproduced a one-row change in the first rendered Git row on two of four all-Rust runs, with unchanged scroll position. [Paired repeats](flakes.md) and [Git payload analysis](lightpanda-e2e-all-rust-notes.md) are separate from the first report. No comparable Chromium result differed.

## Verification

`workspace_structure` (17/17) and the parity unit-coverage test (14/14) passed after the serial matrix. All twelve first reports matched their checkpoint hashes as produced, before path-prefix redaction.
Each cell reported the same release SHA-256 hashes:

- `garcon-server`: `907c9b68bea8603dfa3b85f2111a16f88f8287b36eee0c5a02613c21ef2c9ba8`
- `garcon-executor`: `27d32c9e0c27cc2c2fdb00c69e24116653d3f9a2c7bb4822eb2d0c62524e67e1`
- `garcon-cli`: `15026d020e6a3f6012a0c9d9ca92b961604d76e538cfb00c6905638bc6e43ee1`
