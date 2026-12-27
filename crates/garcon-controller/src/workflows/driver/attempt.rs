use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::log::Logger;
use garcon_contract::chat_id::ChatId;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::workflows::{
    WorkflowData, WorkflowDelivery, WorkflowOperationKind, WorkflowSettings, WorkflowTurnKind,
};
use garcon_execution::managed_operation::{
    ManagedAttemptFence, ManagedDispatch, ManagedDispatchError, ManagedSignalIntake, ManagedTurnKey,
};
use garcon_interface::domain_error::DomainError;
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{
        AttemptRecord, AttemptRef, AttemptReservation, AttemptStatus, BudgetProbe,
        CheckpointCapture, ClaimOutcome, ClaimRequest,
    },
};
use tokio_util::sync::CancellationToken;

use super::{
    super::{
        launch::LaunchBatch,
        settlement::{dispatch_reason, session_limit_reached},
    },
    DISPATCH_DRAIN_GRACE, PassEnd, WorkflowDriver,
    command::{Dispatch, ManagedRequest, Reservation, managed_request},
    observe::{Recorded, SignalIntake, Watched, failed, unknown},
    pass::{MAX_PREPARED_PER_PASS, RunContext},
    ports::{ApprovedLaunch, LaunchCheck, TurnEvents},
    recovery::PROBE_INTERVAL,
    sessions::SessionDemand,
};

const RECHECK_ROUNDS: usize = 4;
const SHUT_DOWN: &str = "The controller shut down before this attempt was dispatched.";

#[derive(Default)]
pub(super) struct LiveAttempt {
    pub(super) session: Cell<Option<super::sessions::SessionPermit>>,
    pub(super) number: Cell<Option<u32>>,
    pub(super) dispatched_turn: RefCell<Option<ManagedTurnKey>>,
    fence: ManagedAttemptFence,
    pub(super) retired: CancellationToken,
    pub(super) cancelling: CancellationToken,
}

impl LiveAttempt {
    pub(super) fn is(&self, number: u32) -> bool {
        self.number.get().is_none_or(|current| current == number)
    }

    pub(super) fn cancel(&self) {
        self.fence.close();
        self.cancelling.cancel();
    }

    pub(super) fn close_fence(&self) {
        self.fence.close();
    }

    pub(super) fn dispatched_turn(&self) -> Option<ManagedTurnKey> {
        self.dispatched_turn.borrow().clone()
    }
}

pub(super) enum Submission {
    Launch(Rc<Prepared>),
    Resume(super::pass::Candidate),
}
pub(super) struct Prepared {
    pub(super) run_only: bool,
    pub(super) approved_command: bool,
    pub(super) operation_id: String,
    pub(super) kind: WorkflowOperationKind,
    pub(super) data: WorkflowData,
    pub(super) action_index: usize,
    pub(super) source: Option<CheckpointCapture>,
    pub(super) launch: ApprovedLaunch,
    pub(super) signal: Option<String>,
}

pub(super) fn prior_attempts<'a>(
    attempt: &AttemptRef,
    history: &'a [AttemptRecord],
) -> Option<&'a [AttemptRecord]> {
    let (claimed, prior) = history.split_last()?;
    (claimed.number == attempt.number
        && history.len() == attempt.number as usize
        && claimed.reservation.as_ref() == Some(&attempt.reservation))
    .then_some(prior)
}

impl WorkflowDriver {
    pub(super) fn spawn_attempt(&self, run: Rc<RunContext>, submission: Submission) {
        let Some(driver) = self.this.upgrade() else {
            return;
        };
        let key = (
            run.run_id.clone(),
            match &submission {
                Submission::Launch(p) => p.operation_id.clone(),
                Submission::Resume(c) => c.operation_id.clone(),
            },
        );
        let live = Rc::new(LiveAttempt::default());
        let previous = self
            .state
            .borrow_mut()
            .attempts
            .insert(key.clone(), live.clone());
        drop(previous);
        self.tasks.spawn_local(async move {
            match submission {
                Submission::Launch(prepared) => driver.drive_attempt(run, prepared, &live).await,
                Submission::Resume(candidate) => driver.resume_turn(run, candidate, &live).await,
            }
            live.session.take();
            let attempts = &mut driver.state.borrow_mut().attempts;
            if attempts
                .get(&key)
                .is_some_and(|current| Rc::ptr_eq(current, &live))
            {
                attempts.remove(&key);
            }
        });
    }

