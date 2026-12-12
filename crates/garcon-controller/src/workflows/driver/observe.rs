use std::rc::Rc;

use garcon_base::log::Logger;
use garcon_contract::workflows::{
    WorkflowData, WorkflowOperationKind, WorkflowSemanticsVersion, workflow_data_digest,
};
use garcon_execution::managed_operation::{
    ManagedSignalOccurrence, ManagedTurnEvent, ManagedTurnEvidence, ManagedTurnKey,
    observer::ManagedPermissionWatch,
};
use garcon_stores::workflows::records::{
    AttemptOutcome, AttemptRef, ConfirmLinkRequest, ReconcileRequest, SettleOutcome, SettleRequest,
    Settlement, SignalOutcome, SignalRequest,
};
use serde_json::Value;

use super::{
    super::settlement::{attempt_outcome, unknown_reason},
    WorkflowDriver,
    attempt::LiveAttempt,
    bounded,
    pass::RunContext,
    ports::{SignalScriptExecutor, TurnEvents},
    pr_permissions::wait_for_expiry,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Recorded {
    Claimed,
    Unknown,
}

pub(super) struct SignalIntake {
    pub(super) run: Rc<RunContext>,
    pub(super) action_index: usize,
    pub(super) signal: String,
}

pub(super) struct Watched {
    pub(super) run_id: String,
    pub(super) operation_id: String,
    pub(super) number: u32,
    pub(super) executor_id: String,
    pub(super) kind: WorkflowOperationKind,
    pub(super) turn: ManagedTurnKey,
    pub(super) intake: Option<SignalIntake>,
    pub(super) live: Option<Rc<LiveAttempt>>,
    pub(super) semantics: WorkflowSemanticsVersion,
    pub(super) script_executor: Option<Box<dyn SignalScriptExecutor>>,
    pub(super) permissions: Option<ManagedPermissionWatch>,
}

impl Watched {
    pub(super) fn cancelled(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.is_cancelled())
    }
}

#[derive(Default)]
pub(super) struct Intake {
    pub(super) invalid: Option<&'static str>,
    pub(super) gap: bool,
    pub(super) items: usize,
    pub(super) bytes: usize,
}

const INVALID_SIGNAL: &str =
    "The producer emitted a workflow signal that does not match its declaration.";

