# OpenCode test disposition

One row per declaration of the test files under
`legacy/server-agents/opencode/src/**/__tests__`, in the order of
[unit-coverage.md](unit-coverage.md). Parameterized titles are written as the
original writes them. Rust paths are relative to this crate; a suite is a file
under `integration-tests/tests/server/`.

A title is **missing** when no Rust test, recording or suite covers it; a note
then names the nearest partial evidence. A Rust test that carries a title under
another name is named, and still needs the original's name.

## opencode-supervisor.test.ts

| Original title | Rust counterpart |
| --- | --- |
| stops the provider before shutdown diagnostics can block supervisor exit | `src/agents/opencode/server_instance.rs` `stops_the_provider_before_shutdown_diagnostics_can_block_supervisor_exit`: the Rust process observer stops the fixture's provider before escalating against its wrapper, whose diagnostic pipe cannot drain. The original suite still tests its own TypeScript fixture. |

## integration.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| composes the provider facets without reading environment during construction | `src/integration/tests/coverage.rs`: `composes_the_provider_facets_without_reading_environment_during_construction`. |
| preserves version 1 settings and native-session envelopes | `src/integration/tests/coverage.rs`: `preserves_version_1_settings_and_native_session_envelopes`. |
| cancels native-history lease acquisition without cancelling shared startup | `src/integration/tests/coverage.rs`: `cancels_native_history_lease_acquisition_without_cancelling_shared_startup`. |
## abort.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| establishes the event stream before creating or prompting a session | `integration-tests/tests/server/opencode-event-stream.test.ts` "does not create a session or prompt before the global connected frame". |
| rejects a stream that ends before server.connected | `src/agents/opencode/opencode/tests/abort.rs` `rejects_a_stream_that_ends_before_server_connected`. |
| times out a stream that never reaches server.connected | `src/agents/opencode/opencode/tests/abort.rs` `times_out_a_stream_that_never_reaches_server_connected`. |
| fails a running turn when the connected event stream stops delivering heartbeats | `src/agents/opencode/opencode/tests/abort.rs` `fails_a_running_turn_when_the_connected_event_stream_stops_delivering_heartbeats`. |
| keeps the turn running until the provider acknowledges the abort | `integration-tests/tests/server/opencode-scripted-interrupt.test.ts` "stops a held active model turn exactly once and recovers on the next turn". |
| reports a rejected provider abort without retiring the running turn | `src/agents/opencode/opencode/tests/abort.rs` `reports_a_rejected_provider_abort_without_retiring_the_running_turn`. |
| does not report the aborted first prompt as a provider failure | `src/agents/opencode/opencode/tests/abort.rs` `does_not_report_the_aborted_first_prompt_as_a_provider_failure`. |
| does not relabel a late aborted prompt failure as its successor | `src/agents/opencode/opencode/tests/abort.rs` `does_not_relabel_a_late_aborted_prompt_failure_as_its_successor`. |
| attributes reused-session output and idle events to the exact provider message | `src/agents/opencode/opencode/tests/abort.rs` `attributes_reused_session_output_and_idle_events_to_the_exact_provider_message`. |
| ignores durable sync frames while completing a turn from global envelopes | `src/agents/opencode/opencode/tests/abort.rs` `ignores_durable_sync_frames_while_completing_a_turn_from_global_envelopes`. |
| binds only the user message that owns the submitted prompt part | `src/agents/opencode/opencode/tests/abort.rs` `binds_only_the_user_message_that_owns_the_submitted_prompt_part`. |
| does not leave a rejected turn waiter unhandled while prompt submission is pending | `src/agents/opencode/opencode/tests/abort/retirement.rs` `does_not_leave_a_rejected_turn_waiter_unhandled_while_prompt_submission_is_pending`. |
| cancels an older reconnect timer when user admission starts a replacement listener | `src/agents/opencode/opencode/tests/abort/retirement.rs` `cancels_an_older_reconnect_timer_when_user_admission_starts_a_replacement_listener`. |
| replaces a dead instance after a reconnect cannot reach server.connected | `src/agents/opencode/opencode/tests/abort/retirement.rs` `replaces_a_dead_instance_after_a_reconnect_cannot_reach_server_connected`. |
| retires a dead instance and respawns on the next demand without arming the cooldown | `src/agents/opencode/opencode/tests/abort/retirement.rs` `retires_a_dead_instance_and_respawns_on_the_next_demand_without_arming_the_cooldown`. |
| fails an active turn exactly once when the stream ends and the process exits together | `src/agents/opencode/opencode/tests/abort/retirement.rs` `fails_an_active_turn_exactly_once_when_the_stream_ends_and_the_process_exits_together`. |
| ignores a stream end that arrives after the process exit already retired the instance | `src/agents/opencode/opencode/tests/abort/retirement.rs` `ignores_a_stream_end_that_arrives_after_the_process_exit_already_retired_the_instance`. |
| creates exactly one replacement for concurrent demand after death | `src/agents/opencode/opencode/tests/abort/retirement.rs` `creates_exactly_one_replacement_for_concurrent_demand_after_death`. |
| disarms a cooldown that an in-flight start armed during the death window | `src/agents/opencode/opencode/tests/abort/retirement.rs` `disarms_a_cooldown_that_an_in_flight_start_armed_during_the_death_window`. |
| rejects an admission whose session create resolves after the instance died | `src/agents/opencode/opencode/tests.rs` `rejects_an_admission_whose_session_create_resolves_after_the_instance_died`. |
| rejects a resume that crosses instance retirement before prompting | `src/agents/opencode/opencode/tests/abort/retirement.rs` `rejects_a_resume_that_crosses_instance_retirement_before_prompting`. |
| rejects a start whose execution admission crosses the retirement, without activating | `src/agents/opencode/opencode/tests.rs` `rejects_a_start_whose_execution_admission_crosses_the_retirement_without_activating`. |
| rejects a resume whose execution admission crosses the retirement, with one terminal | `src/agents/opencode/opencode/tests/abort/retirement.rs` `rejects_a_resume_whose_execution_admission_crosses_the_retirement_with_one_terminal`. |
| ignores termination caused by a deliberate shutdown close | `src/agents/opencode/opencode/tests/abort/retirement.rs` `ignores_termination_caused_by_a_deliberate_shutdown_close`. |
| fails an owned turn exactly when the provider event stream ends | `integration-tests/tests/server/opencode-event-stream.test.ts` "fails an active turn before reconnect and ignores late events from the retired turn". |
| fails a running turn on its named assistant error | `integration-tests/tests/server/opencode-scripted-interrupt.test.ts` "surfaces the failure and recovers on the next turn". |
| fails a starting turn when its named assistant is unexpectedly aborted | `src/agents/opencode/opencode/tests/abort.rs` `fails_a_starting_turn_when_its_named_assistant_is_unexpectedly_aborted`. |
| fails an unexpectedly aborted continuation and recovers without quiescing it | `src/agents/opencode/opencode/tests/abort.rs` `fails_an_unexpectedly_aborted_continuation_and_recovers_without_quiescing_it`. |
| fails an unexpectedly aborted manual compaction | `src/agents/opencode/opencode/tests/abort.rs` `fails_an_unexpectedly_aborted_manual_compaction`. |
| fails a context overflow that reaches idle without successful compaction | `src/agents/opencode/opencode/tests/abort.rs` `fails_a_context_overflow_that_reaches_idle_without_successful_compaction`. |
| settles the pending turn waiter with the session error without an unhandled rejection | `src/agents/opencode/opencode/tests/abort.rs` `settles_the_pending_turn_waiter_with_the_session_error_without_an_unhandled_rejection`. |
| ignores a session.error that arrives after the session was aborted | `src/agents/opencode/opencode/tests/abort.rs` `ignores_a_session_error_that_arrives_after_the_session_was_aborted`. |
| retains a stream-failed turn through idle purging until successor quiescence | `src/agents/opencode/opencode/tests/abort/retirement.rs` `retains_a_stream_failed_turn_through_idle_purging_until_successor_quiescence`. |
| ignores a retired turn\'s named aborted assistant while a successor is running | `integration-tests/tests/server/opencode-event-stream.test.ts` "fails an active turn before reconnect and ignores late events from the retired turn". |
| keeps an acknowledged Stop silent when its named aborted assistant arrives | `integration-tests/tests/server/opencode-scripted-interrupt.test.ts` "stops a held active model turn exactly once and recovers on the next turn". |
| keeps a recorded abort silent when prompt transport fails during Stop | `src/agents/opencode/opencode/tests/abort.rs` `keeps_a_recorded_abort_silent_when_prompt_transport_fails_during_stop`. |
| does not finish the turn when its named completion arrives before abort resolves | `src/agents/opencode/opencode/tests/abort.rs` `does_not_finish_the_turn_when_its_named_completion_arrives_before_abort_resolves`. |
| replays a deferred named completion when the provider rejects the abort | `src/agents/opencode/opencode/tests/abort.rs` `replays_a_deferred_named_completion_when_the_provider_rejects_the_abort`. |
| preserves a named provider failure when a rejected abort releases it | `src/agents/opencode/opencode/tests/abort.rs` `preserves_a_named_provider_failure_when_a_rejected_abort_releases_it`. |
| fails a named abort consistently when its terminal arrives ${ordering} Stop rejection | `src/agents/opencode/opencode/tests/abort.rs` `fails_a_named_abort_consistently_when_its_terminal_arrives_before_stop_rejection` and `fails_a_named_abort_consistently_when_its_terminal_arrives_after_stop_rejection`. |
| fails a deferred abort when successor quiescence is rejected | `src/agents/opencode/opencode/tests/abort.rs` `fails_a_deferred_abort_when_successor_quiescence_is_rejected`. |
| coalesces a user Stop onto successor quiescence | `src/agents/opencode/opencode/tests/abort.rs` `coalesces_a_user_stop_onto_successor_quiescence`. |
| surfaces SDK stream errors instead of silently reconnecting | `integration-tests/tests/server/opencode-event-stream.test.ts` "fails an active turn before reconnect and ignores late events from the retired turn". |
## auth.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| treats binary availability as readiness without starting OpenCode | `tests/pure/opencode_auth.rs`: `treats_binary_availability_as_readiness_without_starting_opencode`. |
| reports unavailable when the binary is missing | `tests/pure/opencode_auth.rs`: `reports_unavailable_when_the_binary_is_missing`. |
| reports temporary unavailability during the OpenCode cooldown window | `tests/pure/opencode_auth.rs`: `reports_temporary_unavailability_during_the_opencode_cooldown_window`. |
## autocompaction-architecture.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| [TLV5-OPENCODE.02-UNIT-01] does not force autocompaction off and preserves operator overrides | `tests/pure/session_identity_plugin.rs`: `does_not_force_autocompaction_off_and_preserves_operator_overrides`. |
| [TLV5-OPENCODE.02-STATIC-01] keeps compaction enabled without the retired operation identity plugin | `tests/pure/session_identity_plugin.rs`: `keeps_compaction_enabled_without_the_retired_operation_identity_plugin`. |
## fork.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| creates a native OpenCode fork through the SDK | `integration-tests/tests/server/opencode-scripted-fork-matrix.test.ts` "forks immediately after the first turn settles and reforks the child"; `integration-tests/tests/server/opencode-scripted-persistence.test.ts` "forks the whole session and isolates later source and fork turns". |
| lets a native fork outlive the ordinary OpenCode request timeout | `integration-tests/tests/server/opencode-scripted-fork-timeout.test.ts` "waits for native replay beyond the ordinary request timeout without warning spam". |
| rejects admission during cold startup without later calling the provider fork | `src/agents/opencode/opencode/tests/fork.rs` `rejects_admission_during_cold_startup_without_later_calling_the_provider_fork`. |
| waits for an admitted native fork and deletes its child after cancellation | `integration-tests/tests/server/opencode-scripted-fork-timeout.test.ts` "finishes replay and deletes the native child when fork-run admission is stopped". |
| preserves cancellation when the native fork request rejects without a child | `src/agents/opencode/opencode/tests/fork.rs` `preserves_cancellation_when_the_native_fork_request_rejects_without_a_child`. |
| preserves cancellation when the native fork returns an error without a child | `src/agents/opencode/opencode/tests/fork.rs` `preserves_cancellation_when_the_native_fork_returns_an_error_without_a_child`. |
| keeps the endpoint alive through shutdown until a cancelled native fork is cleaned up | `src/agents/opencode/opencode/tests/fork.rs` `keeps_the_endpoint_alive_through_shutdown_until_a_cancelled_native_fork_is_cleaned_up`. |
| bounds shutdown when a native fork never produces a child id | `src/agents/opencode/opencode/tests/fork.rs` `bounds_shutdown_when_a_native_fork_never_produces_a_child_id`. |
| warns when shutdown loses a retained child deletion after fast cleanup failure | `src/agents/opencode/opencode/tests/fork.rs` `warns_when_shutdown_loses_a_retained_child_deletion_after_fast_cleanup_failure`. |
| bounds shutdown around an explicit child deletion still in flight | `src/agents/opencode/opencode/tests/fork.rs` `bounds_shutdown_around_an_explicit_child_deletion_still_in_flight`. |
| deletes a cancelled late fork through an already-installed replacement endpoint | `src/agents/opencode/opencode/tests/fork.rs` `deletes_a_cancelled_late_fork_through_an_already_installed_replacement_endpoint`. |
| retries a cancelled fork deletion that rejects after endpoint replacement | `src/agents/opencode/opencode/tests/fork.rs` `retries_a_cancelled_fork_deletion_that_rejects_after_endpoint_replacement`. |
| routes native fork requests through the source project directory | `src/agents/opencode/opencode/tests/fork.rs` `routes_native_fork_requests_through_the_source_project_directory`. |
| passes the exclusive message boundary through to the provider fork | `src/agents/opencode/opencode/tests/fork.rs` `passes_the_exclusive_message_boundary_through_to_the_provider_fork`. |
| rejects missing source session ids before starting OpenCode | `src/agents/opencode/opencode/tests/fork.rs` `rejects_missing_source_session_ids_before_starting_opencode`. |
| rejects fork responses without a session id | `src/agents/opencode/opencode/tests/fork.rs` `rejects_fork_responses_without_a_session_id`. |
| surfaces OpenCode fork error responses as typed retryable failures | `src/agents/opencode/opencode/tests/fork.rs` `surfaces_opencode_fork_error_responses_as_typed_retryable_failures`. |
| refuses a fork of a session the provider cannot return as source-missing | `src/agents/opencode/opencode/tests/fork.rs` `refuses_a_fork_of_a_session_the_provider_cannot_return_as_source_missing`. |
| applies the chat permission mode to the forked session | `integration-tests/tests/server/opencode-scripted-persistence.test.ts` "carries the chat permission mode into the forked native session". |
| lets the fork permission update outlive the ordinary request timeout | `src/agents/opencode/opencode/tests/fork.rs` `lets_the_fork_permission_update_outlive_the_ordinary_request_timeout`. |
| deletes the child and preserves cancellation during the permission update | `src/agents/opencode/opencode/tests/fork.rs` `deletes_the_child_and_preserves_cancellation_during_the_permission_update`. |
| deletes the child when a successful permission update races admission cancellation | `src/agents/opencode/opencode/tests/fork.rs` `deletes_the_child_when_a_successful_permission_update_races_admission_cancellation`. |
| deletes the forked session when the permission update fails | `src/agents/opencode/opencode/tests/fork.rs` `deletes_the_forked_session_when_the_permission_update_fails`. |
| does not touch session update when no permission mode is given | `src/agents/opencode/opencode/tests/fork.rs` `does_not_touch_session_update_when_no_permission_mode_is_given`. |
| retains the forked session deletion when the endpoint dies and replays it on the replacement | `src/agents/opencode/opencode/tests/fork.rs` `retains_the_forked_session_deletion_when_the_endpoint_dies_and_replays_it_on_the_replacement`. |
| retains an explicit fork discard and replays it on a replacement endpoint | `src/agents/opencode/opencode/tests/fork.rs` `retains_an_explicit_fork_discard_and_replays_it_on_a_replacement_endpoint`. |
| creates new sessions and submits the first prompt in the project directory | `integration-tests/tests/server/opencode-scripted-model.test.ts` "completes concurrent chats in two project directories without cross-attribution". |
| fails resumed turns when OpenCode returns a missing session result | `integration-tests/tests/server/opencode-scripted-persistence.test.ts` "fails resume when the fixture-owned native database no longer contains the session". |
## forking.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| forks the whole session without a boundary and encodes the forked session | `integration-tests/tests/server/opencode-scripted-fork-matrix.test.ts` "forks immediately after the first turn settles and reforks the child". |
| deletes a native child before surfacing post-start admission cancellation | `src/agents/opencode/opencode/tests/forking.rs` `deletes_a_native_child_before_surfacing_post_start_admission_cancellation`. |
| applies the request permission mode to the forked native session | `integration-tests/tests/server/opencode-scripted-persistence.test.ts` "carries the chat permission mode into the forked native session". |
| bounds a part anchor just past its owning message | `src/agents/opencode/forking.rs` `bounds_a_part_anchor_just_past_its_owning_message`. |
| preserves admission cancellation during boundary lookup | `src/agents/opencode/opencode/tests/forking.rs` `preserves_admission_cancellation_during_boundary_lookup`. |
| rejects boundary admission during cold startup without later reading or forking | `src/agents/opencode/opencode/tests/forking.rs` `rejects_boundary_admission_during_cold_startup_without_later_reading_or_forking`. |
| preserves cancellation when boundary lookup resolves without a usable anchor | `src/agents/opencode/opencode/tests/forking.rs` `preserves_cancellation_when_boundary_lookup_resolves_without_a_usable_anchor`. |
| bounds message anchors chronologically and omits the boundary at the tip | `src/agents/opencode/forking.rs` `bounds_message_anchors_chronologically_and_omits_the_boundary_at_the_tip`. |
| deletes the forked session when receipt retargeting fails after the fork | `src/agents/opencode/opencode/tests/forking.rs` `deletes_the_forked_session_when_receipt_retargeting_fails_after_the_fork`. |
| keeps shutdown from closing the endpoint before failed receipt retargeting deletes the child | `src/agents/opencode/opencode/tests/forking.rs` `keeps_shutdown_from_closing_the_endpoint_before_failed_receipt_retargeting_deletes_the_child`. |
| refuses a point fork of a session with no stored messages as source-missing | `src/agents/opencode/forking.rs` `refuses_a_point_fork_of_a_session_with_no_stored_messages_as_source_missing`. |
| refuses an anchor the provider has not persisted as not settled | `src/agents/opencode/forking.rs` `refuses_an_anchor_the_provider_has_not_persisted_as_not_settled`. |
| stays unmaterialized for a sessionless whole-chat fork and refuses a point fork | `integration-tests/tests/server/opencode-scripted-fork-matrix.test.ts` "forks a never-run chat as an unmaterialized child that starts fresh". |
| retargets a preserved seed receipt onto the forked session | `src/agents/opencode/opencode/tests/forking.rs` `retargets_a_preserved_seed_receipt_onto_the_forked_session`. |
| deletes the child when successful seed loading races admission cancellation | `src/agents/opencode/opencode/tests/forking.rs` `deletes_the_child_when_successful_seed_loading_races_admission_cancellation`. |
| deletes the forked session on discard | `src/agents/opencode/opencode/tests/forking.rs` `deletes_the_forked_session_on_discard`. |
## global-event-listener.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| waits for provider event delivery confirmation after server.connected | `src/agents/opencode/global_event_listener/tests.rs`: `waits_for_provider_event_delivery_confirmation_after_server_connected`. |
| does not reject replacement-generation waiters when the old stream retires | `src/agents/opencode/global_event_listener/tests.rs`: `does_not_reject_replacement_generation_waiters_when_the_old_stream_retires`. |
## history-loader-long.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| convert every stored message without holding the event loop for the whole session | `src/agents/opencode/history_loader/tests/long.rs`: `convert_every_stored_message_without_holding_the_event_loop_for_the_whole_session`. |
## history-loader.test.js

