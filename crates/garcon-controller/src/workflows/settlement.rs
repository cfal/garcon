use garcon_contract::{command_output::CommandCapture, workflows::WorkflowOperationKind};
use garcon_execution::managed_operation::{
    ManagedTurnEvidence, ManagedTurnKey, ManagedUnknownReason,
};
use garcon_stores::workflows::{
    limits::MAX_PAYLOAD_BYTES,
    records::{AttemptOutcome, CheckpointCapture, Settlement},
};
use serde_json::{Value, json};

pub(super) fn attempt_outcome(
    executor_id: &str,
    key: &ManagedTurnKey,
    kind: WorkflowOperationKind,
    evidence: ManagedTurnEvidence,
) -> AttemptOutcome {
    match evidence {
        ManagedTurnEvidence::AgentSucceeded { text, checkpoint }
            if matches!(
                kind,
                WorkflowOperationKind::Agent | WorkflowOperationKind::Fork
            ) =>
        {
            if checkpoint.source != *key
                || checkpoint.anchor_ordinal >= checkpoint.ordinal
                || checkpoint.transcript_view_id.is_empty()
                || checkpoint.agent_ownership_epoch.is_empty()
            {
                return unknown("The settled checkpoint does not match the reserved turn.");
            }
            if text.trim().is_empty() {
                return unknown("The settled turn has no required answer text.");
            }
            let capture = CheckpointCapture {
                executor_id: executor_id.to_owned(),
                chat_id: key.chat_id.to_string(),
                source_turn_id: key.turn_id.clone(),
                view_id: checkpoint.transcript_view_id,
                ordinal: checkpoint.ordinal,
                anchor_ordinal: checkpoint.anchor_ordinal,
                agent_ownership_epoch: checkpoint.agent_ownership_epoch,
            };
            success(json!({"text": text}), Some(capture))
        }
        ManagedTurnEvidence::CommandSettled { outcome } if kind == WorkflowOperationKind::Shell => {
            if outcome.signal.is_some() || outcome.exit_code.is_some_and(|code| code != 0) {
                return failed("The command ended unsuccessfully.");
            }
            if outcome.exit_code != Some(0) || outcome.capture != CommandCapture::Complete {
                return unknown(
                    "The command has no confirmed successful exit with complete output.",
                );
            }
            success(
                json!({"exit_code": 0, "output": outcome.stdout, "complete": true}),
                None,
            )
        }
        ManagedTurnEvidence::Failed { .. } => {
            failed("The owning executor confirmed failure of the reserved turn.")
        }
        ManagedTurnEvidence::Interrupted => {
            failed("The owning executor confirmed interruption of the reserved turn.")
        }
        ManagedTurnEvidence::Unknown { reason } => unknown(match reason {
            ManagedUnknownReason::TranscriptAbandoned => {
                "The transcript writer abandoned the reserved turn."
            }
            ManagedUnknownReason::ViewReplaced => {
                "The transcript view changed before the turn settled."
            }
            ManagedUnknownReason::PublicationGap => {
                "Part of the required turn evidence is missing."
            }
            ManagedUnknownReason::CommandOutcomeUnknown => {
                "The owning executor cannot confirm the command outcome."
            }
            ManagedUnknownReason::ObserverClosed => {
                "The exact-turn observer closed before settlement."
            }
        }),
        ManagedTurnEvidence::MissingResponse => {
            unknown("The reserved turn has no complete response and checkpoint.")
        }
        _ => unknown("The completion kind does not match the reserved operation."),
    }
}

fn success(result: Value, checkpoint: Option<CheckpointCapture>) -> AttemptOutcome {
    if serde_json::to_vec(&result).is_ok_and(|bytes| bytes.len() <= MAX_PAYLOAD_BYTES) {
        AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { result, checkpoint },
        }
    } else {
        unknown("The completed output exceeds the workflow result limit.")
    }
}

fn failed(message: &str) -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Failed {
            reason: message.into(),
        },
    }
}

fn unknown(message: &str) -> AttemptOutcome {
    AttemptOutcome::Unknown {
        reason: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_id::ChatId;
    use garcon_execution::managed_operation::{ManagedCheckpoint, ManagedCommandOutcome};

    use super::*;

    fn turn(id: &str) -> ManagedTurnKey {
        ManagedTurnKey {
            chat_id: ChatId::parse_str("1700000000000001").unwrap(),
            turn_id: id.into(),
        }
    }

    #[test]
    fn success_is_bound_to_the_exact_checkpoint_not_the_current_tip() {
        let key = turn("current");
        let mut point = ManagedCheckpoint {
            source: key.clone(),
            transcript_view_id: "view".into(),
            ordinal: 5,
            anchor_ordinal: 4,
            agent_ownership_epoch: "synthetic-owner".into(),
        };
        let outcome = |checkpoint| {
            attempt_outcome(
                "worker",
                &key,
                WorkflowOperationKind::Agent,
                ManagedTurnEvidence::AgentSucceeded {
                    text: "complete".into(),
                    checkpoint,
                },
            )
        };
        let AttemptOutcome::Settled {
            settlement:
                Settlement::Succeeded {
                    checkpoint: Some(capture),
                    ..
                },
        } = outcome(point.clone())
        else {
            panic!("expected a settled point");
        };
        assert_eq!(capture.source_turn_id, "current");
        assert_eq!((capture.ordinal, capture.anchor_ordinal), (5, 4));
        point.source = turn("previous");
        assert!(matches!(outcome(point), AttemptOutcome::Unknown { .. }));
    }

    #[test]
    fn an_incomplete_or_unknown_command_is_not_a_retryable_failure() {
        let shell = |exit_code, capture| {
            attempt_outcome(
                "worker",
                &turn("turn"),
                WorkflowOperationKind::Shell,
                ManagedTurnEvidence::CommandSettled {
                    outcome: ManagedCommandOutcome {
                        exit_code,
                        capture,
                        signal: None,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                },
            )
        };
        assert!(matches!(
            shell(Some(0), CommandCapture::Truncated),
            AttemptOutcome::Unknown { .. }
        ));
        assert!(matches!(
            shell(None, CommandCapture::Complete),
            AttemptOutcome::Unknown { .. }
        ));
        assert!(matches!(
            shell(Some(1), CommandCapture::Complete),
            AttemptOutcome::Settled {
                settlement: Settlement::Failed { .. }
            }
        ));
        assert!(matches!(
            shell(Some(0), CommandCapture::Complete),
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    checkpoint: None,
                    ..
                }
            }
        ));
    }
}
