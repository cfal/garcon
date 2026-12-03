# Unit coverage dispositions

`tests/runtime/process_exit.rs`: `shutdown_joins_current_and_previously_retired_native_writers`
holds real fixture children through native shutdown, including after session release.
`shutdown_retires_the_provisional_source_before_it_can_activate` covers the child before session discovery.
`src/factory_cli/tests.rs`: `a_native_path_discovery_finishing_after_shutdown_cannot_activate`
holds the path lookup across shutdown to exercise the late callback fence.
`shutdown_reports_lost_registered_and_provisional_exit_observations` checks
that shutdown reports both kinds of child when their exit observers fail.

One row per original unit test file owned by `garcon-agent-factory`, relative to the
repository root. `Tests` counts the declarations in the file. A status is
`tests`, `recording`, `suite`, `not applicable` or `unreviewed`; see
`docs/rust/README.md`, "Unit coverage dispositions". Rust paths are relative to this
crate. A Rust test that ports an original title carries that title in snake case,
with a parameterized title's placeholder removed. `Missing` lists the original
titles that have no Rust test of that name; a file named with its test count
stands for the original file without carrying every title by name.

Raw cancellation-token checks use
[`garcon-agents-common::execution::admission::check_signal`](../../garcon-agents-common/src/execution/admission.rs).
The provider tests below still exercise their original cancellation boundaries.

Static fallback models use
[`garcon-agents-common::catalog::model_catalog::static_model_options`](../../garcon-agents-common/src/catalog/model_catalog.rs).

The single-query adapter uses the common CLI option assembly in
[`single_query_control.rs`](../../garcon-agents-common/src/shared/single_query_control.rs)
with its provider-specific `cwd` directory field.

Diagnostic tests use the common
[`RecordingLogger`](../../garcon-agents-common/src/test_support/recording_logger.rs)
through the existing `test-support` feature.

