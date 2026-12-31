use super::*;

pub(super) struct CoordinatorPorts(pub(super) Weak<ChatExecutionCoordinator>);

impl CoordinatorPorts {
    pub(super) fn owner(&self) -> ExecutionOperationResult<Rc<ChatExecutionCoordinator>> {
        self.0
            .upgrade()
            .ok_or_else(|| Box::new(server_shutting_down_error()) as Box<dyn Error>)
    }
}

impl ChatExecutionControlOperationsHost for CoordinatorPorts {
    fn current_queue_owner(
        &self,
        chat: &str,
    ) -> Option<garcon_contract::chat_command_contracts::AgentHandoffTarget> {
        self.0.upgrade()?.queued_handoffs.get()?.current_owner(chat)
    }

    fn reconcile_queue_order(
        &self,
        chat: &str,
        before: &StoredChatExecutionControlState,
        after: &mut StoredChatExecutionControlState,
    ) {
        if let Some(coordinator) = self.0.upgrade()
            && let Some(handoffs) = coordinator.queued_handoffs.get()
        {
            handoffs.reconcile_queue_order(chat, before, after);
        }
    }

    fn check_queue_admission(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
        owner: &crate::control_state::StoredQueueOwner,
    ) -> ExecutionOperationResult<()> {
        if let Some(handoffs) = self.owner()?.queued_handoffs.get() {
            handoffs.check_admission(chat, control, owner)?;
        }
        Ok(())
    }

    fn needs_dispatch_check(
        &self,
        chat: &str,
        owner: &crate::control_state::StoredQueueOwner,
    ) -> bool {
        self.0.upgrade().is_some_and(|coordinator| {
            coordinator
                .queued_handoffs
                .get()
                .is_some_and(|handoffs| handoffs.needs_dispatch_check(chat, owner))
        })
    }

    fn queue_source_is_literal(&self, chat: &str) -> ExecutionOperationResult<bool> {
        Ok(self.owner()?.options.host.execution_policy(chat)? == AgentExecutionPolicy::Literal)
    }

    fn queued_owner_differs(
        &self,
        chat: &str,
        owner: &garcon_contract::chat_command_contracts::AgentHandoffTarget,
    ) -> bool {
        self.0
            .upgrade()
            .is_some_and(|coordinator| coordinator.queued_owner_differs(chat, owner))
    }

    fn chat_exists(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| owner.options.host.chat_exists(chat))
    }

    fn unsettled_queue_receipt_keys(&self, chat: &str) -> HashSet<String> {
        self.0.upgrade().map_or_else(HashSet::new, |owner| {
            owner.options.host.unsettled_queue_receipt_keys(chat)
        })
    }

    fn publish(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owner()?;
        if let Some(handoffs) = owner.queued_handoffs.get() {
            handoffs.retire_superseded_wait(chat, control);
        }
        owner.queued_steers.observe(chat, control)?;
        owner.emit(CoordinatorEvent::ExecutionControlUpdated(chat, control))
    }

    fn input_accepted(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::InputAccepted(chat, None))
    }
}

#[async_trait(?Send)]
impl SteerInputDeliveryHost for CoordinatorPorts {
    fn is_shutting_down(&self) -> bool {
        self.0
            .upgrade()
            .is_none_or(|owner| owner.shutting_down.get())
    }

    async fn admit_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?.admit_user_input(chat, content, options).await
    }

    async fn restore_preamble_boundary(
        &self,
        chat: &str,
        client_message_id: &str,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .input_transcript
            .transcript
            .restore_preamble_boundary(chat, client_message_id)
            .await
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .input_transcript
            .discard(chat, client_message_id)
    }
}

#[async_trait(?Send)]
impl QueuedSteerHost for CoordinatorPorts {
    async fn resolve_content(
        &self,
        input: QueuedSteerContent<'_>,
    ) -> ExecutionOperationResult<String> {
        self.owner()?
            .options
            .host
            .resolve_steer_content(input)
            .await
    }

    fn can_deliver(&self, chat: &str) -> bool {
        self.0.upgrade().is_some_and(|owner| {
            !owner.shutting_down.get()
                && owner.options.host.chat_exists(chat)
                && owner.options.host.queue_settings_current(chat)
        })
    }

    fn request_drain(&self, chat: &str, context: &str) -> ExecutionOperationResult<()> {
        self.owner()?.request_drain(chat, context)
    }

    fn track_task(&self, task: LocalExecutionFuture<'static>) -> ExecutionOperationResult<()> {
        self.owner()?.track_dispatch(task);
        Ok(())
    }
}

