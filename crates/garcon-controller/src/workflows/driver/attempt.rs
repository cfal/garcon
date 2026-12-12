use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::log::Logger;
use garcon_contract::workflows::{WorkflowAgentAdmission, WorkflowData, WorkflowOperationKind};
use garcon_execution::managed_operation::{
    ManagedAttemptFence, ManagedDispatch, ManagedDispatchError, ManagedSignalIntake,
    ManagedTurnKey, observer::ManagedPermissionWatch,
};
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    pr_reviews::PrReviewFailure,
    records::{
        AttemptOutcome, AttemptRef, AttemptReservation, BudgetProbe, CheckpointCapture,
        ClaimOutcome, ClaimRequest, SettleRequest, Settlement,
    },
};
use tokio_util::sync::CancellationToken;

use super::{
    DISPATCH_DRAIN_GRACE, PassEnd, WorkflowDriver,
    command::{Dispatch, ManagedRequest, Reservation, managed_request},
    observe::{Recorded, SignalIntake, Watched, failed, unknown},
    pass::{MAX_PREPARED_PER_PASS, RunContext},
    ports::{ApprovedLaunch, LaunchCheck, TurnEvents},
    pr_permissions::{PERMISSION_TIMEOUT, wait_for_expiry},
};

const RECHECK_ROUNDS: usize = 4;
const SHUT_DOWN: &str = "The controller shut down before this attempt was dispatched.";

#[derive(Default)]
pub(super) struct LiveAttempt {
    number: Cell<Option<u32>>,
    turn: RefCell<Option<ManagedTurnKey>>,
    dispatching: Cell<bool>,
    cancelled: Cell<bool>,
    fence: ManagedAttemptFence,
    pub(super) cancelling: CancellationToken,
}

impl LiveAttempt {
    pub(super) fn is(&self, number: u32) -> bool {
        self.number.get().is_none_or(|current| current == number)
    }

    pub(super) fn cancel(&self) {
        self.cancelled.set(true);
        self.fence.close();
        self.cancelling.cancel();
    }

    pub(super) fn close_fence(&self) {
        self.fence.close();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.get()
    }

    pub(super) fn dispatched_turn(&self) -> Option<ManagedTurnKey> {
        if self.dispatching.get() {
            self.turn.borrow().clone()
        } else {
            None
        }
    }
}

pub(super) struct Prepared {
    pub(super) operation_id: String,
    pub(super) kind: WorkflowOperationKind,
    pub(super) data: WorkflowData,
    pub(super) action_index: usize,
    pub(super) source: Option<CheckpointCapture>,
    pub(super) launch: ApprovedLaunch,
    pub(super) signal: Option<String>,
}

