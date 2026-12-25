use super::*;

struct QueueDirectorySettlement<'a> {
    coordinator: &'a ChatExecutionCoordinator,
    port: &'a dyn WorkingDirectorySettlementPort,
}

#[async_trait(?Send)]
impl WorkingDirectorySettlementPort for QueueDirectorySettlement<'_> {
    async fn settle(
        &self,
        chat: &str,
        turn: &TurnEventMetadata,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        let (
            Some(handoffs),
            Some(snapshot),
            Some(epoch),
            Some(garcon_contract::command_output::CommandWorkingDirectory::Reported { .. }),
        ) = (
            self.coordinator.queued_handoffs.get(),
            turn.execution_snapshot.as_ref(),
            turn.agent_ownership_epoch.as_deref(),
            turn.working_directory.as_ref(),
        )
        else {
            return self.port.settle(chat, turn, is_current).await;
        };
        let previous = handoffs.literal_destination(chat, epoch);
        let result = self.port.settle(chat, turn, is_current).await?;
        if matches!(result, WorkingDirectorySettlement::Settled)
            && is_current()
            && let Some(previous) = previous
            && previous.agent_id == snapshot.agent_id
            && previous.executor_id == snapshot.executor_id
            && previous.project_path == snapshot.project_path
            && let Some(mut current) = handoffs.literal_destination(chat, epoch)
            && current.project_path != previous.project_path
        {
            let settled =
                std::mem::replace(&mut current.project_path, previous.project_path.clone());
            if current == previous {
                self.coordinator
                    .controls
                    .settle_literal_queue(chat, &previous, &settled, epoch, is_current)
                    .await?;
            }
        }
        Ok(result)
    }
}

struct TerminalSettlement<'a> {
    coordinator: &'a ChatExecutionCoordinator,
    projection: Option<&'a TerminalProjection>,
}

#[async_trait(?Send)]
impl TerminalSettlementHost for TerminalSettlement<'_> {
    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        self.coordinator.options.host.execution_policy(chat)
    }

    fn retire(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()> {
        self.coordinator.retire_attempt(chat, attempt, None)?;
        if self
            .projection
            .is_some_and(|projection| projection.owns_retirement(chat, attempt))
        {
            return Ok(());
        }
        self.coordinator
            .emit(CoordinatorEvent::ProcessingInvalidated(
                chat,
                ProcessingInvalidation::TerminalReleased,
            ))
    }

    async fn check_idle(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.coordinator.check_chat_idle(chat).await
    }
}

impl ChatExecutionCoordinator {
    pub async fn on_agent_turn_terminal(
        &self,
        chat_id: &str,
        turn: Option<&TurnEventMetadata>,
        outcome: AgentTurnSettlementOutcome,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settle_terminal(chat_id, turn, outcome, None).await
    }

    pub async fn settle_projected_terminal(
        &self,
        projection: &TerminalProjection,
        outcome: AgentTurnSettlementOutcome,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settle_terminal(
            projection.chat_id(),
            projection.turn(),
            outcome,
            Some(projection),
        )
        .await
    }

    async fn settle_terminal(
        &self,
        chat_id: &str,
        turn: Option<&TurnEventMetadata>,
        outcome: AgentTurnSettlementOutcome,
        projection: Option<&TerminalProjection>,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        if !self.options.host.chat_exists(chat_id) {
            let identity = turn.map(TurnEventMetadata::identity);
            if let Some(attempt) = self.ownership.attempt(chat_id)
                && attempt.matches(identity.as_ref())
            {
                self.retire_attempt(chat_id, &attempt, None)?;
            }
            return Ok(WorkingDirectorySettlement::Settled);
        }
        let settlement = self
            .options
            .working_directory_settlement
            .as_deref()
            .map(|port| QueueDirectorySettlement {
                coordinator: self,
                port,
            });
        settle_agent_turn(
            TerminalSettlementDependencies {
                ownership: &self.ownership,
                control: self.controls.as_ref(),
                working_directory: settlement
                    .as_ref()
                    .map(|port| port as &dyn WorkingDirectorySettlementPort),
                host: &TerminalSettlement {
                    coordinator: self,
                    projection,
                },
            },
            chat_id,
            turn,
            outcome,
        )
        .await
    }

