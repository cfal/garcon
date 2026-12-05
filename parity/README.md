# Parity Harness

## Scenario Replay

Run the original against its own recordings, then replay the release Rust
controller:

```bash
bun run parity:replay
bun run parity:replay:native
```

For a release binary outside the default target directory, use
`bun parity/cli.ts replay --build "$CARGO_TARGET_DIR/release/garcon-server" --report parity/replay-report-native.md`.
CI replays the shipped binary the same way from `target/dist`.
`--build` always selects the native approvals; without it, the original
must match its recording without approvals. Rust is launched directly with
no controller selector. The TypeScript original remains the reference,
launched directly from `legacy/`.

Scenario recording and replay require the resolved temporary root to occupy
the same four UTF-8 bytes as `/tmp` (also when serialized as JSON). Use
`TMPDIR=/tmp` on Linux. A different width changes wire `Content-Length`
for HEAD responses whose GET representation includes a fixture path; the
harness rejects the setup rather than normalizing the length.

The reload scenarios require a correlated result within 15 seconds, even if
there is a quiet interval while the request is running. Only consecutive,
identical progress frames before the result are folded. Use `--reload-jsonl`
to retain the raw correlated frames, counts, timing and close reason, including
when the reload capture fails.

The benchmark driver now compares the original and the shipped `dist` build
of native Rust directly.
Its `--previous` input must come from the new two-stack format; the older
three-stack report remains a historical measurement.

## Original Unit Replay

From the repository root, run `bun parity/cli.ts unit replay-all origin/main`.
Rust Parity runs it on every pull request, without path filters: the original
and its oracles load code and fixtures outside the Rust workspace and parity
directories. The step records the checkout, the base, and the corpus and case
totals. A push creating a watched branch uses the checkout's first parent as
its base and fails if that parent is unavailable.

For each corpus present in either the base or `HEAD`, the gate requires a
complete `cases.jsonl` and `manifest.json` pair at `HEAD`. It validates the
case count and SHA-256 in the `HEAD` manifest and compares the original's
results with the `HEAD` recording. Missing files, empty corpora, and
mismatches fail. The gate does not compare individual base case identities:
a correctly re-recorded smaller, non-empty corpus can pass.

A change that moves or retires a corpus must identify the exact old path and
the SHA-256 of its base `cases.jsonl`. Name the successor corpus and what it
covers, or explain the removed contract and why nothing replaces it. Update
the native replay test and unit coverage table. For a pure move, verify that
the case bytes at the new path match the old bytes, and replay them there.
The first change that needs this must add a narrowly checked, base-bound
declaration and a negative control. No globs, skip switch, dummy corpus, or
inferred rename can stand in for that declaration.

## Trace Recording Provenance

The recorder writes the launch proof and its digests. They are not
forgery-proof: someone who replaces the retained files and recomputes the
digests can make them agree. The checks reject missing or non-original
launches and detect accidental changes to the retained files; they do not
independently identify the stack that served a trace. Readiness criterion 3
requires every strict golden to match a fresh original on its lane in the
final-candidate lift evidence run, as shown by the completeness census. No
test-level exclusion may cover a title with a strict golden. Record-time
proof is a secondary guard.

For the binding server run, generate a manifest from the final candidate for
each lane (`local`, `controller-dials`, `worker-dials`). The ordinary
`run-server-tests.ts --list` inventory omits some suites with strict goldens
on the dial lanes. `traces evidence-files` writes the union to stdout, one
integration-tests-relative file per line, and lists the additions on stderr.
Stale strict goldens are included in the selection, but must be refreshed
before they can match.

Keep the restart/crash cells separate. Their reports supply every strict
title in the following files on the indicated lanes (all under `tests/server/`
with the `.test.ts` suffix):

- All three lanes: `chat-activity-recovery`, `delegated-start-progress`,
  `persistence-lifecycle`, `repeated-agent-handoff`.
- Local only, in addition: `execution-backend`, `execution-worker-process`,
  `executor-delete-cleanup`, `executor-reference-deletion`, `executor-restart`.

Nightly Local parity uses [the Local restart manifest](local-restart-suites.txt)
and compares the original stack with the dist-profile native controller, worker
and CLI. The workflow publishes first reports and launch evidence even on green;
short-lived synthetic captures are available separately. It does not change the
pull-request integration matrix or run a cross-lane census.

