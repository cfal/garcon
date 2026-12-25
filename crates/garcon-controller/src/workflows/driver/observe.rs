use std::rc::Rc;

use garcon_base::log::Logger;
use garcon_contract::workflows::WorkflowOperationKind;
use garcon_execution::managed_operation::{
    ManagedTurnEvent, ManagedTurnEvidence, ManagedTurnKey, ManagedUnknownReason,
};
use garcon_stores::workflows::records::{
    AttemptOutcome, ConfirmLinkRequest, ReconcileRequest, SettleOutcome, SettleRequest, Settlement,
};

use super::{
    super::settlement::{attempt_outcome, unknown_reason},
    WorkflowDriver,
    attempt::LiveAttempt,
    bounded,
    pass::RunContext,
    ports::{SignalScriptExecutor, TurnEvents},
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
    pub(super) rights: Option<garcon_stores::workflows::records::WorkflowChatRights>,
    pub(super) run_id: String,
    pub(super) operation_id: String,
    pub(super) number: u32,
    pub(super) executor_id: String,
    pub(super) kind: WorkflowOperationKind,
    pub(super) turn: ManagedTurnKey,
    pub(super) intake: Option<SignalIntake>,
    pub(super) live: Rc<LiveAttempt>,
    pub(super) script_executor: Option<Box<dyn SignalScriptExecutor>>,
}

impl Watched {
    pub(super) fn cancelled(&self) -> bool {
        self.live.cancelling.is_cancelled()
    }
}

const UNRECORDED_SIGNALS: &str = "Some workflow signals from this turn could not be recorded.";

#[derive(Default)]
pub(super) struct Intake {
    pub(super) invalid: Option<String>,
    pub(super) gap: bool,
    pub(super) limit: Option<String>,
    pub(super) items: usize,
    pub(super) bytes: usize,
}

impl WorkflowDriver {
    pub(super) async fn observe(
        &self,
        watched: &Watched,
        mut events: Box<dyn TurnEvents>,
        mut recorded: Recorded,
    ) {
        let mut intake = Intake::default();
        loop {
            let event = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                () = watched.live.retired.cancelled(), if recorded != Recorded::Claimed => return,
                event = events.next() => event,
            };
            match event {
                None => {
                    if recorded == Recorded::Claimed {
                        self.settle(
                            watched,
                            unknown(unknown_reason(ManagedUnknownReason::ObserverClosed)),
                        )
                        .await;
                    }
                    return;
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
        let admitted = self.dispatch_barrier(watched).is_none()
            && tokio::select! {
                    biased;
                    () = watched.live.cancelling.cancelled() => false,
                    unfenced = self.wait_unfenced(&watched.run_id) => {
                        unfenced && self.dispatch_barrier(watched).is_none()
                    }
            };
        let admitted = admitted
            && self
                .authorize_child(
                    &watched.run_id,
                    watched.rights.as_ref(),
                    &watched.turn.chat_id,
                )
                .is_ok();
        intake.gap |= !admitted;
        admitted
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
            &watched.operation_id,
            watched.number,
            evidence,
        ) {
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if intake.gap && !watched.cancelled() => {
                unknown(intake.limit.as_deref().unwrap_or(UNRECORDED_SIGNALS))
            }
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { .. },
            } if let Some(reason) = intake.invalid.as_deref() => failed(reason),
            outcome => outcome,
        };
        let outcome = match self.authorize_child(
            &watched.run_id,
            watched.rights.as_ref(),
            &watched.turn.chat_id,
        ) {
            Ok(()) => outcome,
            Err(reason) => failed(reason),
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
        watched.live.session.take();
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
