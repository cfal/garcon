# Injected Remote Executor Scenarios

Originals are under `integration-tests/tests/server`. Titles omit the dialer
suffix. Link scenarios run with both dialers; the HTTP project case also runs
on Local, and terminal pressure has no dialer. Other parameters are expanded
into separate rows. A component test is not a counterpart if it does not
assert the original outcome at the original boundary.

## executor-launch-reconnect.test.ts

Rust tests in `garcon-server/tests/remote_client/launch_reconnect.rs`.

| Original test title | Rust test |
| --- | --- |
| a Stop on a live link whose start reply is then lost stops the turn once after the reconnect | `a_stop_on_a_live_link_whose_start_reply_is_then_lost_stops_the_turn_once_after_the_reconnect` |
| a start that fails on its own after its session was lost fails its turn with that failure | `a_start_that_fails_on_its_own_after_its_session_was_lost_fails_its_turn_with_that_failure` |
| a start in flight when the link drops keeps running, and Stop reaches it after the reconnect | `a_start_in_flight_when_the_link_drops_keeps_running_and_stop_reaches_it_after_the_reconnect` |
| a Stop sent while a start reply was lost reaches the worker after it reconnects | `a_stop_sent_while_a_start_reply_was_lost_reaches_the_worker_after_it_reconnects` |
| a start whose reply was lost keeps running and stops after the executor reconnects | `a_start_whose_reply_was_lost_keeps_running_and_stops_after_the_executor_reconnects` |
| a start whose reply the worker could not deliver keeps running and Stop reaches it | `a_start_whose_reply_the_worker_could_not_deliver_keeps_running_and_stop_reaches_it` |
| a start that fails with a nested unknown outcome fails its turn | `a_start_that_fails_with_a_nested_unknown_outcome_fails_its_turn` |
| a start whose credential read the controller could not answer fails its turn and can be retried | `a_start_whose_credential_read_the_controller_could_not_answer_fails_its_turn_and_can_be_retried` |
| a turn started while a replay drains keeps running until its own reply arrives | `a_turn_started_while_a_replay_drains_keeps_running_until_its_own_reply_arrives` |
| a permission request the controller cannot read fails the turn as an unknown outcome and stops it | `a_permission_request_the_controller_cannot_read_fails_the_turn_as_an_unknown_outcome_and_stops_it` |
| a launch outcome the controller cannot read during a reconnect fails the turn and stops it | `a_launch_outcome_the_controller_cannot_read_during_a_reconnect_fails_the_turn_and_stops_it` |
| a link lost as a turn binds its producer retries with a fresh binding and starts once | `a_link_lost_as_a_turn_binds_its_producer_retries_with_a_fresh_binding_and_starts_once` |
| a turn admitted while the executor reconnects starts once it is ready | `a_turn_admitted_while_the_executor_reconnects_starts_once_it_is_ready` |
| Stop cancels a turn held for a reconnecting executor without starting it | `stop_cancels_a_turn_held_for_a_reconnecting_executor_without_starting_it` |
| a turn held past the reconnect grace fails before it starts, not with an unknown outcome | `a_turn_held_past_the_reconnect_grace_fails_before_it_starts_not_with_an_unknown_outcome` |
| a start still waiting for the executor at its dispatch deadline fails before it starts | `a_start_still_waiting_for_the_executor_at_its_dispatch_deadline_fails_before_it_starts` |
| a start whose executor reconnects before its dispatch deadline runs once | `a_start_whose_executor_reconnects_before_its_dispatch_deadline_runs_once` |
| a start lost as it is sent runs once after the executor reconnects, and Stop reaches it | `a_start_lost_as_it_is_sent_runs_once_after_the_executor_reconnects_and_stop_reaches_it` |
| a start the worker received is not sent again when its failure reply is lost | `a_start_the_worker_received_is_not_sent_again_when_its_failure_reply_is_lost` |
| a start whose relaunch is lost as well fails before it starts | `a_start_whose_relaunch_is_lost_as_well_fails_before_it_starts` |
| Stop during the gap cancels a start still in native admission whose call was lost | `stop_during_the_gap_cancels_a_start_still_in_native_admission_whose_call_was_lost` |
| Stop after the reconnect cancels a start still in native admission whose call was lost | `stop_after_the_reconnect_cancels_a_start_still_in_native_admission_whose_call_was_lost` |
| a new turn cancels an earlier start still in admission whose call was lost | `a_new_turn_cancels_an_earlier_start_still_in_admission_whose_call_was_lost` |
| Stop during the gap suppresses the relaunch of a start the worker never received | `stop_during_the_gap_suppresses_the_relaunch_of_a_start_the_worker_never_received` |

