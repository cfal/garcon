use garcon_contract::{script::script_fits_encoded, workflows::WorkflowOperationKind};
use garcon_execution::managed_operation::{
    ManagedTurnEvidence, ManagedTurnKey, ManagedUnknownReason,
};
use garcon_stores::workflows::{
    identity::checkpoint_id,
    limits::MAX_PAYLOAD_BYTES,
    records::{AttemptOutcome, CheckpointCapture, Settlement},
};
use garcon_workflows::{Limits, bounded_agent_result, completed_chat_result};

pub(super) fn session_limit_reached(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<garcon_interface::domain_error::DomainError>()
        .is_some_and(|domain| domain.code == garcon_contract::error_codes::ErrorCode::SESSION_LIMIT)
}

pub(super) fn dispatch_reason(context: &str, error: &(dyn std::error::Error + 'static)) -> String {
    match error.downcast_ref::<garcon_interface::domain_error::DomainError>() {
        Some(domain) => format!("{context}: {}: {error}", domain.code.as_str()),
        None => format!("{context}: {error}"),
    }
}

pub(super) fn uncertain_session_limit(kind: WorkflowOperationKind, code: &str) -> bool {
    matches!(
        kind,
        WorkflowOperationKind::ResumeAgent | WorkflowOperationKind::Fork
    ) && code == garcon_contract::error_codes::ErrorCode::SESSION_LIMIT.as_str()
}

pub(super) fn failure_reason(code: &str, message: Option<&str>) -> String {
    let code = if code.trim().is_empty() {
        "INTERNAL_ERROR"
    } else {
        code
    };
    match message.filter(|message| !message.trim().is_empty()) {
        Some(message) => super::driver::bounded(&format!("{code}: {message}")),
        None => super::driver::bounded(code),
    }
}

fn capture(
    executor_id: &str,
    key: &ManagedTurnKey,
    checkpoint: garcon_execution::managed_operation::ManagedCheckpoint,
) -> Option<CheckpointCapture> {
    if checkpoint.source != *key
        || checkpoint.anchor_ordinal >= checkpoint.ordinal
        || checkpoint.transcript_view_id.is_empty()
        || checkpoint.agent_ownership_epoch.is_empty()
    {
        return None;
    }
    let capture = CheckpointCapture {
        route: checkpoint.route,
        executor_id: executor_id.to_owned(),
        chat_id: key.chat_id.to_string(),
        source_turn_id: key.turn_id.clone(),
        view_id: checkpoint.transcript_view_id,
        ordinal: checkpoint.ordinal,
        anchor_ordinal: checkpoint.anchor_ordinal,
        agent_ownership_epoch: checkpoint.agent_ownership_epoch,
    };
    Some(capture)
}

pub(super) enum Verdict {
    Answered(String, Option<CheckpointCapture>),
    Failed(String),
    Interrupted,
    MissingResponse,
    Unknown(String),
    Mismatch,
}

pub(super) fn decide(
    executor_id: &str,
    key: &ManagedTurnKey,
    kind: WorkflowOperationKind,
    evidence: ManagedTurnEvidence,
) -> Verdict {
    let unknown = |reason: &str| Verdict::Unknown(reason.to_owned());
    match evidence {
        ManagedTurnEvidence::AgentSucceeded { text, checkpoint } => {
            match capture(executor_id, key, checkpoint) {
                Some(capture) => Verdict::Answered(text, Some(capture)),
                None => unknown("The settled checkpoint does not match the reserved turn."),
            }
        }
        ManagedTurnEvidence::AgentText { text } => Verdict::Answered(text, None),
        ManagedTurnEvidence::Failed { code, message } => {
            let reason = failure_reason(&code, message.as_deref());
            if uncertain_session_limit(kind, &code) {
                Verdict::Unknown(reason)
            } else {
                Verdict::Failed(reason)
            }
        }
        ManagedTurnEvidence::Interrupted => Verdict::Interrupted,
        ManagedTurnEvidence::Unknown { reason } => unknown(unknown_reason(reason)),
        ManagedTurnEvidence::MissingResponse => Verdict::MissingResponse,
        ManagedTurnEvidence::CommandSettled { .. } => Verdict::Mismatch,
    }
}

pub(super) fn attempt_outcome(
    executor_id: &str,
    key: &ManagedTurnKey,
    kind: WorkflowOperationKind,
    operation_id: &str,
    attempt: u32,
    evidence: ManagedTurnEvidence,
) -> AttemptOutcome {
    match decide(executor_id, key, kind, evidence) {
        Verdict::Answered(text, checkpoint @ Some(_))
            if matches!(
                kind,
                WorkflowOperationKind::Agent | WorkflowOperationKind::Fork
            ) =>
        {
            let result = match bounded_agent_result(
                &text,
                key.chat_id.as_str(),
                Some(&key.turn_id),
                MAX_PAYLOAD_BYTES,
            ) {
                Ok(result) => result,
                Err(reason) => return unknown(reason),
            };
            if kind == WorkflowOperationKind::Fork {
                let replay = completed_chat_result(
                    key.chat_id.to_string(),
                    key.turn_id.clone(),
                    text,
                    Some(checkpoint_id(operation_id, attempt)),
                );
                if !script_fits_encoded(&replay, Limits::SERVER.max_value_bytes) {
                    return unknown(unknown_reason(ManagedUnknownReason::ResultTooLarge));
                }
            }
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded { result, checkpoint },
            }
        }
        Verdict::Failed(reason) => failed(&reason),
        Verdict::Interrupted => {
            failed("The owning executor confirmed interruption of the reserved turn.")
        }
        Verdict::MissingResponse => {
            unknown("The reserved turn has no complete response and checkpoint.")
        }
        Verdict::Unknown(reason) => unknown(&reason),
        Verdict::Answered(..) | Verdict::Mismatch => {
            unknown("The completion kind does not match the reserved operation.")
        }
    }
}

