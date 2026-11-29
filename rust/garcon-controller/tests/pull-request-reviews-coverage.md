# Pull-request review test disposition

One row per declaration of the test files under
`server/controller/pull-request-reviews/__tests__`. Parameterized titles are
written as the original writes them. The rows of the files stand in the table of
`garcon-stores`; the runtime tests and the recording named here are in
`garcon-controller`.
## poster.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| does not post head A when head B is scanned during the executor actor preflight | Missing. |
| retains a delivered comment after a network error and reconciles after push and closure | garcon-controller `src/pull_request_reviews/setup/tests.rs` `retains_unknown_delivery_and_reconciles_the_same_comment_without_posting_twice` carries this title under another name; it still needs the original's name. |
| records a definite HTTP rejection as failed and allows disconnecting | Missing. |
| preserves the executor's ${outcome} delivery outcome when posting | Missing. |
| does not lock the connection when runtime preflight rejects a ${failure} | Missing. |
| preserves an earlier unknown outcome when the recovery read is rejected | Missing. |
| explicitly abandons an unresolved post for ${reason} without resending or deleting its audit | Missing. |
| cannot abandon a post while its executor call is in flight | Missing. |
| coordinates connections on different executors for ${host} | Missing. |
| does not overwrite durable admission when the executor returns an unclassified failure | Missing. |
| does not publish a delayed target after a newer scan invalidates the review | Missing. |
| reconciles an unknown post after the pull request ${state === 'open' ? 'moves to another head' : 'closes'} | Missing. |
| retries ${failure} minimization without posting a second comment | Missing. |
| keeps cleanup failure visible if the posted marker disappears | Missing. |
| keeps ${status} posting recovery visible beyond the recent-run limit | Missing. |
| persists the posting actor before dispatching a comment | Missing. |
| does not resend an unknown post after switching GitHub accounts | Missing. |
| recovers the attempted actor marker under a different viewer without mutating comments | Missing. |
| does not resend an unknown attempt when its marker appears under another actor | Missing. |
## pull-request-reviews.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| requires explicit abandonment confirmation and retains the audit across restart | Missing. |
| paginates maximum-size review history without serializing bodies or blocking health requests | Missing. garcon-stores `src/pull_request_reviews/store/tests.rs` `keeps_closed_unresolved_posts_and_bounds_history_to_insertion_order` bounds history; paging under load is not. |
| keeps all 101 closed unresolved posts actionable beyond the recent-run cap | garcon-stores `src/pull_request_reviews/store/tests.rs` `keeps_closed_unresolved_posts_and_bounds_history_to_insertion_order` carries this title under another name; it still needs the original's name. |
| invalidates only the pull request whose review history changed | Missing. |
| keeps history pages in newest insertion order when run timestamps tie | Missing. garcon-stores `src/pull_request_reviews/store/tests.rs` `keeps_closed_unresolved_posts_and_bounds_history_to_insertion_order` keeps insertion order; tied timestamps are not. |
| starts Enterprise reviews with code links to the saved repository host | Missing. |
| reviews a new pull request automatically and posts the review as a comment | Missing. |
| invalidates a completed review immediately when its chat is deleted | Missing. |
| tracks a permission committed before startup returns and arms its timeout | Missing. |
| gives an overlapping permission its own timeout after the older request resolves | Missing. |
| surfaces a resolved failed stop and permits a fresh manual retry | Missing. |
| retries permission-timeout Stop after ${failure} with a fresh identity until terminal | garcon-controller `src/pull_request_reviews/setup/tests.rs` `retries_permission_timeout_with_fresh_stop_identity_and_never_posts` carries this title under another name; it still needs the original's name. |
| retains a repository and its review while a comment is being delivered | Missing. |
| keeps an unknown post on its original executor until reconciliation | Missing. |
| retries failed archival on the next successful scan | Missing. |
| keeps an unpublished review until it is posted, and refuses to post after new commits | Missing. |
| keeps reviews unpublished by default and allows an explicit manual post | Missing. |
| does not automatically post when the repository checkbox is cleared during a review | Missing. |
| fails a review whose response names no commit | Missing. |
| marks reviews that were running when the controller stopped as interrupted | Missing. |
| reopens saved repositories and review text without schema version metadata | garcon-stores `src/pull_request_reviews/store/tests.rs`: `reopens_saved_repositories_and_review_text_without_schema_version_metadata`. |
| runs one review per repository within the workspace concurrency limit | Missing. |
| posts a review of the live head even when the scanner cached the preceding head | Missing. |
| continues scanning other pull requests when a push arrives during a review | Missing. |
| allows disabling reviews and automatic posting while the preserved executor is offline | Missing. |
| preserves a validated literal prompt when changing settings after a cold offline restart | Missing. |
| rejects slash commands when updating a preserved conversation target | Missing. |
| refuses to move a connection onto an executor that already owns this repository | Missing. |
| refuses to move a connection to a checkout with the same repository name on another host | Missing. |
| serializes concurrent connects at the repository limit | Missing. |
## queue-policy.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| rechecks %s before starting a queued automatic review | Recording garcon-controller `tests/cases/review-selection`. |
| rechecks latest pull-request filters before starting an automatic review | Recording garcon-controller `tests/cases/review-selection`. |
| manual queued reviews still start after automatic review is disabled | Missing. |
| saving settings cancels queued automatic reviews before a blocked scan can finish | Missing. |
| successive scans reserve queued reviews within the daily start budget | Missing. |
| queued reviews interrupted by restart do not consume attempts or daily starts | Missing. |
| start limits use start time when a run waited in the queue across the daily cutoff | Missing. |
## scanner.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| scans and refreshes a healthy repository while another repository read is deferred | Missing. |
| rejects a checkout retargeted to the same owner and repository on a different host | Missing. |
| bounds repository scans and coalesces repeated refreshes of an in-flight repository | Missing. |
| discards a pending old-head list when a review settles during the read | garcon-controller `src/pull_request_reviews/setup/tests.rs` `scan_started_before_a_review_write_cannot_invalidate_the_review` carries this title under another name; it still needs the original's name. |
| retains an old review until closure retention elapses and archival succeeds | Missing. |
| reopening a pull request resets its closure retention | Missing. |
| does not continue a closed-history archive batch after shutdown and a pending failure | Missing. |
| does not dispatch remaining archives after %s while an admitted archive completes | Missing. |
| the initial schema rejects normalized duplicate repository identities | Missing. |
| repository uniqueness includes the normalized GitHub host on insert and update | Missing. |
| indexed selection preserves head aliases, attempt counts, and active reviews after a push | Missing. |
| no-op history maintenance keeps the snapshot revision stable | Missing. |
| retains unresolved %s posting history past closure retention | Missing. |
| a run update during a list read repeats the scan without losing its posting result | Missing. |
| accepts a case-only repository rename and refreshes its display identity | Missing. |
| prunes closed runs without chats while preserving active work | Missing. |
| snapshots and scans read bounded payloads with a large retained review history | Missing. |
| large closed-history maintenance yields during archival and deletion in bounded batches | Missing. |
## selection.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| the `test.each` table, from `reviews a stable head of a trusted author` to `respects the daily limit` | Recording garcon-controller `tests/cases/review-selection`. |
| only reviews requested pull requests when configured to | Recording garcon-controller `tests/cases/review-selection`. |