For each lane, put only its separately scheduled files in `restart_manifest`,
one exact path per line. Exclude those files from its server cell, not from
other lanes. For example, `executor-restart` goldens on a dial lane belong in
that lane's server report, not the Local restart report.

```bash
bun parity/cli.ts traces evidence-files --lane "$lane" > "$manifest"
grep -vxFf "$restart_manifest" "$manifest" > "$server_manifest"
bun parity/cli.ts suites --evidence "$CANDIDATE_SHA" --lanes "$lane" \
  --left original,original,original --right rust,rust,rust \
  --report "server-${lane}-all-rust.md" --files-from "$server_manifest"
```

Run `suites --evidence` with the same SHA and stacks on the restart manifests,
using `--lanes local` for `restart-crash-local-all-rust.md` and
`--lanes controller-dials,worker-dials` for `restart-crash-remote-all-rust.md`.
Use `--files-from` for both. Do not pass `--require-traces` for these inventories:
they also contain files without goldens.

Suite-wide launch evidence can report `partial-stack` for a role launched only by original-only titles.
Check `STACK EVIDENCE` for `missing changed=<role>` and confirm that only the `ORIGINAL ONLY` titles launch that role.

Run the census on the first evidence reports from the final candidate, using
the candidate's golden tree:

```bash
bun parity/cli.ts traces evidence-census --commit "$CANDIDATE_SHA" \
  parity/evidence/"$CANDIDATE_SHA"/server-*-all-rust.md \
  parity/evidence/"$CANDIDATE_SHA"/restart-crash-*-all-rust.md
```

Pass only suite outcome reports, including any separate restart or crash
reports. The census combines shards for the same SHA, checks all three lanes
by default, and fails with the missing or unmatched suite and title. Stale
strict goldens count as unmatched, even if the run did not select their suite.
Declared unstable originals have no golden, and a native-only skip does not
exempt a strict golden from the original-side check. An original-only title
without a strict golden is not trace-compared on either side. An undeclared
extra trace still fails the runner.

New suite lane-files store literal payload strings over 16,384 UTF-16 code
units as a SHA-256 digest of their exact UTF-16LE contents plus their length.
The golden declares the digest positions; a captured object with the same
fields is not a string. Wildcards and text used for alias binding or path
normalization stay literal. Comparison accepts both digest and literal goldens
without changing the projection stamp. JSON below nesting depth 12 is written
without indentation, preserving the same values without quadratic whitespace.

The gate compares goldens against literal captures. Comparing a long wildcard
pattern against a compact golden instead can report a false difference because
the digest does not contain the text the wildcard needs. `mergeRecordings`
also requires literal inputs: recover digested strings from the raw captures
or use the uncompressed recordings before merging stored goldens. Reading a
compact file does not recover the original strings.

For standalone `traces compare` against an original-controller raw capture,
pass `--controller original`. It reports late failed terminals as diagnostics
and does not apply Rust's known differences. The default is `rust`.

`traces record --strict --from-raw` requires capture-time proof by default.
`--allow-legacy-launch-set` permits only the 37 historical uses in
[`legacy-launch-cohorts.json`](legacy-launch-cohorts.json). Each ID binds the
lane, suite, and ordered JSONL inventory, JUnit, and launch evidence digests
for all three samples. The original-role checks still apply. The rebuild
report names the matching IDs and says `legacy launch set, no capture-time digest`.
The ten ACP provider suite cohorts recorded with only a launch-set manifest are not
on the list; they require fresh originals.

**Stamp-7 and stamp-8 correction.** The
[affected golden titles](evidence/launch-provenance-unattested.tsv) were
rebuilt without evidence of an original controller launch: 31 entries in
`a505706cd` and 230 in `c8bda96c1` at stamp 7, and 163 in `98903d0f1` at
stamp 8 (336 distinct suite/lane/title pairs). Earlier attestation claims
were incorrect: the captures lacked the original launch log, and some
staging manifests contained synthesized role lines. Those lines have been
removed; the historical goldens were not changed by this correction.

## Checking a Mechanical Field Removal

For a field removed from recorded payloads, compare the two committed trees
without launching a server:

```sh
bun parity/src/check-recording-field-removal.ts --shape removal.json BASE HEAD
bun parity/src/check-recording-field-removal.ts --shape removal.json BASE --dry-run
bun parity/src/check-recording-field-removal.ts --shape removal.json BASE --out DIRECTORY
bun parity/src/reverse-recording-field-removal.ts --shape removal.json BASE HEAD DIRECTORY/removed-fields.json
```

