# Unit coverage dispositions

One row per original unit test file owned by `garcon-interface`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`docs/rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/legacy/server-agents/interface/src/testing/__tests__/conformance.test.ts | 14 | tests | `src/testing/tests.rs` pins ten titles: ID and descriptor validation, malformed attachment values representable in the typed facet, all four literal-execution variants, held/failed/valid/invalid snapshots, changed empty patches and non-idempotent migration. Required facets and their methods are statically typed. Not applicable: input not representable `rejects a steering facet without admission-time target capture` [reason: `Rc<dyn AgentSteering>`; no untyped entry]. Not applicable: input not representable `requires every nullable capability to declare its state` [reason: `AgentIntegration`; no untyped entry]. Not applicable: input not representable `[TLV5-ADOPT.07-INTERFACE-NEGATIVE-01] rejects a missing legacy history capability declaration` [reason: `AgentIntegration::legacy_history_import: Option<Rc<dyn AgentHistoryImport>>`; no untyped entry]. Not applicable: input not representable `rejects an empty settings patch that mutates the current envelope` [reason: `AgentSettings::apply_patch(current: AgentSettingsEnvelope, patch: IndexMap<String, Opaque>)`; no untyped entry]. |
| server/legacy/server-agents/interface/src/testing/__tests__/native-message-source.test.ts | 1 | tests | `tests/integration/native_message_source.rs::native_source_lifecycle_matches_bun` compares seven lifecycle cases with Bun, including byte offset zero on the first record. |