    pub fn mark_run_terminal_committed(&self, chat_id: &str, run_id: &str) {
        self.ownership.mark_run_terminal_committed(chat_id, run_id);
    }

    pub fn replace_turn_with_transcript_snapshot_reservation(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation> {
        let mut reservation = self
            .ownership
            .replace_turn_with_transcript_snapshot(chat_id, turn)?;
        let untracked = reservation.clone();
        self.ownership
            .track_repair_snapshot(&mut reservation, || self.snapshot_release_guard(untracked));
        Some(reservation)
    }

    pub fn get_queued_turn_finalization(
        &self,
        chat_id: &str,
        turn_id: Option<&str>,
    ) -> Option<QueuedTurnFinalization> {
        self.ownership.finalization(chat_id, turn_id)
    }

    pub fn bind_queued_handoffs(&self, service: Rc<QueuedHandoffs>) {
        assert!(
            self.queued_handoffs.set(service).is_ok(),
            "queued handoffs already bound"
        );
    }

    pub(crate) fn shutting_down(&self) -> bool {
        self.shutting_down.get()
    }

    pub(super) fn queued_owner_differs(
        &self,
        chat: &str,
        owner: &garcon_contract::chat_command_contracts::AgentHandoffTarget,
    ) -> bool {
        self.queued_handoffs
            .get()
            .is_some_and(|handoffs| handoffs.owner_differs(chat, owner))
    }

    pub fn resume_queued_handoffs_for_retired_executors(&self) {
        if let Some(handoffs) = self.queued_handoffs.get() {
            self.wake_executor_waits(handoffs.take_retired_executor_waits());
        }
    }

    pub fn resume_queued_handoffs_for_executor(&self, executor: &str) {
        if let Some(handoffs) = self.queued_handoffs.get() {
            self.wake_executor_waits(handoffs.take_executor_ready(executor));
        }
    }

    fn wake_executor_waits(&self, chats: Vec<String>) {
        for chat in chats {
            self.settle_detached(
                "queue: executor handoff drain failed",
                Ok(self.request_drain(&chat, "handoff executor changed")),
            );
        }
    }

    pub(crate) fn resume_handoff_on_settlement(
        &self,
        chat: &str,
        watch: &crate::managed_operation::observer::Watch,
    ) {
        let owner = self.self_ref.clone();
        let chat = chat.to_owned();
        watch.resume_handoff_on_settlement(move || {
            if let Some(owner) = owner.upgrade()
                && !owner.shutting_down()
            {
                spawn_contained(
                    "execution.handoff.resume",
                    Rc::new(owner.logger.clone()),
                    async move {
                        owner.settle_detached(
                            "queue: managed handoff drain failed",
                            Ok(owner.request_drain(&chat, "managed turn settled")),
                        );
                    },
                );
            }
        });
    }

    pub fn resume_queued_handoff_after_recovery(&self, chat: &str) -> ExecutionOperationResult<()> {
        if self
            .queued_handoffs
            .get()
            .is_some_and(|handoffs| handoffs.take_recovered(chat))
        {
            self.request_drain(chat, "handoff recovered")?;
        }
        Ok(())
    }

    pub(crate) async fn retire_committed_handoff_input(
        &self,
        chat: &str,
        entry: &crate::control_state::StoredQueueEntry,
    ) -> ExecutionOperationResult<bool> {
        use crate::{
            chat_execution_control_operations::DequeuedTurnAdmission,
            chat_execution_control_transitions::DequeuedTurnInput,
            handoff_commands::QueuedHandoffSuperseded,
        };

        let Some(submission) = &entry.submission else {
            return Ok(false);
        };
        let options = UserInputAdmissionOptions {
            client_message_id: Some(submission.client_message_id.clone()),
            transcript_view_id: Some(submission.transcript_view_id.clone()),
            images: Some(entry.images.clone()),
            created_at: Some(entry.created_at.clone()),
            ..Default::default()
        };
        if !self
            .input_transcript
            .has_matching(chat, &entry.content, &options)
            .await?
        {
            return Ok(false);
        }
        self.controls
            .dequeue_next_turn(chat, |input| match input {
                DequeuedTurnInput::User { entry: head }
                    if head.id == entry.id && head.revision == entry.revision =>
                {
                    Ok(DequeuedTurnAdmission::AlreadyCommitted)
                }
                _ => Err(QueuedHandoffSuperseded.into()),
            })
            .await?;
        Ok(true)
    }

    pub(crate) async fn read_queued_handoff_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<Option<Rc<StoredChatExecutionControlState>>> {
        let control = self.controls.read(chat).await?;
        Ok((!self.shutting_down()).then_some(control))
    }

    pub(crate) async fn fail_queued_handoff(
        &self,
        chat: &str,
        entry: &crate::control_state::StoredQueueEntry,
        error: &dyn Error,
    ) -> ExecutionOperationResult<bool> {
        let paused = self
            .controls
            .pause_after_handoff_failure(chat, &entry.id, || !self.shutting_down())
            .await?;
        if paused {
            self.queue_drainer.fail_handoff(chat, entry, error).await?;
        }
        Ok(paused)
    }

    pub async fn check_chat_idle(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if self.shutting_down.get()
            || self.ownership.is_draining(chat_id)
            || self.turn_runner.is_chat_running(chat_id)
        {
            return Ok(());
        }
        let control = self.controls.read(chat_id).await?;
        if self.is_drain_suppressed(chat_id) {
            if self.ownership.has_drain_request(chat_id)
                && self
                    .ownership
                    .has_suppression(chat_id, DrainSuppressionReason::ManualStop)
            {
                return Ok(());
            }
            if !has_pending_turn_input(&control) {
                self.ownership.consume_drain_request(chat_id);
                self.emit(CoordinatorEvent::ChatIdle(chat_id))?;
            }
            return Ok(());
        }
        let blocked = control.pause.is_some()
            || !self.options.host.queue_settings_current(chat_id)
            || (!self.options.host.can_dispatch(chat_id)
                && self.queue_drainer.handoff_head(chat_id, &control).is_none());
        if !blocked
            && (!control.control_entries.is_empty()
                || control
                    .entries
                    .iter()
                    .any(|entry| entry.status == StoredQueueEntryStatus::Queued))
        {
            drop(control);
            return self.trigger_drain(chat_id).await;
        }
        if blocked || !has_pending_turn_input(&control) {
            self.ownership.consume_drain_request(chat_id);
            self.emit(CoordinatorEvent::ChatIdle(chat_id))?;
        }
        Ok(())
    }

    pub fn retry_queued_steers(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.queued_steers.retry(chat_id)
    }

    pub async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls
            .read(chat_id)
            .await
            .map(|control| control.as_ref().clone())
    }

