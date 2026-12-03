# Execution unit test disposition

This table distinguishes verified Rust assertions from related coverage that
does not reproduce the original boundary or interleaving. Case identifiers
refer to the JSONL recordings, exercised by the named Rust replay fixture.

## Queue drainer

Source: [queue-drainer.test.js](../../../legacy/server/controller/chat-execution/__tests__/queue-drainer.test.js).
Rust: [execution_delivery_recordings](integration/execution_delivery.rs) and
[`queueDrainerTrace`](cases/execution-delivery/cases.jsonl).

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| leaves queued inputs untouched when the node goes offline while waiting for admission | `queueDrainerTrace#0`. |
| discards a prepared input when queue removal fails after transcript admission | `queueDrainerTrace#1`. |
| does not commit finalization for a turn dropped during shutdown | `queueDrainerTrace#2`. |
| removes a blocked preamble slash command and drains the next queued turn | `queueDrainerTrace#3`. |
| observes a provider rejection after the execution attempt settles first | `queueDrainerTrace#4`. |
| runs the dequeue transition and synchronous admission inside the selection admission lock | `queueDrainerTrace#5` (lock recorded during synchronous admission). |
| pauses an unavailable queue before dequeue or transcript admission | `queueDrainerTrace#6`. |
| does not create a hidden pause for an unavailable control-only lane | `queueDrainerTrace#7`. |
| rechecks visible pause eligibility after project resolution | `queueDrainerTrace#8`. |
| does not resolve empty, paused, or steering-blocked queues | `queueDrainerTrace#9-11`. |
| halts after deferred resolution when Stop acquires suppression | `queueDrainerTrace#12`. |
| admits and dispatches a queued entry with its attachments | `queueDrainerTrace#13`. |
| pauses on an attachment entry the current selection rejects without consuming it | `queueDrainerTrace#14`. |
| waits for readiness instead of pausing when attachment admission is retryable | `queueDrainerTrace#15`. |

## Queued steering delivery

Source: [queued-steer-delivery.test.js](../../../legacy/server/controller/chat-execution/__tests__/queued-steer-delivery.test.js).
Rust: [execution_delivery_recordings](integration/execution_delivery.rs) and
[`queuedDeliveryTrace`](cases/execution-delivery/cases.jsonl).

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| delivers queued steers in order and preserves the queued turn attachments: %j | `queuedDeliveryTrace#0-1`. |
| resolves file context for the steer it delivers | `queuedDeliveryTrace#2`. |
| keeps steers queued while the turn cannot take them or the queue is paused | `queuedDeliveryTrace#3-4`. |
| holds a steer back when the queue is paused while its delivery is prepared | `queuedDeliveryTrace#5`. |
| leaves an entry without a submission identity for the drain | `queuedDeliveryTrace#6`. |
| releases a steer that was refused before it was recorded | `queuedDeliveryTrace#7`. |
| does not offer queued steers again to a turn that refused one before recording it | `queuedDeliveryTrace#8`. |
| consumes a steer that was recorded but not delivered | `queuedDeliveryTrace#9`. |
| runs again when a request arrives during a pass | `queuedDeliveryTrace#10`. |
| runs a pass requested during a failed one | `queuedDeliveryTrace#11`. |
| stops without delivering when target capture fails | `queuedDeliveryTrace#12`. |

## Inline steering delivery

Source: [steer-input-delivery.test.js](../../../legacy/server/controller/chat-execution/__tests__/steer-input-delivery.test.js).
The table refers to [execution_delivery.rs](integration/execution_delivery.rs).

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| refuses a turn that cannot take steering yet before admitting the input | `refuses_a_turn_that_cannot_take_steering_yet_before_admitting_the_input`. |
| admits the input before delivering it to a steerable turn | `admits_the_input_before_delivering_it_to_a_steerable_turn`. |
| does not authorize resubmitting an admitted question after %s | `does_not_authorize_resubmitting_an_admitted_question_after_provider_rejection`; tests no-active-turn and turn-changed. |
| does not authorize another route when the captured turn settles after question admission | `does_not_authorize_another_route_when_the_captured_turn_settles_after_question_admission`. |

