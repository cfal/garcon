use super::*;

fn pause_on_user_stop(control: &StoredChatExecutionControlState) -> bool {
    use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;

    !control.entries.is_empty()
        || control.control_entries.iter().any(|entry| {
            entry.input.inter_agent_message.is_none()
                && !matches!(
                    entry
                        .input
                        .receipt
                        .as_ref()
                        .map(|receipt| receipt.detail.as_ref()),
                    Some(TranscriptNoticeDetail::InterAgentMessageReceived { .. })
                )
        })
}

pub(super) fn shutdown_reason() -> AdmissionAbortReason {
    Rc::new(Box::new(std::io::Error::other(
        "Turn interrupted because the server is shutting down",
    )))
}

#[async_trait(?Send)]
impl InterruptAgentTurnHost for ChatExecutionCoordinator {
    async fn abort_session(&self, chat: &str) -> ExecutionOperationResult<bool> {
        let acknowledged = self.turn_runner.abort_session(chat).await?;
        if self.shutting_down.get() {
            microtask_hop().await;
        }
        Ok(acknowledged)
    }

    fn retire(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: &AdmissionAbortReason,
    ) -> ExecutionOperationResult<()> {
        self.retire_attempt(chat, attempt, Some(reason))
    }
}

impl ChatExecutionCoordinator {
    pub fn capture_script_stop_turn(&self, chat: &str) -> Option<TurnIdentity> {
        self.ownership
            .attempt(chat)
            .filter(|attempt| !attempt.has_terminal_commit() && !attempt.is_settled())
            .map(|attempt| attempt.identity())
    }