The release and retirement tests exercise the shared
[`cli_session_table`](../../garcon-agents-common/src/lifecycle/cli_session_table.rs).
`rejects_a_cross_chat_native_session_collision_without_rebinding_either_publisher`
also checks that rolling back a rejected start preserves the established binding.

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/legacy/server-agents/factory/src/__tests__/legacy-history-import.test.js | 3 | tests | `tests/history_import.rs`: `tlv5_adopt_07_factory_read_failure_unit_01_retries_the_same_source_after_an_unreadable_legacy_file`, `tlv5_adopt_07_factory_unit_01_rejects_invalid_events_and_recognized_content_payloads_before_retry`, `tlv5_adopt_08_factory_native_unit_01_rejects_selected_source_failures_and_incomplete_content_payloads`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/auth.test.js | 2 | tests | `tests/leaves.rs`: `treats_factory_api_key_as_authenticated`, `checks_auth_artifacts_under_factory_home_override`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/env.test.js | 2 | tests | `tests/leaves.rs`: `disables_droid_auto_update_without_enabling_airgap_by_default`, `enables_airgap_only_when_requested_for_custom_model_execution`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/factory-paths.test.js | 2 | tests | `tests/leaves.rs`: `uses_the_default_factory_home_under_the_os_home_directory`, `honors_factory_home_override_as_droid_home_base`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/factory-text.test.js | 3 | tests | `tests/leaves.rs`: `keeps_only_visible_assistant_text_after_droid_hidden_thinking`, `drops_hidden_only_assistant_text`, `identifies_factory_system_reminders`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/history-loader-long.test.js | 1 | tests | `src/history_loader.rs`: `load_every_message_without_holding_the_event_loop_for_the_whole_session`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/history-loader.test.js | 5 | tests | `tests/history_loader.rs`: `normalizes_persisted_factory_session_messages_into_visible_canonical_messages`, `keeps_malformed_native_transcript_content_out_of_diagnostics`, `names_a_record_that_is_not_json_without_echoing_it_when_loading_strictly`, `names_a_discovery_index_that_is_not_json_without_echoing_it`, `finds_factory_session_files_under_factory_home_override`. `tests/runtime.rs` compares the loader with the original through `tests/oracles/history.ts`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/models.test.js | 2 | tests | `tests/leaves.rs`: `parses_hosted_and_custom_models_from_droid_help_without_airgap`, `falls_back_to_static_models_when_droid_help_fails`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/native-activity.test.js | 1 | tests | `tests/leaves.rs`: `reports_the_newest_visible_factory_message_and_ignores_hidden_messages`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/process-exit.test.ts | 0 | tests | Declares no test of its own: imports `processExitConformance`. Covers it in `tests/runtime.rs` (`release_during_admission_prevents_a_late_spawn`, `a_real_child_exiting_before_reading_a_large_prompt_reports_its_exit_code`), `src/factory_cli/tests.rs` (`escalates_retains_unconfirmed_admission_and_recovers_on_late_exit`), and `tests/runtime/process_exit.rs` (`fences_another_turn_until_exit_independent_of_stdout_eof`, `cancels_a_resume_waiting_for_termination_without_spawning`, `claims_one_session_when_two_resumes_finish_preparation_together`, `a_rejected_stdin_write_fails_launch_and_fences_the_child_until_exit`, `an_exited_child_retains_its_exit_diagnostic_when_the_launch_write_rejects`, `admission_cancellation_terminates_a_child_with_a_pending_launch_write`). The imported public lifecycle fixture runs the same child script as `public_lifecycle_purges_idle_sources_and_shuts_down_the_live_peer` in `tests/runtime/process_exit.rs`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/runtime.test.js | 22 | tests | `tests/runtime.rs`: `releases_session_sources_without_killing_a_sibling`, `does_not_spawn_after_admission_closes_during_asynchronous_setup`, `resolves_startsession_on_system_init_before_the_turn_finishes`, `resolves_startsession_to_the_real_factory_jsonl_path_when_available`, `rejects_startsession_when_factory_does_not_expose_a_real_jsonl_path`, `tlv5_l07_07_factory_unit_01_preserves_an_established_source_when_a_fresh_session_fails_to_spawn`, `rejects_a_cross_chat_native_session_collision_without_rebinding_either_publisher`, `enables_factory_airgap_for_custom_model_sessions`, `enables_factory_airgap_for_custom_model_one_shot_execution`, `does_not_enable_factory_airgap_for_hosted_model_one_shot_execution`, `names_a_one_shot_reply_that_is_not_json_without_echoing_it`, `forwards_exact_one_shot_effort_without_the_interactive_fallback_ladder`, `continues_an_existing_session_and_emits_assistant_messages`, `keeps_malformed_output_and_stderr_content_out_of_diagnostics`, `tlv5_l07_06_factory_unit_01_keeps_a_prior_process_bound_to_its_publisher_until_that_source_closes`, `tlv5_l07_08_factory_unit_01_contains_a_closed_prior_publisher_without_disturbing_the_current_turn`, `rolls_back_a_synchronous_resume_spawn_failure_so_the_session_can_retry`, `kills_and_rolls_back_a_process_whose_prompt_write_fails_synchronously`, `keeps_custom_model_resume_online_while_preserving_the_model_argument`, `does_not_add_factory_unsafe_bypass_flags_for_manual_bypass`. `src/factory_cli/tests.rs`: `drains_stdout_while_native_path_discovery_is_held_and_routes_queued_events_in_order`, `bounds_native_path_discovery_and_aborts_the_recursive_lookup_on_timeout`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/tool-use-converter.test.js | 4 | recording | Recording `tool-use-converter` (79 cases) of the Factory converter, replayed by `tests/tool_use_cases.rs`: `recorded_factory_tool_uses_match`. |
| server/legacy/server-agents/factory/src/agents/factory/__tests__/transcript-source.test.js | 4 | tests | `tests/leaves.rs`: `loads_real_factory_native_paths_directly`, `does_not_load_factory_messages_without_a_real_native_path`, `resolves_real_paths_when_droid_can_find_the_session_file`, `returns_null_when_no_factory_jsonl_path_is_available`. |