## Accepted input

Source: [accepted-input-handler.test.js](../../../legacy/server/controller/chat-execution/__tests__/accepted-input-handler.test.js).
Rust: [accepted input trace](support/accepted_input_handler_trace.rs) and
[`acceptedInputHandlerTrace`](cases/execution-helpers/cases.jsonl).

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| settles an enqueue before requesting dispatch | `acceptedInputHandlerTrace#0`. |
| queues a steer under its submission identity before requesting dispatch | `acceptedInputHandlerTrace#25`. |
| records a queued steer that could not be created as a failed steer | `acceptedInputHandlerTrace#1`. |
| keeps a queued message as a steer and settles it | `acceptedInputHandlerTrace#2`. |
| settles a queue move with every concurrency precondition | `acceptedInputHandlerTrace#22`. |
| records synchronous admission rejection without mutating the transcript | `acceptedInputHandlerTrace#26`. |
| settles a committed duplicate without dispatching it again | `acceptedInputHandlerTrace#3-4`. |
| skips control, preparation, and project admission for a matching input | `acceptedInputHandlerTrace#3`. |
| does not count a slow preparation, such as a native fork, against the deadline | `acceptedInputHandlerTrace#5`. |
| leaves the deadline in place after a quick preparation of any kind | `acceptedInputHandlerTrace#28`. |
| ends a budget spent before the preparation began at once | `acceptedInputHandlerTrace#6`. |
| keeps background admission without a deadline | The no-deadline schedule/prepare paths in `acceptedInputHandlerTrace#7-10`. |
| checks admission within the given deadline without a preparation | `acceptedInputHandlerTrace#27`. |
| compensates preparation when the project is unavailable before transcript admission | `acceptedInputHandlerTrace#6` records compensation before settlement and release. |
| rejects compact when the project is unavailable and releases ownership | `acceptedInputHandlerTrace#13`. |
| admits direct presentation without exposing it to provider run options | `acceptedInputHandlerTrace#5`. |
| settles a detached startup failure before release without compensating accepted creation | `acceptedInputHandlerTrace#10`. |
| rolls back preparation before releasing admission on pre-schedule failure | `acceptedInputHandlerTrace#9`. |
| retains a prepared target when preambles block its opening slash command | `acceptedInputHandlerTrace#7`. |
| finishes initial-input settlement before release after %s | `acceptedInputHandlerTrace#11-12, #31-32` record compensation, settlement, and release of the fake reservation in all four failure cases. |
| settles strict steering without creating a queue fallback | `acceptedInputHandlerTrace#14`. |
| reserves and consumes the queue head around accepted native steering | `acceptedInputHandlerTrace#15`. |
| releases the queue source after definite non-delivery | `acceptedInputHandlerTrace#17`. |
| consumes the queue source after an unknown native outcome | `acceptedInputHandlerTrace#16`. |
| pauses the source when accepted steering cannot be consumed | `acceptedInputHandlerTrace#18`. |
| reports recovery failure when release and compensation both fail | `acceptedInputHandlerTrace#19`. |
| preserves a reservation rejection when ledger settlement also fails | `acceptedInputHandlerTrace#20`. |
| requeues and pauses a recoverable queue steer | `acceptedInputHandlerTrace#21`. |

## Coordinator

