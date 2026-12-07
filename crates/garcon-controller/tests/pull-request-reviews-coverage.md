# Pull-request review test disposition

One row per declaration of the test files under
`legacy/server/controller/pull-request-reviews/__tests__`. Parameterized titles are
written as the original writes them. The rows of the files stand in the table of
`garcon-stores`; the runtime tests and the recording named here are in
`garcon-controller`.

## poster.test.ts

Counterparts in `src/pull_request_reviews/poster_worker/scenarios_tests.rs` drive the poster
and its SQLite worker through scripted executor outcomes. The executor-side
actor race and lost GitHub reply are separately exercised by
`garcon-runtime/src/gh/tests.rs` (`fences_changed_repositories_accounts_and_pr_heads_before_posting`
and `never_confirms_written_comments_after_a_transport_or_identity_failure`).

| Original title | Rust counterpart |
| --- | --- |
| does not post head A when head B is scanned during the executor actor preflight | `does_not_post_head_a_when_head_b_is_scanned_during_the_executor_actor_preflight` |
| retains a delivered comment after a network error and reconciles after push and closure | `retains_a_delivered_comment_after_a_network_error_and_reconciles_after_push_and_closure` |
| records a definite HTTP rejection as failed and allows disconnecting | `records_a_definite_http_rejection_as_failed_and_allows_disconnecting` |
| preserves the executor's ${outcome} delivery outcome when posting | `preserves_the_executors_delivery_outcome_when_posting` |
| does not lock the connection when runtime preflight rejects a ${failure} | `does_not_lock_the_connection_when_runtime_preflight_rejects_a_missing_checkout_or_invalid_comment` |
| preserves an earlier unknown outcome when the recovery read is rejected | `preserves_an_earlier_unknown_outcome_when_the_recovery_read_is_rejected` |
| explicitly abandons an unresolved post for ${reason} without resending or deleting its audit | `explicitly_abandons_an_unresolved_post_without_resending_or_deleting_its_audit` |
| cannot abandon a post while its executor call is in flight | `cannot_abandon_a_post_while_its_executor_call_is_in_flight` |
| coordinates connections on different executors for ${host} | `coordinates_connections_on_different_executors_for_each_host` |
| does not overwrite durable admission when the executor returns an unclassified failure | `does_not_overwrite_durable_admission_when_the_executor_returns_an_unclassified_failure` |
| does not publish a delayed target after a newer scan invalidates the review | `does_not_publish_a_delayed_target_after_a_newer_scan_invalidates_the_review` |
| reconciles an unknown post after the pull request ${state === 'open' ? 'moves to another head' : 'closes'} | `reconciles_an_unknown_post_after_the_pull_request_moves_to_another_head_or_closes` |
| retries ${failure} minimization without posting a second comment | `retries_throw_or_false_minimization_without_posting_a_second_comment` |
| keeps cleanup failure visible if the posted marker disappears | `keeps_cleanup_failure_visible_if_the_posted_marker_disappears` |
| keeps ${status} posting recovery visible beyond the recent-run limit | `keeps_unknown_or_posted_recovery_visible_beyond_the_recent_run_limit` |
| persists the posting actor before dispatching a comment | `persists_the_posting_actor_before_dispatching_a_comment` |
| does not resend an unknown post after switching GitHub accounts | `does_not_resend_an_unknown_post_after_switching_github_accounts` |
| recovers the attempted actor marker under a different viewer without mutating comments | `recovers_the_attempted_actor_marker_under_a_different_viewer_without_mutating_comments` |
| does not resend an unknown attempt when its marker appears under another actor | `does_not_resend_an_unknown_attempt_when_its_marker_appears_under_another_actor` |

## pull-request-reviews.test.ts

All counterparts are in `src/pull_request_reviews/setup_worker/service_tests.rs`.