    pub async fn create_chat_queue_entry(
        &self,
        chat_id: &str,
        content: String,
        command: Option<QueueCommandIdentity>,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        self.controls
            .create(
                chat_id,
                &QueueEntryInput {
                    owner: None,
                    content,
                    images: Vec::new(),
                    command,
                    submission: None,
                },
                None,
            )
            .await
    }

    pub async fn deliver_control_input(
        &self,
        chat_id: ChatId,
        content: &str,
        transcript_view_id: &str,
        emitting_run_id: Option<&str>,
        signal: ControlInputSignal<'_>,
        on_control_run: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        self.control_input
            .deliver(
                &chat_id,
                content,
                transcript_view_id,
                emitting_run_id,
                signal,
                on_control_run,
            )
            .await
    }

    pub async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        match self
            .offer_server_control_input(chat_id, &input, signal, None)
            .await?
        {
            ServerControlOffer::Delivered => Ok(ServerControlDisposition::Delivered),
            ServerControlOffer::Queued => Ok(ServerControlDisposition::Queued),
            ServerControlOffer::AfterTurn { attempt } => {
                tokio::select! {
                    biased;
                    () = signal.token.cancelled() => return Err((signal.reason)()),
                    () = attempt.wait_until_settled() => {}
                }
                self.queue_server_control_input(chat_id, &input, signal)
                    .await
            }
        }
    }

    pub async fn offer_server_control_input(
        &self,
        chat_id: &str,
        input: &ServerControlInput,
        signal: ControlInputSignal<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<ServerControlOffer> {
        self.check_server_control(chat_id, signal)?;
        let control = self.controls.read(chat_id).await?;
        signal.check()?;
        if control.pause.is_none()
            && control.control_entries.is_empty()
            && let Some(target) = self
                .steer_input
                .capture_control_target(chat_id, deadline)
                .await
        {
            return Ok(
                match self
                    .control_input
                    .offer_to_captured_target(
                        chat_id,
                        &input.content,
                        &input.transcript_view_id,
                        &target,
                        signal,
                    )
                    .await?
                {
                    CapturedControlOffer::Delivered => ServerControlOffer::Delivered,
                    CapturedControlOffer::AfterTurn { attempt } => {
                        ServerControlOffer::AfterTurn { attempt }
                    }
                },
            );
        }
        self.queue_server_control_input(chat_id, input, signal)
            .await?;
        Ok(ServerControlOffer::Queued)
    }

    pub async fn deliver_script_control_input(
        &self,
        chat_id: &str,
        run_id: &str,
        input: ServerControlInput,
        guard: crate::control_state::ScriptControlCheck,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        use crate::control_input_delivery::is_definitive_control_non_delivery;

        guard.check()?;
        self.check_server_control(chat_id, signal)?;
        let control = self.controls.read(chat_id).await?;
        signal.check()?;
        guard.check()?;
        if control.pause.is_none()
            && control.control_entries.is_empty()
            && let Some(target) = self
                .steer_input
                .capture_script_target(
                    chat_id,
                    run_id,
                    garcon_base::interactive_deadline::interactive_deadline(),
                )
                .await
        {
            let control = self.controls.read(chat_id).await?;
            signal.check()?;
            guard.check()?;
            if control.pause.is_none()
                && control.control_entries.is_empty()
                && target.provider_target.is_some()
            {
                let mut steer_guard = guard.clone();
                let refreshed = steer_guard.refresh_reply()?;
                let content = refreshed.as_deref().unwrap_or(&input.content);
                match self
                    .steer_input
                    .deliver_script_control(
                        chat_id,
                        content,
                        &input.transcript_view_id,
                        &target,
                        &steer_guard,
                    )
                    .await
                {
                    Ok(()) => {
                        if input.receipt.is_some() {
                            self.options.host.append_control_receipt(
                                chat_id,
                                &crate::control_state::StoredControlInputEntry {
                                    id: run_id.to_owned(),
                                    input,
                                    script_guard: Some(guard),
                                },
                            )?;
                        }
                        return Ok(ServerControlDisposition::Delivered);
                    }
                    Err(error) if is_definitive_control_non_delivery(error.as_ref()) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        self.queue_script_control_input(chat_id, input, guard, signal)
            .await
    }

    pub async fn queue_script_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        guard: crate::control_state::ScriptControlCheck,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        guard.check()?;
        self.check_server_control(chat_id, signal)?;
        let owner = self.owned();
        let chat = chat_id.to_owned();
        self.owned_operation(Box::pin(async move {
            owner
                .controls
                .enqueue_control_guarded(
                    &chat,
                    &input,
                    crate::chat_execution_control_operations::ControlAdmission::ScriptReply(guard),
                )
                .await?;
            owner.request_drain(&chat, "script result")?;
            Ok(ServerControlDisposition::Queued)
        }))
        .await
    }

    fn check_server_control(
        &self,
        chat_id: &str,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<()> {
        signal.check()?;
        if self.shutting_down.get() {
            return Err(Box::new(server_shutting_down_error()));
        }
        if !self.options.host.chat_exists(chat_id) {
            return Err(Box::new(chat_not_found_error()));
        }
        Ok(())
    }

    pub(crate) async fn offer_checked_message(
        &self,
        chat: &str,
        input: &ServerControlInput,
        guard: &crate::control_state::ScriptControlCheck,
        signal: ControlInputSignal<'_>,
        deadline: f64,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        self.check_server_control(chat, signal)?;
        let control = self.controls.read(chat).await?;
        if control.pause.is_none()
            && control.control_entries.is_empty()
            && let Some(target) = self
                .steer_input
                .capture_control_target(chat, Some(deadline))
                .await
        {
            guard.check()?;
            signal.check()?;
            if target.provider_target.is_some() {
                match self
                    .steer_input
                    .deliver_script_control(
                        chat,
                        &input.content,
                        &input.transcript_view_id,
                        &target,
                        guard,
                    )
                    .await
                {
                    Ok(()) => return Ok(ServerControlDisposition::Delivered),
                    Err(error)
                        if crate::control_input_delivery::is_definitive_control_non_delivery(
                            error.as_ref(),
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        self.enqueue_checked_message(chat, input, guard.clone(), signal)
            .await?;
        Ok(ServerControlDisposition::Queued)
    }

    async fn enqueue_checked_message(
        &self,
        chat: &str,
        input: &ServerControlInput,
        guard: crate::control_state::ScriptControlCheck,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<()> {
        self.check_server_control(chat, signal)?;
        self.controls
            .enqueue_control_guarded(
                chat,
                input,
                crate::chat_execution_control_operations::ControlAdmission::Checked(guard),
            )
            .await?;
        self.request_drain(chat, "checked message")?;
        Ok(())
    }

    pub async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: &ServerControlInput,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        self.check_server_control(chat_id, signal)?;
        let owner = self.owned();
        let (chat_id, input) = (chat_id.to_owned(), input.clone());
        self.owned_operation(Box::pin(async move {
            owner.controls.enqueue_control(&chat_id, &input).await?;
            owner.request_drain(&chat_id, "server control input")?;
            Ok(ServerControlDisposition::Queued)
        }))
        .await
    }

    pub(super) fn invalidate_processing(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.emit(CoordinatorEvent::ProcessingInvalidated(
            chat_id,
            ProcessingInvalidation::StateChanged,
        ))
    }

    pub(super) fn is_drain_suppressed(&self, chat_id: &str) -> bool {
        self.ownership
            .has_suppression(chat_id, DrainSuppressionReason::Abort)
            || self
                .ownership
                .has_suppression(chat_id, DrainSuppressionReason::Deletion)
    }

    pub(super) fn request_drain(
        &self,
        chat_id: &str,
        context: &str,
    ) -> ExecutionOperationResult<()> {
        self.ownership.request_drain(chat_id);
        if let Some(task) = self.prepare_drain(chat_id)? {
            let context = context.to_owned();
            let logger = self.logger.clone();
            spawn_contained(
                "execution.drain.task",
                Rc::new(self.logger.clone()),
                async move {
                    if let Err(error) = task.await {
                        logger.error(&format!("queue: {context} drain error: {error}"));
                    }
                },
            );
        }
        Ok(())
    }

    pub fn settings_refreshed(&self, chat_id: &str) {
        if let Err(error) = self.queued_steers.settings_refreshed(chat_id) {
            self.logger.error(&format!(
                "queued steer retry after settings refresh failed ({chat_id}): {error}"
            ));
        }
        if has_pending_turn_input(&self.query_state.repository.load(chat_id))
            && let Err(error) = self.request_drain(chat_id, "settings refresh")
        {
            self.logger.error(&format!(
                "queue: settings refresh failed ({chat_id}): {error}"
            ));
        }
    }

    pub async fn trigger_drain(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if let Some(task) = self.prepare_drain(chat_id)? {
            self.owned_operation(task).await?;
        }
        Ok(())
    }

    pub(super) fn prepare_drain(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Option<LocalExecutionFuture<'static>>> {
        if self.shutting_down.get()
            || self
                .queued_handoffs
                .get()
                .is_some_and(|handoffs| handoffs.awaiting_recovery(chat_id))
        {
            return Ok(None);
        }
        if self.ownership.has_direct(chat_id)
            || self.ownership.has_transcript_snapshot(chat_id)
            || self.ownership.is_draining(chat_id)
            || self.ownership.has_attempt(chat_id)
        {
            self.ownership.request_drain(chat_id);
            return Ok(None);
        }
        if self.is_drain_suppressed(chat_id) || self.turn_runner.is_chat_running(chat_id) {
            return Ok(None);
        }
        if !self.options.host.queue_settings_current(chat_id) {
            self.ownership.consume_drain_request(chat_id);
            self.invalidate_processing(chat_id)?;
            return Ok(None);
        }
        if !self.options.host.can_dispatch(chat_id) {
            let control = self.query_state.repository.load(chat_id);
            if self.queue_drainer.handoff_head(chat_id, &control).is_none() {
                self.ownership.consume_drain_request(chat_id);
                self.invalidate_processing(chat_id)?;
                return Ok(None);
            }
        }
        let ledger = self.options.host.capture_queue_drain(chat_id)?;
        self.ownership.consume_drain_request(chat_id);
        self.ownership.begin_drain(chat_id)?;
        self.ownership.consume_drain_request(chat_id);
        let owner = self.owned();
        let chat_id = chat_id.to_owned();
        let completed = Rc::new(Cell::new(false));
        let exited = Rc::new(Cell::new(false));
        let exit = defer({
            let owner = owner.clone();
            let chat_id = chat_id.clone();
            let completed = completed.clone();
            let exited = exited.clone();
            move || {
                if !completed.get() {
                    owner.retire_abandoned_attempt(&chat_id);
                }
                owner.ownership.end_drain(&chat_id);
                owner.ownership.exit_manual_stop(&chat_id, false);
                owner.ownership.notify_owners_changed();
                if !exited.get() {
                    owner.refresh_processing_after_panic(&chat_id);
                }
            }
        });
        Ok(Some(Box::pin(async move {
            let result = contain_future(
                "execution.drain",
                owner.queue_drainer.run(&chat_id, ledger.as_ref()),
            )
            .await;
            test_fault::maybe_panic("execution.drain.settle");
            completed.set(result.is_ok());
            exited.set(true);
            exit.run_now();
            owner.invalidate_processing(&chat_id)?;
            let handoff = owner.execution_result(result)?;
            if let Some(entry) = handoff
                && let Some(handoffs) = owner.queued_handoffs.get().cloned()
            {
                let chat = garcon_contract::chat_id::ChatId::parse_str(&chat_id)?;
                let coordinator = owner.clone();
                owner.track_dispatch(Box::pin(async move {
                    if handoffs.commit(coordinator.clone(), chat, entry).await? {
                        coordinator.request_drain(&chat_id, "queued handoff")?;
                    }
                    Ok(())
                }));
            } else if !owner.shutting_down.get() && owner.ownership.has_drain_request(&chat_id) {
                owner.check_chat_idle(&chat_id).await?;
            }
            Ok(())
        })))
    }

    pub(super) fn retire_attempt(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: Option<&AdmissionAbortReason>,
    ) -> ExecutionOperationResult<()> {
        if self.ownership.retire_attempt(chat_id, attempt, reason) {
            self.emit(CoordinatorEvent::TurnSettled(chat_id, &attempt.identity()))?;
            self.ownership.notify_owners_changed();
        }
        Ok(())
    }

    pub(super) fn rollback_deletion(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.ownership.clear_deletion_suppression(chat_id);
        self.request_drain(chat_id, "deletion rollback")
    }

    pub(super) fn rollback_deletion_after_panic(&self, chat: &str) {
        let rolled_back = contain_sync("execution.deletion.suppression", || {
            self.rollback_deletion(chat)
        });
        self.settle_detached("queue: deletion suppression rollback failed", rolled_back);
    }

    pub(super) fn refresh_processing_after_panic(&self, chat: &str) {
        let refresh = contain_sync("execution.processing.recover", || {
            self.invalidate_processing(chat)
        });
        self.settle_detached("queue: processing recovery failed", refresh);
    }

    pub(super) fn settle_detached(
        &self,
        context: &str,
        result: Result<ExecutionOperationResult<()>, PanicReport>,
    ) {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = contain_sync("execution.cleanup.log", || {
                    self.logger.warn(&format!("{context}: {error}"));
                });
            }
            Err(report) => report.log(&self.logger, context),
        }
    }

    pub(super) fn rearm_after_panic(&self, chat: &str, context: &str) {
        let rearmed = contain_sync("execution.drain.rearm", || {
            if self.ownership.has_drain_request(chat) {
                self.request_drain(chat, context)?;
            }
            Ok(())
        });
        self.settle_detached("queue: drain rearm failed", rearmed);
    }
}