Source: [chat-execution-coordinator.test.js](../../../legacy/server/controller/chat-execution/__tests__/chat-execution-coordinator.test.js).
Rust: [execution_coordinator.rs](integration/execution_coordinator.rs),
[coordinator recordings](cases/execution-coordinator/cases.jsonl), and the
[execution delivery recordings](cases/execution-delivery/cases.jsonl)
where control dispatch or queue ownership is tested at its own boundary.

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| retains a committed terminal owner across Stop and interrupt-and-send while cwd settles | `coordinatorTrace#3` (`terminal`). |
| pauses waiting literal work after a direct %s terminal | `pauses_waiting_literal_work_after_a_direct_terminal_failure`, all three failure modes. |
| pauses literal work when direct admission fails before a terminal exists | `pauses_literal_work_when_direct_admission_fails_before_a_terminal_exists`. |
| admits server control input on literal targets | `admits_server_control_input_on_literal_targets`. |
| releases direct ownership after startup compensation removes the chat (terminal committed: %s) | `releases_direct_ownership_after_startup_compensation_removes_the_chat`, with and without a committed terminal. |
| stops a startup before a provider run exists and fences its late completion from a successor | `coordinatorTrace#1` (`startup`). |
| excludes direct execution until a transcript snapshot is released | `coordinatorTrace#4` (`snapshot`). |
| defers a requested queue drain until a transcript snapshot is released | `coordinatorTrace#4` (`snapshot`); `queue_drain_cannot_take_a_direct_reservation_snapshot_or_settling_attempt` covers each owner before drain admission. |
| leaves a resumed queue unowned and untouched until its executor is ready | `leaves_a_resumed_queue_unowned_and_untouched_until_its_executor_is_ready`. |
| [TLV5-L04.03-CORE-UNIT-01] keeps future-turn inputs out of the transcript until dequeue | `leaves_a_resumed_queue_unowned_and_untouched_until_its_executor_is_ready` asserts no admission at enqueue and then transcript admission before launching. |
| removes a committed duplicate without dispatching it again | `queueDrainerTrace#17`. |
| admits queued schedules under the current execution policy | `tests/support/coordinator_control_queue.rs::admits_queued_schedules_under_the_current_execution_policy`. |
| does not restore a committed queue input when provider dispatch fails | `queueDrainerTrace#18`. |
| pauses the remaining queue before releasing a failed queued turn | `pauses_the_remaining_queue_before_releasing_a_failed_queued_turn` holds the provider waiter while terminal settlement clears its processing reservation. |
| holds direct ownership until the matching run-ended signal | `holds_direct_ownership_until_the_matching_run_ended_signal` tests both unrelated and matching terminals. |
| preserves a direct-turn failure when the follow-on drain also fails | `follow_on_drain_failure_neither_masks_a_direct_failure_nor_holds_ownership`, provider failure variant. |
| releases direct ownership when the follow-on drain fails | `follow_on_drain_failure_neither_masks_a_direct_failure_nor_holds_ownership`, explicit release variant. |
| delivers control steering without admitting or cleaning up user input | `tests/support/coordinator_control_delivery.rs::delivers_control_steering_without_admitting_or_cleaning_up_user_input`. |
| falls back once when the emitting turn settles during asynchronous target capture | `tests/support/coordinator_control_delivery.rs::falls_back_once_when_the_emitting_turn_settles_during_asynchronous_target_capture`. |
| queues server control input instead of steering a successor after target capture | `tests/support/coordinator_control_delivery.rs::queues_server_control_input_instead_of_steering_a_successor_after_target_capture`. |
| offers server control input and returns a running turn it did not reach without waiting for it | `coordinatorTrace#11` (`fallback`) checks the offer contains the exact emitting attempt before release. |
| captures and steers server control input within one interactive deadline | `tests/support/coordinator_control_delivery.rs::captures_and_steers_server_control_input_within_one_interactive_deadline`. |
| steers background server control input without an interactive deadline | `tests/support/coordinator_control_delivery.rs::steers_background_server_control_input_without_an_interactive_deadline`. |
| queues server control after unavailable ${failureAt} and exact-attempt settlement | `tests/support/coordinator_control_delivery.rs::queues_server_control_after_unavailable_failure_at_and_exact_attempt_settlement` covers both capture and dispatch failures. |
| schedules control input only after unavailable ${failureAt} and emitting-attempt settlement | `tests/support/coordinator_control_delivery.rs::schedules_control_input_only_after_unavailable_failure_at_and_emitting_attempt_settlement` covers both capture and dispatch failures. |
| keeps user target capture fail-fast when the node is unavailable | `tests/support/coordinator_control_delivery.rs::keeps_user_target_capture_fail_fast_when_the_node_is_unavailable`. |
| cancels control fallback while waiting after failed target capture | `tests/support/coordinator_control_delivery.rs::cancels_control_fallback_while_waiting_after_failed_target_capture`. |
| does not fall back after steering accepts without preparing delivery | `integration/execution_delivery.rs::an_acceptance_without_the_pre_send_checkpoint_is_uncertain` and `coordinatorTrace#12`. |
| queues ticket %s even when the active turn would acknowledge but not sample a steer | `garcon-controller/src/server/tests/agent_command_faults/tickets.rs::queues_ticket_rejection_even_when_the_active_turn_would_acknowledge_but_not_sample_a_steer` and `garcon-controller/src/server/tests/agent_command_faults/tickets.rs::queues_ticket_result_even_when_the_active_turn_would_acknowledge_but_not_sample_a_steer` exercise both production producers through the coordinator. |
| steers inter-agent control input to the active target before queue admission | `tests/support/coordinator_control_delivery.rs::steers_inter_agent_control_input_to_the_active_target_before_queue_admission`. |
| queues inter-agent control input after a definitively rejected attempt settles | `coordinatorTrace#11` (`fallback`). |
| drains queued inter-agent control input with a receipt and no user admission | `coordinatorTrace#8` (`receipt`). |
| queues inter-agent control input behind a shared pause without steering | `tests/support/coordinator_control_queue.rs::queues_inter_agent_control_input_behind_a_shared_pause_without_steering`. |
| serializes a handoff decision against control enqueue without locking other chats | `tests/support/coordinator_control_terminal.rs::serializes_a_handoff_decision_against_control_enqueue_without_locking_other_chats`. |
| drains preserved control input after the public queue is cleared | `tests/support/coordinator_control_queue.rs::drains_preserved_control_input_after_the_public_queue_is_cleared`. |
| retains queued control input when receipt admission fails | `coordinatorTrace#9` (`receipt-failure`). |
| drops stale-view controls before receipt admission (${receipt === null ? 'null' : 'received'} receipt) | `coordinatorTrace#10` (`stale`) and `drops_a_stale_view_control_without_a_receipt_before_dispatch`. |
| preserves a control entry when view validation fails with a storage error | `tests/support/coordinator_control_queue.rs::preserves_a_control_entry_when_view_validation_fails_with_a_storage_error`. |
| continues the control lane after dispatch failure without pausing the user queue | `tests/support/coordinator_control_queue.rs::continues_the_control_lane_after_dispatch_failure_without_pausing_the_user_queue`. |
| [TLV5-CHAT-ID-DISCOVERY.04-CORE-HIDDEN-RUN-UNIT-01] schedules a control turn without admitting user input | `coordinatorTrace#5` (`hidden`); `hidden_control_run_uses_command_and_submission_identity_without_admitting_user_input` also pins launch identity. |
| rejects a hidden control run when the project is unavailable and releases ownership | `releases_hidden_control_ownership_when_project_or_run_options_are_unavailable`, project case. |
| releases hidden control ownership when run options cannot be resolved | `releases_hidden_control_ownership_when_project_or_run_options_are_unavailable`, run options case. |
| blocks hidden control delivery when pause state exists without entries | `coordinatorTrace#6` (`hidden-paused`). |
| blocks hidden control delivery while chat deletion is suppressing execution | `blocks_hidden_control_delivery_while_chat_deletion_is_suppressing_execution`. |
| blocks hidden control delivery after the chat leaves the registry | `coordinatorTrace#7` (`hidden-missing`). |
| reports pending queue work after unsupported steering and releases ownership | `tests/support/coordinator_control_terminal.rs::reports_pending_queue_work_after_unsupported_steering_and_releases_ownership`. |
| runs a queued steer as the next turn when no turn is running | `tests/support/coordinator_control_queue.rs::runs_a_queued_steer_as_the_next_turn_when_no_turn_is_running`. |
| steers a queued steer into the active turn once its run reports that it can take it | `steers_a_queued_steer_into_the_active_turn_once_it_can_take_it` exercises the coordinator's retry and admission. |
| treats an accepted queued steer without preparation as an unknown outcome | `tests/support/coordinator_control_terminal.rs::treats_an_accepted_queued_steer_without_preparation_as_an_unknown_outcome` checks queue consumption, the dispatch marker, and the terminal command outcome. |
| retires an interrupted run immediately and starts its queued successor | `retires_an_interrupted_run_and_starts_its_successor_before_the_old_reply`. |
| ignores a late provider rejection after interruption | `retires_an_interrupted_run_and_starts_its_successor_before_the_old_reply`, late rejection variant. |
| pauses queued work for a plain Stop instead of draining it | `coordinatorTrace#13` (`plain-stop`). |
| drains input requested while Stop suppression is active | `coordinatorTrace#16` (`suppressed-drain`); `stop_suppression_keeps_a_pending_request_from_starting_a_drain` checks that no drain completes during suppression even without an active turn. |
| stops a reserved turn before the provider run starts | `stops_reserved_and_dequeued_turns_before_the_provider_run_starts`, direct case. |
| cancels reserved admission before waiting for provider interruption | `dropping_stop_waiter_does_not_cancel_provider_interrupt_or_state_cleanup` checks admission cancellation while the provider abort is held; `coordinatorTrace#1` checks the Stop outcome. |
| stops a dequeued turn before the provider run starts | `stops_reserved_and_dequeued_turns_before_the_provider_run_starts`, dequeue case. |
| treats interruption while idle as a no-op | `treats_interruption_while_idle_as_a_no_op`. |
| coalesces simultaneous interruption requests around one provider abort | `coordinatorTrace#2` (`coalesced`); one abort while both waits are pending. |
| clears ephemeral queue and ownership state when a chat is deleted | `coordinatorTrace#15` (`deletion`). |