impl WorkflowDriver {
    pub(super) fn spawn_attempt(&self, run: Rc<RunContext>, prepared: Prepared) {
        let Some(driver) = self.this.upgrade() else {
            return;
        };
        let key = (run.run_id.clone(), prepared.operation_id.clone());
        let live = Rc::new(LiveAttempt::default());
        self.attempts.borrow_mut().insert(key.clone(), live.clone());
        self.tasks.spawn_local(async move {
            driver.drive_attempt(run, prepared, &live).await;
            let mut attempts = driver.attempts.borrow_mut();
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
            if self.sealed.get() {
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

    async fn claim(
        &self,
        run_id: &str,
        operation_id: &str,
        reservation: AttemptReservation,
    ) -> Option<AttemptRef> {
        match self
            .deps
            .journal
            .claim(ClaimRequest {
                run_id: run_id.to_owned(),
                operation_id: operation_id.to_owned(),
                reservation,
            })
            .await
        {
            Ok(ClaimOutcome::Claimed { attempt }) => Some(attempt),
            Ok(ClaimOutcome::BudgetLimited { .. }) => {
                self.wake(run_id);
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

    async fn drive_attempt(&self, run: Rc<RunContext>, prepared: Prepared, live: &Rc<LiveAttempt>) {
        if self.sealed.get() || live.cancelled.get() {
            return;
        }
        let chat_id = match (self.deps.allocate_chat_id)() {
            Ok(chat_id) => chat_id,
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {} could not reserve a chat: {error}",
                    run.run_id
                ));
                return;
            }
        };
        let reservation = Reservation {
            chat_id,
            request_id: (self.deps.new_id)(),
            turn_id: (self.deps.new_id)(),
            client_message_id: (self.deps.new_id)(),
        };
        let turn = reservation.turn();
        live.turn.replace(Some(turn.clone()));
        let Some(attempt) = self
            .claim(
                &run.run_id,
                &prepared.operation_id,
                AttemptReservation {
                    executor_id: prepared.launch.executor_id.clone(),
                    chat_id: Some(reservation.chat_id.to_string()),
                    request_id: reservation.request_id.clone(),
                    turn_id: reservation.turn_id.clone(),
                    client_message_id: reservation.client_message_id.clone(),
                },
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
            turn,
            intake: prepared.signal.clone().map(|signal| SignalIntake {
                run: run.clone(),
                action_index: prepared.action_index,
                signal,
            }),
            live: Some(live.clone()),
            semantics: run.semantics,
            script_executor: None,
            permissions: (run.pr_review
                && matches!(
                    prepared.kind,
                    WorkflowOperationKind::Agent | WorkflowOperationKind::Fork
                ))
            .then(|| ManagedPermissionWatch::new(PERMISSION_TIMEOUT)),
        };
        if run.pr_review && watched.kind == WorkflowOperationKind::StartAgent {
            self.close_pr_dispatches(&attempt.run_id);
            let _fence = self.fence(&attempt.run_id);
            let failure = PrReviewFailure::DetachedTurn;
            if self.persist_pr_turn_failure(&attempt, failure).await {
                self.settle(&watched, failed(failure.message())).await;
            }
            return;
        }
        let Some((events, request)) = self
            .ready_to_dispatch(&run, &prepared, &mut watched, &reservation, live)
            .await
        else {
            return;
        };
        live.dispatching.set(true);
        let dispatched = tokio::select! {
            biased;
            () = wait_for_expiry(watched.permissions.as_ref()) => {
                if let Some(events) = events {
                    self.stop_permission_timeout(&watched, &attempt, events, Recorded::Claimed).await;
                }
                return;
            }
            result = self.dispatch(request) => result,
            () = drain_deadline(&self.cancel) => return,
        };
        match dispatched {
            Ok(dispatch) => self.dispatched(&watched, &attempt, dispatch, events).await,
            Err(ManagedDispatchError::Refused(error)) => {
                self.settle(
                    &watched,
                    failed(&format!("The dispatch was refused: {error}")),
                )
                .await;
            }
            Err(ManagedDispatchError::Uncertain(error)) => {
                let recorded = self
                    .settle(
                        &watched,
                        unknown(&format!("The dispatch outcome is uncertain: {error}")),
                    )
                    .await;
                if let Some(events) = events {
                    self.observe(&watched, &attempt, events, recorded).await;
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
        run: &RunContext,
        prepared: &Prepared,
        watched: &mut Watched,
        reservation: &Reservation,
        live: &LiveAttempt,
    ) -> Option<(Option<Box<dyn TurnEvents>>, ManagedRequest)> {
        let Some(action) = run.action(prepared.action_index) else {
            return self
                .refuse_dispatch(watched, "The declaration is missing from the run.")
                .await;
        };
        let check = LaunchCheck {
            run_id: &run.run_id,
            snapshot: &run.snapshot,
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
            let launch = self.deps.admission.recheck(&check).await;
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
            let request = match managed_request(&Dispatch {
                run_name: &run.snapshot.name,
                action,
                kind: prepared.kind,
                data: &prepared.data,
                launch: &launch,
                reservation,
                source: prepared.source.as_ref(),
                fence: &live.fence,
                fork_permissions: run.fork_permissions,
            }) {
                Ok(request) => request,
                Err(message) => return self.refuse_dispatch(watched, &message).await,
            };
            if watched.kind == WorkflowOperationKind::StartAgent {
                return Some((None, request));
            }
            let intake = if watched.intake.is_none() {
                ManagedSignalIntake::None
            } else if watched.semantics.is_v1() {
                ManagedSignalIntake::Legacy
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
            return match self.deps.managed.watch(
                watched.turn.clone(),
                intake,
                watched.permissions.clone(),
            ) {
                Ok(events) => Some((Some(events), request)),
                Err(error) => self.refuse_dispatch(watched, &error.to_string()).await,
            };
        }
        self.refuse_dispatch(
            watched,
            "The run stayed fenced while this attempt waited to dispatch.",
        )
        .await
    }

    fn dispatch_barrier(&self, watched: &Watched) -> Option<&'static str> {
        let Some(live) = &watched.live else {
            return Some("The attempt is no longer driven by this controller.");
        };
        let current = self
            .attempts
            .borrow()
            .get(&(watched.run_id.clone(), watched.operation_id.clone()))
            .is_some_and(|registered| Rc::ptr_eq(registered, live))
            && live.number.get() == Some(watched.number);
        if self.sealed.get() {
            Some(SHUT_DOWN)
        } else if live.cancelled.get() || live.fence.is_closed() {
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

    async fn dispatched(
        &self,
        watched: &Watched,
        attempt: &AttemptRef,
        dispatch: ManagedDispatch,
        events: Option<Box<dyn TurnEvents>>,
    ) {
        if dispatch.turn != watched.turn {
            let recorded = self
                .settle(
                    watched,
                    unknown("The executor accepted a different turn than the one reserved."),
                )
                .await;
            if let Some(events) = events {
                self.observe(watched, attempt, events, recorded).await;
            }
            return;
        }
        let confirmed = self.confirm_link(watched).await;
        if let Some(events) = events {
            if watched.cancelled() {
                self.stop_turn(&watched.turn).await;
            }
            self.observe(watched, attempt, events, Recorded::Claimed)
                .await;
        } else {
            self.record_agent_admission(watched, confirmed).await;
        }
    }

    async fn record_agent_admission(&self, watched: &Watched, confirmed: bool) {
        let receipt = WorkflowAgentAdmission {
            chat_id: watched.turn.chat_id.clone(),
            turn_id: watched.turn.turn_id.clone(),
        };
        let receipt = serde_json::to_value(receipt).ok().filter(|_| confirmed);
        if let Some(result) = receipt {
            let request = SettleRequest {
                run_id: watched.run_id.clone(),
                operation_id: watched.operation_id.clone(),
                attempt: watched.number,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Succeeded {
                        result,
                        checkpoint: None,
                    },
                },
            };
            match self.deps.journal.settle(request).await {
                Ok(_) => self.wake(&watched.run_id),
                Err(error) => {
                    self.settle(
                        watched,
                        unknown(&format!(
                            "The agent was admitted but its receipt could not be recorded: {}",
                            error.message
                        )),
                    )
                    .await;
                }
            }
        } else {
            self.settle(
                watched,
                unknown("The admitted agent's chat could not be confirmed."),
            )
            .await;
        }
        if watched.cancelled() {
            self.stop_turn(&watched.turn).await;
        }
    }
}

async fn drain_deadline(cancel: &tokio_util::sync::CancellationToken) {
    cancel.cancelled().await;
    tokio::time::sleep(DISPATCH_DRAIN_GRACE).await;
}
