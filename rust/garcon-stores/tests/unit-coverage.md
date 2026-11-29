# Unit coverage dispositions

One row per original unit test file owned by `garcon-stores`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`rust/README.md`, "Unit coverage dispositions".

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/controller/api-providers/__tests__/api-provider-endpoint-resolver.test.js | 5 | unreviewed |  |
| server/controller/api-providers/__tests__/api-provider-service.test.js | 10 | unreviewed |  |
| server/controller/api-providers/__tests__/api-provider-store.test.js | 11 | unreviewed |  |
| server/controller/api-providers/__tests__/assignments.test.ts | 22 | unreviewed |  |
| server/controller/api-providers/__tests__/reference-publication.test.ts | 7 | unreviewed |  |
| server/controller/auth/__tests__/fence-race.test.js | 2 | unreviewed |  |
| server/controller/auth/__tests__/http.test.js | 8 | unreviewed |  |
| server/controller/auth/__tests__/service.test.js | 9 | unreviewed |  |
| server/controller/auth/__tests__/sessions.test.js | 8 | unreviewed |  |
| server/controller/auth/__tests__/store.test.js | 4 | unreviewed |  |
| server/controller/auth/__tests__/token.test.js | 2 | unreviewed |  |
| server/controller/chat-boards/__tests__/service.test.js | 2 | unreviewed |  |
| server/controller/chat-boards/__tests__/store.test.js | 6 | unreviewed |  |
| server/controller/chat-canvas/__tests__/store.test.js | 11 | unreviewed |  |
| server/controller/preambles/__tests__/bundled.test.js | 5 | unreviewed |  |
| server/controller/preambles/__tests__/chat-selection-service.test.js | 19 | unreviewed |  |
| server/controller/preambles/__tests__/executor-scopes.test.ts | 4 | unreviewed |  |
| server/controller/preambles/__tests__/selection.test.js | 13 | unreviewed |  |
| server/controller/preambles/__tests__/service.test.js | 19 | unreviewed |  |
| server/controller/preambles/__tests__/setup.test.js | 1 | unreviewed |  |
| server/controller/preambles/__tests__/store-v2.test.js | 19 | unreviewed |  |
| server/controller/preambles/__tests__/store.test.js | 7 | unreviewed |  |
| server/controller/pull-request-reviews/__tests__/poster.test.ts | 19 | unreviewed |  |
| server/controller/pull-request-reviews/__tests__/pull-request-reviews.test.ts | 30 | unreviewed |  |
| server/controller/pull-request-reviews/__tests__/queue-policy.test.ts | 7 | unreviewed |  |
| server/controller/pull-request-reviews/__tests__/scanner.test.ts | 18 | unreviewed |  |
| server/controller/pull-request-reviews/__tests__/selection.test.ts | 2 | unreviewed |  |
| server/controller/scheduled-prompts/__tests__/store.test.js | 23 | recording | `tests/cases/scheduled-prompt-store` (30 cases), replayed by `src/scheduled_prompts/store/tests.rs`: `matches_the_original_store_scripts`. The scripts cover the v1, v2 and v3 migrations with their backups, the ordered mutations and revision conflicts, the claims across midnight, the missed-run reconciliation with and without the current minute and the future-version refusal. The same file pins the 0600 file (`both_implementations_read_each_others_writes`), the failed migration write, the backup collision and the fence after an uncertain write. Suites `scheduled-prompt-migration.test.ts` and `scheduled-prompt-toggles.test.ts` against the Rust controller. |
| server/controller/settings/__tests__/chat-order-store.test.js | 18 | unreviewed |  |
| server/controller/settings/__tests__/derived-chat-name.test.js | 6 | unreviewed |  |
| server/controller/settings/__tests__/executor-preferences.test.ts | 5 | unreviewed |  |
| server/controller/settings/__tests__/generation-config-source.test.js | 8 | unreviewed |  |
| server/controller/settings/__tests__/generation-effective.test.js | 5 | unreviewed |  |
| server/controller/settings/__tests__/generation-model-test.test.js | 13 | unreviewed |  |
| server/controller/settings/__tests__/startup-recents.test.ts | 3 | unreviewed |  |
| server/controller/settings/__tests__/store.test.js | 94 | unreviewed |  |
| server/controller/settings/__tests__/title-model.test.ts | 1 | unreviewed |  |
| server/controller/snippets/__tests__/contracts.test.js | 11 | unreviewed |  |
| server/controller/snippets/__tests__/service.test.js | 19 | unreviewed |  |
| server/controller/snippets/__tests__/store.test.js | 13 | unreviewed |  |
| server/controller/snippets/__tests__/template.test.js | 12 | unreviewed |  |
| server/controller/tickets/__tests__/account-ownership.test.js | 2 | unreviewed |  |
| server/controller/tickets/__tests__/caller.test.js | 2 | unreviewed |  |
| server/controller/tickets/__tests__/command-controller.test.js | 12 | unreviewed |  |
| server/controller/tickets/__tests__/comments.test.js | 4 | unreviewed |  |
| server/controller/tickets/__tests__/executor-callers.test.js | 3 | unreviewed |  |
| server/controller/tickets/__tests__/performance.test.js | 1 | unreviewed |  |
| server/controller/tickets/__tests__/project-default.test.js | 13 | unreviewed |  |
| server/controller/tickets/__tests__/queries.test.js | 5 | unreviewed |  |
| server/controller/tickets/__tests__/relationships.test.js | 6 | unreviewed |  |
| server/controller/tickets/__tests__/service.test.js | 10 | unreviewed |  |
| server/controller/tickets/__tests__/store.test.js | 14 | unreviewed |  |
| server/controller/tickets/__tests__/stored-identifiers.test.js | 1 | unreviewed |  |
