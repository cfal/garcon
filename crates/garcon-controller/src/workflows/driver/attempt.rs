use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::log::Logger;
use garcon_contract::workflows::{
    WorkflowAction, WorkflowData, WorkflowOperationKind, workflow_data_digest,
};
use garcon_execution::managed_operation::{
    ManagedDispatch, ManagedDispatchError, ManagedSignalOccurrence, ManagedTurnEvent,
    ManagedTurnEvidence, ManagedTurnKey,
};
use garcon_stores::workflows::{
    limits::MAX_REASON_BYTES,
    records::{
        AttemptOutcome, AttemptRef, AttemptReservation, CheckpointCapture, ClaimOutcome,
        ClaimRequest, ConfirmLinkRequest, ReconcileRequest, SettleOutcome, SettleRequest,
        Settlement, SignalOutcome, SignalRequest,
    },
};
use serde_json::Value;

use super::{
    super::settlement::attempt_outcome,
    DISPATCH_DRAIN_GRACE, RunContext, WorkflowDriver,
    command::{Dispatch, ManagedRequest, Reservation, managed_request},
    ports::{ApprovedLaunch, LaunchCheck, TurnEvents},
};

const RECHECK_ROUNDS: usize = 4;
const SHUT_DOWN: &str = "The controller shut down before this attempt was dispatched.";

#[derive(Default)]
pub(super) struct LiveAttempt {
    number: Cell<Option<u32>>,
    turn: RefCell<Option<ManagedTurnKey>>,
    dispatching: Cell<bool>,
    cancelled: Cell<bool>,
}

impl LiveAttempt {
    pub(super) fn is(&self, number: u32) -> bool {
        self.number.get().is_none_or(|current| current == number)
    }

