use std::{error::Error, sync::LazyLock};

use futures::FutureExt;
use garcon_agents_common::execution::runtime_events::RuntimeSteerRequest;
use garcon_interface::{
    resources::ExecutorResult,
    services::{AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult},
};
use regex::Regex;
use serde::Serialize;

use crate::async_questions::codex_question_reply_input;

use super::{
    client::{
        CodexAppServerClient, CodexAppServerDeliveryError, CodexAppServerRpcError,
        CodexDeliveryOutcome, CodexSteerRequestOptions,
    },
    request_builders::{CodexUserInput, build_user_input},
};

pub(crate) async fn steer_codex_session(
    client: &CodexAppServerClient,
    thread_id: &str,
    expected_turn_id: &str,
    request: RuntimeSteerRequest,
) -> ExecutorResult<AgentSteerResult> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct NativeSteer<'a> {
        thread_id: &'a str,
        expected_turn_id: &'a str,
        input: Vec<CodexUserInput>,
        client_user_message_id: &'a str,
    }
    let input = codex_question_reply_input(&request.input, request.question_reply.as_ref())?;
    let params = NativeSteer {
        thread_id,
        expected_turn_id,
        input: build_user_input(&input, &[], &[]),
        client_user_message_id: &request.client_message_id,
    };
    let options = CodexSteerRequestOptions {
        prepare_delivery: async move { (request.prepare_delivery)().await }.boxed_local(),
        acknowledgement_timeout: None,
    };
    match client.steer_turn(&params, Some(options)).await {
        Ok(reply) if reply["turnId"] == expected_turn_id => Ok(AgentSteerResult::Accepted),
        Ok(_) => Ok(AgentSteerResult::Failed {
            outcome: AgentSteerFailureOutcome::Unknown,
            message: "Codex acknowledged steering for an unexpected turn".into(),
        }),
        Err(error) => {
            if let Some(rejection) = error.downcast_ref::<CodexAppServerRpcError>() {
                return Ok(classify_codex_steer_rejection(rejection));
            }
            if let Some(delivery) = error.downcast_ref::<CodexAppServerDeliveryError>() {
                let outcome = match delivery.outcome {
                    CodexDeliveryOutcome::NotSent => AgentSteerFailureOutcome::NotSent,
                    CodexDeliveryOutcome::Unknown => AgentSteerFailureOutcome::Unknown,
                };
                return Ok(AgentSteerResult::Failed {
                    outcome,
                    message: delivery.safe_message.into(),
                });
            }
            Err(error)
        }
    }
}

pub(crate) fn rejected_codex_steer(
    reason: AgentSteerRejectionReason,
    message: impl Into<String>,
) -> AgentSteerResult {
    AgentSteerResult::Rejected {
        reason,
        message: message.into(),
    }
}

pub fn classify_codex_steer_rejection(error: &CodexAppServerRpcError) -> AgentSteerResult {
    use AgentSteerRejectionReason as Reason;
    if actual_turn_id_from_steer_mismatch(error).is_some() {
        return rejected_codex_steer(Reason::TurnChanged, "The active Codex turn changed");
    }
    if is_active_turn_not_steerable_error(error) {
        return rejected_codex_steer(
            Reason::TurnNotSteerable,
            "The active Codex turn cannot be steered",
        );
    }
    if is_no_active_turn_error(error) {
        return rejected_codex_steer(Reason::NoActiveTurn, "No active Codex turn");
    }
    static INVALID_INPUT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i-u:empty input|input(?u:[^\n\r\x{2028}\x{2029}])*",
            r"(?:too large|limit|exceeds(?u:[^\n\r\x{2028}\x{2029}])*maximum length)|invalid input)",
        ))
        .expect("Codex invalid steering input pattern")
    });
    let invalid = error
        .data
        .as_ref()
        .is_some_and(|data| data["input_error_code"] == "input_too_large")
        || INVALID_INPUT.is_match(&error.message);
    rejected_codex_steer(
        if invalid {
            Reason::InvalidInput
        } else {
            Reason::ProviderRejected
        },
        "Codex rejected the steering input",
    )
}

pub(crate) fn is_no_active_turn_error(error: &(dyn Error + 'static)) -> bool {
    static NO_ACTIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i-u:no active turn|expected turn(?u:[^\n\r\x{2028}\x{2029}])*",
            r"(?:not active|mismatch|active turn)|active turn(?u:[^\n\r\x{2028}\x{2029}])*not found)",
        ))
        .expect("Codex inactive turn pattern")
    });
    NO_ACTIVE.is_match(&error.to_string())
}

pub(crate) fn is_active_turn_not_steerable_error(error: &(dyn Error + 'static)) -> bool {
    if error
        .downcast_ref::<CodexAppServerRpcError>()
        .and_then(|rpc| rpc.data.as_ref())
        .is_some_and(|data| {
            data["codexErrorInfo"]
                .get("activeTurnNotSteerable")
                .is_some()
        })
    {
        return true;
    }
    static NOT_STEERABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i-u)cannot steer (?:a )?(?:review|compact) turn")
            .expect("Codex nonsteerable turn pattern")
    });
    NOT_STEERABLE.is_match(&error.to_string())
}

pub(crate) fn actual_turn_id_from_steer_mismatch(error: &(dyn Error + 'static)) -> Option<String> {
    static MISMATCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^expected active turn id `[^`]+` but found `([^`]+)`$")
            .expect("Codex turn ID mismatch pattern")
    });
    let message = error.to_string();
    Some(MISMATCH.captures(&message)?.get(1)?.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn matches_turn_errors_with_ascii_case_folding_on_one_line() {
        let error = |message: &str| io::Error::other(message.to_owned());
        assert!(is_no_active_turn_error(&error(
            "Expected turn a but ACTIVE TURN b"
        )));
        assert!(!is_no_active_turn_error(&error(
            "expected turn a\u{2028}mismatch"
        )));
        assert!(is_active_turn_not_steerable_error(&error(
            "Cannot steer a COMPACT turn"
        )));
        assert!(!is_active_turn_not_steerable_error(&error(
            "cannot \u{17F}teer a review turn"
        )));
        assert_eq!(
            actual_turn_id_from_steer_mismatch(&error("expected active turn id `a` but found `b`")),
            Some("b".into())
        );
    }
}
