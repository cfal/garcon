use super::{
    super::settlement::unknown_reason,
    PassEnd, WorkflowDriver,
    observe::{Watched, failed, unknown},
    ports::TurnEvents,
};
use garcon_base::log::Logger;
use garcon_contract::{
    command_output::CommandCapture,
    workflows::{
        WorkflowData, WorkflowDelivery, WorkflowTurnDisposition, WorkflowTurnKind,
        WorkflowTurnReceipt, WorkflowTurnResult, WorkflowTurnStatus as Status,
    },
};
use garcon_execution::managed_operation::{
    ManagedTurnEvent, ManagedTurnEvidence as Evidence, ManagedTurnKey, ManagedUnknownReason,
};
use garcon_stores::workflows::records::{
    AttemptOutcome, AttemptRef, CheckpointCapture, Settlement,
};

fn evidence_key(run: &str, receipt: &WorkflowTurnReceipt) -> String {
    format!("{run}:{}:{}", receipt.chat_id, receipt.turn_id)
}

fn snapshot(
    receipt: &WorkflowTurnReceipt,
    status: Status,
    error: Option<&str>,
) -> WorkflowTurnResult {
    let chat_id = receipt.chat_id.clone();
    let turn_id = receipt.turn_id.clone();
    let delivery = receipt.delivery;
    let error = error.map(super::bounded);
    match receipt.kind {
        WorkflowTurnKind::Chat => WorkflowTurnResult::Chat {
            chat_id,
            turn_id,
            delivery,
            status,
            error,
            text: None,
            checkpoint: None,
        },
        WorkflowTurnKind::Shell => WorkflowTurnResult::Shell {
            chat_id,
            turn_id,
            delivery,
            status,
            error,
            exit_code: None,
            output: None,
            complete: None,
        },
    }
}

fn chat_reply(receipt: &WorkflowTurnReceipt, text: String) -> WorkflowTurnResult {
    WorkflowTurnResult::Chat {
        chat_id: receipt.chat_id.clone(),
        turn_id: receipt.turn_id.clone(),
        delivery: receipt.delivery,
        status: Status::Completed,
        error: None,
        text: Some(text),
        checkpoint: None,
    }
}

fn evidence_result(
    receipt: &WorkflowTurnReceipt,
    executor: &str,
    key: &ManagedTurnKey,
    evidence: Evidence,
) -> (WorkflowTurnResult, Option<CheckpointCapture>) {
    let missing = |message: &str| (snapshot(receipt, Status::Unknown, Some(message)), None);
    if receipt.chat_id != key.chat_id.as_str() || receipt.turn_id != key.turn_id {
        return missing("The observation belongs to a different turn.");
    }
    match evidence {
        Evidence::AgentSucceeded { text, checkpoint } if receipt.kind == WorkflowTurnKind::Chat => {
            let Some(capture) = super::super::settlement::capture(executor, key, checkpoint) else {
                return missing("The checkpoint does not match the accepted turn.");
            };
            (chat_reply(receipt, text), Some(capture))
        }
        Evidence::AgentText { text } if receipt.kind == WorkflowTurnKind::Chat => {
            (chat_reply(receipt, text), None)
        }
        Evidence::CommandSettled { outcome } if receipt.kind == WorkflowTurnKind::Shell => {
            let complete = outcome.capture == CommandCapture::Complete;
            let (status, error) =
                if outcome.signal.is_some() || outcome.exit_code.is_some_and(|code| code != 0) {
                    (Status::Failed, Some("The command ended unsuccessfully."))
                } else if complete && outcome.exit_code == Some(0) {
                    (Status::Completed, None)
                } else {
                    (
                        Status::Unknown,
                        Some("The command has no confirmed successful exit with complete output."),
                    )
                };
            let mut result = snapshot(receipt, status, error);
            if let WorkflowTurnResult::Shell {
                exit_code,
                output,
                complete: captured,
                ..
            } = &mut result
            {
                *exit_code = outcome.exit_code.and_then(|code| code.try_into().ok());
                *output = Some(outcome.stdout);
                *captured = Some(complete);
            }
            (result, None)
        }
        Evidence::Failed { .. } => (
            snapshot(
                receipt,
                Status::Failed,
                Some("The executor confirmed turn failure."),
            ),
            None,
        ),
        Evidence::Interrupted => (
            snapshot(
                receipt,
                Status::Interrupted,
                Some("The turn was interrupted."),
            ),
            None,
        ),
        Evidence::Unknown { reason } => missing(unknown_reason(reason)),
        Evidence::MissingResponse => missing("The reserved turn has no final response."),
        _ => missing("The completion kind does not match the submitted turn."),
    }
}

