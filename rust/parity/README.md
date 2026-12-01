# Trace Recording Provenance

The recorder writes the launch proof and its digests. They are not
forgery-proof: someone who replaces the retained files and recomputes the
digests can make them agree. The checks reject missing or non-original
launches and detect accidental changes to the retained files; they do not
independently identify the stack that served a trace. Readiness criterion 3
requires every strict golden to match a fresh original on its lane in the
final-candidate lift evidence run, as shown by the completeness census. No
test-level exclusion may cover a title with a strict golden. Record-time
proof is a secondary guard.

Run the census on the first evidence reports from the final candidate, using
the candidate's golden tree:

```bash
bun rust/parity/cli.ts traces evidence-census --commit "$CANDIDATE_SHA" \
  rust/parity/evidence/"$CANDIDATE_SHA"/server-*-all-rust.md \
  rust/parity/evidence/"$CANDIDATE_SHA"/restart-crash-*-all-rust.md
```

Pass only suite outcome reports, including any separate restart or crash
reports. The census combines shards for the same SHA, checks all three lanes
by default, and fails with the missing or unmatched suite and title. Stale
strict goldens count as unmatched, even if the run did not select their suite.
Declared unstable originals have no golden, and a native-only skip does not
exempt a golden from the original-side check.

`traces record --strict --from-raw` requires capture-time proof by default.
`--allow-legacy-launch-set` permits only the 37 historical uses in
[`legacy-launch-cohorts.json`](legacy-launch-cohorts.json). Each ID binds the
lane, suite, and ordered JSONL inventory, JUnit, and launch evidence digests
for all three samples. The original-role checks still apply. The rebuild
report names the matching IDs and says `legacy launch set, no capture-time digest`.
The ten agent-acp cohorts recorded with only a launch-set manifest are not
on the list; they require fresh originals.

**Stamp-7 and stamp-8 correction.** The
[affected golden titles](evidence/launch-provenance-unattested.tsv) were
rebuilt without evidence of an original controller launch: 31 entries in
`a505706cd` and 230 in `c8bda96c1` at stamp 7, and 163 in `98903d0f1` at
stamp 8 (336 distinct suite/lane/title pairs). Earlier attestation claims
were incorrect: the captures lacked the original launch log, and some
staging manifests contained synthesized role lines. Those lines have been
removed; the historical goldens were not changed by this correction.
