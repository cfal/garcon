# Pinned suite trace reprojection

Capture pin: `b2b0f30c29c6c9e36959a932fa4e60dce4b3385f`, Bun 1.4.3.
Projection: stamp 6 at `f5ea680a1`. The replay uses all 131 checksummed
receipts (37 Local, 48 controller-dials, 46 worker-dials), not a new capture or
a claim about a later native binary.

| Lane | Regenerated suite files | Strict titles |
| --- | ---: | ---: |
| Local | 36 | 178 |
| Controller dials | 45 | 181 |
| Worker dials | 43 | 177 |
| Total | 124 | 536 |

The seven lane-files for `cross-executor-handoff`, `executor-restart`, and
`transcript-write-fence-isolation` were not changed: their tests changed
after the pin. A regenerated title needs three passing original samples
that replay against the new strict golden and a passing native test with
full stack coverage. Other titles, including unstable originals, were not
restamped.

The captures predate the [socket-attachment fence](https://github.com/cfal/garcon/commit/52b56aecf1fe662bb08648cdd3dd1646ca18b95a).
The offline replay removes only the attach-time frames covered by the
pin's predicates: 1,276 disabled search banners and two initial bulk-ready
snapshots. The regular projector kept subsequent search and executor frames
and omitted 123 restart metadata refreshes under its existing rule. No
startup exception was added to the live comparer.

535 native title comparisons passed, including 41 accepted interleavings.
Four other passing titles had a diagnostic receive-inventory difference.
The single gated difference was the Local delegated-start error text, fixed
after the pin in `9fb98dc08` and already verified on three retained
post-fix captures. It was not restored to the active registry. The Codex
ledger reload entry no longer reproduced on Local or controller-dials and
was removed on those two lanes.

Release binary SHA-256:

| Binary | SHA-256 |
| --- | --- |
| `garcon-server` | `faf1dfd4b9a24f71ff93ee9769c6474dc79e2fed97b9878b4e32b78fe169202d` |
| `garcon-executor` | `9def1789b54dfb2352f9f5790a7f29018c68f3c5ea9f3bfb0cfcba08291b5fd7` |
| `garcon-cli` | `0c731737e047cf97da0f2d79c48084d5c84bdfc71a6d7f60987dbfdad40d96a5` |
