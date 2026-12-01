# Trace Recording Provenance

The recorder writes the launch proof and its digests. They are not
forgery-proof: someone who replaces the retained files and recomputes the
digests can make them agree. The checks reject missing or non-original
launches and detect accidental changes to the retained files; they do not
independently identify the stack that served a trace. Independent confirmation
of a golden comes from the lift evidence run's original side, which compares a
fresh original execution of the suite against the golden.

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