The shape file names exact socket-indexed suite broadcast groups (chat and
type) and scenario HTTP response selectors. Socketless broadcast arrays and
scenario WebSocket frames are not removal sites.
Each `field` is a nonempty object-key path relative to the frame or the JSON
response body, respectively. HTTP method, recorded path (including spellings
such as double slashes), and status must all match. Scenario responses also
need a unique name match in the base's trap-expanded scenario. Each selector
must identify at least one removal in the base; an explicitly
`"unrecorded": true` response selector must instead match zero.

```json
{
  "frames": [{ "chat": null, "type": "example-changed", "field": ["snapshot", "derived"] }],
  "responses": [{ "method": "GET", "path": "/example", "status": 200, "field": ["derived"] }]
}
```

The check covers the suite recordings on all three lanes, the scenario
goldens, and their exclusion and allowance files. Affected files must change;
unaffected files must be byte-identical. Case membership, payloads and
contract tracks remain literal, including existing wildcards and digests.
No receive-order position may move, even if live replay would classify it as
advisory. Legacy receive tuple encodings stay exact. The dry run reports
affected file, case and frame counts by lane and scenario responses by route.
For the effective-generation migration, use
`parity/settings-ui-effective-removal.json`. It also pins twelve identity
settings HEAD traps. The checker reports their lengths separately: the old
literal header minus the compact UTF-8 contribution of the removed member,
which both same-state GET trap siblings must agree on. No other header changes.
There are no exemptions.

Pin the full base SHA after the independently reviewed shutdown repairs,
while the affected recordings still carry the old field. Pin the head SHA
at the isolated commit that installs just the emitted artifacts. New
histories recorded against the new shape and contract-unit recordings
belong in separate commits outside this pair. Do not use the eventual
branch tip in place of the isolated head. Keep the exact shape file and
removal inventory with the proof for the pinned pair.

Emit mode creates a new directory containing just affected artifacts at their
repository paths, with all other bytes preserved, including advisory receive
order. The companion inventory stores the removed fragments and HEAD length
strings with their locations. The reverse check restores those bytes into the
installed Git blobs, verifies each edit is confined to a declared property
or length, and requires byte-for-byte recovery of the complete base inventory.

Use the same passing full-suite run as the strict comparison, retaining raw
evidence with `GARCON_PARITY_RAW_TRACES`. For each lane and each of the
all-original (left) and all-native (right) runs:

```sh
bun parity/src/audit-recording-field-removal.ts --shape removal.json HEAD --raw RAW_ROOT --report RUN.md --lane LANE --stack original
bun parity/src/audit-recording-field-removal.ts --shape removal.json HEAD --raw RAW_ROOT --report RUN.md --lane LANE --stack rust
```

The audit requires the raw JSONL, JUnit, launch log and capture-time digests.
It reconciles the report's traced-run inventory with the retained captures
for that stack. It compares unfurled settings revisions and projected
payloads on each socket where there is a golden and checks the removed key in
the captured wire JSON, not the typed projection. Socket ordinals are local
to each title occurrence. New raw receipts name the occurrence; legacy
repeated titles require complete capture-order blocks and matching executed
JUnit and original-only occurrence counts. The audit compares the resulting
occurrence slices in order against the unchanged flattened golden. Suites
and titles without a golden are listed separately; their raw fields are still checked. Payload
comparison uses the strict comparator's existing token anchors and path
exclusions, never its republication fold. Native captures retain evidence
when the only assertion failures are in existing original-only titles;
those titles are listed separately, and any raw frames they produced are
still checked for field absence.
For both full scenario replays, pass `--http-jsonl FILE --http-shape removal.json`
to `bun parity/cli.ts replay`, then check the captured HTTP JSON separately:

```sh
bun parity/src/audit-recording-field-removal.ts --shape removal.json HEAD --http FILE
```

For each pinned trap, the replay keeps its regular HEAD request and sends a
read-only HEAD/GET pair with `Accept-Encoding: identity` before advancing to
the next step. The audit checks both HEAD header sets against the transformed
golden, verifies the closing connections carried zero wire body bytes, and
checks the GET length against the retained identity JSON bytes, not normalized
JSON or compressed transfer length. For shapes without HEAD pins, use
`--http-jsonl FILE` alone.