All counterparts are in `src/agents/opencode/history_loader/tests.rs`.

| Original title | Rust counterpart |
| --- | --- |
| loads user, assistant, thinking, tool use, and tool result messages | `loads_user_assistant_thinking_tool_use_and_tool_result_messages` |
| carries stable part and message identities identically for stored and live rows | `carries_stable_part_and_message_identities_identically_for_stored_and_live_rows` |
| hides provider-owned compaction messages and an overflow replay | `hides_provider_owned_compaction_messages_and_an_overflow_replay` |
| keeps a different prompt when overflow compaction finishes without replaying the original | `keeps_a_different_prompt_when_overflow_compaction_finishes_without_replaying_the_original` |
| hides synthetic continuation prompts but keeps real text from mixed user messages | `hides_synthetic_continuation_prompts_but_keeps_real_text_from_mixed_user_messages` |
| restores terminal tools from aborted assistants without turning an abort into an error row | `restores_terminal_tools_from_aborted_assistants_without_turning_an_abort_into_an_error_row` |
| omits pending and running tools from native history | `omits_pending_and_running_tools_from_native_history` |
| restores a failed compaction error without exposing its internal summary | `restores_a_failed_compaction_error_without_exposing_its_internal_summary` |
| restores a manual compaction boundary anchored to the successful summary | `restores_a_manual_compaction_boundary_anchored_to_the_successful_summary` |
| reloads an aborted manual compaction as no boundary at all | `reloads_an_aborted_manual_compaction_as_no_boundary_at_all` |
| reloads an aborted automatic compaction summary as nothing | `reloads_an_aborted_automatic_compaction_summary_as_nothing` |
| reloads a finish-error summary without an error object as a provider failure | `reloads_a_finish_error_summary_without_an_error_object_as_a_provider_failure` |
| reloads an incomplete summary as no boundary | `reloads_an_incomplete_summary_as_no_boundary` |
| returns an empty transcript when the session id is missing | `returns_an_empty_transcript_when_the_session_id_is_missing` |
| returns an empty transcript on SDK failures | `returns_an_empty_transcript_on_sdk_failures` |
| [TLV5-ADOPT.07-OPENCODE-UNIT-01] rejects invalid stored parts and recognized content payloads before retry | `rejects_invalid_stored_parts_and_recognized_content_payloads_before_retry` |
| restores submitted images from stored user file parts | `restores_submitted_images_from_stored_user_file_parts` |
| [TLV5-ADOPT.07-OPENCODE-UNIT-02] fails legacy import for a recorded session the provider cannot return | `fails_legacy_import_for_a_recorded_session_the_provider_cannot_return` |
| [TLV5-ADOPT.08-OPENCODE-NATIVE-UNIT-01] rejects invalid selected parts and recognized content payloads before retry | `rejects_invalid_selected_parts_and_recognized_content_payloads_before_retry` |
| preserves cancellation when the scoped session request rejects | `preserves_cancellation_when_the_scoped_session_request_rejects` |
| preserves cancellation when the scoped session request resolves with an error | `preserves_cancellation_when_the_scoped_session_request_resolves_with_an_error` |
| passes directory when loading transcript messages | `passes_directory_when_loading_transcript_messages` |
| normalizes stored glob and grep results to structured counts | `normalizes_stored_glob_and_grep_results_to_structured_counts` |

