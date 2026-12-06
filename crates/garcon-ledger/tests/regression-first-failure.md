# Ledger Regression First-Failure Index

Scope at `82fc3e5be`: named regressions owned by `garcon-ledger`, the two
ledger mutation samples, and the ledger repair candidates listed below. This
does not inventory all passing conformance tests or claim provider, mounted
controller, transport, or browser first-failure coverage. An entry groups
tests or variants only when they protect the same named behavior.

30 entries: 14 have case-level failure records, 10 have only aggregate
mutation receipts, and 6 have no located first-failure artifact. The equivalent
snapshot mutant is separate. A passing restored test does not establish the
failure side. An archived failure without the precise patch or pre-fix SHA is
case-level evidence, not a reproducible pre-fix verdict.

## Ledger Mutation Cases

The first sample (`90669c3ff`) had 17 grouped findings, one equivalent.
The second sample added the replay-progress and staging row-count failures.
The eight **exact inverse** entries were independently run at `2a8b07f73ee`;
the [mutation matrix](verification-notes.md#ledger-mutation-matrix-tlv5-test01)
records each edit, assertion, and byte-identical restore. The initial and
second-sample repair commits are included to distinguish a first-failure
artifact from an aggregate assertion that several plants failed.

| Entry | Owning regression | First failure or remaining evidence |
| --- | --- | --- |
| W01: read-unsafe autocommit write | [`sqlite_corruption_during_a_write_fences_reads_even_in_autocommit`](storage/failure_fences.rs#L142); the same module checks a transaction-wrapped cause and a query failure. | **Exact inverse:** corruption/query OR becomes AND; corrupt storage attempts connection recovery instead of keeping its read fence. Other predicate variants: aggregate `fc1654846`. |
| W02: read-unsafe rollback | [`query_failure_during_rollback_fences_reads_after_the_connection_exits_its_transaction`](storage/failure_fences.rs#L200) | **Aggregate:** `0f6673fd2`. The rollback cause loses its read fence after autocommit resumes; no per-variant exit/assertion log retained. |
| W03: malformed row classification | [`a_malformed_row_type_error_does_not_fence_the_ledger`](storage/failure_fences.rs#L218) | **Aggregate:** `0f6673fd2`. Inverted TypeError classification fences the chat for a rejected row. |
| W04: caught-up replay | [`caught_up_replay_returns_an_empty_append_at_the_same_cursor`](../src/tests/storage/view_reader.rs#L70) | **Exact inverse:** `through < after` becomes `<=`; matching cursor and watermark are rejected. The other caught-up guard variant appears in `fc1654846`. |
| W05: invalid replay bounds | [`replay_rejects_invalid_cursors_and_watermarks_before_reading_rows`](../src/tests/storage/view_reader.rs#L119) | **Aggregate:** `0f6673fd2`. Inverted disjunction lets an invalid cursor or preceding watermark reach the store instead of rejecting the request. |
| W06: invalid anchor bounds | [`anchor_rejects_either_a_cursor_or_watermark_ahead_of_the_view`](../src/tests/storage/view_reader.rs#L201) | **Aggregate:** `0f6673fd2`. Diagnostic expectation is `TRANSCRIPT_CURSOR_AHEAD` for either offending bound; the per-variant failure is not retained. |
| W07: ticket outcome ordinal | [`finds_only_exact_correlation_deterministically_without_scanning_or_changing_source_facts`](../src/tests/storage/view_reader.rs#L654) | **Aggregate:** `0f6673fd2` cites this existing test for deleting the destination ordinal. The result would retain the source ordinal rather than jumping to the outcome. |
| W08: invalid page bounds | [`page_rejects_out_of_range_limits_and_fractional_cursors_before_adoption`](../src/tests/storage/view_reader.rs#L160) | **Aggregate:** `0f6673fd2`. Inverted bounds allow invalid limits or cursors into adoption. |
| W09: activity read admission | [`bounds_activity_read_admission_and_reuses_a_dropped_slot`](../src/store/activity.rs#L419) | **Exact inverse:** keep cancelled tokens rather than live ones; the tenth read waits instead of refusing after replacing one cancelled reader. Original report: `fc1654846`. |
| W10: missing ledger versus failed rename | [`deletion_reports_a_rename_failure_without_losing_the_ledger`](../src/tests/storage/activity_startup.rs#L87) and `deleting_a_chat_without_a_ledger_directory_is_idempotent` in the same file | **Exact inverse:** suppress non-`NotFound` errors; a real failed rename reports success. Other guard variants: aggregate `fc1654846`. |
| W11: startup cleanup root errors | [`missing_cleanup_root_is_empty_but_an_unreadable_root_is_an_error`](../src/store/cleanup.rs#L170) | **Aggregate:** `0f6673fd2`. A missing root must not fail startup; a real access error must not be swallowed. |
| W12: trash entry removal and metadata errors | [`sweeps_regular_trash_entries_as_files_and_directories_as_trees`](../src/store/cleanup.rs#L202) and [`metadata_and_unlink_only_suppress_not_found`](../src/store/cleanup.rs#L214) | **Aggregate:** `0f6673fd2`. Swapping entry handling or losing the `NotFound` distinction changes cleanup without any successful removal proof. |
| W13: staging payload boundary | [`staging_yields_before_the_next_row_at_the_exact_payload_budget`](../src/staging_views/state.rs#L458) | **Exact inverse:** make the strict payload bound inclusive; a third row joins the already full transaction. |
| W14: atomic staging at the row limit | [`seeds_through_the_atomic_path_up_to_the_single_batch_row_limit`](../src/staging_views/state.rs) | **Aggregate:** `0f6673fd2`. Forcing the staged path introduces a yield in what should be one atomic seed. |
| W15: discarded generation ownership | [`a_stale_discard_cannot_release_retention_of_the_same_view_in_a_new_generation`](../src/staging_views/state.rs) and `an_abandoned_staging_discard_does_not_warn_about_a_cleanup_failure` in the same file | **Aggregate:** `0f6673fd2`. Losing the generation guard unpins the new stage; warning about abandonment misreports a closed generation as a storage failure. |
| W16: producer close subscription | [`retains_binding_cleanup_until_close_and_releases_it_exactly_once`](../src/tests/storage/producer_lease.rs#L213) | **Exact inverse:** retain only while closed; cleanup is released before lease close. |
| W17: replay with no progress below watermark | [`replay_rejects_a_missing_page_below_the_committed_watermark`](../src/tests/storage/view_reader.rs#L92) | **Exact inverse:** `after < through` becomes `>`; a missing row returns a successful empty append. `a046084c4` also verifies the mounted failure. |
| W18: staging diagnostic row count | [`staging_batch_diagnostics_count_each_encoded_row_and_its_utf16_units`](../src/staging_views/state.rs#L370) | **Exact inverse:** `rows += 1` becomes `rows *= 1`; the diagnostic count remains zero. This is separate from the UTF-16 batching constraint. |

The [snapshot conjunction proof](unit-coverage.md) covers the equivalent
`view_reader.rs` mutation: both predicates see the same cached view without a
yield. It is not a missing first failure or a killed mutant.

## Earlier Ledger Failures And Repair Candidates

Filenames identify the original run logs. The observed failures are
transcribed here so the inventory does not depend on local log retention.
Only case-level records are credited below.

| Entry | Owning regression | First failure or remaining evidence |
| --- | --- | --- |
| H01: publish after synchronous lease close | [`decides_publish_and_close_by_synchronous_call_order_in_both_writers`](../src/tests/storage/producer_lease.rs#L128) | **Archived failure:** `ledger-producer-lease-plant.log` shows post-close publish returned `Ok(())` instead of rejection. The edited source and exact pre-fix SHA are not in the log. |
| H02: stale control after view replacement | [`stale_capabilities_and_prepared_input_cannot_cross_view_replacement`](../src/tests/storage/producer_service.rs#L231) | **Archived failure:** `ledger-producer-service-plant.log` shows a stale resolution written at ordinal 4 instead of rejection. The synchronous publication control case still passed; the exact edited source is not retained. |
| H03: empty append on both ledger writers | [`public_page_and_replay_match_bun_on_ledgers_from_both_writers`](../src/tests/storage/view_reader.rs#L334) | **Archived failure:** `ledger-view-reader-plant.log` shows a caught-up replay failed with `Transcript replay page did not advance its cursor`. This is the separately retained interop result, not a second mutation finding. |
| H04: degraded history error identity | [`tlv5_l11_01_view_reader_unit_01_presents_fenced_reads_as_non_retryable_degraded_history`](../src/tests/storage/view_reader.rs#L350) | **Archived failure:** `ledger-view-error-before.log` on the unfixed mapping returned generic HTTP 500 where the typed helper requires 422. The fix is `70320d0da`; this is the error-mapping helper, not a claim that mounted page requests return 422. |
| H05: private command publication address | [`producer_publication_matches_committed_command_evidence_and_dispatch`](cases/producer_publication_cases.rs#L187) | **Archived failure:** `ledger-publication-plant.log`, 6/11 matched. `canonicalizeRowsFixture#3` got request draft index 0 instead of 1; `dispatchRowsFixture#0` got ordinal 12 instead of 13. The mutation patch itself is not retained. |
| H06: deletion during genesis after ownership check | [`does_not_recreate_a_ledger_deleted_just_after_the_final_ownership_check`](../src/tests/storage/adoption.rs#L626) | **Recorded inverse:** `297a92580` reports that omitting the post-yield generation check made the held seed recreate the deleted ledger. Restored ledger suite passed. |
| H07: dropped staging/seed future retention | [`dropping_a_suspended_seed_or_stage_allows_eviction_to_reclaim_its_rows`](../src/tests/storage/bulk_views.rs#L400), [`dropping_a_suspended_discard_allows_reopen_to_finish_cleanup`](../src/tests/storage/bulk_views.rs#L464), and [`dropping_an_old_stage_does_not_unpin_the_same_id_in_a_new_generation`](../src/tests/storage/bulk_views.rs#L505) | **Missing:** `2f02303ff` adds the drop guard and cases. No pre-fix or exact inverse result located. |
| H08: extended SQLite error identity | [`extended_sqlite_error_names_match_bun_on_real_failures`](storage/error_diagnostics.rs#L90) | **Missing:** `0f4d2fb09` repairs the code mapping and compares real failures to Bun. No pre-fix assertion captured. |
| H09: concrete cause identity after close/rollback or preamble failure | [`close_errors_remain_concrete_and_the_chat_keeps_its_fence`](../src/store.rs#L983), [`failed_rollback_preserves_the_sqlite_cause_and_fences_reads`](storage/failure_fences.rs#L291), and [`preamble_expansion_and_combination_keep_their_original_fence_cause_names`](../src/tests/storage/store_behavior.rs#L113) | **Missing:** `e94161b73` preserves the typed causes and adds tests. The restored results do not show the first failure. |
| H10: source abort versus caller abort | [`a_source_abort_keeps_its_named_error_when_the_caller_is_not_aborted`](../src/tests/storage/adoption.rs#L536) | **Missing:** `4ffbea481` corrects original source-abort identity. No observed failure on the old abort-classification branch. |
| H11: receipt preservation through native reimport | [`preamble_history_retains_the_original_receipt_set_at_each_cutoff`](cases/preamble_history_cases.rs#L66) | **Missing:** `4ffbea481` retains the receipt set and adds the oracle. No trace of the oracle failing on the previous implementation. |
| H12: carryover notice tail and view after a yield | [`rechecks_both_the_tail_and_view_after_a_carryover_notice_batch_yields`](../src/service/notices.rs#L237) | **Missing:** `d815df0bb` adds a deterministic yield probe. No failing result for an inverse that omits the post-yield recheck. |
