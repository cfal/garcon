# Lightpanda all-Rust, cell 12

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3; Lightpanda 0.3.5.

[First report](lightpanda-e2e-all-rust.md). Local: 76 files, 75 equal and one differing. No failed-both, skipped-both, partial stack or unpaired launch.

## Original-side census

No original trace comparisons or left-side `TRACE DIFFERS`; the browser cell compares assertions, not server strict goldens.

## Native-side classification

`git-virtual-demand-lifecycle`, "continues loading far visible rows after the retained Git surface is hidden and restored": original passes; all-Rust fails at `git-virtual-demand-lifecycle.test.ts:278`. The first rendered row's `data-index` is 62 before hiding the Git surface and 63 immediately after restoring it; the preceding `scrollTop` equality passes. Paired JUnit and native stderr are in `raw/lightpanda-e2e-all-rust/run-X0y9Ue/local/tests/e2e/git-virtual-demand-lifecycle.test.ts/`.

## Targeted repeats

[Three uninstrumented pairs at the same pin](flakes.md) gave original 3/3 pass, all-Rust 2/3 pass. The third pair reproduced exactly 62 to 63. Including the first report, the original passed 4/4 and all-Rust passed 2/4. This is an intermittent first-rendered-row difference, not a deterministic difference in this sample.

The separate diagnostic pair captured Git HTTP requests and replies. Both sides passed with unchanged row index 63 and scrollTop 2000. Workbench and comparison snapshots returned the same 120 files in the same order with the same counts, stats, body candidates and limits. Common body requests returned identical patches and digests, 61 rendered rows per file, no deferrals, and the requested document ID. These endpoints use opaque document IDs, not paging cursors.

After normalizing run identities and paths, the first literal difference was `POST /api/v1/git/workbench/snapshot` at `$.reviewSummary.files[0].bodyFingerprint`. Both stacks hash fixture file mtimes (Bun `server/runtime/git/diff-engine.ts:465-478`, Rust `rust/garcon-runtime/src/git/diff_engine.rs:236-249`). Body fingerprints agree with their own snapshots, and the workbench/freshness/compare fingerprints agree within each stack. No semantic Git response difference was observed.

In the sampled restore window, the comparison snapshot took 49.9 ms on original and 130.1 ms on Rust; the working-tree fingerprint took 36.3 and 101.7 ms respectively. Both completed before the original's restore snapshot but after Rust's. The original also requested one comparison-surface body before restore. This points to page settling, but the instrumented pair passed, so it does not establish the cause of either failure. Raw HTTP and timing captures are retained in `raw/git-virtual-demand-lifecycle/` and are not committed.
