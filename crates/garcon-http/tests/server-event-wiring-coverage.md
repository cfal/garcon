# Server event wiring test disposition

Source: [server-event-wiring.test.js](../../../legacy/server/controller/__tests__/server-event-wiring.test.js).
All 63 source declarations have Rust counterparts, covering the 97 Bun test
variants. Parameterized titles are shown as written.

References in the table:

- [Lifecycle](../src/server_event_wiring/lifecycle/tests.rs) and its
  [ordering](../src/server_event_wiring/lifecycle/tests/ordering.rs),
  [original titles](../src/server_event_wiring/lifecycle/tests/original_titles.rs),
  [wiring contract](../src/server_event_wiring/lifecycle/tests/wiring_contract.rs), and
  [activity recovery](../src/server_event_wiring/lifecycle/tests/activity_recovery.rs) modules.
- [Availability](../../garcon-execution/tests/integration/executor_manager/availability.rs),
  [executor routes](../../garcon-controller/tests/integration/executor_routes.rs),
  [search controller](../../garcon-controller/src/search/controller/tests.rs),
  and [execution coordinator](../../garcon-execution/tests/integration/execution_coordinator.rs).
- [Metadata](../../garcon-chats/tests/metadata.rs),
  [attention](../../garcon-controller/src/attention_tracker/tests.rs), and
  [share shutdown](../../garcon-controller/src/server/tests/share_shutdown.rs).
- [Transcript socket publication](../../garcon-controller/src/server/tests/agent_command_faults/transcript_publication.rs).
- [Controller composition](../../garcon-controller/src/server/tests/agent_command_faults/provider/original_event_wiring.rs).