impl WorkflowDriver {
    pub(super) async fn observe(
        &self,
        watched: &Watched,
        attempt: &AttemptRef,
        mut events: Box<dyn TurnEvents>,
        mut recorded: Recorded,
    ) {
        let mut intake = Intake::default();
        loop {
            let event = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                () = wait_for_expiry(watched.permissions.as_ref()) => {
                    self.stop_permission_timeout(watched, attempt, events, recorded).await;
                    return;
                }
                event = events.next() => event,
            };
            match event {
                None => return,
                Some(ManagedTurnEvent::Signal { occurrence }) => {
                    self.accept_signal(watched, recorded, &mut intake, occurrence)
                        .await;
                }
                Some(ManagedTurnEvent::SignalScript { occurrence }) => {
                    self.accept_signal_script(watched, recorded, &mut intake, occurrence)
                        .await;
                }
                Some(ManagedTurnEvent::Uncertain { reason }) => {
                    if recorded == Recorded::Claimed {
                        recorded = self.settle(watched, unknown(unknown_reason(reason))).await;
                    }
                }
                Some(ManagedTurnEvent::Settled { evidence }) => {
                    self.finish(watched, recorded, &intake, evidence).await;
                    return;
                }
            }
        }
    }

    pub(super) async fn wait_signal_admission(
        &self,
        watched: &Watched,
        intake: &mut Intake,
    ) -> bool {
        let admitted = match &watched.live {
            Some(live) if self.dispatch_barrier(watched).is_none() => tokio::select! {
                biased;
                () = live.cancelling.cancelled() => false,
                () = wait_for_expiry(watched.permissions.as_ref()) => false,
                unfenced = self.wait_unfenced(&watched.run_id) => {
                    unfenced && self.dispatch_barrier(watched).is_none()
                }
            },
            _ => false,
        };
        intake.gap |= !admitted;
        admitted
    }

    async fn accept_signal(
        &self,
        watched: &Watched,
        recorded: Recorded,
        intake: &mut Intake,
        occurrence: ManagedSignalOccurrence,
    ) {
        if occurrence.turn != watched.turn || intake.invalid.is_some() || intake.gap {
            return;
        }
        if recorded == Recorded::Unknown {
            intake.gap = true;
            return;
        }
        let Some(spec) = &watched.intake else {
            return;
        };
        if spec.signal != occurrence.signal || !self.wait_signal_admission(watched, intake).await {
            return;
        }
        let Some(action) = spec.run.action(spec.action_index) else {
            intake.invalid = Some(INVALID_SIGNAL);
            return;
        };
        let Some(data) = signal_data(&occurrence.payload_json) else {
            intake.invalid = Some(INVALID_SIGNAL);
            return;
        };
        if garcon_workflows::check_signal(
            &spec.run.snapshot.program,
            &action.id,
            &occurrence.signal,
            &occurrence.key,
            &data,
        )
        .is_err()
        {
            intake.invalid = Some(INVALID_SIGNAL);
            return;
        }
        let bytes = occurrence.payload_json.len() + occurrence.signal.len() + occurrence.key.len();
        intake.items += 1;
        intake.bytes += bytes;
        if intake.items > garcon_execution::managed_operation::observer::MAX_SIGNALS_PER_TURN
            || intake.bytes
                > garcon_execution::managed_operation::observer::MAX_SIGNAL_BYTES_PER_TURN
        {
            intake.gap = true;
            return;
        }
        let digest = workflow_data_digest(&data);
        match self
            .deps
            .journal
            .record_signal(SignalRequest {
                run_id: watched.run_id.clone(),
                producer_operation_id: watched.operation_id.clone(),
                attempt: watched.number,
                signal_id: occurrence.signal,
                item_key: occurrence.key,
                data,
                digest,
            })
            .await
        {
            Ok(SignalOutcome::Recorded { .. }) => self.wake(&watched.run_id),
            Ok(SignalOutcome::Duplicate { .. }) => {}
            Err(error) => {
                intake.gap = true;
                if !watched.cancelled() {
                    self.logger.warn(&format!(
                        "Workflow run {} could not record a signal from {}: {}",
                        watched.run_id, watched.operation_id, error.message
                    ));
                }
            }
        }
    }

    async fn finish(
        &self,
        watched: &Watched,
        recorded: Recorded,
        intake: &Intake,
        evidence: ManagedTurnEvidence,
    ) {
        let outcome = match attempt_outcome(
            &watched.executor_id,
            &watched.turn,
            watched.kind,
            watched.semantics,
            evidence,
        ) {
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if intake.gap && !watched.cancelled() => {
                unknown("Some workflow signals from this turn could not be recorded.")
            }
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if let Some(reason) = intake.invalid => failed(reason),
            outcome => outcome,
        };
        match (recorded, outcome) {
            (Recorded::Claimed, outcome) => {
                self.settle(watched, outcome).await;
            }
            (Recorded::Unknown, AttemptOutcome::Settled { settlement }) => {
                self.reconcile(watched, settlement).await;
            }
            (Recorded::Unknown, AttemptOutcome::Unknown { .. }) => {}
        }
    }

    pub(super) async fn settle(&self, watched: &Watched, outcome: AttemptOutcome) -> Recorded {
        self.record_settlement(
            &watched.run_id,
            &watched.operation_id,
            watched.number,
            outcome,
        )
        .await
    }

    pub(super) async fn record_settlement(
        &self,
        run_id: &str,
        operation_id: &str,
        number: u32,
        outcome: AttemptOutcome,
    ) -> Recorded {
        let marks_unknown = matches!(outcome, AttemptOutcome::Unknown { .. });
        match self
            .deps
            .journal
            .settle(SettleRequest {
                run_id: run_id.to_owned(),
                operation_id: operation_id.to_owned(),
                attempt: number,
                outcome,
            })
            .await
        {
            Ok(SettleOutcome::Recorded { .. }) => {
                self.wake(run_id);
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
                    "Workflow run {run_id} could not settle {operation_id}: {}",
                    error.message
                ));
                Recorded::Claimed
            }
        }
    }

    pub(super) async fn reconcile(&self, watched: &Watched, settlement: Settlement) {
        if matches!(settlement, Settlement::Succeeded { .. }) {
            self.confirm_link(watched).await;
        }
        match self
            .deps
            .journal
            .reconcile(ReconcileRequest {
                run_id: watched.run_id.clone(),
                operation_id: watched.operation_id.clone(),
                attempt: watched.number,
                settlement,
            })
            .await
        {
            Ok(SettleOutcome::Recorded { .. }) => self.wake(&watched.run_id),
            Ok(SettleOutcome::RecordedLate | SettleOutcome::AlreadySettled { .. }) => {}
            Err(error) => self.logger.warn(&format!(
                "Workflow run {} could not reconcile {}: {}",
                watched.run_id, watched.operation_id, error.message
            )),
        }
    }

    pub(super) async fn confirm_link(&self, watched: &Watched) -> bool {
        if let Err(error) = self
            .deps
            .journal
            .confirm_link(ConfirmLinkRequest {
                run_id: watched.run_id.clone(),
                operation_id: watched.operation_id.clone(),
                attempt: watched.number,
                chat_id: watched.turn.chat_id.to_string(),
            })
            .await
        {
            self.logger.warn(&format!(
                "Workflow run {} could not confirm the chat of {}: {}",
                watched.run_id, watched.operation_id, error.message
            ));
            return false;
        }
        true
    }
}

fn signal_data(payload: &str) -> Option<WorkflowData> {
    match garcon_js::json::parse_well_formed(payload).ok()? {
        Value::Object(fields) => Some(fields.into_iter().collect()),
        _ => None,
    }
}

pub(super) fn failed(reason: &str) -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Failed {
            reason: bounded(reason),
        },
    }
}

pub(super) fn unknown(reason: &str) -> AttemptOutcome {
    AttemptOutcome::Unknown {
        reason: bounded(reason),
    }
}