    pub async fn stop_script_child(
        &self,
        chat: &str,
        captured: Option<TurnIdentity>,
        guard: crate::control_state::ScriptControlCheck,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move {
            guard.check()?;
            if owner.capture_script_stop_turn(&chat) != captured {
                return Ok(ManagedStopOutcome::NotCurrent);
            }
            owner
                .manual_stop(
                    &chat,
                    |_| guard.is_current() && owner.capture_script_stop_turn(&chat) == captured,
                    async {
                        guard.check()?;
                        if owner.capture_script_stop_turn(&chat) != captured {
                            return Ok(ManagedStopOutcome::NotCurrent);
                        }
                        let Some(turn) = &captured else {
                            return Ok(ManagedStopOutcome::AlreadyIdle);
                        };
                        owner
                            .stop_exact_turn_checked(&chat, turn, || Ok(guard.check()?))
                            .await
                    },
                )
                .await
        }))
        .await
    }

    pub fn begin_shutdown(&self) -> Vec<String> {
        self.shutting_down.set(true);
        self.ownership.begin_shutdown(&shutdown_reason())
    }

    pub async fn abort_for_shutdown(&self, chat_id: &str) -> ExecutionOperationResult<bool> {
        self.ownership.abort_admission(chat_id, &shutdown_reason());
        Ok(is_stop_satisfied(
            self.request_stop(chat_id, ChatStopIntent::Stop)
                .wait()
                .await?,
        ))
    }

    pub async fn wait_for_execution_owners(&self) {
        self.ownership.wait_for_owners().await;
    }

    pub async fn wait_for_dispatches(&self) -> ExecutionOperationResult<()> {
        loop {
            let tasks: Vec<_> = self.dispatch_tasks.borrow().values().cloned().collect();
            if tasks.is_empty() {
                return Ok(());
            }
            futures::future::try_join_all(tasks.iter().map(|task| task.wait())).await?;
        }
    }

    pub(super) fn request_stop(
        &self,
        chat_id: &str,
        intent: ChatStopIntent,
    ) -> Rc<TrackedTask<ChatStopOutcome>> {
        let _ = self.emit(CoordinatorEvent::StopRequested(chat_id));
        if let Some(task) = self.query_state.stop_tasks.borrow().get(chat_id) {
            return task.clone();
        }
        let interrupted = self.ownership.attempt(chat_id).map(|a| a.identity());
        let task = Rc::new(TrackedTask::new());
        self.query_state
            .stop_tasks
            .borrow_mut()
            .insert(chat_id.into(), task.clone());
        let owner = self.owned();
        let chat = chat_id.to_owned();
        let running = task.clone();
        let mut guard = TrackedTaskGuard::new(running.clone(), {
            let owner = owner.clone();
            let chat = chat.clone();
            move |tracked| {
                let mut tasks = owner.query_state.stop_tasks.borrow_mut();
                if tasks
                    .get(&chat)
                    .is_some_and(|current| Rc::ptr_eq(current, tracked))
                {
                    tasks.shift_remove(&chat);
                }
            }
        });
        let mut interrupt = Box::pin(contain_future("execution.stop.interrupt", {
            let owner = owner.clone();
            let chat = chat.clone();
            async move { interrupt_agent_turn(&owner.ownership, owner.as_ref(), &chat).await }
        }));
        if !self.shutting_down.get()
            && matches!(
                intent,
                ChatStopIntent::Stop | ChatStopIntent::InterruptAndSend
            )
            && let Some(run) = interrupted
                .as_ref()
                .and_then(|turn| turn.turn_id.as_deref())
            && let Some(observer) = self.managed_observer()
        {
            observer.note_exact_stop(chat_id, run);
        }
        let first = poll_once(interrupt.as_mut());
        tokio::task::spawn_local(async move {
            let stopped = match first {
                Poll::Ready(outcome) => outcome,
                Poll::Pending => interrupt.await,
            };
            let finished = contain_future("execution.stop.finish", async {
                test_fault::maybe_panic("execution.stop.finish");
                let outcome = match stopped {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) => {
                        owner.logger.warn(&format!(
                            "queue: provider interrupt failed ({chat}): {}",
                            match execution_error_input(error.as_ref()) {
                                ErrorInput::Diagnostic(error) => error.diagnostic_metadata().name,
                                _ => error_metadata(error.as_ref()).name,
                            }
                        ));
                        ChatStopOutcome::Failed
                    }
                    Err(report) => {
                        report.log_with(
                            &owner.logger,
                            "queue: provider interrupt failed",
                            &[("chatId", serde_json::Value::String(chat.clone()))],
                        );
                        ChatStopOutcome::Failed
                    }
                };
                let result = owner.emit(CoordinatorEvent::SessionStopped(
                    &chat,
                    outcome,
                    intent,
                    interrupted.as_ref(),
                ));
                if outcome == ChatStopOutcome::InterruptRequested
                    && let Some(run) = interrupted
                        .as_ref()
                        .and_then(|turn| turn.turn_id.as_deref())
                {
                    owner
                        .options
                        .host
                        .wait_for_terminal_enqueue(&chat, run)
                        .await;
                }
                guard.remove();
                let result = owner
                    .invalidate_processing(&chat)
                    .and(result)
                    .map(|()| outcome);
                owner.report_tracked_error(&running, &result);
                result
            })
            .await;
            if finished.is_err() {
                guard.remove();
                owner.refresh_processing_after_panic(&chat);
            }
            test_fault::maybe_panic("execution.stop.settle");
            guard.finish(owner.execution_result(finished));
        });
        task
    }

    pub(super) async fn stop_exact_turn(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.stop_exact_turn_checked(chat_id, turn, || Ok(())).await
    }

    pub(crate) async fn stop_workflow_turn(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
        guard: &crate::workflow_control::WorkflowControlCheck,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.stop_exact_turn_checked(chat_id, turn, || guard.check())
            .await
    }

    pub(crate) fn workflow_stop_turn(&self, chat_id: &str) -> Option<String> {
        self.ownership.attempt(chat_id)?.identity().turn_id
    }

    async fn stop_exact_turn_checked(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
        check: impl Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        loop {
            check()?;
            let Some(attempt) = self
                .ownership
                .attempt(chat_id)
                .filter(|attempt| attempt.matches(Some(turn)))
            else {
                return Ok(ManagedStopOutcome::NotCurrent);
            };
            if attempt.has_terminal_commit() {
                return Ok(ManagedStopOutcome::AlreadyIdle);
            }
            let running = self.query_state.stop_tasks.borrow().get(chat_id).cloned();
            if let Some(running) = running {
                let _ = running.wait().await;
                continue;
            }
            let outcome = self
                .request_stop(chat_id, ChatStopIntent::Stop)
                .wait()
                .await?;
            return Ok(match outcome {
                ChatStopOutcome::InterruptRequested => ManagedStopOutcome::InterruptRequested,
                ChatStopOutcome::AlreadyIdle => ManagedStopOutcome::AlreadyIdle,
                ChatStopOutcome::Failed => ManagedStopOutcome::Failed,
            });
        }
    }

    pub(super) async fn stop(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StopActiveTurnResult> {
        let outcome = self
            .manual_stop(chat_id, pause_on_user_stop, async {
                self.request_stop(chat_id, ChatStopIntent::Stop)
                    .wait()
                    .await
            })
            .await?;
        Ok(StopActiveTurnResult {
            outcome,
            control: self.read_chat_execution_control(chat_id).await?,
        })
    }

    async fn manual_stop<T>(
        &self,
        chat_id: &str,
        eligible: impl FnOnce(&StoredChatExecutionControlState) -> bool,
        interrupt: impl std::future::Future<Output = ExecutionOperationResult<T>>,
    ) -> ExecutionOperationResult<T> {
        self.emit(CoordinatorEvent::StopRequested(chat_id))?;
        let drain_was_active = self.ownership.is_draining(chat_id);
        self.ownership.enter_abort_suppression(chat_id);
        self.ownership.enter_manual_stop(chat_id);
        let pause_completed = Cell::new(false);
        let release = || {
            self.ownership.clear_abort_suppression(chat_id);
            let drain_still_active =
                pause_completed.get() && drain_was_active && self.ownership.is_draining(chat_id);
            self.ownership.exit_manual_stop(chat_id, drain_still_active);
        };
        let abandoned = defer(|| {
            release();
            self.rearm_after_panic(chat_id, "stop suppression release");
        });
        let paused = contain_future("execution.stop.pause", async {
            test_fault::maybe_panic("execution.stop.pause");
            self.controls.pause_if(chat_id, eligible).await
        })
        .await;
        let outcome = match self.execution_result(paused) {
            Ok(_) => {
                pause_completed.set(true);
                interrupt.await
            }
            Err(error) => Err(error),
        };
        test_fault::maybe_panic("execution.stop.release");
        abandoned.disarm();
        release();
        if self.ownership.has_drain_request(chat_id) {
            self.request_drain(chat_id, "stop suppression release")?;
        }
        outcome
    }
}