    pub(super) async fn limit_exhausted(
        &self,
        run_id: &str,
        operations: impl ExactSizeIterator<Item = String>,
    ) -> PassEnd {
        let has_more = operations.len() > MAX_PREPARED_PER_PASS;
        for operation_id in operations.take(MAX_PREPARED_PER_PASS) {
            if self.sealed() {
                return PassEnd::Done;
            }
            match self
                .deps
                .journal
                .limit_if_exhausted(run_id.to_owned(), operation_id)
                .await
            {
                Ok(BudgetProbe::Limited { .. }) => {}
                Ok(BudgetProbe::Available { .. } | BudgetProbe::Moved { .. }) => {
                    return PassEnd::Again;
                }
                Err(error) if error.kind == WorkflowStoreErrorKind::Conflict => {
                    return PassEnd::Done;
                }
                Err(error) => return self.store_failure(run_id, &error),
            }
        }
        if has_more {
            PassEnd::Again
        } else {
            PassEnd::Done
        }
    }

    pub(super) fn readmit(&self, run_id: &str) {
        self.retire_evaluation(run_id);
        self.wake(run_id);
    }

    pub(super) async fn refuse_before_claim(
        &self,
        run: &RunContext,
        operation_id: &str,
        reason: &str,
    ) {
        if self.sealed() {
            return;
        }
        match self
            .deps
            .journal
            .refuse_operation(run.run_id.clone(), operation_id.to_owned(), reason.into())
            .await
        {
            Ok(()) => self.readmit(&run.run_id),
            Err(error) => {
                self.commit_refused(&run.run_id, run.version, &error).await;
            }
        }
    }

