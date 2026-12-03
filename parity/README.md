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

## Recorded Unit Cases

Unit replay checks object order, values, acceptance versus rejection, and
recorded rejection names, messages, and properties. Error recording includes
own string-named fields but not prototype getters or symbol properties. A
caller-visible distinction not represented by those fields needs a consumer
test. Scenario and suite-trace comparisons are unchanged.

A corpus can place `comparison.json` next to `manifest.json` and
`cases.jsonl`:

```json
{
  "relax": {
    "decodePrivateOptions": {
      "unordered": ["$.items[*]"],
      "reason": "The only caller reads decoded option items by field name."
    },
    "parsePrivateValue": {
      "errorName": true,
      "errorMessage": true,
      "reason": "The caller catches the failure and substitutes a fixed message."
    }
  }
}
```

Register only exact function names and explain why the consumers cannot
observe each relaxation. `unordered` names result subtrees, with `$` at
the root and `[*]` for array elements. A selector must reach a plain object
with more than one key; marker metadata alone does not qualify. Object keys
outside the subtree stay ordered. `errorName` and `errorMessage` affect
only the outer thrown Error. Duplicate keys and selectors that no longer
apply are errors. No policy, removed policy, and new functions are strict.
Object members and values, array order, serialized strings, digests, encoded
bytes, and returned Errors retain their value checks.

Old recordings used the same top-level marker for returned and thrown Errors.
`legacyReturnedErrors` disambiguates exact functions. Rust test adapters
named in `legacyEncodedRejections` can still supply a legacy throw marker
through their JSON result; all other adapters must return an actual error.
New recordings distinguish these outcomes directly.

The native JSON boundary allows omitted recorded-undefined members, null in
an undefined array slot, and integer zero for recorded negative zero.
Original unit replay checks its markers directly. These are separate from
policy. A whole-result wildcard is not evidence of outcome kind. The case
checksum, wildcard controls, and exact native approvals continue to apply.
An approval is stale when the case passes without it under the active policy.
`--build` always selects the native approvals; without it, the original
must match its recording without approvals. Rust is launched directly with
no controller selector. The TypeScript original remains the reference,
launched directly from `legacy/`.

The benchmark driver now compares the original and the shipped `dist` build
of native Rust directly.
Its `--previous` input must come from the new two-stack format; the older
three-stack report remains a historical measurement.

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