#[async_trait(?Send)]
impl ControlInputDeliveryOptions for CoordinatorPorts {
    async fn capture_target(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        Ok(self
            .owner()?
            .steer_input
            .capture_control_target(chat, None)
            .await)
    }

    async fn deliver_steer(
        &self,
        chat: &str,
        content: &str,
        view: &str,
        target: &CapturedSteerTarget,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .steer_input
            .deliver_control(chat, content, view, target)
            .await
    }

    async fn schedule_run(
        &self,
        chat: &ChatId,
        content: &str,
        view: &str,
        on_reserved: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .schedule_control_run(chat, content, view, on_reserved)
            .await
    }
}

#[async_trait(?Send)]
impl AcceptedInputCoordinator for CoordinatorPorts {
    fn request_drain(&self, chat: &str, context: &str) -> ExecutionOperationResult<()> {
        self.owner()?.request_drain(chat, context)
    }

    fn reserve_direct(
        &self,
        chat: &ChatId,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation> {
        self.owner()?.reserve_direct_turn(chat, turn)
    }

    fn checkpoint(&self, reservation: &DirectTurnReservation) -> ExecutionOperationResult<()> {
        self.owner()?
            .assert_direct_turn_reservation_active(reservation)?;
        check_admission(reservation)
    }

    async fn has_matching_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?
            .input_transcript
            .has_matching(chat, content, options)
            .await
    }

    async fn admit_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        SteerInputDeliveryHost::admit_input(self, chat, content, options).await
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        SteerInputDeliveryHost::discard_prepared_input(self, chat, client_message_id)
    }

    async fn release_direct(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .finish_direct(reservation, DirectOutcome::Released)
            .await
    }

    fn run_direct(
        self: Rc<Self>,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> LocalExecutionFuture<'static> {
        Box::pin(async move {
            self.owner()?
                .run_direct(
                    &reservation,
                    &content,
                    options,
                    dispatch,
                    before_failure_release,
                )
                .await
        })
    }

    fn track_dispatch(&self, task: LocalExecutionFuture<'static>) -> ExecutionOperationResult<()> {
        self.owner()?.track_dispatch(task);
        Ok(())
    }

    async fn steer(
        &self,
        input: AcceptedSteerDelivery<'_>,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        self.owner()?.steer_input.deliver(input).await
    }
}

#[async_trait(?Send)]
impl QueueDispatchCallbacks for CoordinatorPorts {
    fn queued_owner_differs(
        &self,
        chat: &str,
        owner: &crate::control_state::StoredQueueOwner,
    ) -> bool {
        self.needs_dispatch_check(chat, owner)
    }

    fn queue_settings_current(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| owner.options.host.queue_settings_current(chat))
    }

    fn can_dispatch(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| owner.options.host.can_dispatch(chat))
    }

    fn is_shutting_down(&self) -> bool {
        SteerInputDeliveryHost::is_shutting_down(self)
    }

    fn register_queued(
        &self,
        chat: &str,
        content: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?.input_transcript.register_queued(
            chat,
            content,
            &UserInputAdmissionOptions::from_run_options(options, None),
        )
    }

    fn register_queued_with_view(
        &self,
        chat: &str,
        content: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        self.owner()?.input_transcript.register_queued_with_view(
            chat,
            content,
            &UserInputAdmissionOptions::from_run_options(options, None),
        )
    }

    fn append_control_receipt(
        &self,
        chat: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .append_control_receipt(chat, entry)
    }

    fn is_control_input_view_current(
        &self,
        chat: &str,
        view: &str,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?
            .options
            .host
            .is_control_input_view_current(chat, view)
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        SteerInputDeliveryHost::discard_prepared_input(self, chat, client_message_id)
    }

    fn publish_idle(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.owner()?.emit(CoordinatorEvent::ChatIdle(chat))
    }

    fn publish_project_unavailable(
        &self,
        chat: &str,
        error: &DomainError,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::ProjectUnavailable(chat, error))
    }

    async fn wait_for_transcript_commit_dispatch(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .wait_for_transcript_commit_dispatch(chat)
            .await;
        Ok(())
    }

    async fn wait_for_terminal_enqueue(
        &self,
        chat: &str,
        run: &str,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .wait_for_terminal_enqueue(chat, run)
            .await;
        Ok(())
    }

    fn publish_turn_failed(
        &self,
        chat: &str,
        message: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::TurnFailed(chat, message, options))
    }

    fn publish_turn_started(&self, chat: &str, run_id: &str) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::TurnStarted(chat, run_id))
    }

    fn retire_attempt(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owner()?;
        owner.retire_attempt(chat, attempt, None)?;
        owner.ownership.request_drain(chat);
        owner.invalidate_processing(chat)
    }
}