    fn reserve_child(&self, chat_id: &ChatId, run: &RunContext, live: &LiveAttempt) -> Option<()> {
        let mut child = match self
            .deps
            .registry
            .reserve_workflow_child(chat_id.clone(), &run.run_id)
        {
            Ok(child) => child,
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {} could not bind its child: {error}",
                    run.run_id
                ));
                return None;
            }
        };
        child.bind_owner = run.snapshot.chat_rights.is_some();
        live.fence.bind_child(child).ok()
    }

    pub(super) async fn claim(
        &self,
        run: &RunContext,
        operation_id: &str,
        executor: &str,
        demand: SessionDemand<'_>,
        authorize: impl Fn() -> Result<(), &'static str>,
        live: &LiveAttempt,
    ) -> Option<(AttemptRef, Reservation)> {
        let run_id = &run.run_id;
        if let Err(reason) = authorize() {
            self.refuse_before_claim(run, operation_id, reason).await;
            return None;
        }
        if !self
            .wait_for_session(run_id, run.snapshot.chat_rights.as_ref(), demand, live)
            .await
        {
            return None;
        }
        let chat_id = match demand {
            SessionDemand::Child(_) => (self.deps.allocate_chat_id)()
                .map_err(|error| {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} could not reserve a chat: {error}"
                    ));
                })
                .ok()?,
            SessionDemand::Resume { chat_id, .. } => chat_id.clone(),
        };
        let reservation = Reservation {
            chat_id,
            request_id: (self.deps.new_id)(),
            turn_id: (self.deps.new_id)(),
            client_message_id: (self.deps.new_id)(),
        };
        let request = ClaimRequest {
            run_id: run_id.clone(),
            operation_id: operation_id.to_owned(),
            reservation: AttemptReservation {
                executor_id: executor.to_owned(),
                chat_id: Some(reservation.chat_id.to_string()),
                request_id: reservation.request_id.clone(),
                turn_id: reservation.turn_id.clone(),
                client_message_id: reservation.client_message_id.clone(),
            },
        };
        let mut first_check = true;
        let claim = loop {
            if let Err(reason) = authorize() {
                self.refuse_before_claim(run, operation_id, reason).await;
                return None;
            }
            live.session
                .set(self.deps.sessions.reserve(reservation.chat_id.as_str()));
            let error = match self.deps.journal.prepare_claim(request.clone()) {
                Ok(claim) => break claim,
                Err(error) => error,
            };
            live.session.take();
            match error.downcast_ref::<DomainError>() {
                Some(e) if e.code == ErrorCode::EXECUTOR_NOT_FOUND => {
                    self.refuse_before_claim(
                        run,
                        operation_id,
                        "The selected executor no longer exists.",
                    )
                    .await;
                    return None;
                }
                Some(e)
                    if e.retryable
                        && matches!(
                            e.code,
                            ErrorCode::EXECUTOR_IN_USE | ErrorCode::EXECUTOR_UNAVAILABLE
                        ) => {}
                _ => {
                    self.logger.warn(&format!("Workflow run {run_id} could not retain references for {operation_id}: {error}"));
                    return None;
                }
            }
            if first_check {
                first_check = false;
                self.readmit(run_id);
            }
            tokio::select! {
                () = self.cancel.cancelled() => return None,
                () = live.cancelling.cancelled() => return None,
                () = live.retired.cancelled() => return None,
                () = tokio::time::sleep(PROBE_INTERVAL) => {}
            }
            if !self
                .wait_for_session(run_id, run.snapshot.chat_rights.as_ref(), demand, live)
                .await
            {
                return None;
            }
        };
        if matches!(demand, SessionDemand::Child(_)) {
            self.reserve_child(&reservation.chat_id, run, live)?;
        }
        match claim.await {
            Ok(ClaimOutcome::Claimed { attempt }) => Some((attempt, reservation)),
            Ok(ClaimOutcome::BudgetLimited { .. }) => {
                self.readmit(run_id);
                None
            }
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {run_id} could not claim {operation_id}: {}",
                    error.message
                ));
                None
            }
        }
    }

    async fn verify_launch_retry(
        &self,
        attempt: &AttemptRef,
        settings: &WorkflowSettings,
    ) -> Result<(), &'static str> {
        if attempt.number == 1 {
            return Ok(());
        }
        let unavailable = "The original launch settings could not be verified.";
        let history = self
            .deps
            .journal
            .operation(attempt.run_id.clone(), attempt.operation_id.clone())
            .await
            .ok()
            .flatten()
            .ok_or(unavailable)?
            .attempts;
        let prior = prior_attempts(attempt, &history).ok_or(unavailable)?;
        let mut pinned = false;
        for record in prior {
            if record.status != AttemptStatus::Failed {
                return Err(unavailable);
            }
            if let Some(original) = &record.resolved_settings {
                if original != settings {
                    return Err(
                        "The retry destination or permissions differ from the original launch.",
                    );
                }
                pinned = true;
            } else if record.receipt.is_some() || (!pinned && record.reservation.is_some()) {
                return Err(unavailable);
            }
        }
        Ok(())
    }

    async fn drive_attempt(
        &self,
        run: Rc<RunContext>,
        prepared: Rc<Prepared>,
        live: &Rc<LiveAttempt>,
    ) {
        if self.sealed() || live.cancelling.is_cancelled() {
            return;
        }
        let Some((attempt, reservation)) = self
            .claim(
                &run,
                &prepared.operation_id,
                &prepared.launch.executor_id,
                SessionDemand::Child(prepared.launch.generation),
                || self.authorize_launch(&run, &prepared).map(|_| ()),
                live,
            )
            .await
        else {
            return;
        };
        live.number.set(Some(attempt.number));
        let mut watched = Watched {
            run_id: run.run_id.clone(),
            operation_id: prepared.operation_id.clone(),
            number: attempt.number,
            executor_id: prepared.launch.executor_id.clone(),
            kind: prepared.kind,
            turn: reservation.turn(),
            intake: prepared.signal.clone().map(|signal| SignalIntake {
                run: run.clone(),
                action_index: prepared.action_index,
                signal,
            }),
            live: live.clone(),
            script_executor: None,
        };
        let settings = super::super::launch::approved_settings(&prepared.launch);
        if let Err(reason) = self.verify_launch_retry(&attempt, &settings).await {
            self.settle(&watched, failed(reason)).await;
            return;
        }
        let typed = prepared.signal.is_none() && prepared.kind != WorkflowOperationKind::Fork;
        let journal = &self.deps.journal;
        let requested_project_path = prepared.launch.requested_project_path.clone();
        let preparation = if typed {
            journal
                .prepare_turn(attempt.clone(), settings, requested_project_path)
                .await
        } else {
            journal
                .save_launch_settings(attempt.clone(), settings, requested_project_path)
                .await
        };
        if let Err(error) = preparation {
            self.settle(&watched, failed(&error.message)).await;
            return;
        }
        let Some((events, request)) = self
            .ready_to_dispatch(&run, &prepared, &mut watched, &reservation)
            .await
        else {
            return;
        };
        let dispatched = tokio::select! {
            biased;
            result = async {
                watched.live.dispatched_turn.replace(Some(watched.turn.clone()));
                self.dispatch(request).await
            } => result,
            () = drain_deadline(&self.cancel) => return,
        };
        let submission = |delivery, events| super::turn::SubmissionWatch {
            attempt: attempt.clone(),
            delivery,
            kind: if prepared.launch.agent_id == "shell" {
                WorkflowTurnKind::Shell
            } else {
                WorkflowTurnKind::Chat
            },
            events,
            blocking: prepared.kind.blocks_on_turn(&prepared.data),
            check: WorkflowOperationKind::checks_turn(&prepared.data),
        };
        match dispatched {
            Ok(dispatch) if dispatch.turn != watched.turn => {
                self.settle(
                    &watched,
                    unknown("The executor accepted a different turn than the one reserved."),
                )
                .await;
            }
            Ok(_) if typed => {
                self.submit_receipt(
                    &watched,
                    submission(Some(WorkflowDelivery::Started), events),
                )
                .await
            }
            Ok(_) => {
                self.confirm_link(&watched).await;
                if watched.cancelled() {
                    self.stop_turn(&watched.turn).await;
                }
                self.observe(&watched, events, Recorded::Claimed).await;
            }
            Err(ManagedDispatchError::Refused(error)) => {
                self.settle(
                    &watched,
                    failed(&dispatch_reason("The dispatch was refused", error.as_ref())),
                )
                .await;
            }
            Err(ManagedDispatchError::Uncertain(error)) => {
                let recorded = self
                    .settle(
                        &watched,
                        unknown(&dispatch_reason(
                            "The dispatch outcome is uncertain",
                            error.as_ref(),
                        )),
                    )
                    .await;
                if session_limit_reached(error.as_ref()) {
                    return;
                }
                if typed {
                    self.submit_receipt(&watched, submission(None, events))
                        .await;
                } else {
                    self.observe(&watched, events, recorded).await;
                }
            }
            Err(ManagedDispatchError::ForkCopyUncertain(error)) => {
                drop(events);
                self.settle(
                    &watched,
                    unknown(&format!(
                        "The point fork copy may exist, but no turn was admitted: {error}"
                    )),
                )
                .await;
            }
        }
    }

    async fn ready_to_dispatch(
        &self,
        run: &Rc<RunContext>,
        prepared: &Rc<Prepared>,
        watched: &mut Watched,
        reservation: &Reservation,
    ) -> Option<(Box<dyn TurnEvents>, ManagedRequest)> {
        let Some(action) = run.action(prepared.action_index) else {
            return self
                .refuse_dispatch(watched, "The declaration is missing from the run.")
                .await;
        };
        let check = LaunchCheck {
            data: &prepared.data,
            origin: run.origin,
            approved_scopes: &run.approved_scopes,
            run_id: &run.run_id,
            action,
            fork_source: prepared.source.as_ref(),
        };
        for _ in 0..RECHECK_ROUNDS {
            if !self.wait_unfenced(&run.run_id).await {
                return self.refuse_dispatch(watched, SHUT_DOWN).await;
            }
            if let Some(reason) = self.dispatch_barrier(watched) {
                return self.refuse_dispatch(watched, reason).await;
            }
            if let Err(reason) = self.authorize_destination(run, action, &prepared.data) {
                return self.refuse_dispatch(watched, &reason).await;
            }
            let launch = self
                .deps
                .admission
                .recheck(&mut LaunchBatch::new(&run.snapshot), &check)
                .await;
            if self.is_fenced(&run.run_id) {
                continue;
            }
            if let Some(reason) = self.dispatch_barrier(watched) {
                return self.refuse_dispatch(watched, reason).await;
            }
            let launch = match launch {
                Ok(launch) if launch.same_launch(&prepared.launch) => launch,
                Ok(_) => {
                    return self
                        .refuse_dispatch(
                            watched,
                            "The approved launch settings changed before dispatch.",
                        )
                        .await;
                }
                Err(error) => return self.refuse_dispatch(watched, &error.message).await,
            };
            if let Err(error) = self.deps.admission.confirm(&check, &launch) {
                return self.refuse_dispatch(watched, &error.message).await;
            }
            let mut fence = watched.live.fence.clone();
            let child = match self.authorize_launch(run, prepared) {
                Ok(child) => child,
                Err(reason) => return self.refuse_dispatch(watched, reason).await,
            };
            if let Some(limit) = &child {
                let driver = self.this.clone();
                let run = run.clone();
                let prepared = prepared.clone();
                let ceiling = limit.clone();
                fence = fence.with_authority(move || {
                    driver.upgrade().is_some_and(|driver| {
                        driver
                            .authorize_launch(&run, &prepared)
                            .is_ok_and(|current| current.as_ref() == Some(&ceiling))
                    })
                });
            }
            let request = match managed_request(&Dispatch {
                run_name: &run.snapshot.name,
                signal: prepared.signal.as_deref(),
                action,
                kind: prepared.kind,
                data: &prepared.data,
                launch: &launch,
                script_permissions: child
                    .or_else(|| launch.script_permissions.clone().map(Into::into)),
                reservation,
                source: prepared.source.as_ref(),
                fence: &fence,
                script_profile: if prepared.signal.is_some() || prepared.launch.agent_id == "shell"
                {
                    garcon_contract::script_permissions::ScriptTurnProfile::EmitOnly
                } else {
                    run.script_profile
                },
                fork_permissions: run.fork_permissions,
            }) {
                Ok(request) => request,
                Err(error) => return self.refuse_dispatch(watched, &error.to_string()).await,
            };
            let intake = if watched.intake.is_none() {
                ManagedSignalIntake::None
            } else {
                watched.script_executor = self
                    .deps
                    .managed
                    .signal_script_executor(&launch.executor_id);
                if watched.script_executor.is_none() {
                    return self
                        .refuse_dispatch(
                            watched,
                            "The approved executor cannot evaluate managed signal scripts.",
                        )
                        .await;
                }
                ManagedSignalIntake::EmitOnly
            };
            return match self.deps.managed.watch(watched.turn.clone(), intake) {
                Ok(events) => Some((events, request)),
                Err(error) => self.refuse_dispatch(watched, &error.to_string()).await,
            };
        }
        self.refuse_dispatch(
            watched,
            "The run stayed fenced while this attempt waited to dispatch.",
        )
        .await
    }

    pub(super) fn dispatch_barrier(&self, watched: &Watched) -> Option<&'static str> {
        let live = &watched.live;
        let current = self
            .state
            .borrow()
            .attempts
            .get(&(watched.run_id.clone(), watched.operation_id.clone()))
            .is_some_and(|registered| Rc::ptr_eq(registered, live))
            && live.number.get() == Some(watched.number);
        if self.sealed() {
            Some(SHUT_DOWN)
        } else if live.fence.is_closed() {
            Some("The run stopped before this attempt was dispatched.")
        } else if !current {
            Some("A newer attempt superseded this one before dispatch.")
        } else {
            None
        }
    }

    async fn refuse_dispatch<T>(&self, watched: &Watched, reason: &str) -> Option<T> {
        self.settle(watched, failed(reason)).await;
        None
    }

    async fn dispatch(
        &self,
        request: ManagedRequest,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        match request {
            ManagedRequest::Start(request) => self.deps.managed.start(*request).await,
            ManagedRequest::Fork(request) => self.deps.managed.fork(*request).await,
        }
    }
}

pub(super) async fn drain_deadline(cancel: &tokio_util::sync::CancellationToken) {
    cancel.cancelled().await;
    tokio::time::sleep(DISPATCH_DRAIN_GRACE).await;
}
