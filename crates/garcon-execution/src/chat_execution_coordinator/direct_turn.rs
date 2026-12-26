use garcon_interface::errors::AgentDeliveryOutcome;
use garcon_interface::errors::executor_disconnect::as_agent_call_error;

use crate::runtime_router_errors::dispatch_failure_detail;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectOutcome {
    Released,
    Completed,
    Failed,
}

struct PendingControlReservation {
    owner: Rc<ChatExecutionCoordinator>,
    reservation: Option<DirectTurnReservation>,
}

impl Drop for PendingControlReservation {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            let owner = self.owner.clone();
            let abandon = defer({
                let owner = owner.clone();
                let reservation = reservation.clone();
                move || owner.abandon_direct(&reservation)
            });
            let logger = Rc::new(owner.logger.clone());
            spawn_contained("execution.direct.pending_release", logger, async move {
                let _abandon = abandon;
                if let Err(error) = owner
                    .finish_direct(&reservation, DirectOutcome::Released)
                    .await
                {
                    owner
                        .options
                        .detached_failures
                        .report(execution_error_input(error.as_ref()));
                }
            });
        }
    }
}

fn admission_error(reservation: &DirectTurnReservation) -> Box<dyn Error> {
    reservation.execution_admission.abort_reason().map_or_else(
        || Box::new(garcon_base::keyed_lock::LockAborted) as Box<dyn Error>,
        shared_error,
    )
}

pub(super) fn check_admission(reservation: &DirectTurnReservation) -> ExecutionOperationResult<()> {
    if reservation.execution_admission.signal().is_cancelled() {
        return Err(admission_error(reservation));
    }
    Ok(())
}

impl ChatExecutionCoordinator {
    pub fn reserve_direct_turn(
        &self,
        chat_id: &ChatId,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation> {
        self.assert_unowned(chat_id)?;
        let reservation = self.ownership.reserve_direct(chat_id, turn)?;
        let abandon = defer({
            let reservation = reservation.clone();
            move || self.abandon_direct(&reservation)
        });
        let notified = contain_sync("execution.direct.reserve", || {
            test_fault::maybe_panic("execution.direct.reserve");
            if let Some(id) = turn.turn_id.as_deref().filter(|id| !id.is_empty()) {
                self.emit(CoordinatorEvent::TurnStarted(chat_id, id))?;
            }
            self.emit(CoordinatorEvent::ProcessingInvalidated(
                chat_id,
                ProcessingInvalidation::DirectTurnReserved,
            ))
        });
        test_fault::maybe_panic("execution.direct.reserve.settle");
        if matches!(notified, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(notified)?;
        Ok(reservation)
    }

    pub fn assert_direct_turn_reservation_active(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        if !self.ownership.is_direct_current(reservation) {
            return Err(Box::new(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Direct turn reservation is no longer active",
                409,
                true,
            )));
        }
        Ok(())
    }

    pub(super) fn assert_unowned(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if self.shutting_down.get() {
            return Err(Box::new(server_shutting_down_error()));
        }
        if self.owns_execution(chat_id) {
            return Err(Box::new(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Another chat turn already owns execution",
                409,
                true,
            )));
        }
        Ok(())
    }

    pub fn owns_execution(&self, chat_id: &str) -> bool {
        self.query_state.owns_execution(chat_id)
    }

