use super::{
    super::settlement::{Verdict, decide},
    PassEnd, WorkflowDriver,
    observe::{Watched, failed, unknown},
    ports::TurnEvents,
};
use garcon_base::log::Logger;
use garcon_contract::{
    command_output::{CommandCapture, CommandOutcomeKind},
    script::{script_encoded_len, script_fits_encoded},
    workflows::{
        WorkflowData, WorkflowDelivery, WorkflowOperationKind, WorkflowTurnDisposition,
        WorkflowTurnKind, WorkflowTurnReceipt, WorkflowTurnResult, WorkflowTurnStatus as Status,
    },
};
use garcon_execution::managed_operation::{
    ManagedTurnEvent, ManagedTurnEvidence as Evidence, ManagedTurnKey, ManagedUnknownReason,
};
use garcon_stores::workflows::records::{
    AttemptOutcome, AttemptRef, CheckpointCapture, Settlement,
};

fn snapshot(
    receipt: &WorkflowTurnReceipt,
    status: Status,
    error: Option<&str>,
) -> WorkflowTurnResult {
    receipt.without_outcome(status, error.map(super::bounded))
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

fn retain_shell_output(output: String) -> (String, bool) {
    let mut room = garcon_contract::workflows::WORKFLOW_SHELL_OUTPUT_JSON_MAX_BYTES;
    if script_fits_encoded(&output, room) {
        return (output, false);
    }
    let quotes = "\"\"".len();
    let mut start = output.len();
    for (index, character) in output.char_indices().rev() {
        let Some(encoded) = script_encoded_len(&character, room) else {
            break;
        };
        room -= encoded - quotes;
        start = index;
    }
    (output[start..].to_owned(), true)
}

fn evidence_result(
    kind: WorkflowOperationKind,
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
        Evidence::CommandSettled { outcome } if receipt.kind == WorkflowTurnKind::Shell => {
            let complete = outcome.capture == CommandCapture::Complete;
            let capture_settled = matches!(
                outcome.capture,
                CommandCapture::Complete | CommandCapture::Truncated
            );
            let failed_with_exit_zero = outcome.outcome == CommandOutcomeKind::Failed
                && outcome.exit_code == Some(0)
                && capture_settled;
            let (status, error) = if failed_with_exit_zero
                || outcome.signal.is_some()
                || outcome.exit_code.is_some_and(|code| code != 0)
            {
                (Status::Failed, Some("The command ended unsuccessfully."))
            } else if capture_settled
                && outcome.outcome == CommandOutcomeKind::Finished
                && outcome.exit_code == Some(0)
            {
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
                let (stdout, shortened) = retain_shell_output(outcome.stdout);
                *output = Some(stdout);
                *captured = Some(complete && !shortened);
            }
            (result, None)
        }
        evidence => match decide(executor, key, kind, evidence) {
            Verdict::Answered(text, capture) if receipt.kind == WorkflowTurnKind::Chat => {
                (chat_reply(receipt, text), capture)
            }
            Verdict::Failed(reason) => (snapshot(receipt, Status::Failed, Some(&reason)), None),
            Verdict::Interrupted => (
                snapshot(
                    receipt,
                    Status::Interrupted,
                    Some("The turn was interrupted."),
                ),
                None,
            ),
            Verdict::Unknown(reason) => missing(&reason),
            Verdict::MissingResponse => missing("The reserved turn has no final response."),
            Verdict::Answered(..) | Verdict::Mismatch => {
                missing("The completion kind does not match the submitted turn.")
            }
        },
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
        if self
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
            self.wake(&watched.run_id);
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
            watched.live.session.take();
            let result = self.save_evidence(watched, &receipt, evidence).await;
            if blocking
                && reconciled
                && !check
                && result.status() == Status::Unknown
                && let AttemptOutcome::Settled { settlement } = read_result(&result, check)
            {
                self.reconcile(watched, settlement).await;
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
        let (result, capture) = evidence_result(
            watched.kind,
            receipt,
            &watched.executor_id,
            &watched.turn,
            evidence,
        );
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
        if data
            .get("receipt")
            .and_then(|value| serde_json::from_value::<WorkflowTurnReceipt>(value.clone()).ok())
            .is_none()
        {
            return Some(
                self.block(
                    run_id,
                    version,
                    super::blocked("The turn receipt is invalid."),
                )
                .await,
            );
        }
        match self
            .deps
            .journal
            .record_get_turn(run_id.to_owned(), id.to_owned())
            .await
        {
            Ok(true) => Some(PassEnd::Again),
            Ok(false) => None,
            Err(error) => Some(self.commit_refused(run_id, version, &error).await),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::chat_id::ChatId;
    use garcon_execution::managed_operation::{ManagedCheckpoint, ManagedCommandOutcome};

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
        let (completed, capture) = evidence_result(
            WorkflowOperationKind::Agent,
            &receipt,
            "remote",
            &key,
            empty(),
        );
        assert!(capture.is_none());
        assert!(
            matches!(completed,WorkflowTurnResult::Chat{status:Status::Completed,text:Some(ref text),checkpoint:None,..} if text.is_empty())
        );
        assert_eq!(running.status(), Status::Running);
        assert_eq!(
            evidence_result(
                WorkflowOperationKind::Agent,
                &receipt,
                "remote",
                &key,
                Evidence::MissingResponse
            )
            .0
            .status(),
            Status::Unknown
        );
        key.turn_id = "turn-b".into();
        assert_eq!(
            evidence_result(
                WorkflowOperationKind::Agent,
                &receipt,
                "remote",
                &key,
                empty()
            )
            .0
            .status(),
            Status::Unknown
        );
    }

    #[test]
    fn shell_receipt_requires_complete_capture_and_confirmed_exit() {
        use CommandOutcomeKind::{Failed, Finished, Unknown};
        let (receipt, key) = receipt(WorkflowTurnKind::Shell);
        for (kind, exit_code, signal, capture, expected) in [
            (
                Finished,
                Some(0),
                None,
                CommandCapture::Truncated,
                Status::Completed,
            ),
            (
                Finished,
                Some(0),
                None,
                CommandCapture::Incomplete,
                Status::Unknown,
            ),
            (
                Finished,
                None,
                None,
                CommandCapture::Complete,
                Status::Unknown,
            ),
            (
                Finished,
                None,
                None,
                CommandCapture::Truncated,
                Status::Unknown,
            ),
            (
                Finished,
                Some(1),
                None,
                CommandCapture::Complete,
                Status::Failed,
            ),
            (
                Finished,
                Some(1),
                None,
                CommandCapture::Truncated,
                Status::Failed,
            ),
            (
                Finished,
                Some(0),
                Some("SIGTERM"),
                CommandCapture::Complete,
                Status::Failed,
            ),
            (
                Finished,
                Some(0),
                None,
                CommandCapture::Complete,
                Status::Completed,
            ),
            (
                Failed,
                Some(0),
                None,
                CommandCapture::Incomplete,
                Status::Unknown,
            ),
            (
                Failed,
                Some(0),
                None,
                CommandCapture::Truncated,
                Status::Failed,
            ),
            (
                Failed,
                Some(0),
                None,
                CommandCapture::Complete,
                Status::Failed,
            ),
            (
                Failed,
                Some(7),
                None,
                CommandCapture::Truncated,
                Status::Failed,
            ),
            (
                Failed,
                None,
                None,
                CommandCapture::Incomplete,
                Status::Unknown,
            ),
            (
                Unknown,
                Some(0),
                None,
                CommandCapture::Complete,
                Status::Unknown,
            ),
            (
                Unknown,
                Some(0),
                None,
                CommandCapture::Truncated,
                Status::Unknown,
            ),
        ] {
            let evidence = Evidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome: kind,
                    exit_code,
                    capture,
                    signal: signal.map(str::to_owned),
                    stdout: "retained".into(),
                    stderr: "diagnostic".into(),
                },
            };
            let (result, checkpoint) = evidence_result(
                WorkflowOperationKind::Shell,
                &receipt,
                "worker",
                &key,
                evidence,
            );
            assert_eq!(result.status(), expected);
            assert!(checkpoint.is_none());
            assert_eq!(
                result.error().is_some(),
                expected != Status::Completed,
                "{kind:?} {exit_code:?} {capture:?}"
            );
            assert!(matches!(
                result,
                WorkflowTurnResult::Shell {
                    exit_code: recorded_exit,
                    output: Some(ref output),
                    complete: Some(captured),
                    ..
                } if recorded_exit == exit_code.and_then(|code| i32::try_from(code).ok())
                    && output == "retained"
                    && captured == (capture == CommandCapture::Complete)
            ));
        }
    }

    #[test]
    fn shell_output_keeps_the_longest_end_that_fits_as_json() {
        let escapes = "\u{1b}".repeat(32_767);
        for (wide, kept) in [("\u{e9}", 2), ("\u{4e2d}", 1), ("\u{10348}", 1)] {
            assert_eq!(
                retain_shell_output(wide.repeat(100) + &escapes),
                (wide.repeat(kept) + &escapes, true)
            );
        }
        let ordinary = "x".repeat(garcon_contract::workflows::WORKFLOW_SHELL_OUTPUT_MAX_BYTES);
        assert_eq!(retain_shell_output(ordinary.clone()), (ordinary, false));
    }

    #[test]
    fn unchecked_shell_failure_keeps_verified_output_and_exit_code() {
        let (receipt, key) = receipt(WorkflowTurnKind::Shell);
        let (result, _) = evidence_result(
            WorkflowOperationKind::Shell,
            &receipt,
            "remote",
            &key,
            Evidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome: CommandOutcomeKind::Failed,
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

    fn checkpoint(key: &ManagedTurnKey) -> ManagedCheckpoint {
        ManagedCheckpoint {
            route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
                agent_id: "claude".into(),
                selection: garcon_contract::start_selection::ResolvedModelSelection {
                    model: "synthetic-model".into(),
                    api_provider_id: None,
                    model_endpoint_id: None,
                    model_protocol: None,
                },
            }),
            source: key.clone(),
            transcript_view_id: "view".into(),
            ordinal: 5,
            anchor_ordinal: 4,
            agent_ownership_epoch: "synthetic-owner".into(),
        }
    }

    #[test]
    fn missing_response_text_matches_the_step_kind() {
        use super::super::super::settlement::attempt_outcome;

        let (receipt, key) = receipt(WorkflowTurnKind::Chat);
        for kind in [
            WorkflowOperationKind::Agent,
            WorkflowOperationKind::ResumeAgent,
        ] {
            assert_eq!(
                attempt_outcome("worker", &key, kind, "step", 1, Evidence::MissingResponse),
                unknown("The reserved turn has no complete response and checkpoint.")
            );
            let (result, capture) =
                evidence_result(kind, &receipt, "worker", &key, Evidence::MissingResponse);
            assert!(capture.is_none());
            assert_eq!(result.status(), Status::Unknown);
            assert_eq!(
                result.error(),
                Some("The reserved turn has no final response.")
            );
            assert_eq!(
                read_result(&result, true),
                unknown("The reserved turn has no final response.")
            );
        }
    }

    #[test]
    fn managed_steps_and_turn_reads_agree_on_what_the_executor_reported() {
        use super::super::super::settlement::attempt_outcome;
        use ManagedUnknownReason::*;
        let (receipt, key) = receipt(WorkflowTurnKind::Chat);
        let succeeded = |text: &str, checkpoint: ManagedCheckpoint| Evidence::AgentSucceeded {
            text: text.to_owned(),
            checkpoint,
        };
        let foreign = || {
            let mut point = checkpoint(&key);
            point.source = ManagedTurnKey {
                turn_id: "turn-b".into(),
                ..key.clone()
            };
            point
        };
        let mut evidences = vec![
            succeeded("answer", foreign()),
            Evidence::Failed {
                code: "PROVIDER_FAILURE".into(),
                message: Some("Synthetic failure".into()),
            },
            Evidence::Failed {
                code: "SESSION_LIMIT".into(),
                message: Some("Session limit reached".into()),
            },
        ];
        evidences.extend(
            [
                TranscriptAbandoned,
                ViewReplaced,
                PublicationGap,
                CommandOutcomeUnknown,
                SignalLimitExceeded,
                ResultTooLarge,
                CoreTerminal,
                DispatchUncertain,
                LateAttach,
                ObserverClosed,
            ]
            .map(|reason| Evidence::Unknown { reason }),
        );
        let managed = |evidence: Evidence| {
            attempt_outcome(
                "worker",
                &key,
                WorkflowOperationKind::Fork,
                "fork",
                1,
                evidence,
            )
        };
        let read = |evidence: Evidence| {
            let (result, capture) = evidence_result(
                WorkflowOperationKind::Fork,
                &receipt,
                "worker",
                &key,
                evidence,
            );
            let outcome = read_result(&result, true);
            (result, capture, outcome)
        };
        for evidence in evidences {
            assert_eq!(
                managed(evidence.clone()),
                read(evidence.clone()).2,
                "{evidence:?}"
            );
        }
        let foreign_checkpoint = succeeded("answer", foreign());
        let reason = "The settled checkpoint does not match the reserved turn.";
        assert_eq!(managed(foreign_checkpoint.clone()), unknown(reason));
        assert_eq!(read(foreign_checkpoint).2, unknown(reason));

        let (interrupted, capture, outcome) = read(Evidence::Interrupted);
        assert_eq!(interrupted.status(), Status::Interrupted);
        assert!(capture.is_none());
        assert_eq!(outcome, failed("The turn was interrupted."));
        assert_eq!(
            managed(Evidence::Interrupted),
            failed("The owning executor confirmed interruption of the reserved turn.")
        );

        let late_answer = || Evidence::AgentText {
            text: "late answer".into(),
        };
        let (answered, capture, _) = read(late_answer());
        assert_eq!(answered.status(), Status::Completed);
        assert!(capture.is_none());
        assert_eq!(
            managed(late_answer()),
            unknown("The completion kind does not match the reserved operation.")
        );

        let answered = || succeeded("answer", checkpoint(&key));
        let (result, capture, outcome) = read(answered());
        assert_eq!(result.status(), Status::Completed);
        assert_eq!(
            capture.as_ref().map(|point| point.source_turn_id.as_str()),
            Some("turn-a")
        );
        let AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { checkpoint, .. },
        } = outcome
        else {
            panic!("expected a typed result")
        };
        assert!(checkpoint.is_none());
        let AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { result, checkpoint },
        } = managed(answered())
        else {
            panic!("expected a settled point")
        };
        assert_eq!(
            result,
            serde_json::json!({"text": "answer", "chat_id": "1700000000000001", "turn_id": "turn-a"})
        );
        assert_eq!(checkpoint, capture);
    }
}