## Queue receipts and steering boundaries

Files in the first column are relative to `server/legacy/server/controller/`. Counts
are source declarations, not expanded parameter sets.

| Original file | Titles | Rust coverage and gaps |
| --- | ---: | --- |
| `chat-execution/__tests__/queue-clear-steering.test.ts` | 1 | `queued_delivery_trace::clear_cannot_retire_a_reserved_steer_during_delivery` covers accepted, refused after admission, and refused before admission. |
| `chat-execution/__tests__/queue-dispatch-receipts.test.ts` | 3 | `control_operations::discarding_a_dequeue_preserves_earlier_dispatch_receipts_without_adding_one_for_the_discard` covers the discard. Partial: `queueDrainerTrace#3, #17` cover blocked preamble and duplicate input separately. Missing: their shared receipt projection and the manually steered entry. |
| `chat-execution/__tests__/control-input-delivery.test.js` | 9 | [execution_delivery.rs](integration/execution_delivery.rs) ports each named case, including exact-attempt fallback, ambiguity, abort, and failed reservation. The five typed non-delivery errors are exercised by `uses_one_direct_fallback_after_definite_non_delivery`. |
| `chat-execution/__tests__/control-input-offer.test.js` | 6 | [execution_delivery.rs](integration/execution_delivery.rs), the six tests against `offer_to_captured_target` (all 13 expanded cases). |
| `chat-execution/__tests__/steering-errors.test.js` | 1 | [Native steer route](../../garcon-http/src/routes/chat_commands/steer.rs): `sanitizes_strict_steering_delivery_failures_without_making_them_retryable`, both delivery outcomes. |
| `commands/__tests__/steer-error-codes.test.js` | 3 | `steer_commands::error_code_tests` checks all 27 input/status pairs for both paths. |
| `commands/__tests__/steer-commands.test.js` | 4 | Missing: the four structured logging assertions (accepted correlation, rejection, unknown delivery, and queued-steer identity), including omission of prompt content. |
| `commands/__tests__/project-path-steering.test.ts` | 3 | Partial: [project-path and queue oracles](cases/command-project-path/cases.jsonl) cover the command and [control operation recordings](cases/control-operations/cases.jsonl) cover steering-entry state. Missing: the two Stop/settlement barriers, discarding unreserved guidance in the same command flow, and a captured steer losing to a snapshot. |
| `commands/__tests__/chat-command-service.test.js` | 247 | Partial: [queue command replay](support/queue_commands.rs), [session command replay](support/session_commands.rs), [Stop reply replay](support/stop_commands.rs), and the native command scenario recordings. The whole command service is not counted as covered; these replay only the command cases named in their inputs. |