## executor-launch-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client/launch_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| Stop cancels a resumed native turn before markStarted after the RPC returns | `stop_cancels_a_resumed_native_turn_before_mark_started_after_the_rpc_returns` |
| cancelling during native path preparation still returns its rollback resource | `cancelling_during_native_path_preparation_still_returns_its_rollback_resource` |
| cancelled path preparations roll back before a new path decision | `cancelled_path_preparations_roll_back_before_a_new_path_decision` |
| Stop aborts the eventual execution.start handle when its reply is in transit | `stop_aborts_the_eventual_execution_start_handle_when_its_reply_is_in_transit` |
| Stop aborts the eventual execution.resume handle when its reply is in transit | `stop_aborts_the_eventual_execution_resume_handle_when_its_reply_is_in_transit` |
| Stop aborts the eventual compaction.compact handle when its reply is in transit | `stop_aborts_the_eventual_compaction_compact_handle_when_its_reply_is_in_transit` |
| cancelled native forks discard their late materialized session | `cancelled_native_forks_discard_their_late_materialized_session` |

## executor-permission-reconnect.test.ts

Rust tests in `garcon-server/tests/remote_client/permission_reconnect.rs`.

| Original test title | Rust test |
| --- | --- |
| an uncertain response retires permission actionability without recording success | `an_uncertain_response_retires_permission_actionability_without_recording_success` |
| a short disconnect keeps the permission pending and delivers the later answer once | `a_short_disconnect_keeps_permission_pending_and_delivers_the_later_answer_once` |
| output produced during a short disconnect reaches the transcript once | `output_produced_during_a_short_disconnect_reaches_the_transcript_once` |
| output the controller cannot decode during a short disconnect becomes one notice without another reconnect | `output_the_controller_cannot_decode_during_a_short_disconnect_becomes_one_notice_without_another_reconnect` |
| an expired reconnect grace denies the permission and fails the run as disconnected | `expired_reconnect_grace_denies_the_permission_and_fails_the_run_as_disconnected` |

## executor-git-prefetch-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client/git_prefetch_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| cancelled remote prefetches release read admission while the first load remains active | `cancelled_remote_prefetches_release_read_admission_while_the_first_load_remains_active` |

## executor-history-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client/history_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| cancelled history opens release late readers on their original session | `cancelled_history_opens_release_late_readers_on_their_original_session` |

## executor-project-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client/project_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| HTTP cancellation reaches the project inspector | `http_cancellation_reaches_the_project_inspector` (Local and both dialers) |
| abandoned mention lookups cancel on their original executor | `abandoned_mention_lookups_cancel_on_their_original_executor` |

## executor-resource-retention.test.ts

Rust tests in `garcon-server/tests/remote_client/resource_retention.rs`.

| Original test title | Rust test |
| --- | --- |
| closed pending startup keeps its typed error (session published: false) | `closed_pending_startup_keeps_its_typed_error_without_a_published_session` |
| closed pending startup keeps its typed error (session published: true) | `closed_pending_startup_keeps_its_typed_error_with_a_published_session` |
| completed chats release execution capacity without evicting late-row bindings | `completed_chats_release_execution_capacity_without_evicting_late_row_bindings` |

## executor-scheduler-isolation.test.ts

Rust tests in `garcon-server/tests/remote_client/scheduler_isolation.rs`.

| Original test title | Rust test |
| --- | --- |
| a slow remote project check does not delay Local schedules during create | `a_slow_remote_project_check_does_not_delay_local_schedules_during_create` |
| a slow remote project check does not delay Local schedules during update | `a_slow_remote_project_check_does_not_delay_local_schedules_during_update` |

## executor-session-setup.test.ts

Rust tests in `garcon-link/src/websocket_link/tests/session_setup.rs`.

| Original test title | Rust test |
| --- | --- |
| reconnect survives a controller listener exception | `reconnect_survives_a_controller_listener_exception` |
| reconnect survives a controller attachment exception | `reconnect_survives_a_controller_attachment_exception` |
| reconnect survives a worker listener exception | `reconnect_survives_a_worker_listener_exception` |
| reconnect survives a worker attachment exception | `reconnect_survives_a_worker_attachment_exception` |

## executor-terminal-pressure.test.ts

Rust tests in `garcon-executor/src/terminal_rpc_server/terminal_pressure.rs`.

| Original test title | Rust test |
| --- | --- |
| real PTY keeps draining and records exit after reliable transport saturation | `real_pty_keeps_draining_and_records_exit_after_reliable_transport_saturation` |

## executor-cli-response-limits.test.ts

Rust tests in `garcon-server/tests/remote_client/cli_response_limits.rs`.

| Original test title | Rust test |
| --- | --- |
| CLI HTTP gateway rejects and cancels oversized replies over Noise | `cli_http_gateway_rejects_and_cancels_oversized_replies_over_noise` |
