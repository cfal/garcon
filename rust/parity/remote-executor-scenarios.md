# Injected Remote Executor Scenarios

Originals are under `integration-tests/tests/server`. Titles omit the dialer
suffix; every row runs with both dialers except terminal pressure, which has no
dialer parameter. Other parameters are expanded into separate rows. A related
component test is not a counterpart when it does not assert the original
outcome at the original boundary.

## executor-launch-reconnect.test.ts

Rust tests in `garcon-server/tests/remote_client_launch_reconnect.rs`.

| Original test title | Rust test | Gap or partial evidence |
| --- | --- | --- |
| a Stop on a live link whose start reply is then lost stops the turn once after the reconnect | missing | No late handle case with Stop before disconnect. |
| a start that fails on its own after its session was lost fails its turn with that failure | missing | No provider failure released after reconnect or corresponding durable error. |
| a start in flight when the link drops keeps running, and Stop reaches it after the reconnect | missing | Held native admission has cancellation coverage, but not this success and Stop timeline. |
| a Stop sent while a start reply was lost reaches the worker after it reconnects | missing | No Stop during the gap after a successful native start with a lost result. |
| a start whose reply was lost keeps running and stops after the executor reconnects | missing | `lost_success_recovers_the_original_handle_and_replay_cannot_publish_twice` verifies handle and direct abort, not turn state or router Stop. |
| a start whose reply the worker could not deliver keeps running and Stop reaches it | missing | Needs queue refusal without disconnect and controller Stop. |
| a start that fails with a nested unknown outcome fails its turn | missing | Needs rejection, not launch recovery, and failed run. |
| a start whose credential read the controller could not answer fails its turn and can be retried | missing | Needs refusal of the reverse credential result and a subsequent successful start. |
| a turn started while a replay drains keeps running until its own reply arrives | missing | Existing duplicate replay check does not overlap a second turn with draining rows. |
| a permission request the controller cannot read fails the turn as an unknown outcome and stops it | missing | Needs malformed permission frame, failed run, no permission row and a native abort. |
| a launch outcome the controller cannot read during a reconnect fails the turn and stops it | missing | Needs malformed retained launch settlement and a native abort. |
| a link lost as a turn binds its producer retries with a fresh binding and starts once | missing | No drop during producer bind in this suite. |
| a turn admitted while the executor reconnects starts once it is ready | missing | Deadline-success component test does not observe the already-admitted turn before release. |
| Stop cancels a turn held for a reconnecting executor without starting it | missing | No controller Stop before a held launch dispatches. |
| a turn held past the reconnect grace fails before it starts, not with an unknown outcome | missing | Deadline coverage is not grace expiry. |
| a start still waiting for the executor at its dispatch deadline fails before it starts | missing | `a_start_waiting_for_reconnect_respects_its_dispatch_deadline` checks not dispatched and no native start but not the error text or the ledger. |
| a start whose executor reconnects before its dispatch deadline runs once | missing | Same test checks a single native start, not the absence of a premature terminal ledger row. |
| a start lost as it is sent runs once after the executor reconnects, and Stop reaches it | missing | `lost_start_is_sent_again_only_if_the_worker_did_not_receive_it` checks exact resend, recovered handle and direct abort, not controller Stop or the terminal ledger row. |
| a start the worker received is not sent again when its failure reply is lost | missing | Same test checks exact dispatch and error settlement, not the controller's processing or terminal ledger state. |
| a start whose relaunch is lost as well fails before it starts | missing | `a_start_whose_relaunch_is_also_lost_fails_without_running` checks both attempts and failed settlement, not controller processing or the terminal ledger row. |
| Stop during the gap cancels a start still in native admission whose call was lost | missing | `stop_cancels_a_lost_start_still_in_native_admission` has the admission barrier and no native run, not controller Stop or the terminal ledger row. |
| Stop after the reconnect cancels a start still in native admission whose call was lost | missing | Same test has the second timing, with the same controller and ledger gap. |
| a new turn cancels an earlier start still in admission whose call was lost | missing | No second-turn supersession while an earlier start remains in native admission. |
| Stop during the gap suppresses the relaunch of a start the worker never received | missing | `stop_during_the_gap_suppresses_relaunch_of_a_start_the_worker_never_received` checks exact dispatch count, not controller Stop or the terminal ledger row. |

## executor-launch-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client_launch_cancellation.rs`.