    pub(super) fn cancel(&self) {
        self.cancelled.set(true);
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
    pub(super) action: WorkflowAction,
    pub(super) source: Option<CheckpointCapture>,
    pub(super) launch: ApprovedLaunch,
    pub(super) signal: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Recorded {
    Claimed,
    Unknown,
}

#[derive(Default)]
struct Intake {
    invalid: bool,
    gap: bool,
}

impl Intake {
    fn fenced(&self) -> bool {
        self.invalid || self.gap
    }
}

struct Claimed<'a> {
    run: &'a RunContext,
    prepared: &'a Prepared,
    live: &'a LiveAttempt,
    attempt: AttemptRef,
    turn: ManagedTurnKey,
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
            driver.drive_attempt(&run, &prepared, &live).await;
            let mut attempts = driver.attempts.borrow_mut();
            if attempts
                .get(&key)
                .is_some_and(|current| Rc::ptr_eq(current, &live))
            {
                attempts.remove(&key);
            }
        });
    }

    async fn drive_attempt(&self, run: &RunContext, prepared: &Prepared, live: &LiveAttempt) {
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
        let claim = self
            .deps
            .journal
            .claim(ClaimRequest {
                run_id: run.run_id.clone(),
                operation_id: prepared.operation_id.clone(),
                reservation: AttemptReservation {
                    executor_id: prepared.launch.executor_id.clone(),
                    chat_id: Some(reservation.chat_id.to_string()),
                    request_id: reservation.request_id.clone(),
                    turn_id: reservation.turn_id.clone(),
                    client_message_id: reservation.client_message_id.clone(),
                },
            })
            .await;
        let attempt = match claim {
            Ok(ClaimOutcome::Claimed { attempt }) => attempt,
            Ok(ClaimOutcome::BudgetLimited { operation_id }) => {
                self.logger.info(&format!(
                    "Workflow run {} paused {operation_id} at its launch budget",
                    run.run_id
                ));
                return;
            }
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {} could not claim {}: {}",
                    run.run_id, prepared.operation_id, error.message
                ));
                return;
            }
        };
        live.number.set(Some(attempt.number));
        let claimed = Claimed {
            run,
            prepared,
            live,
            attempt,
            turn,
        };
        let Some((events, request)) = self.ready_to_dispatch(&claimed, &reservation).await else {
            return;
        };
        live.dispatching.set(true);
        let dispatched = tokio::select! {
            biased;
            result = self.dispatch(request) => result,
            () = drain_deadline(&self.cancel) => return,
        };
        match dispatched {
            Ok(dispatch) => self.dispatched(&claimed, dispatch, events).await,
            Err(ManagedDispatchError::Refused(error)) => {
                self.settle(
                    &claimed,
                    failed(&format!("The dispatch was refused: {error}")),
                )
                .await;
            }
            Err(ManagedDispatchError::Uncertain(error)) => {
                let recorded = self
                    .settle(
                        &claimed,
                        unknown(&format!("The dispatch outcome is uncertain: {error}")),
                    )
                    .await;
                self.observe(&claimed, events, recorded).await;
            }
        }
    }

    async fn ready_to_dispatch(
        &self,
        claimed: &Claimed<'_>,
        reservation: &Reservation,
    ) -> Option<(Box<dyn TurnEvents>, ManagedRequest)> {
        let prepared = claimed.prepared;
        let check = LaunchCheck {
            run_id: &claimed.run.run_id,
            snapshot: &claimed.run.snapshot,
            action: &prepared.action,
            fork_source: prepared.source.as_ref(),
        };
        for _ in 0..RECHECK_ROUNDS {
            if !self.wait_unfenced(&claimed.run.run_id).await {
                return self.refuse_dispatch(claimed, SHUT_DOWN).await;
            }
            if let Some(reason) = self.dispatch_barrier(claimed) {
                return self.refuse_dispatch(claimed, reason).await;
            }
            let launch = self.deps.admission.recheck(&check).await;
            if self.fences.borrow().contains_key(&claimed.run.run_id) {
                continue;
            }
            if let Some(reason) = self.dispatch_barrier(claimed) {
                return self.refuse_dispatch(claimed, reason).await;
            }
            let launch = match launch {
                Ok(launch) if launch.same_launch(&prepared.launch) => launch,
                Ok(_) => {
                    return self
                        .refuse_dispatch(
                            claimed,
                            "The approved launch settings changed before dispatch.",
                        )
                        .await;
                }
                Err(error) => return self.refuse_dispatch(claimed, &error.message).await,
            };
            if let Err(error) = self.deps.admission.confirm(&check, &launch) {
                return self.refuse_dispatch(claimed, &error.message).await;
            }
            let request = match managed_request(&Dispatch {
                run_name: &claimed.run.snapshot.name,
                action: &prepared.action,
                kind: prepared.kind,
                data: &prepared.data,
                launch: &launch,
                reservation,
                source: prepared.source.as_ref(),
            }) {
                Ok(request) => request,
                Err(message) => return self.refuse_dispatch(claimed, &message).await,
            };
            return match self.deps.managed.watch(claimed.turn.clone()) {
                Ok(events) => Some((events, request)),
                Err(error) => self.refuse_dispatch(claimed, &error.to_string()).await,
            };
        }
        self.refuse_dispatch(
            claimed,
            "The run stayed fenced while this attempt waited to dispatch.",
        )
        .await
    }

    fn dispatch_barrier(&self, claimed: &Claimed<'_>) -> Option<&'static str> {
        let current = self
            .attempts
            .borrow()
            .get(&(
                claimed.run.run_id.clone(),
                claimed.attempt.operation_id.clone(),
            ))
            .is_some_and(|live| std::ptr::eq(Rc::as_ptr(live), claimed.live))
            && claimed.live.number.get() == Some(claimed.attempt.number);
        if self.sealed.get() {
            Some(SHUT_DOWN)
        } else if claimed.live.cancelled.get() {
            Some("The run stopped before this attempt was dispatched.")
        } else if !current {
            Some("A newer attempt superseded this one before dispatch.")
        } else {
            None
        }
    }

    async fn refuse_dispatch<T>(&self, claimed: &Claimed<'_>, reason: &str) -> Option<T> {
        self.settle(claimed, failed(reason)).await;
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
        claimed: &Claimed<'_>,
        dispatch: ManagedDispatch,
        events: Box<dyn TurnEvents>,
    ) {
        if dispatch.turn != claimed.turn {
            let recorded = self
                .settle(
                    claimed,
                    unknown("The executor accepted a different turn than the one reserved."),
                )
                .await;
            self.observe(claimed, events, recorded).await;
            return;
        }
        self.confirm_link(claimed).await;
        if claimed.live.cancelled.get() {
            self.stop_turn(&claimed.turn).await;
        }
        self.observe(claimed, events, Recorded::Claimed).await;
    }

    async fn confirm_link(&self, claimed: &Claimed<'_>) {
        if let Err(error) = self
            .deps
            .journal
            .confirm_link(ConfirmLinkRequest {
                run_id: claimed.run.run_id.clone(),
                operation_id: claimed.attempt.operation_id.clone(),
                attempt: claimed.attempt.number,
                chat_id: claimed.turn.chat_id.to_string(),
            })
            .await
        {
            self.logger.warn(&format!(
                "Workflow run {} could not confirm the chat of {}: {}",
                claimed.run.run_id, claimed.attempt.operation_id, error.message
            ));
        }
    }

    async fn observe(
        &self,
        claimed: &Claimed<'_>,
        mut events: Box<dyn TurnEvents>,
        recorded: Recorded,
    ) {
        let mut intake = Intake::default();
        loop {
            let event = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                event = events.next() => event,
            };
            match event {
                None => return,
                Some(ManagedTurnEvent::Signal { occurrence }) => {
                    self.accept_signal(claimed, recorded, &mut intake, occurrence)
                        .await;
                }
                Some(ManagedTurnEvent::Settled { evidence }) => {
                    self.finish(claimed, recorded, &intake, evidence).await;
                    return;
                }
            }
        }
    }

    async fn accept_signal(
        &self,
        claimed: &Claimed<'_>,
        recorded: Recorded,
        intake: &mut Intake,
        occurrence: ManagedSignalOccurrence,
    ) {
        let prepared = claimed.prepared;
        if occurrence.turn != claimed.turn
            || intake.fenced()
            || prepared.signal.as_deref() != Some(occurrence.signal.as_str())
        {
            return;
        }
        if recorded == Recorded::Unknown {
            intake.gap = true;
            return;
        }
        let Some(data) = signal_data(&occurrence.payload_json) else {
            intake.invalid = true;
            return;
        };
        if garcon_workflows::check_signal(
            &claimed.run.snapshot.program,
            &prepared.action.id,
            &occurrence.signal,
            &occurrence.key,
            &data,
        )
        .is_err()
        {
            intake.invalid = true;
            return;
        }
        let digest = workflow_data_digest(&data);
        match self
            .deps
            .journal
            .record_signal(SignalRequest {
                run_id: claimed.run.run_id.clone(),
                producer_operation_id: claimed.attempt.operation_id.clone(),
                attempt: claimed.attempt.number,
                signal_id: occurrence.signal,
                item_key: occurrence.key,
                data,
                digest,
            })
            .await
        {
            Ok(SignalOutcome::Recorded { .. }) => self.wake(&claimed.run.run_id),
            Ok(SignalOutcome::Duplicate { .. }) => {}
            Err(error) => {
                intake.gap = true;
                if !claimed.live.cancelled.get() {
                    self.logger.warn(&format!(
                        "Workflow run {} could not record a signal from {}: {}",
                        claimed.run.run_id, claimed.attempt.operation_id, error.message
                    ));
                }
            }
        }
    }

    async fn finish(
        &self,
        claimed: &Claimed<'_>,
        recorded: Recorded,
        intake: &Intake,
        evidence: ManagedTurnEvidence,
    ) {
        let outcome = match attempt_outcome(
            &claimed.prepared.launch.executor_id,
            &claimed.turn,
            claimed.prepared.kind,
            evidence,
        ) {
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if intake.gap && !claimed.live.cancelled.get() => {
                unknown("Some workflow signals from this turn could not be recorded.")
            }
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if intake.invalid => failed(
                "The producer emitted a workflow signal that does not match its declaration.",
            ),
            outcome => outcome,
        };
        match (recorded, outcome) {
            (Recorded::Claimed, outcome) => {
                self.settle(claimed, outcome).await;
            }
            (Recorded::Unknown, AttemptOutcome::Settled { settlement }) => {
                self.reconcile(claimed, settlement).await;
            }
            (Recorded::Unknown, AttemptOutcome::Unknown { .. }) => {}
        }
    }

    async fn settle(&self, claimed: &Claimed<'_>, outcome: AttemptOutcome) -> Recorded {
        let marks_unknown = matches!(outcome, AttemptOutcome::Unknown { .. });
        match self
            .deps
            .journal
            .settle(SettleRequest {
                run_id: claimed.run.run_id.clone(),
                operation_id: claimed.attempt.operation_id.clone(),
                attempt: claimed.attempt.number,
                outcome,
            })
            .await
        {
            Ok(SettleOutcome::Recorded { .. }) => {
                self.wake(&claimed.run.run_id);
                if marks_unknown {
                    Recorded::Unknown
                } else {
                    Recorded::Claimed
                }
            }
            Ok(SettleOutcome::AlreadySettled { .. } | SettleOutcome::RecordedLate) => {
                Recorded::Unknown
            }
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {} could not settle {}: {}",
                    claimed.run.run_id, claimed.attempt.operation_id, error.message
                ));
                Recorded::Claimed
            }
        }
    }

    async fn reconcile(&self, claimed: &Claimed<'_>, settlement: Settlement) {
        if matches!(settlement, Settlement::Succeeded { .. }) {
            self.confirm_link(claimed).await;
        }
        match self
            .deps
            .journal
            .reconcile(ReconcileRequest {
                run_id: claimed.run.run_id.clone(),
                operation_id: claimed.attempt.operation_id.clone(),
                attempt: claimed.attempt.number,
                settlement,
            })
            .await
        {
            Ok(SettleOutcome::Recorded { .. }) => self.wake(&claimed.run.run_id),
            Ok(SettleOutcome::RecordedLate | SettleOutcome::AlreadySettled { .. }) => {}
            Err(error) => self.logger.warn(&format!(
                "Workflow run {} could not reconcile {}: {}",
                claimed.run.run_id, claimed.attempt.operation_id, error.message
            )),
        }
    }
}

async fn drain_deadline(cancel: &tokio_util::sync::CancellationToken) {
    cancel.cancelled().await;
    tokio::time::sleep(DISPATCH_DRAIN_GRACE).await;
}

fn signal_data(payload: &str) -> Option<WorkflowData> {
    match garcon_js::json::parse_well_formed(payload).ok()? {
        Value::Object(fields) => Some(fields.into_iter().collect()),
        _ => None,
    }
}

fn bounded(message: &str) -> String {
    if message.len() <= MAX_REASON_BYTES {
        return message.to_owned();
    }
    let mut end = MAX_REASON_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_owned()
}

fn failed(reason: &str) -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Failed {
            reason: bounded(reason),
        },
    }
}

fn unknown(reason: &str) -> AttemptOutcome {
    AttemptOutcome::Unknown {
        reason: bounded(reason),
    }
}
