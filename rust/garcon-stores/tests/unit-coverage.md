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
| server/controller/pull-request-reviews/__tests__/poster.test.ts | 19 | tests | garcon-controller `src/pull_request_reviews/setup/tests.rs`: `retains_unknown_delivery_and_reconciles_the_same_comment_without_posting_twice` carries part of `retains a delivered comment after a network error and reconciles after push and closure`. Suite `integration-tests/tests/server/pull-request-reviews.test.ts` (three execution backends): an unknown post is recovered and posted once under another viewer, part of `recovers the attempted actor marker under a different viewer without mutating comments`. Missing: the other 17 titles, in the [title inventory](../garcon-controller/tests/pull-request-reviews-coverage.md). |
| server/controller/pull-request-reviews/__tests__/pull-request-reviews.test.ts | 30 | tests | garcon-stores `src/pull_request_reviews/store/tests.rs`: `reopens_saved_repositories_and_review_text_without_schema_version_metadata` (same name) and `keeps_closed_unresolved_posts_and_bounds_history_to_insertion_order`, which carries `keeps all 101 closed unresolved posts actionable beyond the recent-run cap`; garcon-controller `src/pull_request_reviews/setup/tests.rs`: `retries_permission_timeout_with_fresh_stop_identity_and_never_posts` carries `retries permission-timeout Stop after ${failure} with a fresh identity until terminal`. Suite `pull-request-reviews.test.ts`: a review posted once after its unknown post is recovered. Missing: the other 27 titles, in the [title inventory](../garcon-controller/tests/pull-request-reviews-coverage.md). |
| server/controller/pull-request-reviews/__tests__/queue-policy.test.ts | 7 | recording | garcon-controller `tests/cases/review-selection` (150 cases: 83 of `decideAutoReview` and 67 of `decideQueuedAutoReview`, captured from this file and `selection.test.ts`), replayed by garcon-controller `src/pull_request_reviews/selection.rs`: `original_selection_cases_match`. The recheck decisions behind `rechecks %s before starting a queued automatic review` and `rechecks latest pull-request filters before starting an automatic review` have cases. No Rust test drives a queued review. Missing: `manual queued reviews still start after automatic review is disabled`, `saving settings cancels queued automatic reviews before a blocked scan can finish`, `successive scans reserve queued reviews within the daily start budget`, `queued reviews interrupted by restart do not consume attempts or daily starts`, `start limits use start time when a run waited in the queue across the daily cutoff`. |
| server/controller/pull-request-reviews/__tests__/scanner.test.ts | 18 | tests | garcon-controller `src/pull_request_reviews/setup/tests.rs`: `scan_started_before_a_review_write_cannot_invalidate_the_review` carries part of `discards a pending old-head list when a review settles during the read`. Missing: the other 17 titles and the rest of that one, in the [title inventory](../garcon-controller/tests/pull-request-reviews-coverage.md). |
| server/controller/pull-request-reviews/__tests__/selection.test.ts | 2 | recording | garcon-controller `tests/cases/review-selection` (150 cases, 83 of `decideAutoReview` captured from this file's table), replayed by garcon-controller `src/pull_request_reviews/selection.rs`: `original_selection_cases_match`. Every declaration has its cases. |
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