fn success(value: &impl serde::Serialize) -> AttemptOutcome {
    match serde_json::to_value(value) {
        Ok(result) => AttemptOutcome::Settled {
            settlement: Settlement::Succeeded {
                result,
                checkpoint: None,
            },
        },
        Err(_) => unknown("The turn record could not be encoded."),
    }
}

fn read_result(result: &WorkflowTurnResult, check: bool) -> AttemptOutcome {
    let message = result.error().unwrap_or("The turn did not complete.");
    match result.status().disposition(check) {
        WorkflowTurnDisposition::Return => success(result),
        WorkflowTurnDisposition::Failed => failed(message),
        WorkflowTurnDisposition::Unknown => unknown(message),
    }
}

pub(super) struct SubmissionWatch {
    pub(super) attempt: AttemptRef,
    pub(super) delivery: Option<WorkflowDelivery>,
    pub(super) kind: WorkflowTurnKind,
    pub(super) events: Box<dyn TurnEvents>,
    pub(super) blocking: bool,
    pub(super) check: bool,
}

impl WorkflowDriver {
    pub(super) async fn submit_receipt(&self, watched: &Watched, submission: SubmissionWatch) {
        let SubmissionWatch {
            attempt,
            delivery,
            kind,
            mut events,
            blocking,
            check,
        } = submission;
        let mut proof = None;
        if delivery.is_none() {
            loop {
                let event = tokio::select! {
                    biased;
                    ()=self.cancel.cancelled()=>return,
                    ()=watched.live.retired.cancelled()=>return,
                    event=events.next()=>event,
                };
                match event {
                    Some(ManagedTurnEvent::Settled {
                        evidence: Evidence::Unknown { .. } | Evidence::MissingResponse,
                    })
                    | None => return,
                    Some(event @ ManagedTurnEvent::Settled { .. }) => {
                        proof = Some(event);
                        break;
                    }
                    _ => continue,
                }
            }
        }
        let reconciled = proof.is_some();
        let delivery = delivery.unwrap_or(WorkflowDelivery::Started);
        let receipt = WorkflowTurnReceipt {
            receipt_id: attempt.reservation.request_id.clone(),
            chat_id: watched.turn.chat_id.to_string(),
            turn_id: watched.turn.turn_id.clone(),
            kind,
            delivery,
        };
        if watched.cancelled() && delivery == WorkflowDelivery::Started {
            self.stop_turn(&watched.turn).await;
        }
        if !self.confirm_link(watched).await
            || self
                .deps
                .journal
                .confirm_turn(attempt, receipt.clone())
                .await
                .is_err()
        {
            self.settle(
                watched,
                unknown("The accepted turn could not be confirmed in the journal."),
            )
            .await;
            return;
        }
        if !blocking {
            if reconciled {
                self.wake(&watched.run_id);
            } else {
                self.settle(watched, success(&receipt)).await;
            }
        }
        let mut uncertain = false;
        loop {
            let event = if let Some(event) = proof.take() {
                Some(event)
            } else {
                tokio::select! {
                    biased;
                    ()=self.cancel.cancelled()=>return,
                    () = watched.live.retired.cancelled(), if !blocking || uncertain => return,
                    () = watched.live.cancelling.cancelled(), if delivery == WorkflowDelivery::Steered => return,
                    event = events.next() => event,
                }
            };
            let (evidence, terminal) = match event {
                Some(ManagedTurnEvent::Settled { evidence }) => (evidence, true),
                Some(ManagedTurnEvent::Uncertain { reason }) if !uncertain => {
                    (Evidence::Unknown { reason }, false)
                }
                None if !uncertain => (
                    Evidence::Unknown {
                        reason: ManagedUnknownReason::ObserverClosed,
                    },
                    true,
                ),
                None => return,
                _ => continue,
            };
            let key = evidence_key(&watched.run_id, &receipt);
            let recorded = self
                .observations
                .run_exclusive(
                    &key,
                    || async {
                        let result = self.save_evidence(watched, &receipt, evidence).await;
                        if blocking && !uncertain {
                            if !reconciled {
                                self.settle(watched, read_result(&result, check)).await;
                            } else if result.status() == Status::Unknown
                                && let AttemptOutcome::Settled { settlement } =
                                    read_result(&result, check)
                            {
                                self.reconcile(watched, settlement).await;
                            }
                        }
                    },
                    Some(&self.cancel),
                )
                .await;
            if recorded.is_err() {
                return;
            }
            self.wake(&watched.run_id);
            if terminal {
                return;
            }
            uncertain = true;
        }
    }