| Original title | Rust counterpart |
| --- | --- |
| isolates executor loss and queue wake-up, and publishes complete executor snapshots | Availability: `settles_executor_loss_and_drains_only_when_ready` (three chat owners); executor routes: `executor_mutations_and_broadcast_share_the_managers_wire_snapshot` (complete snapshot); search controller: `readiness_retries_failed_adoption_after_the_outstanding_attempt_settles` (owner-qualified search wake). |
| keeps runs through a reconnect and resumes deferred work when ready | Availability: `settles_executor_loss_and_drains_only_when_ready` (no retirement on reconnect; resume and drain on ready). |
| republishes the processing phase of running chats whose executor starts reconnecting | Ordering: `republishes_the_processing_phase_of_running_chats_whose_executor_starts_reconnecting`. |
| settles executor loss and drains only when ready | Availability: `settles_executor_loss_and_drains_only_when_ready`. |
| drains queues even when ready-executor native cleanup fails | Availability: `settles_executor_loss_and_drains_only_when_ready`, cleanup-error case. |
| retries native cleanup for executors that became ready before event wiring | Availability: `settles_executor_loss_and_drains_only_when_ready`, startup cleanup bound to ready Local; no queue read before readiness. |
| readiness wakes only pending inputs: %s | Availability: `settles_executor_loss_and_drains_only_when_ready`, empty, pending, and control cases. |
| observes genuine source readiness before the rest of the server is wired | Search controller: `readiness_retries_failed_adoption_after_the_outstanding_attempt_settles` registers the startup observer before initialization and holds initial adoption across the ready transition. |
| queues recovered activity behind replacement transcript fanout | Activity recovery: `queues_recovered_activity_behind_replacement_transcript_fanout`. |
| settles a %s turn while replacement activity recovery is held | Activity recovery: `held_replacement_recovery_cannot_block_terminal_settlement_or_successor_admission`, finished and failed. |
| forgets activity for failed starts that never registered a chat | Wiring contract: `forgets_activity_for_failed_starts_that_never_registered_a_chat`. |
| retains pre-adoption run authority when an existing chat settles | Wiring contract: `retains_pre_adoption_run_authority_when_an_existing_chat_settles`. |
| keeps Stop behind transcript fanout with multiple synchronous observers | Wiring contract: `keeps_stop_behind_transcript_fanout_with_multiple_synchronous_observers` drives the coordinator and both registry listeners against held fanout. |
| retains %s cwd failure after ${outcome} and publishes its notice before terminal UI | Original titles: `retains_each_cwd_failure_after_finished_and_failed_and_publishes_its_notice_before_terminal_ui`, all six variants through the real directory settler and durable reopen. |
| startup does not drain empty queues or read transcripts for Telegram: enabled=%p | Availability: `settles_executor_loss_and_drains_only_when_ready` covers no startup queue wake. Controller composition: `startup_does_not_drain_empty_queues_or_read_transcripts_for_telegram` covers both enabled states and a genuine empty drain. The notification subscriber has no raw transcript reader; the probe checks its preview input and notification ports. |
| notifies once after a direct turn and its queued follow-up using committed live context | Controller composition: `notifies_once_after_a_direct_turn_and_its_queued_follow_up_using_committed_live_context`. |
| notifies after a %s dispatch fails before a ledger run begins | Controller composition: `notifies_after_a_direct_queued_or_offline_dispatch_fails_before_a_ledger_run_begins` verifies accepted input precedes failure and Telegram delivery for ready direct, ready queued and offline dispatch, with fresh and resumed runs. |
| notifies on %s failure with executor ready=%p without dispatching a paused queue tail | Controller composition: `notifies_on_failure_without_dispatching_a_paused_queue_tail` checks all five combinations of failure timing and executor readiness, one Telegram delivery, and an unchanged queue tail on another drain. |
| notifies on direct failure while an unpaused follow-up waits for its offline executor | Controller composition: `notifies_on_direct_failure_while_an_unpaused_follow_up_waits_for_its_offline_executor`. |
| preserves a committed completion when the launch reply subsequently fails | Activity recovery: `a_delayed_launch_rejection_cannot_restore_status_after_completed_run_queue_acceptance`. |
| settles ${method} during pre-run failure settlement and fences its successor | Original titles: `settles_stop_and_interrupt_during_pre_run_failure_settlement_and_fences_its_successor`, both methods while failure settlement is held. |
| preserves a committed %s receipt when ${method} precedes terminal publication | Original titles: `preserves_a_committed_receipt_when_stop_or_interrupt_precedes_terminal_publication`, both methods crossed with finished with output, finished without output, and failed. |
| settles Stop before a run exists and fences delayed startup from its successor | Original titles: `settles_stop_before_a_run_exists_and_fences_delayed_startup_from_its_successor`. |
| broadcasts revisioned Chat Board invalidations without catalog content | `garcon-controller/tests/integration/chat_boards.rs::broadcasts_board_revision_after_persisting_the_catalog`. |
| broadcasts preamble catalog invalidations without catalog content | Controller composition: `broadcasts_preamble_catalog_invalidations_without_catalog_content`, compares the raw browser payload. |
| [TLV5-SEARCH.09-WS-03] broadcasts workspace transcript search status | Controller composition: `tlv5_search_09_ws_03_broadcasts_workspace_transcript_search_status`, after enabled search changes the index status. |
| broadcasts the selection-change notice before its per-chat invalidation | Lifecycle: `preamble_invalidation_waits_for_chat_messages_and_skips_deleted_chats`. |
| [TLV5-L03.02-CORE-UNIT-01] broadcasts committed rows before terminal-driven lifecycle state | Lifecycle: `committed_message_fanout_precedes_terminal_processing_and_finished_event`. |
| publishes working, actionable permission, resumed work and settled results in the queued fanout | Original titles: `publishes_working_actionable_permission_resumed_work_and_settled_results_in_the_queued_fanout`. |
| fails a successful process receipt when cwd settlement fails without publishing success | Ordering: `publishes_working_directory_notice_and_idle_phase_before_reporting_failure`. |
| removes a validated permission through the production registry listener chain without a terminal fact | Original titles: `removes_a_validated_permission_through_the_production_registry_listener_chain_without_a_terminal_fact` pins browser mutation and order. Controller composition: `removes_a_validated_permission_without_a_terminal_after_one_attention_callback` also proves one Telegram delivery. |
| preserves interrupted completion outcomes in the browser contract | Wiring contract: `broadcasts_committed_output_before_failed_and_interrupted_terminals`, interrupted variant. Ordering: `provider_interruption_retires_running_before_publishing` and `terminal_during_stop_retires_stopping_before_abort_returns`. |
| captures only the committed final response before terminal settlement | Original titles: `captures_only_the_committed_final_response_before_terminal_settlement`. |
| broadcasts committed output before a failed run transition | Wiring contract: `broadcasts_committed_output_before_failed_and_interrupted_terminals`, failed variant. |
| publishes a dispatch failure once when %s reports first | Lifecycle: `deduplicates_agent_and_queue_failure_by_turn_and_settles_the_command` (queue first); wiring contract: `publishes_a_dispatch_failure_once_when_the_agent_reports_first`. |
| does not deduplicate failures without a turn or request identity | Wiring contract: `does_not_deduplicate_failures_without_a_turn_or_request_identity`. |
| shows a %s startup failure without requiring validated metadata or a ledger terminal | Wiring contract: `shows_a_startup_failure_without_validated_metadata_or_a_ledger_terminal`, agent and queue variants. |
| publishes a %s pre-run failure through list, snapshot and WebSocket while startup repair is held | Controller composition: `publishes_pre_run_failures_through_list_snapshot_and_websocket_while_startup_repair_is_held` covers agent and queue failures without a ledger terminal and checks that repair does not overwrite Error activity. |
| fences a late %s failure against %s after command settlement waits | Original titles: `fences_a_late_agent_or_queue_failure_after_command_settlement_waits`. The Rust in-memory settlement does not yield, so the publication queue holds the captured failure before settlement and projection, testing both failure sources and all four invalidations. |
| clears the previous failure when input is accepted while processing stays idle | Wiring contract: `clears_the_previous_failure_when_input_is_accepted_while_processing_stays_idle`. |
| records a %s failure for a run that executed while later input was queued | Wiring contract: `records_a_failure_for_a_run_that_executed_while_later_input_was_queued`, agent and queue. |
| rejects a %s failure for a run superseded by a later start | Wiring contract: `rejects_a_failure_for_a_run_superseded_by_a_later_start`, agent and queue. |
| fences queued %s terminal publication after newer input acceptance | Original titles: `fences_queued_finished_and_failed_terminal_publication_after_newer_input_acceptance`, both outcomes. |
| preserves a successful ledger terminal when working-directory settlement fails | Original titles: `preserves_a_successful_ledger_terminal_when_working_directory_settlement_fails`. |
| offers queued steers to a run once it can take steering input | Controller composition: `offers_queued_steers_to_a_run_once_it_can_take_steering_input` drives the provider control event after proving ordinary rows do not retry. |
| invalidates the browser list once after paced startup metadata repair completes | Transcript socket publication: `invalidates_the_browser_list_once_after_paced_startup_metadata_repair_completes` holds the startup repair until the socket is attached and checks the list preview before and after the broadcast. |
| updates preview without scheduling a duplicate search rebuild for transcript commits | Original titles: `updates_preview_without_scheduling_a_duplicate_search_rebuild_for_transcript_commits`. |
| suppresses resend candidates in commit broadcasts while processing | Wiring contract: `suppresses_resend_candidates_in_commit_broadcasts_while_processing`; `queued_user_row_uses_its_resend_frontier_before_provider_activation` pins the preceding idle dequeue. |
| rebuilds preview metadata from the complete replacement view | Controller composition: `rebuilds_preview_metadata_from_the_complete_replacement_view`, checks both ends of a multi-page replacement before activity publication. |
| broadcasts a view replacement before rows from the replacement producer | Ordering: `broadcasts_a_view_replacement_before_rows_from_the_replacement_producer`. |
| broadcasts session facts through the same per-chat task queue | Wiring contract: `broadcasts_session_facts_through_the_same_per_chat_task_queue`. |
| publishes a Stop outcome before the resulting processing phase | Lifecycle: `publishes_a_committed_row_before_stop_and_keeps_the_captured_phase`; the Bun byte oracle pins Stop, stopping, and activity in that order. Ordering: `stop_outcome_precedes_the_terminal_but_its_final_phase_waits_for_terminal_enqueue` covers the final phase across consecutive Stops. |
| settles the captured reservation-only turn after transcript rows and before Stop publication | Lifecycle: `publishes_a_committed_row_before_stop_and_keeps_the_captured_phase`. |
| repairs an idle processing phase before publishing an already-idle Stop | Lifecycle: `publishes_a_committed_row_before_stop_and_keeps_the_captured_phase`; the byte oracle pins the idle phase and activity ahead of Stop. |
| broadcasts view-qualified execution control updates | Lifecycle: `control_update_with_a_queued_entry_matches_bun_bytes_and_the_shared_parser`. |
| publishes handoff invalidation without rotating the transcript view | Wiring contract: `publishes_handoff_invalidation_without_rotating_the_transcript_view`. |
| orders parent invalidation after pending transcript publication and skips deleted chats | Controller composition: `orders_parent_invalidation_after_pending_transcript_publication_and_skips_deleted_chats`. |
| orders settings invalidation after pending transcript publication and skips deleted chats | Wiring contract: `orders_settings_invalidation_after_pending_transcript_publication_and_skips_deleted_chats`. |
| deletes derived state and skips queued lifecycle broadcasts after removal | Original titles: `skips_queued_processing_and_stop_broadcasts_after_removal`; controller composition: `deletes_search_state_when_the_chat_is_removed`; share shutdown: `shutdown_revokes_the_share_of_a_chat_deleted_during_the_drain`. |
| notifies review snapshots when an idle completed review chat is removed | Controller composition: `notifies_review_snapshots_when_an_idle_completed_review_chat_is_removed`. |
| broadcasts operational notices without entering transcript sequence space | Wiring contract: `broadcasts_operational_notices_without_entering_transcript_sequence_space`. |
| publishes unavailable-project queue warnings as operational notices | Controller composition: `publishes_unavailable_project_queue_warnings_as_operational_notices`. |
| reports task failures through the shutdown drain | Ordering: `reports_task_failures_through_the_shutdown_drain`; the real command ledger fails during queued terminal settlement. |