The rest of the execution-control suite has focused Rust fixtures:
[control operations](support/control_operations.rs),
[control state](integration/control_state.rs), [control cases](cases/control_cases.rs),
[ownership](integration/ownership.rs), [ownership recordings](cases/ownership_cases.rs),
and [API facet guard](execution_api_contract.rs). The existence of a
fixture is not a disposition for unreviewed titles in those files.

## Queue and steering commands

The queue and steering block from [chat-command-service.test.js](../../../legacy/server/controller/commands/__tests__/chat-command-service.test.js)
is audited below. The other command-service sections (start, delegation,
handoff, settings, etc.) are not covered by this inventory. `queueCommandsTrace`
refers to [the registry-backed command oracle](cases/queue-commands/cases.jsonl),
not to the lower-level control operation traces.

| Original title | Rust counterpart or missing assertion |
| --- | --- |
| projects a created queue entry without server-private fields | `queueCommandsTrace#0` checks the queue response and public control. |
| deduplicates identical queue create retries | `queueCommandsTrace#0`. |
| pins literal queue admission to captured ownership and mode, without changing accepted retries | `queueCommandsTrace#1` checks stale owner and accepted retry. Missing: literal mode precondition in this command trace. |
| passes queued attachments through and keys create retries by their content | `queueCommandsTrace#5` checks attachment identity conflict and the resulting metadata. |
| allows empty replacement text only for a queued entry with attachments | `queueCommandsTrace#5, #13` cover allowed replacement and rejection without attachments. |
| recovers an accepted queue create from its in-process queue receipt | `queueCommandsTrace#2`. |
| replaces, deletes, and moves queue entries through explicit ID commands | `queueCommandsTrace#3`. |
| replays a settled move without reapplying it and rejects changed move payloads | `queueCommandsTrace#12` repeats the identical move and attempts to reuse its identity with a changed placement. |
| replays semantic queue mutation failures without applying them after state changes | `queueCommandsTrace#4`. |
| delivers strict steering once under the captured active turn identity | `acceptedInputHandlerTrace#14` exercises the accepted handler. Missing: command replay of the captured delivery. |
| steers the authoritative queue head once and replays its terminal result | `acceptedInputHandlerTrace#15` covers reservation and consumption; `delivered_queue_entry_replays_after_chat_removal_without_delivering_again` counts provider calls across the command retries. |
| identifies a queued-steer replay after chat deletion without returning control | `delivered_queue_entry_replays_after_chat_removal_without_delivering_again` checks the duplicate receipt, including server identity and absence of control. |
| serializes Stop behind queued steering acknowledgement without deadlocking | `stop_waits_for_the_held_queue_entry_acknowledgment` observes Stop admission and provider order. |
| rejects a changed queued-steer identity without another native delivery | `queueCommandsTrace#9` and the changed revision after actual delivery in `delivered_queue_entry_replays_after_chat_removal_without_delivering_again`. |
| rejects a missing queued-steer source before provider delivery with current control | `queueCommandsTrace#10`. |
| rejects steering a queued entry with attachments before provider delivery | `queueCommandsTrace#11`. |
| does not mask a queued-steer observation rejection when ledger settlement fails | `acceptedInputHandlerTrace#20`. |
| returns a typed unknown outcome when stale queued-steer recovery fails | `acceptedInputHandlerTrace#19` covers release and compensation failure; missing the command response with current control. |
| rejects oversized steering identities before target capture or ledger admission | Missing. |
| rejects oversized queued-steer source identities before target capture or ledger admission | Missing. |
| captures the strict steering target before waiting for the chat mutation lock | Missing: the file preparation order test does not hold the mutation lock before capture. |
| queues a steer the active turn cannot take yet and replays it as queued | `queueCommandsTrace#7` checks queue-mode retry without a target. Missing: the active-but-not-steerable target. |
| treats a steer identity reused with another unavailable-turn policy as a conflict | `queueCommandsTrace#14`, queue policy followed by strict mode. |
| queues a steer behind earlier queued steers even when the turn could take it | Missing at the command boundary. |
| delivers a queue-mode steer at once when the turn can take it and no steer waits | Missing at the command boundary. |
| queues a queue-mode steer whose target could not be captured | `queueCommandsTrace#7` covers no target. Missing: a throwing capture. |
| queues a queue-mode steer as typed when its executor cannot prepare file context | Missing. |
| keeps a queued message as a steer when its executor cannot prepare file context | Missing. |
| rejects a queue-mode steer for an agent that cannot be steered | Missing. |
| rejects a queue-mode steer for an idle agent that cannot be steered | Missing. |
| keeps a queued message as a turn for an idle agent that cannot be steered | Missing. |
| lets steers wait for an agent its executor has not reported yet | Missing. |
| keeps a queued message as a steer when the turn cannot take it and replays that | `acceptedInputHandlerTrace#2` covers the keep operation; missing the command retry. |
| queues selected guidance behind earlier pending steers even when the turn is ready | Missing. |
| replays a queued-message steer after delivery consumed its entry and compaction dropped its payload | Missing. |
| keeps a queued message as a steer behind a steer in flight | Missing at the command boundary. |
| captures the steering target again when its turn could not be steered before the lock | Missing: hold the lock before the first failed capture and release it with a new target. |
| does not carry a steer to a turn that replaced the one it saw before the lock | Missing at the command boundary. |
| reports a failed steering target capture as a steer that was not delivered | `steerDeliveryTrace` exercises preparation/delivery failures; missing command-level capture rejection. |
| keeps the code of a domain error from steering target capture | Missing. |
| captures a queued steering target again when its turn could not be steered before the lock | Missing. |
| resolves steering file context without holding the chat mutation lock | `queue_commands::resolves_file_context_without_holding_the_chat_mutation_lock_and_keeps_admission_order`. |
| keeps the first same-identity steering admission while file preparation is delayed | Missing. |
| delivers distinct steers in admission order when the first file preparation is delayed | `queue_commands::resolves_file_context_without_holding_the_chat_mutation_lock_and_keeps_admission_order`. |
| bounds stalled steering file preparation and skips additional uncancellable reads | `steer_file_context::tests::a_timed_out_lookup_holds_capacity_until_the_original_read_settles`. |
| cancels timed-out steering file reads and admits a later resolution | `steer_file_context::tests::a_timed_out_lookup_holds_capacity_until_the_original_read_settles` covers capacity release; missing cancellation and resumed command. |
| records session deletion while steering waits for the chat mutation lock | Missing. |
| replays a completed steer identity after its chat is deleted | Missing. |
| replays an unknown steer outcome after its chat is deleted | Missing. |
| replays a compact steering tombstone after its chat is deleted | Missing at the command boundary. |
| settles a missing steer target terminally without queue fallback | `queueCommandsTrace#7` checks the strict no-target path and repeats the request. |
| rejects new steer identities after the process-lifetime capacity is exhausted | Missing at the command boundary. |
| never redelivers a steer whose provider outcome is unknown | Missing: delivery helpers classify ambiguity, not duplicate command admission. |
| never redelivers the same steer identity after a definite pre-send failure | `queueCommandsTrace#7` checks no-target retry. Missing: provider-side definite pre-send failure followed by command retry. |
