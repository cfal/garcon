# Unit coverage dispositions

One row per original unit test file owned by `garcon-interface`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server-agents/interface/src/testing/__tests__/conformance.test.ts | 14 | partial | `src/testing/tests.rs`: ID/descriptor validation, typed attachment limits, literal execution vs. single query, held successful and failed snapshots, changed empty patch, non-idempotent migration and invalid snapshots. Required/nullable facet shape, absent trait methods and in-place mutation of borrowed settings are TS-only fixtures. Missing literal-execution variants: empty label, compaction and steering (L197). |
| server-agents/interface/src/testing/__tests__/native-message-source.test.ts | 1 | tests | `tests/native_message_source.rs::native_source_lifecycle_matches_bun` compares seven lifecycle cases with Bun, including byte offset zero on the first record. |