| Original test title | Rust test | Gap or partial evidence |
| --- | --- | --- |
| Stop cancels a resumed native turn before markStarted after the RPC returns | `stop_cancels_a_resumed_native_turn_before_mark_started_after_the_rpc_returns` | |
| cancelling during native path preparation still returns its rollback resource | `cancelled_path_preparations_return_the_rollback_before_a_new_path_decision` (provider barrier) | |
| cancelled path preparations roll back before a new path decision | `cancelled_path_preparations_return_the_rollback_before_a_new_path_decision` (held reply) | |
| Stop aborts the eventual execution.start handle when its reply is in transit | `stop_aborts_each_late_execution_handle_exactly_once` (start) | |
| Stop aborts the eventual execution.resume handle when its reply is in transit | `stop_aborts_each_late_execution_handle_exactly_once` (resume) | |
| Stop aborts the eventual compaction.compact handle when its reply is in transit | `stop_aborts_each_late_execution_handle_exactly_once` (compact) | |
| cancelled native forks discard their late materialized session | `cancelled_native_forks_discard_their_late_materialized_session` | |

## executor-permission-reconnect.test.ts

Rust tests in `garcon-server/tests/remote_client_permission_reconnect.rs`.

| Original test title | Rust test | Gap or partial evidence |
| --- | --- | --- |
| an uncertain response retires permission actionability without recording success | `an_uncertain_response_retires_permission_actionability_without_recording_success` | |
| a short disconnect keeps the permission pending and delivers the later answer once | `a_short_disconnect_keeps_permission_pending_and_delivers_the_later_answer_once` | |
| output produced during a short disconnect reaches the transcript once | `output_produced_during_a_short_disconnect_reaches_the_transcript_once` | |
| output the controller cannot decode during a short disconnect becomes one notice without another reconnect | missing | `unreadable_output_during_a_short_disconnect_reports_one_gap_without_another_reconnect` captures the control event, but bypasses the notice writer. |
| an expired reconnect grace denies the permission and fails the run as disconnected | `expired_reconnect_grace_denies_the_permission_and_fails_the_run_as_disconnected` | |

## executor-git-prefetch-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client_git_prefetch_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| cancelled remote prefetches release read admission while the first load remains active | `cancelled_remote_prefetches_release_read_admission_while_the_first_load_remains_active` |

## executor-history-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client_history_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| cancelled history opens release late readers on their original session | `cancelled_history_opens_release_late_readers_on_their_original_session` |

## executor-project-cancellation.test.ts

Rust tests in `garcon-server/tests/remote_client_project_cancellation.rs`.

| Original test title | Rust test |
| --- | --- |
| HTTP cancellation reaches the project inspector | `http_cancellation_reaches_the_project_inspector` (Local and both dialers) |
| abandoned mention lookups cancel on their original executor | `abandoned_mention_lookups_cancel_on_their_original_executor` |

## executor-resource-retention.test.ts

Rust tests in `garcon-server/tests/remote_client_resource_retention.rs`.

| Original test title | Rust test |
| --- | --- |
| closed pending startup keeps its typed error (session published: false) | `closed_pending_startup_keeps_its_typed_error_with_or_without_a_published_session` (false) |
| closed pending startup keeps its typed error (session published: true) | `closed_pending_startup_keeps_its_typed_error_with_or_without_a_published_session` (true) |
| completed chats release execution capacity without evicting late-row bindings | `completed_chats_release_execution_capacity_without_evicting_late_row_bindings` |

## executor-scheduler-isolation.test.ts

Rust tests in `garcon-server/tests/remote_client_scheduler_isolation.rs`.

| Original test title | Rust test |
| --- | --- |
| a slow remote project check does not delay Local schedules during create | `a_slow_remote_project_check_does_not_delay_local_schedules_during_create_or_update` (create) |
| a slow remote project check does not delay Local schedules during update | `a_slow_remote_project_check_does_not_delay_local_schedules_during_create_or_update` (update) |

## executor-session-setup.test.ts

Rust tests in `garcon-server/tests/remote_client_session_setup.rs`.

| Original test title | Rust test |
| --- | --- |
| reconnect survives a controller listener exception | `reconnect_survives_listener_and_attachment_failures_on_either_peer` (controller, listener) |
| reconnect survives a controller attachment exception | `reconnect_survives_listener_and_attachment_failures_on_either_peer` (controller, attachment) |
| reconnect survives a worker listener exception | `reconnect_survives_listener_and_attachment_failures_on_either_peer` (worker, listener) |
| reconnect survives a worker attachment exception | `reconnect_survives_listener_and_attachment_failures_on_either_peer` (worker, attachment) |

## executor-terminal-pressure.test.ts

Rust tests in `garcon-executor/src/terminal_rpc_server/terminal_pressure.rs`.

| Original test title | Rust test |
| --- | --- |
| real PTY keeps draining and records exit after reliable transport saturation | `real_pty_keeps_draining_and_records_exit_after_reliable_transport_saturation` |

## executor-cli-response-limits.test.ts

| Original test title | Rust test | Gap or partial evidence |
| --- | --- | --- |
| CLI HTTP gateway rejects and cancels oversized replies over Noise | missing | Dispatcher and gateway were exercised independently, not with an oversized controller response through both. |