| Original title | Rust counterpart |
| --- | --- |
| requires explicit abandonment confirmation and retains the audit across restart | `requires_explicit_abandonment_confirmation_and_retains_the_audit_across_restart` |
| paginates maximum-size review history without serializing bodies or blocking health requests | `paginates_maximum_size_review_history_without_serializing_bodies_or_blocking_health_requests` |
| keeps all 101 closed unresolved posts actionable beyond the recent-run cap | `keeps_all_101_closed_unresolved_posts_actionable_beyond_the_recent_run_cap` |
| invalidates only the pull request whose review history changed | `invalidates_only_the_pull_request_whose_review_history_changed` |
| keeps history pages in newest insertion order when run timestamps tie | `keeps_history_pages_in_newest_insertion_order_when_run_timestamps_tie` |
| starts Enterprise reviews with code links to the saved repository host | `starts_enterprise_reviews_with_code_links_to_the_saved_repository_host` |
| reviews a new pull request automatically and posts the review as a comment | `reviews_a_new_pull_request_automatically_and_posts_the_review_as_a_comment` |
| invalidates a completed review immediately when its chat is deleted | `invalidates_a_completed_review_immediately_when_its_chat_is_deleted` |
| tracks a permission committed before startup returns and arms its timeout | `tracks_a_permission_committed_before_startup_returns_and_arms_its_timeout` |
| gives an overlapping permission its own timeout after the older request resolves | `gives_an_overlapping_permission_its_own_timeout_after_the_older_request_resolves` |
| surfaces a resolved failed stop and permits a fresh manual retry | `surfaces_a_resolved_failed_stop_and_permits_a_fresh_manual_retry` |
| retries permission-timeout Stop after ${failure} with a fresh identity until terminal | `retries_permission_timeout_stop_after_failed_outcome_with_a_fresh_identity_until_terminal`, `retries_permission_timeout_stop_after_throw_with_a_fresh_identity_until_terminal` |
| retains a repository and its review while a comment is being delivered | `retains_a_repository_and_its_review_while_a_comment_is_being_delivered` |
| keeps an unknown post on its original executor until reconciliation | `keeps_an_unknown_post_on_its_original_executor_until_reconciliation` |
| retries failed archival on the next successful scan | `retries_failed_archival_on_the_next_successful_scan` |
| keeps an unpublished review until it is posted, and refuses to post after new commits | `keeps_an_unpublished_review_until_it_is_posted_and_refuses_to_post_after_new_commits` |
| keeps reviews unpublished by default and allows an explicit manual post | `keeps_reviews_unpublished_by_default_and_allows_an_explicit_manual_post` |
| does not automatically post when the repository checkbox is cleared during a review | `does_not_automatically_post_when_the_repository_checkbox_is_cleared_during_a_review` |
| fails a review whose response names no commit | `fails_a_review_whose_response_names_no_commit` |
| marks reviews that were running when the controller stopped as interrupted | `marks_reviews_that_were_running_when_the_controller_stopped_as_interrupted` |
| reopens saved repositories and review text without schema version metadata | `reopens_saved_repositories_and_review_text_without_schema_version_metadata` |
| runs one review per repository within the workspace concurrency limit | `runs_one_review_per_repository_within_the_workspace_concurrency_limit` |
| posts a review of the live head even when the scanner cached the preceding head | `posts_a_review_of_the_live_head_even_when_the_scanner_cached_the_preceding_head` |
| continues scanning other pull requests when a push arrives during a review | `continues_scanning_other_pull_requests_when_a_push_arrives_during_a_review` |
| allows disabling reviews and automatic posting while the preserved executor is offline | `allows_disabling_reviews_and_automatic_posting_while_the_preserved_executor_is_offline` |
| preserves a validated literal prompt when changing settings after a cold offline restart | `preserves_a_validated_literal_prompt_when_changing_settings_after_a_cold_offline_restart` |
| rejects slash commands when updating a preserved conversation target | `rejects_slash_commands_when_updating_a_preserved_conversation_target` |
| refuses to move a connection onto an executor that already owns this repository | `refuses_to_move_a_connection_onto_an_executor_that_already_owns_this_repository` |
| refuses to move a connection to a checkout with the same repository name on another host | `refuses_to_move_a_connection_to_a_checkout_with_the_same_repository_name_on_another_host` |
| serializes concurrent connects at the repository limit | `serializes_concurrent_connects_at_the_repository_limit` |

## queue-policy.test.ts

All counterparts are in `src/pull_request_reviews/runner_worker/queue_tests.rs`.