pub(super) fn unknown_reason(reason: ManagedUnknownReason) -> &'static str {
    match reason {
        ManagedUnknownReason::TranscriptAbandoned => {
            "The transcript writer abandoned the reserved turn."
        }
        ManagedUnknownReason::ViewReplaced => {
            "The transcript view changed before the turn settled."
        }
        ManagedUnknownReason::PublicationGap => "Part of the required turn evidence is missing.",
        ManagedUnknownReason::CommandOutcomeUnknown => {
            "The owning executor cannot confirm the command outcome."
        }
        ManagedUnknownReason::SignalLimitExceeded => {
            "The turn produced more signal data than the workflow can retain."
        }
        ManagedUnknownReason::ResultTooLarge => {
            "The completed output exceeds the workflow result limit."
        }
        ManagedUnknownReason::CoreTerminal => {
            "The controller ended the turn without confirmation from the executor."
        }
        ManagedUnknownReason::DispatchUncertain => {
            "The executor may have started the reserved turn; its outcome is not confirmed."
        }
        ManagedUnknownReason::LateAttach => {
            "Observation began after the turn started; the earlier evidence is unavailable."
        }
        ManagedUnknownReason::ObserverClosed => "The exact-turn observer closed before settlement.",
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
    use garcon_contract::{
        chat_id::ChatId,
        command_output::{CommandCapture, CommandOutcomeKind},
    };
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
        };
        let outcome = |checkpoint| {
            attempt_outcome(
                "worker",
                &key,
                WorkflowOperationKind::Agent,
                "write",
                1,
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
                    result,
                },
        } = outcome(point.clone())
        else {
            panic!("expected a settled point");
        };
        assert_eq!(result["chat_id"], key.chat_id.as_str());
        assert_eq!(capture.source_turn_id, "current");
        assert_eq!((capture.ordinal, capture.anchor_ordinal), (5, 4));
        point.source = turn("previous");
        assert!(matches!(outcome(point), AttemptOutcome::Unknown { .. }));
    }

    #[test]
    fn fork_and_signal_results_include_turn_identity_in_the_payload_limit() {
        let key = turn("turn-with-\"escape");
        let overhead = serde_json::to_vec(&serde_json::json!({
            "text": "", "chat_id": key.chat_id.as_str(), "turn_id": key.turn_id
        }))
        .unwrap()
        .len();
        for kind in [WorkflowOperationKind::Fork, WorkflowOperationKind::Agent] {
            let settle = |text: &str| {
                attempt_outcome(
                    "worker",
                    &key,
                    kind,
                    "run/branch/operation",
                    12,
                    ManagedTurnEvidence::AgentSucceeded {
                        text: text.into(),
                        checkpoint: ManagedCheckpoint {
                            route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
                                agent_id: "claude".into(),
                                selection:
                                    garcon_contract::start_selection::ResolvedModelSelection {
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
                            agent_ownership_epoch: "owner".into(),
                        },
                    },
                )
            };
            let persisted_limit = MAX_PAYLOAD_BYTES - overhead;
            let limit = if kind == WorkflowOperationKind::Fork {
                let replay = completed_chat_result(
                    key.chat_id.to_string(),
                    key.turn_id.clone(),
                    String::new(),
                    Some(checkpoint_id("run/branch/operation", 12)),
                );
                let replay_limit =
                    Limits::SERVER.max_value_bytes - serde_json::to_vec(&replay).unwrap().len();
                assert!(replay_limit < persisted_limit);
                replay_limit
            } else {
                persisted_limit
            };
            let boundary = "a".repeat(limit);
            for text in ["", "  \n", boundary.as_str()] {
                let AttemptOutcome::Settled {
                    settlement:
                        Settlement::Succeeded {
                            result,
                            checkpoint: Some(point),
                        },
                } = settle(text)
                else {
                    panic!("expected explicit answer")
                };
                assert_eq!(result["text"], text);
                assert_eq!(result["turn_id"], key.turn_id);
                assert_eq!(point.source_turn_id, key.turn_id);
            }
            assert!(matches!(
                settle(&(boundary + "a")),
                AttemptOutcome::Unknown { .. }
            ));
            assert!(matches!(
                attempt_outcome(
                    "worker",
                    &key,
                    kind,
                    "run/branch/operation",
                    12,
                    ManagedTurnEvidence::MissingResponse
                ),
                AttemptOutcome::Unknown { .. }
            ));
        }
    }

    #[test]
    fn command_evidence_cannot_settle_a_managed_agent_or_fork() {
        for kind in [WorkflowOperationKind::Agent, WorkflowOperationKind::Fork] {
            let evidence = ManagedTurnEvidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome: CommandOutcomeKind::Finished,
                    exit_code: Some(0),
                    capture: CommandCapture::Complete,
                    signal: None,
                    stdout: String::new(),
                    stderr: String::new(),
                },
            };
            assert!(matches!(
                attempt_outcome("worker", &turn("turn"), kind, "write", 1, evidence),
                AttemptOutcome::Unknown { .. }
            ));
        }
    }

    #[test]
    fn scheduled_fork_refused_by_session_limit_is_uncertain() {
        let evidence = ManagedTurnEvidence::Failed {
            code: "SESSION_LIMIT".into(),
            message: Some("Session limit reached".into()),
        };
        assert!(matches!(
            attempt_outcome("worker", &turn("turn"), WorkflowOperationKind::Fork, "fork", 1, evidence),
            AttemptOutcome::Unknown { reason } if reason == "SESSION_LIMIT: Session limit reached"
        ));
    }

    #[test]
    fn provider_failure_preserves_codes_and_truncates_on_character_boundaries() {
        use garcon_stores::workflows::limits::MAX_REASON_BYTES;

        assert_eq!(failure_reason("SYNTHETIC", None), "SYNTHETIC");
        let message = "例".repeat(MAX_REASON_BYTES);
        let reason = failure_reason("SYNTHETIC", Some(&message));
        assert!(reason.starts_with("SYNTHETIC: 例"));
        assert!(reason.len() <= MAX_REASON_BYTES);
        assert!(reason.len() + "例".len() > MAX_REASON_BYTES);
        let evidence = ManagedTurnEvidence::Failed {
            code: "SYNTHETIC".into(),
            message: Some(message),
        };
        assert!(matches!(
            attempt_outcome("worker", &turn("turn"), WorkflowOperationKind::Fork, "fork", 1, evidence),
            AttemptOutcome::Settled { settlement: Settlement::Failed { reason: saved } } if saved == reason
        ));
    }
}
