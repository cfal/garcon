# Unit coverage dispositions

`tests/runtime/process_exit.rs`: `shutdown_joins_current_and_previously_retired_native_writers`
holds real fixture children through native shutdown, including after session release.
`shutdown_joins_thread_creation_without_activating_or_launching_a_turn` holds the pre-session
writer until shutdown signals it and then confirms exit before releasing the runtime.
`src/amp_cli/tests.rs`: `shutdown_reports_lost_current_and_retired_exit_observations`
requires a typed error for both a current and a previously retired child.

One row per original unit test file owned by `garcon-agent-amp`, relative to the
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
[`cli_session_table`](../../garcon-agents-common/src/lifecycle/cli_session_table.rs)
lookup and source collection while keeping stdin and steering settlement in Amp.

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server/legacy/server-agents/amp/src/__tests__/integration-contract.test.js | 1 | tests | `tests/conformance.rs`: `exposes_current_amp_modes_without_a_duplicate_mode_setting`. |
| server/legacy/server-agents/amp/src/__tests__/legacy-history-import.test.js | 3 | tests | `tests/history_import.rs`: `tlv5_adopt_07_amp_read_failure_unit_01_retries_the_same_source_after_a_provider_read_failure`, `tlv5_adopt_07_amp_unit_01_retries_the_same_source_after_invalid_content_parts`, `tlv5_adopt_08_amp_native_unit_01_distinguishes_valid_empty_native_history_from_selected_thread_failures`. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/history-loader-long.test.js | 1 | tests | `src/history_loader.rs`: `convert_every_message_without_holding_the_event_loop_for_the_whole_thread`. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/history-loader.test.js | 1 | tests | `tests/history_loader.rs`: `normalizes_amp_export_messages_into_chat_messages`. `tests/runtime.rs` compares the loader with the original through `tests/oracles/history.ts`. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/process-exit.test.ts | 2 | tests | `tests/runtime.rs`: `admission_cancellation_rejects_a_real_blocked_pipe_write_after_child_exit` and `a_pending_write_remains_reachable_by`. Covers the imported `processExitConformance` titles in `tests/runtime.rs` (`release_during_admission_prevents_a_late_spawn`, `a_real_child_exiting_before_reading_a_large_prompt_reports_its_exit_code`), `src/amp_cli/tests.rs` (`escalates_retains_unconfirmed_admission_and_recovers_on_late_exit`), and `tests/runtime/process_exit.rs` (`fences_another_turn_until_exit_independent_of_stdout_eof`, `cancels_a_resume_waiting_for_termination_without_spawning`, `claims_one_session_when_two_resumes_finish_preparation_together`, `a_rejected_stdin_write_fails_launch_and_fences_the_child_until_exit`, `an_exited_child_retains_its_exit_diagnostic_when_the_launch_write_rejects`, `admission_cancellation_terminates_a_child_with_a_pending_launch_write`). The imported public lifecycle fixture runs the same child script as `public_lifecycle_purges_idle_sources_and_shuts_down_the_live_peer` in `tests/runtime/process_exit.rs`. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/runtime.test.js | 13 | tests | `tests/runtime.rs`: `releases_session_sources_without_killing_a_sibling`, `passes_only_the_current_mode_to_one_shot_amp_execution`, `reports_the_run_steerable_once_its_amp_process_is_registered`, `publishes_amp_web_inputs_suppresses_local_echoes_and_acknowledges_steering`, `resolves_startsession_on_thread_init_before_the_turn_finishes`, `keeps_malformed_output_and_stderr_content_out_of_diagnostics`, `kills_and_rolls_back_a_process_whose_prompt_write_fails_synchronously`, `tlv5_l07_07_amp_unit_01_retires_an_established_source_only_after_a_fresh_session_starts_successfully`, `rejects_a_native_thread_collision_without_disturbing_the_original_chat`, `marks_aborted_sessions_safely_and_allows_a_later_resume_on_the_same_thread`, `tlv5_l07_06_amp_unit_01_routes_trailing_output_from_a_prior_process_through_its_original_operation`, `tlv5_l07_08_amp_unit_01_contains_a_closed_prior_publisher_without_disturbing_the_current_turn`, `names_a_thread_export_that_is_not_json_without_echoing_it`. `tests/runtime.rs` (21 tests) stand for the file. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/single-query-io.test.ts | 0 | tests | Declares no test of its own: it runs `singleQueryIoConformance` from `server/legacy/server-agents/common/src/shared/__tests__/single-query-io-conformance.ts` against `runSingleQuery`. `tests/runtime.rs`: `collects_output_before_input_and_preserves_process_failure_with_exit` checks exit codes 0 and 1 using a real pipe. |
| server/legacy/server-agents/amp/src/agents/amp/__tests__/tool-use-converter.test.js | 19 | recording | Recording `tool-use-converter` (86 cases) of the Amp converter, replayed by `tests/cases.rs`: `recorded_amp_tool_uses_match`. Recording `stream-input` (3 cases) of the stream input builder, replayed by `tests/cases.rs`: `recorded_amp_input_matches`. |