    async fn save_evidence(
        &self,
        watched: &Watched,
        receipt: &WorkflowTurnReceipt,
        evidence: Evidence,
    ) -> WorkflowTurnResult {
        let (result, capture) =
            evidence_result(receipt, &watched.executor_id, &watched.turn, evidence);
        let saved = self
            .deps
            .journal
            .save_turn(watched.run_id.clone(), receipt.clone(), result, capture)
            .await;
        match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.logger.warn(&format!(
                    "Could not record workflow turn: {}",
                    error.message
                ));
                let fallback = snapshot(
                    receipt,
                    Status::Unknown,
                    Some("The exact outcome could not be recorded."),
                );
                self.deps
                    .journal
                    .save_turn(
                        watched.run_id.clone(),
                        receipt.clone(),
                        fallback.clone(),
                        None,
                    )
                    .await
                    .unwrap_or(fallback)
            }
        }
    }

    pub(super) async fn read_turn(
        &self,
        run_id: &str,
        version: u64,
        id: &str,
        data: &WorkflowData,
    ) -> Option<PassEnd> {
        let Some(receipt) = data
            .get("receipt")
            .and_then(|v| serde_json::from_value::<WorkflowTurnReceipt>(v.clone()).ok())
        else {
            return Some(
                self.block(
                    run_id,
                    version,
                    super::blocked("The turn receipt is invalid."),
                )
                .await,
            );
        };
        let key = evidence_key(run_id, &receipt);
        self.observations
            .run_exclusive(
                &key,
                || self.record_read(run_id, version, id, data, receipt),
                Some(&self.cancel),
            )
            .await
            .unwrap_or(Some(PassEnd::Done))
    }

    async fn record_read(
        &self,
        run_id: &str,
        version: u64,
        id: &str,
        data: &WorkflowData,
        receipt: WorkflowTurnReceipt,
    ) -> Option<PassEnd> {
        let result = match self
            .deps
            .journal
            .turn(run_id.to_owned(), receipt.clone())
            .await
        {
            Ok(Some(result)) => result,
            Ok(None) if data.get("wait") != Some(&serde_json::Value::Bool(false)) => return None,
            Ok(None) => snapshot(&receipt, Status::Running, None),
            Err(error) => return Some(self.commit_refused(run_id, version, &error).await),
        };
        let number = match self
            .deps
            .journal
            .claim_read(run_id.to_owned(), id.to_owned())
            .await
        {
            Ok(number) => number,
            Err(error) => return Some(self.commit_refused(run_id, version, &error).await),
        };
        self.record_settlement(
            run_id,
            id,
            number,
            read_result(
                &result,
                data.get("check") != Some(&serde_json::Value::Bool(false)),
            ),
        )
        .await;
        Some(PassEnd::Again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::chat_id::ChatId;
    use garcon_execution::managed_operation::ManagedCommandOutcome;

    fn receipt(kind: WorkflowTurnKind) -> (WorkflowTurnReceipt, ManagedTurnKey) {
        let key = ManagedTurnKey {
            chat_id: ChatId::parse_str("1700000000000001").unwrap(),
            turn_id: "turn-a".into(),
        };
        (
            WorkflowTurnReceipt {
                kind,
                delivery: WorkflowDelivery::Started,
                chat_id: key.chat_id.to_string(),
                turn_id: key.turn_id.clone(),
                receipt_id: "request-a".into(),
            },
            key,
        )
    }

    #[test]
    fn exact_empty_reply_is_distinct_from_absent_and_replacement_replies() {
        let (receipt, mut key) = receipt(WorkflowTurnKind::Chat);
        let empty = || Evidence::AgentText {
            text: String::new(),
        };
        let running = snapshot(&receipt, Status::Running, None);
        let (completed, capture) = evidence_result(&receipt, "remote", &key, empty());
        assert!(capture.is_none());
        assert!(
            matches!(completed,WorkflowTurnResult::Chat{status:Status::Completed,text:Some(ref text),checkpoint:None,..} if text.is_empty())
        );
        assert_eq!(running.status(), Status::Running);
        assert_eq!(
            evidence_result(&receipt, "remote", &key, Evidence::MissingResponse)
                .0
                .status(),
            Status::Unknown
        );
        key.turn_id = "turn-b".into();
        assert_eq!(
            evidence_result(&receipt, "remote", &key, empty())
                .0
                .status(),
            Status::Unknown
        );
    }

    #[test]
    fn unchecked_shell_failure_keeps_verified_output_and_exit_code() {
        let (receipt, key) = receipt(WorkflowTurnKind::Shell);
        let (result, _) = evidence_result(
            &receipt,
            "remote",
            &key,
            Evidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    exit_code: Some(7),
                    signal: None,
                    capture: CommandCapture::Complete,
                    stdout: "synthetic".into(),
                    stderr: String::new(),
                },
            },
        );
        assert!(matches!(
            read_result(&result, true),
            AttemptOutcome::Settled {
                settlement: Settlement::Failed { .. }
            }
        ));
        let AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { result: value, .. },
        } = read_result(&result, false)
        else {
            panic!("expected a typed result")
        };
        assert_eq!(value["exitCode"], 7);
        assert_eq!(value["output"], "synthetic");
        assert_eq!(
            serde_json::from_value::<WorkflowTurnResult>(value).unwrap(),
            result
        );
    }

    #[test]
    fn check_controls_failed_observations_but_never_stops_a_running_snapshot() {
        let (receipt, _) = receipt(WorkflowTurnKind::Chat);
        for status in [
            Status::Running,
            Status::Completed,
            Status::Failed,
            Status::Interrupted,
            Status::Unknown,
        ] {
            let result = match status {
                Status::Running => snapshot(&receipt, status, None),
                Status::Completed => chat_reply(&receipt, String::new()),
                _ => snapshot(&receipt, status, Some("synthetic failure")),
            };
            for check in [true, false] {
                let expected = match (status, check) {
                    (Status::Unknown, true) => unknown("synthetic failure"),
                    (Status::Failed | Status::Interrupted, true) => failed("synthetic failure"),
                    _ => AttemptOutcome::Settled {
                        settlement: Settlement::Succeeded {
                            result: serde_json::to_value(&result).unwrap(),
                            checkpoint: None,
                        },
                    },
                };
                assert_eq!(read_result(&result, check), expected);
            }
        }
    }
}
