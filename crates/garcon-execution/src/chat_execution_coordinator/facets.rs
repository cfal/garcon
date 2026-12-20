use super::*;

#[async_trait(?Send)]
impl ChatExecutionCommands for ChatExecutionCoordinator {
    async fn delete_chat_queue_file(&self, chat: &str) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move {
            owner
                .locks
                .run_exclusive(
                    &format!("chat:{chat}"),
                    || {
                        let reason: AdmissionAbortReason = Rc::new(Box::new(
                            std::io::Error::other("Turn interrupted because the chat was deleted"),
                        ));
                        owner.ownership.clear_chat(&chat, &reason);
                        owner.queued_steers.forget(&chat);
                        owner.controls.delete_stored(&chat);
                        if let Some(handoffs) = owner.queued_handoffs.get() {
                            handoffs.forget(&chat);
                        }
                        ready(())
                    },
                    None,
                )
                .await?;
            Ok(())
        }))
        .await
    }

    async fn schedule_direct_input(
        &self,
        input: AcceptedDirectInput,
    ) -> ExecutionOperationResult<DirectInputScheduleOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.schedule(input).await
        }))
        .await
    }

    async fn run_initial_input(&self, input: AcceptedDirectInput) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.run_initial(input).await
        }))
        .await
    }

    async fn schedule_direct_operation(
        &self,
        input: AcceptedDirectOperation,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.schedule_operation(input).await
        }))
        .await
    }

    async fn enqueue_accepted(
        &self,
        input: AcceptedQueueCreate,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.enqueue(input).await
        }))
        .await
    }

    async fn replace_accepted(
        &self,
        input: AcceptedQueueReplace,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.replace(input).await
        }))
        .await
    }

    async fn delete_accepted(
        &self,
        input: AcceptedQueueDelete,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(
            async move { owner.accepted_input.delete(input).await },
        ))
        .await
    }

    async fn move_accepted(
        &self,
        input: AcceptedQueueMove,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.move_entry(input).await
        }))
        .await
    }

    async fn capture_steer_target(
        &self,
        chat: &str,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        self.steer_input.capture_target(chat, Some(deadline)).await
    }

    async fn deliver_accepted_steer(
        &self,
        input: AcceptedSteerInput,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(
            async move { owner.accepted_input.steer(input).await },
        ))
        .await
    }

    async fn deliver_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteer,
    ) -> ExecutionOperationResult<AcceptedQueueEntrySteerOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.steer_queue_entry(input).await
        }))
        .await
    }

    async fn enqueue_accepted_steer(
        &self,
        input: AcceptedQueueSteerCreate,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.enqueue_steer(input).await
        }))
        .await
    }

    async fn mark_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteerMark,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.mark_queue_entry_steer(input).await
        }))
        .await
    }

    async fn recover_queue_entry_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let owner = self.owned();
        let (chat, entry_id) = (chat.to_owned(), entry_id.to_owned());
        self.owned_operation(Box::pin(async move {
            owner
                .accepted_input
                .recover_queue_entry_steer(&chat, &entry_id)
                .await
        }))
        .await
    }

    async fn stop_active_turn(&self, chat: &str) -> ExecutionOperationResult<StopActiveTurnResult> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move { owner.stop(&chat).await }))
            .await
    }

    async fn stop_exact_turn(
        &self,
        chat: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        let owner = self.owned();
        let (chat, turn) = (chat.to_owned(), turn.clone());
        self.owned_operation(Box::pin(async move {
            owner.stop_exact_turn(&chat, &turn).await
        }))
        .await
    }

    async fn interrupt_active_turn(&self, chat: &str) -> ExecutionOperationResult<ChatStopOutcome> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move {
            let result = owner
                .request_stop(&chat, ChatStopIntent::InterruptAndSend)
                .wait()
                .await;
            owner.request_drain(&chat, "interrupt")?;
            result
        }))
        .await
    }

    async fn abort_for_chat_deletion(&self, chat: &str) -> ExecutionOperationResult<bool> {
        self.ownership.enter_deletion_suppression(chat);
        let owner = self.owned();
        let chat = chat.to_owned();
        let rollback = defer({
            let owner = owner.clone();
            let chat = chat.clone();
            move || owner.rollback_deletion_after_panic(&chat)
        });
        self.owned_operation(Box::pin(async move {
            let outcome = owner
                .request_stop(&chat, ChatStopIntent::ChatDeletion)
                .wait()
                .await;
            test_fault::maybe_panic("execution.deletion.abort.settle");
            let rolled_back = if outcome
                .as_ref()
                .is_ok_and(|outcome| is_stop_satisfied(*outcome))
            {
                Ok(())
            } else {
                owner.rollback_deletion(&chat)
            };
            rollback.disarm();
            rolled_back?;
            Ok(is_stop_satisfied(outcome?))
        }))
        .await
    }

    fn rollback_chat_deletion(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.rollback_deletion(chat)
    }

    fn reserve_transcript_snapshot(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation> {
        self.assert_unowned(chat)?;
        let mut reservation = self.ownership.reserve_transcript_snapshot(chat)?;
        reservation.release = Some(self.snapshot_release_guard(reservation.clone()));
        Ok(reservation)
    }

    fn replace_turn_with_transcript_snapshot_reservation(
        &self,
        chat: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation> {
        ChatExecutionCoordinator::replace_turn_with_transcript_snapshot_reservation(
            self, chat, turn,
        )
    }

    async fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()> {
        let released = self.ownership.release_transcript_snapshot(reservation);
        if let Some(release) = &reservation.release {
            release.disarm();
        }
        released?;
        self.resume_after_snapshot(&reservation.chat_id)
    }

    async fn wait_for_dispatches(&self) -> ExecutionOperationResult<()> {
        ChatExecutionCoordinator::wait_for_dispatches(self).await
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        ChatExecutionCoordinator::owns_execution(self, chat_id)
    }

    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionCoordinator::read_chat_execution_control(self, chat).await
    }

    fn with_chat_execution_control<'a, T: 'a>(
        &'a self,
        chat: &'a str,
        operation: impl FnOnce(StoredChatExecutionControlState) -> LocalExecutionFuture<'a, T> + 'a,
    ) -> LocalExecutionFuture<'a, T> {
        Box::pin(self.controls.with_control(chat, operation))
    }

    async fn clear_chat_queue(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.ownership.clear_abort_suppression(chat);
        self.ownership.consume_drain_request(chat);
        let control = self.controls.clear(chat).await?;
        self.request_drain(chat, "queue clear")?;
        Ok(control)
    }

    async fn discard_pending_chat_input(
        &self,
        chat: &str,
        check_binding: &dyn Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls
            .discard_pending_input_checked(chat, check_binding)
            .await
    }

    async fn pause_chat_queue(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        Ok(self.controls.pause(chat).await?.control)
    }

    async fn resume_chat_queue(
        &self,
        chat: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let result = self.controls.resume(chat, pause_id).await?;
        if result.changed {
            self.ownership.clear_abort_suppression(chat);
        }
        Ok(result.control)
    }

    async fn resume_and_drain(
        &self,
        chat: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let control = self.resume_chat_queue(chat, pause_id).await?;
        self.request_drain(chat, "queue resume")?;
        Ok(control)
    }
}

#[async_trait(?Send)]
impl ChatExecutionQueries for ChatExecutionCoordinator {
    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionCoordinator::read_chat_execution_control(self, chat).await
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        ChatExecutionCoordinator::owns_execution(self, chat_id)
    }

    fn is_chat_turn_reserved(&self, chat: &str) -> bool {
        self.query_state.is_chat_turn_reserved(chat)
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        self.query_state.get_turn_reserved_chat_ids()
    }

    fn is_chat_stop_in_flight(&self, chat: &str) -> bool {
        self.query_state.is_chat_stop_in_flight(chat)
    }
}