    pub async fn run_reserved_turn(
        &self,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner
                .run_direct(&reservation, &content, options, None, None)
                .await
        }))
        .await
    }

    pub async fn release_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Released)
            .await
    }

    pub async fn complete_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Completed)
            .await
    }

    pub async fn fail_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Failed)
            .await
    }

    async fn finish_direct_owned(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        let reservation = reservation.clone();
        self.owned_operation(Box::pin(async move {
            owner.finish_direct(&reservation, outcome).await
        }))
        .await
    }

    pub(super) async fn finish_direct(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let abandon = defer(|| self.abandon_direct(reservation));
        let finished = contain_future(
            "execution.direct.finish",
            self.finish_direct_unguarded(reservation, outcome),
        )
        .await;
        if matches!(finished, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(finished)
    }

    async fn finish_direct_unguarded(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        if !self.ownership.is_direct_current(reservation) {
            return Ok(());
        }
        let chat = &reservation.chat_id;
        let attempt = self.ownership.attempt(chat);
        let pause = async {
            test_fault::maybe_panic("execution.direct.finish");
            if outcome == DirectOutcome::Failed
                && !attempt.as_ref().is_some_and(|a| a.has_terminal_commit())
                && self.options.host.chat_exists(chat)
                && self.options.host.execution_policy(chat)? == AgentExecutionPolicy::Literal
                && let Some(turn_id) = attempt.as_ref().and_then(|a| a.identity().turn_id)
            {
                self.controls
                    .pause_after_failure(chat, &FailurePauseCause::TurnFailed { turn_id })
                    .await?;
            }
            Ok(())
        }
        .await;
        if !self.ownership.is_direct_current(reservation) {
            return pause;
        }
        self.release_direct_owner(reservation, attempt, outcome)?;
        pause?;
        if !self.options.host.chat_exists(chat) || self.shutting_down.get() {
            return Ok(());
        }
        if outcome != DirectOutcome::Released || self.ownership.has_drain_request(chat) {
            let result = if outcome == DirectOutcome::Failed {
                self.check_chat_idle(chat).await
            } else {
                self.trigger_drain(chat).await
            };
            if let Err(error) = result {
                self.logger
                    .error(&format!("queue: direct completion drain error: {error}"));
            }
        }
        Ok(())
    }

    pub(super) async fn run_direct(
        &self,
        reservation: &DirectTurnReservation,
        content: &str,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> ExecutionOperationResult<()> {
        let client_message_id = options.client_message_id.clone();
        let returned = Cell::new(false);
        let abandon = defer(|| {
            if !returned.get() || self.ownership.is_direct_current(reservation) {
                let chat = &reservation.chat_id;
                let discarded = contain_sync("execution.direct.discard", || {
                    self.input_transcript
                        .discard(chat, client_message_id.as_deref())
                });
                self.settle_detached("queue: direct input cleanup failed", discarded);
            }
            self.abandon_direct(reservation);
        });
        let ran = contain_future(
            "execution.direct.run",
            self.run_direct_unguarded(
                reservation,
                content,
                options,
                dispatch,
                before_failure_release,
            ),
        )
        .await;
        test_fault::maybe_panic("execution.direct.run.settle");
        returned.set(ran.is_ok());
        if matches!(ran, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(ran)
    }

    async fn run_direct_unguarded(
        &self,
        reservation: &DirectTurnReservation,
        content: &str,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> ExecutionOperationResult<()> {
        self.assert_direct_turn_reservation_active(reservation)?;
        let chat = &reservation.chat_id;
        let identity = execution_turn_identity(&options.identity());
        let attempt = self
            .ownership
            .attempt(chat)
            .ok_or_else(|| std::io::Error::other("Direct turn execution attempt is missing"))?;
        if let Some(identity) = &identity
            && !attempt.matches(Some(identity))
        {
            attempt.replace_reserved_turn(identity.clone())?;
        }
        attempt.mark_launching();
        let dispatched = contain_future("execution.direct.dispatch", async {
            check_admission(reservation)?;
            if let Some(dispatch) = dispatch {
                dispatch(reservation.execution_admission.clone()).await
            } else {
                let dispatched_options = RunAgentTurnOptions {
                    execution_admission: Some(reservation.execution_admission.clone()),
                    ..options.clone()
                };
                self.turn_runner
                    .run_agent_turn(chat, content, dispatched_options)
                    .await
            }
        })
        .await;
        let (outcome, result) = match self.execution_result(dispatched) {
            Ok(()) => (DirectOutcome::Completed, Ok(())),
            Err(error) => {
                let delivery_unknown = as_agent_call_error(error.as_ref())
                    .is_some_and(|call| call.outcome == AgentDeliveryOutcome::Unknown);
                let certainty = if delivery_unknown {
                    DirectDispatchCertainty::Unknown
                } else {
                    DirectDispatchCertainty::Definite
                };
                let detail = dispatch_failure_detail(error.as_ref());
                let cancelled_in_flight =
                    reservation.execution_admission.abort_reason().is_some() && delivery_unknown;
                let mut failure = if cancelled_in_flight {
                    admission_error(reservation)
                } else {
                    error
                };
                if let Some(cleanup) = before_failure_release {
                    let shared = Rc::new(failure);
                    failure = match cleanup(shared.clone()).await {
                        Ok(()) => shared_error(shared),
                        Err(error) => aggregate_failure(
                            shared,
                            error,
                            format!("Direct input cleanup failed for {chat}"),
                        ),
                    };
                }
                let reported = match identity.as_ref() {
                    Some(turn) if !attempt.has_terminal_commit() => self.emit(
                        CoordinatorEvent::DirectDispatchFailed(chat, turn, certainty, &detail),
                    ),
                    _ => Ok(()),
                };
                let publish = if reservation.execution_admission.signal().is_cancelled()
                    || attempt.has_terminal_commit()
                {
                    reported
                } else {
                    reported.and_then(|()| {
                        self.emit(CoordinatorEvent::TurnFailed(
                            chat,
                            &failure.to_string(),
                            &options,
                        ))
                    })
                };
                (DirectOutcome::Failed, publish.and(Err(failure)))
            }
        };
        self.input_transcript
            .discard(chat, options.client_message_id.as_deref())?;
        self.finish_direct(reservation, outcome).await?;
        result
    }

    pub(super) async fn schedule_control_run(
        &self,
        chat: &ChatId,
        content: &str,
        view: &str,
        on_reserved: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        let (reservation, options) = self
            .prepare_control_run(chat, view, on_reserved, false)
            .await?;
        self.dispatch_control_run(reservation, content.to_owned(), options);
        Ok(())
    }

    fn dispatch_control_run(
        &self,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
    ) {
        let owner = self.owned();
        self.track_dispatch(Box::pin(async move {
            if let Err(error) = owner
                .run_direct(&reservation, &content, options, None, None)
                .await
            {
                owner
                    .logger
                    .error(&format!("queue: Server control turn failed: {error}"));
            }
            Ok(())
        }));
    }

    pub async fn deliver_workflow_report(
        &self,
        chat: &ChatId,
        view: &str,
        lock: &KeyedLock,
        stop: &tokio_util::sync::CancellationToken,
        current: impl Fn() -> bool,
        claim: impl AsyncFnOnce(
            Option<DirectTurnReservation>,
        ) -> Option<(String, crate::control_state::ScriptControlCheck)>,
    ) -> ExecutionOperationResult<bool> {
        let deadline = garcon_base::performance_clock::performance_now_ms() + 2_000.0;
        let control = self.controls.read(chat).await?;
        if control.pause.is_some()
            || self.is_drain_suppressed(chat)
            || has_pending_turn_input(&control)
        {
            return Ok(false);
        }
        let key = format!("chat:{chat}");
        if self.owns_execution(chat) {
            let Some(target) = self
                .steer_input
                .capture_control_target(chat, Some(deadline))
                .await
                .filter(|target| target.provider_target.is_some())
            else {
                return Ok(false);
            };
            let Some((text, guard)) = lock
                .run_exclusive(&key, || claim(None), Some(stop))
                .await
                .ok()
                .flatten()
            else {
                return Ok(false);
            };
            return match self
                .steer_input
                .deliver_script_control(chat, &text, view, &target, &guard)
                .await
            {
                Ok(()) => Ok(true),
                Err(error)
                    if crate::control_input_delivery::is_definitive_control_non_delivery(
                        error.as_ref(),
                    ) || error.is::<garcon_base::keyed_lock::LockAborted>()
                        || crate::execution_errors::execution_domain_error(error.as_ref())
                            .is_some_and(|e| {
                                matches!(
                                    e.code,
                                    ErrorCode::STEER_PROVIDER_REJECTED
                                        | ErrorCode::VALIDATION_FAILED
                                )
                            }) =>
                {
                    Ok(false)
                }
                Err(error) => Err(error),
            };
        }
        self.options
            .project_admission
            .assert_available(chat, Some(deadline))
            .await?;
        let prepared: ExecutionOperationResult<_> = lock
            .run_exclusive(
                &key,
                || async {
                    if !current() || self.owns_execution(chat) || self.is_drain_suppressed(chat) {
                        return Ok(None);
                    }
                    let (reservation, mut options) = self
                        .prepare_control_run(chat, view, Box::new(|_| Ok(())), true)
                        .await?;
                    let Some((text, guard)) = claim(Some(reservation.clone())).await else {
                        self.release_direct_turn(&reservation).await?;
                        return Ok(None);
                    };
                    options.script_profile = guard.provenance().0;
                    options.script_control_guard = Some(guard);
                    options.literal_script_reply = true;
                    Ok(Some((reservation, text, options)))
                },
                Some(stop),
            )
            .await
            .unwrap_or(Ok(None));
        let Some((reservation, text, options)) = prepared? else {
            return Ok(false);
        };
        self.dispatch_control_run(reservation, text, options);
        Ok(true)
    }

    async fn prepare_control_run(
        &self,
        chat: &ChatId,
        view: &str,
        on_reserved: ControlRunReserved<'_>,
        project_checked: bool,
    ) -> ExecutionOperationResult<(DirectTurnReservation, RunAgentTurnOptions)> {
        if !self.options.host.queue_settings_current(chat) {
            return Err(control_input_blocked_error().into());
        }
        let client_request_id = (self.new_id)();
        let turn_id = (self.new_id)();
        let reservation = self.reserve_direct_turn(
            chat,
            &TurnIdentity {
                client_request_id: Some(client_request_id.clone()),
                turn_id: Some(turn_id.clone()),
            },
        )?;
        let mut guard = PendingControlReservation {
            owner: self.owned(),
            reservation: Some(reservation.clone()),
        };
        let options = async {
            self.assert_direct_turn_reservation_active(&reservation)?;
            if self.is_drain_suppressed(chat) || !self.options.host.chat_exists(chat) {
                return Err(Box::new(control_input_blocked_error()) as Box<dyn Error>);
            }
            check_admission(&reservation)?;
            let control = self.controls.read(chat).await?;
            self.assert_direct_turn_reservation_active(&reservation)?;
            check_admission(&reservation)?;
            if has_pending_turn_input(&control) || control.pause.is_some() {
                return Err(Box::new(control_input_blocked_error()));
            }
            if !project_checked {
                self.options
                    .project_admission
                    .assert_available(chat, None)
                    .await?;
            }
            let selection = self
                .options
                .selection_admission_lock
                .run_exclusive_with_abort_reason(
                    &format!("chat:{chat}"),
                    || {
                        ready(if self.options.host.queue_settings_current(chat) {
                            (self.get_drain_options)(chat)
                        } else {
                            Err(control_input_blocked_error().into())
                        })
                    },
                    reservation.execution_admission.signal(),
                    || admission_error(&reservation),
                )
                .await??;
            self.assert_direct_turn_reservation_active(&reservation)?;
            check_admission(&reservation)?;
            let options = RunAgentTurnOptions {
                client_request_id: Some(client_request_id),
                client_message_id: Some((self.new_id)()),
                transcript_view_id: Some(view.into()),
                turn_id: Some(turn_id.clone()),
                command_type: Some(TurnCommandType::AgentRun),
                ..selection
            };
            on_reserved(&turn_id)?;
            Ok(options)
        }
        .await;
        guard.reservation = None;
        let options = match options {
            Ok(options) => options,
            Err(failure) => {
                return match self.release_direct_turn(&reservation).await {
                    Ok(()) => Err(failure),
                    Err(error) => Err(aggregate_failure(
                        Rc::new(failure),
                        error,
                        format!("Failed to release control turn for {chat}"),
                    )),
                };
            }
        };
        Ok((reservation, options))
    }

    fn release_direct_owner(
        &self,
        reservation: &DirectTurnReservation,
        attempt: Option<Rc<QueueExecutionAttempt>>,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let chat = &reservation.chat_id;
        self.ownership.release_direct(reservation);
        if let Some(attempt) = attempt
            && outcome != DirectOutcome::Completed
            && !(attempt.has_terminal_commit() && self.options.host.chat_exists(chat))
            && !self.turn_runner.is_chat_running(chat)
        {
            self.retire_attempt(chat, &attempt, None)?;
        }
        self.ownership.notify_owners_changed();
        self.invalidate_processing(chat)
    }

    pub(super) fn retire_abandoned_attempt(&self, chat: &str) {
        let retired = contain_sync("execution.drain.abandon", || {
            if let Some(attempt) = self.ownership.attempt(chat)
                && !attempt.is_settled()
                && !attempt.has_terminal_commit()
                && !self.turn_runner.is_chat_running(chat)
            {
                self.retire_attempt(chat, &attempt, None)?;
            }
            Ok(())
        });
        self.settle_detached("queue: abandoned drain cleanup failed", retired);
    }

    fn abandon_direct(&self, reservation: &DirectTurnReservation) {
        let released = contain_sync("execution.direct.abandon", || {
            if !self.ownership.is_direct_current(reservation) {
                return Ok(());
            }
            let attempt = self.ownership.attempt(&reservation.chat_id);
            self.release_direct_owner(reservation, attempt, DirectOutcome::Failed)
        });
        self.settle_detached("queue: direct turn cleanup failed", released);
    }

    pub(super) fn resume_after_snapshot(&self, chat: &str) -> ExecutionOperationResult<()> {
        let requested = self.ownership.has_drain_request(chat);
        self.ownership.notify_owners_changed();
        if requested
            && self.options.host.chat_exists(chat)
            && !self.shutting_down.get()
            && let Some(task) = self.prepare_drain(chat)?
        {
            let chat = chat.to_owned();
            let owner = self.owned();
            spawn_contained(
                "execution.drain.task",
                Rc::new(self.logger.clone()),
                async move {
                    if let Err(error) = task.await {
                        owner.logger.warn(&format!("Deferred queue drain failed after exclusive operation release ({chat}): {error}"));
                    }
                },
            );
        }
        Ok(())
    }

    pub(super) fn snapshot_release_guard(
        &self,
        reservation: TranscriptSnapshotReservation,
    ) -> Rc<SnapshotReleaseGuard> {
        let owner = Rc::downgrade(&self.owned());
        Rc::new(SnapshotReleaseGuard::new(Box::new(move || {
            if let Some(owner) = owner.upgrade() {
                owner.release_abandoned_snapshot(&reservation);
            }
        })))
    }

    fn release_abandoned_snapshot(&self, reservation: &TranscriptSnapshotReservation) {
        let released = contain_sync("execution.snapshot.release", || {
            if self.ownership.release_matching_snapshot(reservation)? {
                self.resume_after_snapshot(&reservation.chat_id)?;
            }
            Ok(())
        });
        self.settle_detached(
            "queue: abandoned transcript snapshot release failed",
            released,
        );
    }
}