## idle-retirement.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| retires each instance 30 seconds after a catalog refresh becomes idle | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_each_instance_30_seconds_after_a_catalog_refresh_becomes_idle`. |
| starts the idle grace period after the last client lease finishes | `src/agents/opencode/opencode/tests/idle_retirement.rs` `starts_the_idle_grace_period_after_the_last_client_lease_finishes`. |
| does not retire while session creation is being admitted | `src/agents/opencode/opencode/tests/idle_retirement.rs` `does_not_retire_while_session_creation_is_being_admitted`. |
| does not retire an instance with an active turn | `src/agents/opencode/opencode/tests/idle_retirement.rs` `does_not_retire_an_instance_with_an_active_turn`. |
| retires after an unexpectedly aborted turn settles | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_after_an_unexpectedly_aborted_turn_settles`. |
| retires after a rejected prompt request settles the turn | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_after_a_rejected_prompt_request_settles_the_turn`. |
| retires after an acknowledged Stop | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_after_an_acknowledged_stop`. |
| retires after a rejected Stop settles a completed aborted prompt | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_after_a_rejected_stop_settles_a_completed_aborted_prompt`. |
| retires after a rejected Stop releases a deferred terminal from a failed prompt | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retires_after_a_rejected_stop_releases_a_deferred_terminal_from_a_failed_prompt`. |
| retains a settled session until its pending steering revert is applied | `src/agents/opencode/opencode/tests/idle_retirement.rs` `retains_a_settled_session_until_its_pending_steering_revert_is_applied`. |
## models.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| isolates the spawned server environment and disables provider-managed updates | recording `server-instance` (`buildOpenCodeServerEnv`). |
| starts OpenCode and lists models from configured providers | `integration-tests/tests/server/opencode-scripted-model.test.ts` "lists only the fake model, rejects a non-catalog model, and keeps all provider paths inside the fixture". |
| carries each model image capability from server capabilities with raw fallbacks | recording `model-catalog` (captured from this file). |
| downgrades effort against a cold catalog by discovering once per turn | `src/agents/opencode/model_discovery/tests.rs`: `downgrades_effort_against_a_cold_catalog_by_discovering_once_per_turn`. |
| carries declared thinking variants as ladder-ordered thinking modes | recording `model-catalog` (captured from this file). |
| falls back to provider.list when the SDK has no config.providers method | `src/agents/opencode/model_discovery/tests.rs`: `falls_back_to_provider_list_when_the_sdk_has_no_config_providers_method`. |
| deduplicates hanging model discovery and suppresses retries during cooldown | `src/agents/opencode/model_discovery/tests.rs`: `deduplicates_hanging_model_discovery_and_suppresses_retries_during_cooldown`. |
| retries model discovery after the cooldown expires | `src/agents/opencode/opencode/tests/models.rs`: `retries_model_discovery_after_the_cooldown_expires`. |
| returns cached models when a stale refresh times out | `src/agents/opencode/model_discovery/tests.rs`: `returns_cached_models_when_a_stale_refresh_times_out`. |
| marks startup failures unavailable and skips immediate retries | `src/agents/opencode/opencode/tests/models.rs`: `marks_startup_failures_unavailable_and_skips_immediate_retries`. |
| closes an instance that resolves after startup timed out | `src/agents/opencode/opencode/tests/models.rs`: `closes_an_instance_that_resolves_after_startup_timed_out`. |
| closes the SDK v2 server during shutdown | `src/agents/opencode/opencode/tests/models.rs`: `closes_the_sdk_v2_server_during_shutdown`. |
| closes an incompatible SDK instance before rejecting startup | `src/agents/opencode/opencode/tests.rs`: `closes_an_incompatible_sdk_instance_before_rejecting_startup`. |
| waits for and closes an instance that resolves during the shutdown grace window | `src/agents/opencode/opencode/tests/models.rs`: `waits_for_and_closes_an_instance_that_resolves_during_the_shutdown_grace_window`. |
| bounds shutdown when an instance factory ignores abort indefinitely | `src/agents/opencode/opencode/tests/models.rs`: `bounds_shutdown_when_an_instance_factory_ignores_abort_indefinitely`. |
## native-activity.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| uses a bounded OpenCode message read and reports its newest visible creation time | `src/agents/opencode/opencode/tests/native_activity.rs`: `uses_a_bounded_opencode_message_read_and_reports_its_newest_visible_creation_time`. |
## operation-routes.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| retires all routes and task descendants of only the released chat binding | `tests/pure/operation_routes.rs`: `retires_all_routes_and_task_descendants_of_only_the_released_chat_binding`. |
| does not let a delayed prompt binding replace a newer source route | `tests/pure/operation_routes.rs`: `does_not_let_a_delayed_prompt_binding_replace_a_newer_source_route`. |
| keeps named routes after a newer operation becomes the source | `tests/pure/operation_routes.rs`: `keeps_named_routes_after_a_newer_operation_becomes_the_source`. |
| lets the exact prompt echo claim a user message observed under the prior source | `tests/pure/operation_routes.rs`: `lets_the_exact_prompt_echo_claim_a_user_message_observed_under_the_prior_source`. |
| does not resolve unnamed events or cross session identity boundaries | `tests/pure/operation_routes.rs`: `does_not_resolve_unnamed_events_or_cross_session_identity_boundaries`. |
| [TLV5-L07.09-OPENCODE-UNIT-01] binds provider-generated continuations through inherited operation identity | `tests/pure/operation_routes.rs`: `binds_provider_generated_continuations_through_inherited_operation_identity`. |
| drops an unqualified provider continuation even when one session route exists | `tests/pure/operation_routes.rs`: `drops_an_unqualified_provider_continuation_even_when_one_session_route_exists`. |
| uses inherited operation metadata without guessing between concurrent request sources | `tests/pure/operation_routes.rs`: `uses_inherited_operation_metadata_without_guessing_between_concurrent_request_sources`. |
| retires the prior chat source only after a fresh session binds | `tests/pure/operation_routes.rs`: `retires_the_prior_chat_source_only_after_a_fresh_session_binds`. |
| removes only a failed pending route | `tests/pure/operation_routes.rs`: `removes_only_a_failed_pending_route`. |
| [TLV5-L07.10-OPENCODE-UNIT-01] retires every route when the provider event source closes | `tests/pure/operation_routes.rs`: `retires_every_route_when_the_provider_event_source_closes`. |
| binds only a routed task part child session without a session fallback | `tests/pure/operation_routes.rs`: `binds_only_a_routed_task_part_child_session_without_a_session_fallback`. |
| refuses child-session collisions and retires affiliations with the route | `tests/pure/operation_routes.rs`: `refuses_child_session_collisions_and_retires_affiliations_with_the_route`. |
| affiliates task descendants only through an already bound child parent | `tests/pure/operation_routes.rs`: `affiliates_task_descendants_only_through_an_already_bound_child_parent`. |
| recognizes only provider-marked automatic compaction control parts | `tests/pure/operation_routes.rs`: `recognizes_only_provider_marked_automatic_compaction_control_parts`. |
| recognizes only provider-marked automatic compaction continuation parts | `tests/pure/operation_routes.rs`: `recognizes_only_provider_marked_automatic_compaction_continuation_parts`. |
| adopts an automatic compaction control part and resolves its internal summary chain | `tests/pure/operation_routes.rs`: `adopts_an_automatic_compaction_control_part_and_resolves_its_internal_summary_chain`. |
| retires adopted compaction identities with their turn | `tests/pure/operation_routes.rs`: `retires_adopted_compaction_identities_with_their_turn`. |
| refuses malformed and colliding compaction identities without logging | `tests/pure/operation_routes.rs`: `refuses_malformed_and_colliding_compaction_identities_without_logging`. |
| preserves the metadata-inheritance collision warning | Not applicable: reaches the collision warning through accessors that return a different ID on each read, which a JSON value cannot express. |
## operation-routing.test.js

All counterparts are in `src/agents/opencode/opencode/tests/operation_routing.rs`.

| Original title | Rust counterpart |
| --- | --- |
| captures only the final HTTP assistant multipart response, independently of streamed parts | `captures_only_the_final_http_assistant_multipart_response_independently_of_streamed_parts` |
| [TLV5-L07.07-OPENCODE-UNIT-01] preserves an established operation when a replacement start fails | `preserves_an_established_operation_when_a_replacement_start_fails` |
| [TLV5-L07.05-OPENCODE-UNIT-01] logs and drops output without an operation identity | `logs_and_drops_output_without_an_operation_identity` |
| quietly drops fork replay from unknown sessions but warns for managed sessions | `quietly_drops_fork_replay_from_unknown_sessions_but_warns_for_managed_sessions` |
| [TLV5-PERM.09-OPENCODE-UNIT-01] logs and drops a permission without an operation identity | `logs_and_drops_a_permission_without_an_operation_identity` |
| logs and drops a question without an operation identity | `logs_and_drops_a_question_without_an_operation_identity` |
| routes an OpenCode question and retains its capability after a failed reply | `routes_an_open_code_question_and_retains_its_capability_after_a_failed_reply` |
| rejects an OpenCode question when the generic question response is skipped | `rejects_an_open_code_question_when_the_generic_question_response_is_skipped` |
| rejects an owned question that has no renderable prompts | `rejects_an_owned_question_that_has_no_renderable_prompts` |
| treats a missing unrenderable-question request as already settled | `treats_a_missing_unrenderable_question_request_as_already_settled` |
| treats a missing manual-bypass permission request as already settled | `treats_a_missing_manual_bypass_permission_request_as_already_settled` |
| routes a task child permission through its exact parent operation and hides child output | `routes_a_task_child_permission_through_its_exact_parent_operation_and_hides_child_output` |
| routes a task child question through its exact parent operation | `routes_a_task_child_question_through_its_exact_parent_operation` |
| reports a turn steerable once OpenCode records its prompt | `reports_a_turn_steerable_once_opencode_records_its_prompt` |
| [TLV5-L07.03-OPENCODE-UNIT-01] publishes late named rows and permissions through the operation that produced them | `publishes_late_named_rows_and_permissions_through_the_operation_that_produced_them` |
| drops old session-scoped terminal events after a successor binds | `drops_old_session_scoped_terminal_events_after_a_successor_binds` |
| retires the exact permission capability after an ambiguous forward | `retires_the_exact_permission_capability_after_an_ambiguous_forward` |
| [TLV5-PERM.01-OPENCODE-UNIT-01] [TLV5-PERM.04-OPENCODE-UNIT-01] keeps reused provider permission ids bound to separate decision capabilities | `keeps_reused_provider_permission_ids_bound_to_separate_decision_capabilities` |
| [TLV5-L07.04-OPENCODE-UNIT-01] does not cross-route equal provider message identities from different sessions | `does_not_cross_route_equal_provider_message_identities_from_different_sessions` |
| publishes separate automatic boundaries while hiding compaction summary chains | `publishes_separate_automatic_boundaries_while_hiding_compaction_summary_chains` |
| keeps an automatic summary failure internal when the prompt fails | `keeps_an_automatic_summary_failure_internal_when_the_prompt_fails` |
| routes a post-compaction answer and hides provider-created user bookkeeping | `routes_a_post_compaction_answer_and_hides_provider_created_user_bookkeeping` |
| drops compaction parts without a session or an observed prompt exactly once | `drops_compaction_parts_without_a_session_or_an_observed_prompt_exactly_once` |
| drops compaction parts for completed and aborted sessions exactly once | `drops_compaction_parts_for_completed_and_aborted_sessions_exactly_once` |
| does not adopt into another session after the owning route retires | `does_not_adopt_into_another_session_after_the_owning_route_retires` |
| drops malformed compaction identities once without transcript content | `drops_malformed_compaction_identities_once_without_transcript_content` |
| logs one fixed warning when compaction identities collide | `logs_one_fixed_warning_when_compaction_identities_collide` |

## permission-dispatch.test.ts

| Original title | Rust counterpart |
| --- | --- |
| permits retry when the permission client fails before dispatch | `src/agents/opencode/permissions/tests.rs`: `permission_client_failure_before_dispatch_allows_retry`. |
| does not cancel an ambiguous answer after dispatch when the session settles | `src/agents/opencode/permissions/tests.rs`: `permission_failure_after_dispatch_does_not_cancel_at_settlement`. |

## permissions.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| returns "once" for allow=true, alwaysAllow=false | `tests/pure/permissions.rs`: `returns_once_for_allow_true_always_allow_false`. |
| returns "always" for allow=true, alwaysAllow=true | `tests/pure/permissions.rs`: `returns_always_for_allow_true_always_allow_true`. |
| returns "reject" for allow=false, alwaysAllow=false | `tests/pure/permissions.rs`: `returns_reject_for_allow_false_always_allow_false`. |
| returns "reject" for allow=false, alwaysAllow=true | `tests/pure/permissions.rs`: `returns_reject_for_allow_false_always_allow_true`. |
| returns "reject" for null decision | `tests/pure/permissions.rs`: `returns_reject_for_null_decision`. |
| returns "reject" for undefined decision | `tests/pure/permissions.rs`: `returns_reject_for_undefined_decision`. |
| coerces truthy allow to "once" | `tests/pure/permissions.rs`: `coerces_truthy_allow_to_once`. |
| extracts V2 permission.asked event | `tests/pure/permissions.rs`: `extracts_v2_permission_asked_event`. |
| falls back to id when requestID is missing | `tests/pure/permissions.rs`: `falls_back_to_id_when_request_id_is_missing`. |
| returns null for missing requestID and id | `tests/pure/permissions.rs`: `returns_null_for_missing_request_id_and_id`. |
| returns null for non-permission.asked event type | `tests/pure/permissions.rs`: `returns_null_for_non_permission_asked_event_type`. |
| returns null for session.created event | `tests/pure/permissions.rs`: `returns_null_for_session_created_event`. |
| defaults arrays and objects when absent | `tests/pure/permissions.rs`: `defaults_arrays_and_objects_when_absent`. |
| coerces non-array patterns to empty array | `tests/pure/permissions.rs`: `coerces_non_array_patterns_to_empty_array`. |
| maps ambient permission names to request-permissions tool use | `tests/pure/permissions.rs`: `maps_ambient_permission_names_to_request_permissions_tool_use`. |
| maps plan_enter to EnterPlanMode | `tests/pure/permissions.rs`: `maps_plan_enter_to_enter_plan_mode`. |
| uses UnknownToolUseMessage only when permission identity is missing | `tests/pure/permissions.rs`: `uses_unknown_tool_use_message_only_when_permission_identity_is_missing`. |
| maps bypassPermissions across all OpenCode permission keys | `tests/pure/permissions.rs`: `maps_bypass_permissions_across_all_opencode_permission_keys`. |
| includes external_directory in bypassPermissions | `tests/pure/permissions.rs`: `includes_external_directory_in_bypass_permissions`. |
| denies native plan transitions in bypassPermissions | `tests/pure/permissions.rs`: `denies_native_plan_transitions_in_bypass_permissions`. |
| emits ask rules for default mode | `tests/pure/permissions.rs`: `emits_ask_rules_for_default_mode`. |
| emits default ask rules for manual bypass mode | `tests/pure/permissions.rs`: `emits_default_ask_rules_for_manual_bypass_mode`. |
| falls back to default mode for unknown mode | `tests/pure/permissions.rs`: `falls_back_to_default_mode_for_unknown_mode`. |
| passes comprehensive bypass permission rules at session creation | `src/agents/opencode/opencode/tests/operation_routing/permissions.rs`: `passes_comprehensive_bypass_permission_rules_at_session_creation`. |
| auto-replies once for manual bypass permission events without emitting a permission row | `src/agents/opencode/opencode/tests/operation_routing/permissions.rs`: `auto_replies_once_for_manual_bypass_permission_events_without_emitting_a_permission_row`. |
| drops and warns for a permission naming a message outside its turn | `src/agents/opencode/opencode/tests/operation_routing/permissions.rs`: `drops_and_warns_for_a_permission_naming_a_message_outside_its_turn`. |
| isolates a failed manual bypass reply without stalling the global event stream | `src/agents/opencode/opencode/tests/operation_routing/permissions.rs`: `isolates_a_failed_manual_bypass_reply_without_stalling_the_global_event_stream`. |
## project-path.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| moves the provider session and rolls it back without replacing the native binding | `src/agents/opencode/project_path.rs`: `moves_the_provider_session_and_rolls_it_back_without_replacing_the_native_binding`. |
| updates an unstarted chat without starting OpenCode | `src/agents/opencode/project_path.rs`: `updates_an_unstarted_chat_without_starting_opencode`. |
| classifies provider destination mismatch without retry | `src/agents/opencode/project_path.rs`: `classifies_provider_destination_mismatch_without_retry`. |
| reports move timeouts as an unknown retryable outcome | `src/agents/opencode/project_path.rs`: `reports_move_timeouts_as_an_unknown_retryable_outcome`. |
| classifies missing sessions and missing move endpoints | `src/agents/opencode/project_path.rs`: `classifies_missing_sessions_and_missing_move_endpoints`. |
| omits moveChanges and updates cached request scope after a move | `integration-tests/tests/server/opencode-project-path-relocation.test.ts` "moves across worktree roots and nested paths without touching dirty files". |
| rejects an SDK without the move-session capability | `src/agents/opencode/project_path.rs` `classifies_missing_sessions_and_missing_move_endpoints` carries this title under another name; it still needs the original's name. |
## prompt.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| keeps the operation identity on a single text part without attachments | `tests/pure/prompt.rs`: `keeps_the_operation_identity_on_a_single_text_part_without_attachments`. |
| appends image attachments as provider-owned file parts with data URLs | `tests/pure/prompt.rs`: `appends_image_attachments_as_provider_owned_file_parts_with_data_urls`. |
| drops non-image attachment kinds | `tests/pure/prompt.rs`: `drops_non_image_attachment_kinds`. |
| carries the resolved thinking variant next to the model | `tests/pure/prompt.rs`: `carries_the_resolved_thinking_variant_next_to_the_model`. |
| omits the variant field when no thinking variant resolved | `tests/pure/prompt.rs`: `omits_the_variant_field_when_no_thinking_variant_resolved`. |
## questions.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| extracts the routed provider request fields | `tests/pure/questions.rs`: `extracts_the_routed_provider_request_fields`. |
| rejects malformed question events | `tests/pure/questions.rs`: `rejects_malformed_question_events`. |
| maps selected option identities to ordered OpenCode answer labels | `tests/pure/questions.rs`: `maps_selected_option_identities_to_ordered_opencode_answer_labels`. |
| maps denial and Skip to rejection | `tests/pure/questions.rs`: `maps_denial_and_skip_to_rejection`. |
| refuses an allow decision without canonical question answers | `tests/pure/questions.rs`: `refuses_an_allow_decision_without_canonical_question_answers`. |
| refuses provider answers containing an $expected | `tests/pure/questions.rs` `refuses_provider_answers_containing_an_unknown_identity` carries this title under another name; it still needs the original's name. |
## server-death.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| settles termination once with the first outcome when exit and error both arrive | `src/agents/opencode/server_instance.rs` `settles_termination_once_with_the_first_outcome_when_exit_and_error_both_arrive`. Rust observes one child wait outcome, not separate Node events. |
| settles termination with the error outcome when error arrives first | `src/agents/opencode/server_instance.rs` `settles_termination_with_the_error_outcome_when_error_arrives_first`. Rust observes one child wait outcome, not separate Node events. |
| ignores a late discovery failure from a death-retired generation | `src/agents/opencode/opencode/tests/server_death.rs` `ignores_a_late_discovery_failure_from_a_death_retired_generation`. |
| preserves an armed cooldown when a deliberate close kills a live process | `src/agents/opencode/opencode/tests.rs` `preserves_an_armed_cooldown_when_a_deliberate_close_kills_a_live_process`. |
| disarms a cooldown when cleanup closes an already-dead process | `src/agents/opencode/opencode/tests/server_death.rs` `disarms_a_cooldown_when_cleanup_closes_an_already_dead_process`. |
| fences ${admission} when %s discovery crosses death | `src/agents/opencode/opencode/tests/server_death.rs` `fences_admission_when_discovery_crosses_death` (six combinations of start, resume, and one-shot with resolved or rejected discovery). |
| preserves the replacement turn waiter when retired discovery finishes late | `src/agents/opencode/opencode/tests/server_death.rs` `preserves_the_replacement_turn_waiter_when_retired_discovery_finishes_late`. |
| waits for the turn terminal when the stream fails during discovery | `src/agents/opencode/opencode/tests/server_death.rs` `waits_for_the_turn_terminal_when_the_stream_fails_during_discovery`. |
| publishes exactly one failure when a provider error terminal races the death | `src/agents/opencode/opencode/tests/server_death.rs` `publishes_exactly_one_failure_when_a_provider_error_terminal_races_the_death`. |
| skips quiescence for a session whose provider work died with the process | `src/agents/opencode/opencode/tests/server_death.rs` `skips_quiescence_for_a_session_whose_provider_work_died_with_the_process`. |
| retains a created session for the replacement when cleanup hits the dead endpoint | `src/agents/opencode/opencode/tests/server_death.rs` `retains_a_created_session_for_the_replacement_when_cleanup_hits_the_dead_endpoint`. |
| fences a one-shot query whose session creation crosses the death | `src/agents/opencode/opencode/tests.rs` `fences_a_one_shot_query_whose_session_creation_crosses_the_death`. |
| never arms the cooldown when stale-cleanup deletion would hang | `src/agents/opencode/opencode/tests/server_death.rs` `never_arms_the_cooldown_when_stale_cleanup_deletion_would_hang`. |
| rejects a native fork while the source session is running a compaction | `src/agents/opencode/opencode/tests/server_death.rs` `rejects_a_native_fork_while_the_source_session_is_running_a_compaction`. |
| fails a manual compaction turn once when the server dies during summarize | `src/agents/opencode/opencode/tests/server_death.rs` `fails_a_manual_compaction_turn_once_when_the_server_dies_during_summarize`. |
## session-activation.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| activates after admission and before prompt dispatch | `src/agents/opencode/opencode/tests/session_activation.rs` `activates_after_admission_and_before_prompt_dispatch`. |
| deletes the unannounced session when start fails before activation | `src/agents/opencode/opencode/tests/session_activation.rs` `deletes_the_unannounced_session_when_start_fails_before_activation`. |
| fences session activation when shutdown crosses session creation | `src/agents/opencode/opencode/tests/session_activation.rs` `fences_session_activation_when_shutdown_crosses_session_creation`. |
## session-identity-plugin.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| uses each shell invocation session ID without retaining another call | Not applicable: runs the plugin's `shell.env` hook: the plugin stays JavaScript and the original's test keeps covering it. |
| removes inherited and prior values when an invocation has no session ID | Not applicable: runs the plugin's `shell.env` hook: the plugin stays JavaScript and the original's test keeps covering it. |
| adds the Garcon plugin without inherited inline content | `tests/pure/session_identity_plugin.rs`: `adds_the_garcon_plugin_without_inherited_inline_content`. |
| treats blank inherited inline content as absent | `tests/pure/session_identity_plugin.rs`: `treats_blank_inherited_inline_content_as_absent`. |
| preserves JSONC fields, string plugins, and plugin tuples | `tests/pure/session_identity_plugin.rs`: `preserves_jsonc_fields_string_plugins_and_plugin_tuples`. |
| does not duplicate an identical Garcon plugin tuple | `tests/pure/session_identity_plugin.rs`: `does_not_duplicate_an_identical_garcon_plugin_tuple`. |
| preserves URL-sensitive path characters through a file URL | `tests/pure/session_identity_plugin.rs`: `preserves_url_sensitive_path_characters_through_a_file_url`. |
| fails clearly for $description | `tests/pure/session_identity_plugin.rs` `fails_clearly_for_invalid_inherited_configuration` carries this title under another name; it still needs the original's name. |
| removes ambient identity and pure mode while preserving merged configuration | `tests/pure/session_identity_plugin.rs`: `removes_ambient_identity_and_pure_mode_while_preserving_merged_configuration`. |
| removes case-insensitive ambient aliases on Windows | `tests/pure/session_identity_plugin.rs`: `removes_case_insensitive_ambient_aliases_on_windows`. |
| resolves the checked-in plugin through an absolute file URL | `tests/pure/session_identity_plugin.rs` `resolves_the_plugin_through_an_absolute_file_url` carries this title under another name; it still needs the original's name. |
| includes the dependency-free plugin in the compiled pre-main artifact | `tests/pure/session_identity_plugin.rs` `includes_the_dependency_free_plugin_in_the_build` carries this title under another name; it still needs the original's name. |
## session-status.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| releases an %s session without stopping the shared server | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `releases_an_idle_or_active_session_without_stopping_the_shared_server`. |
| keeps failed native cleanup retryable without restarting the shared server | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `keeps_failed_native_cleanup_retryable_without_restarting_the_shared_server`. |
| publishes one titled retry notice per scheduled attempt | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `publishes_one_titled_retry_notice_per_scheduled_attempt`. |
| ignores busy and idle statuses, foreign sessions, and completed turns | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `ignores_busy_and_idle_statuses_foreign_sessions_and_completed_turns`. |
| reads the typed retry arm and rejects everything else | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `reads_the_typed_retry_arm_and_rejects_everything_else`. |
| tolerates a missing attempt and an unusable next timestamp | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `tolerates_a_missing_attempt_and_an_unusable_next_timestamp`. |
| composes attempt and next-attempt clauses without duplicated periods | `src/agents/opencode/opencode/tests/operation_routing/session_status.rs`: `composes_attempt_and_next_attempt_clauses_without_duplicated_periods`. |
## single-query-effort.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| maps explicit generic effort onto the prompt variant | `src/agents/opencode/opencode/tests.rs` `one_shot_disables_tools_resolves_effort_and_deletes_its_session` carries this title under another name; it still needs the original's name. Suite `integration-tests/tests/server/opencode-scripted-effort.test.ts` "carries a declared effort mode onto the provider request". |
| omits the variant for the default none mode | `src/agents/opencode/opencode/tests.rs` `one_shot_disables_tools_resolves_effort_and_deletes_its_session` carries this title under another name; it still needs the original's name. Suite `integration-tests/tests/server/opencode-scripted-effort.test.ts` "omits the reasoning control for the default none mode". |
## steering.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| uses promptAsync as literal same-turn steering and waits for its exact provider part | `src/agents/opencode/opencode/tests/steering.rs` `uses_prompt_async_as_literal_same_turn_steering_and_waits_for_its_exact_provider_part`. |
| defers idle settlement while delivery preparation is in flight | `src/agents/opencode/opencode/tests/steering.rs` `defers_idle_settlement_while_delivery_preparation_is_in_flight`. |
| keeps accepted-steering specificity and quiesces before recovery | `src/agents/opencode/opencode/tests/steering.rs` `keeps_accepted_steering_specificity_and_quiesces_before_recovery`. |
| quiesces an unconfirmed steering delivery before the next turn | `src/agents/opencode/opencode/tests/steering.rs` `quiesces_an_unconfirmed_steering_delivery_before_the_next_turn`. |
| retires the provider process after an unconfirmed steer on a finished turn | `src/agents/opencode/opencode/tests/steering.rs` `retires_the_provider_process_after_an_unconfirmed_steer_on_a_finished_turn`. |
| fences %s cleanup when the replacement starts %s quiescence settles | `src/agents/opencode/opencode/tests/steering.rs` `fences_cleanup_when_the_replacement_starts_quiescence_settles` (resume and compact admission, each with the replacement starting before and after quiescence settles). |
| preserves an accepted steering revert across provider process retirement | `src/agents/opencode/opencode/tests/steering.rs` `preserves_an_accepted_steering_revert_across_provider_process_retirement`. |
| reports a provider rejection after delivery preparation without accepting it | `src/agents/opencode/opencode/tests/steering.rs` `reports_a_provider_rejection_after_delivery_preparation_without_accepting_it`. |
| rejects a target captured for a previous turn | `src/agents/opencode/opencode/tests/steering.rs` `rejects_a_target_captured_for_a_previous_turn`. |
| reverts accepted but unconsumed steering before a post-stop turn | `src/agents/opencode/opencode/tests/steering.rs` `reverts_accepted_but_unconsumed_steering_before_a_post_stop_turn`. |
| quiesces a stopped turn before its delayed abort handle reaches the runtime | `src/agents/opencode/opencode/tests/steering.rs` `quiesces_a_stopped_turn_before_its_delayed_abort_handle_reaches_the_runtime`. |
| re-arms quiescence when a late steering acknowledgement remains unconsumed | `src/agents/opencode/steering/tests.rs` `re_arms_quiescence_when_a_late_steering_acknowledgement_remains_unconsumed`. |
| does not re-arm quiescence after an acknowledged Stop | `src/agents/opencode/steering/tests.rs` `does_not_re_arm_quiescence_after_an_acknowledged_stop`. |
## thinking-variant.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| keeps recognized effort names in ladder order | `tests/pure/thinking_variant.rs`: `keeps_recognized_effort_names_in_ladder_order`. |
| keeps a literal none variant ahead of ladder modes | `tests/pure/thinking_variant.rs`: `keeps_a_literal_none_variant_ahead_of_ladder_modes`. |
| returns undefined without recognized names | `tests/pure/thinking_variant.rs`: `returns_undefined_without_recognized_names`. |
| omits a variant for the default none mode unless the model declares none | `tests/pure/thinking_variant.rs`: `omits_a_variant_for_the_default_none_mode_unless_the_model_declares_none`. |
| passes an exact declared mode through | `tests/pure/thinking_variant.rs`: `passes_an_exact_declared_mode_through`. |
| passes the mode through when the declared set is unknown | `tests/pure/thinking_variant.rs`: `passes_the_mode_through_when_the_declared_set_is_unknown`. |
| steps a request above the declared ceiling down to the highest declared mode | `tests/pure/thinking_variant.rs`: `steps_a_request_above_the_declared_ceiling_down_to_the_highest_declared_mode`. |
| omits a variant when the model declares no ladder modes | `tests/pure/thinking_variant.rs`: `omits_a_variant_when_the_model_declares_no_ladder_modes`. |
## tool-result-converter.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| maps glob output paths and metadata count | recording `tool-result-converter` (captured from this file). |
| maps empty glob results without inventing filenames | recording `tool-result-converter` (captured from this file). |
| drops the glob truncation note and trusts metadata count | recording `tool-result-converter` (captured from this file). |
| maps grep path headings and metadata matches | recording `tool-result-converter` (captured from this file). |
| falls back to parsed paths when glob metadata is absent | recording `tool-result-converter` (captured from this file). |
| passes through non-search outputs as raw text | recording `tool-result-converter` (captured from this file). |
| normalizes tool names case-insensitively | recording `tool-result-converter` (captured from this file). |
| accepts raw string state without object wrapper | recording `tool-result-converter` (captured from this file). |
| accepts glob-tool-use canonical tool type | recording `tool-result-converter` (captured from this file). |
| accepts grep-tool-use and falls back to parsed match count from header | recording `tool-result-converter` (captured from this file). |
| preserves paths with parentheses that are not truncation notes | recording `tool-result-converter` (captured from this file). |
| does not parse paths out of error-state search output | recording `tool-result-converter` (captured from this file). |
| maps glob filenames array fast-path with top-level count | recording `tool-result-converter` (captured from this file). |
| handles CRLF and array-valued outputs | recording `tool-result-converter` (captured from this file). |
| dedupes repeated grep headings while preserving metadata count | recording `tool-result-converter` (captured from this file). |
## tool-use-converter.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| maps Bash with command from state.input | recording `tool-use-converter` (captured from this file). |
| maps Read with file_path | recording `tool-use-converter` (captured from this file). |
| maps Edit with diff fields | recording `tool-use-converter` (captured from this file). |
| maps Write with file_path | recording `tool-use-converter` (captured from this file). |
| maps TodoWrite with todos | recording `tool-use-converter` (captured from this file). |
| maps EnterPlanMode | recording `tool-use-converter` (captured from this file). |
| maps ExitPlanMode with plan | recording `tool-use-converter` (captured from this file). |
| maps question into the generic ask-user-question tool-use type | recording `tool-use-converter` (captured from this file). |
| keeps repeated question prompts and option labels independently addressable | recording `tool-use-converter` (captured from this file). |
| maps every pinned OpenCode built-in to an explicit shared tool type | recording `tool-use-converter` (captured from this file). |
| preserves current OpenCode apply_patch, task resume, and execute inputs | recording `tool-use-converter` (captured from this file). |
| falls back to Unknown for malformed question input | recording `tool-use-converter` (captured from this file). |
| refuses a question array when any provider prompt is unrenderable | recording `tool-use-converter` (captured from this file). |
| maps custom and plugin tools to the explicit external tool contract | recording `tool-use-converter` (captured from this file). |
| uses fallback id from part.id when callID is missing | recording `tool-use-converter` (captured from this file). |
| handles null part gracefully | recording `tool-use-converter` (captured from this file). |
| handles missing state.input | recording `tool-use-converter` (captured from this file). |
| preserves non-object state.input as { raw: value } | recording `tool-use-converter` (captured from this file). |
| parses JSON-string state.input that resolves to object | recording `tool-use-converter` (captured from this file). |
| handles non-string tool name without throwing | recording `tool-use-converter` (captured from this file). |
## turn-events.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| clears retired-turn control state when a successor activates | `tests/pure/turn_events.rs`: `clears_retired_turn_control_state_when_a_successor_activates`. |
| derives quiescence from incomplete prompts and uncertain steering | `tests/pure/turn_events.rs`: `derives_quiescence_from_incomplete_prompts_and_uncertain_steering`. |
## turn-failure.test.js

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| excludes automatic compaction summaries from failure attribution | `tests/pure/turn_failure.rs`: `excludes_automatic_compaction_summaries_from_failure_attribution`. |