| Original title | Rust counterpart |
| --- | --- |
| rechecks %s before starting a queued automatic review | `rechecks_settings_before_starting_a_queued_automatic_review` |
| rechecks latest pull-request filters before starting an automatic review | `rechecks_latest_pull_request_filters_before_starting_an_automatic_review` |
| manual queued reviews still start after automatic review is disabled | `manual_queued_reviews_still_start_after_automatic_review_is_disabled` |
| saving settings cancels queued automatic reviews before a blocked scan can finish | `saving_settings_cancels_queued_automatic_reviews_before_a_blocked_scan_can_finish` |
| successive scans reserve queued reviews within the daily start budget | `successive_scans_reserve_queued_reviews_within_the_daily_start_budget` |
| queued reviews interrupted by restart do not consume attempts or daily starts | `queued_reviews_interrupted_by_restart_do_not_consume_attempts_or_daily_starts` |
| start limits use start time when a run waited in the queue across the daily cutoff | `start_limits_use_start_time_when_a_run_waited_in_the_queue_across_the_daily_cutoff` |

## scanner.test.ts

All counterparts are in `src/pull_request_reviews/scanner_worker/tests.rs`.

| Original title | Rust counterpart |
| --- | --- |
| scans and refreshes a healthy repository while another repository read is deferred | `scans_and_refreshes_a_healthy_repository_while_another_repository_read_is_deferred` |
| rejects a checkout retargeted to the same owner and repository on a different host | `rejects_a_checkout_retargeted_to_the_same_owner_and_repository_on_a_different_host` |
| bounds repository scans and coalesces repeated refreshes of an in-flight repository | `bounds_repository_scans_and_coalesces_repeated_refreshes_of_an_in_flight_repository` |
| discards a pending old-head list when a review settles during the read | `discards_a_pending_old_head_list_when_a_review_settles_during_the_read` |
| retains an old review until closure retention elapses and archival succeeds | `retains_an_old_review_until_closure_retention_elapses_and_archival_succeeds` |
| reopening a pull request resets its closure retention | `reopening_a_pull_request_resets_its_closure_retention` |
| does not continue a closed-history archive batch after shutdown and a pending failure | `does_not_continue_a_closed_history_archive_batch_after_shutdown_and_a_pending_failure` |
| does not dispatch remaining archives after %s while an admitted archive completes | `does_not_dispatch_remaining_archives_after_reopen_or_disconnect_while_an_admitted_archive_completes` |
| the initial schema rejects normalized duplicate repository identities | `the_initial_schema_rejects_normalized_duplicate_repository_identities` |
| repository uniqueness includes the normalized GitHub host on insert and update | `repository_uniqueness_includes_the_normalized_github_host_on_insert_and_update` |
| indexed selection preserves head aliases, attempt counts, and active reviews after a push | `indexed_selection_preserves_head_aliases_attempt_counts_and_active_reviews_after_a_push` |
| no-op history maintenance keeps the snapshot revision stable | `no_op_history_maintenance_keeps_the_snapshot_revision_stable` |
| retains unresolved %s posting history past closure retention | `retains_unresolved_unknown_and_posted_history_past_closure_retention` |
| a run update during a list read repeats the scan without losing its posting result | `a_run_update_during_a_list_read_repeats_the_scan_without_losing_its_posting_result` |
| accepts a case-only repository rename and refreshes its display identity | `accepts_a_case_only_repository_rename_and_refreshes_its_display_identity` |
| prunes closed runs without chats while preserving active work | `prunes_closed_runs_without_chats_while_preserving_active_work` |
| snapshots and scans read bounded payloads with a large retained review history | `snapshots_and_scans_read_bounded_payloads_with_a_large_retained_review_history` |
| large closed-history maintenance yields during archival and deletion in bounded batches | `large_closed_history_maintenance_yields_during_archival_and_deletion_in_bounded_batches` |

## selection.test.ts

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| the `test.each` table, from `reviews a stable head of a trusted author` to `respects the daily limit` | Recording garcon-controller `tests/cases/review-selection`. |
| only reviews requested pull requests when configured to | Recording garcon-controller `tests/cases/review-selection`. |
