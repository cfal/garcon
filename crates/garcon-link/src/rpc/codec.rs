use std::collections::HashMap;
use std::error::Error;
use std::rc::Rc;

use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_base::errors::{SharedDiagnosticError, error_metadata};
use garcon_base::executor_disconnect::ExecutorSessionLostError;
use garcon_contract::error_codes::is_error_code;
use garcon_contract::git_error::{GitServiceError, is_git_service_error_code};
use garcon_contract::terminal::{
    TerminalStreamServerPayload, parse_terminal_stream_server_message,
};
use garcon_contract::terminal_error::TerminalError;
use garcon_interface::errors::{
    AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, is_agent_integration_error_code,
};
use garcon_js::{
    is_safe_integer,
    json::{
        Opaque, as_number, contains_unpaired_surrogate_escape,
        parse_transcript_envelope_replacing_unpaired_surrogate_values,
    },
};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

use crate::failure_reason::{MALFORMED_DATA, is_parse_error};
use crate::limits::RPC_CALL_LIMIT;
use crate::message_session::SessionError;
use crate::rpc_protocol::{OutstandingCall, ProducerAcknowledgement};

use super::RpcResult;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ProtocolError(&'static str);

#[derive(Clone, Serialize)]
pub(super) struct Failure {
    #[serde(skip_serializing_if = "Option::is_none")]
    domain: Option<&'static str>,
    code: &'static str,
    pub(super) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Opaque>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'static str>,
}

pub(super) fn encode_failure(error: &(dyn Error + 'static)) -> Failure {
    let failure = |domain, code, message: String, status, retryable| Failure {
        domain,
        code,
        message,
        status,
        retryable,
        details: None,
        outcome: None,
    };
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        return failure(
            Some("git"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            false,
        );
    }
    if let Some(error) = error.downcast_ref::<TerminalError>() {
        return failure(
            Some("terminal"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            error.status >= 500,
        );
    }
    if let Some(error) = as_domain_error(error) {
        return failure(
            Some("executor"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            error.retryable,
        );
    }
    let call = error.downcast_ref::<AgentCallError>();
    let lost = error.downcast_ref::<ExecutorSessionLostError>();
    let call = call.or(lost.map(|lost| &**lost));
    if let Some(agent) = call
        .map(|call| &**call)
        .or(error.downcast_ref::<AgentIntegrationError>())
    {
        return Failure {
            details: agent.details.clone(),
            outcome: call.map(|call| call.outcome.as_str()),
            ..failure(
                None,
                agent.code.as_str(),
                agent.message.clone(),
                None,
                agent.retryable,
            )
        };
    }
    let message = if is_parse_error(error) {
        MALFORMED_DATA.to_owned()
    } else {
        error.to_string()
    };
    failure(None, "PROVIDER_FAILURE", message, None, false)
}

pub(super) fn decode_failure(value: &Value) -> Result<SessionError, SessionError> {
    let invalid = || protocol_error("Invalid RPC error");
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let code = value
        .get("code")
        .filter(|code| code.is_string())
        .ok_or_else(invalid)?;
    let retryable = value
        .get("retryable")
        .and_then(Value::as_bool)
        .ok_or_else(invalid)?;
    let outcome = value
        .get("outcome")
        .map(|outcome| match outcome.as_str() {
            Some("unknown") => Ok(AgentDeliveryOutcome::Unknown),
            Some("not-dispatched") => Ok(AgentDeliveryOutcome::NotDispatched),
            Some("rejected") => Ok(AgentDeliveryOutcome::Rejected),
            _ => Err(invalid()),
        })
        .transpose()?;
    let status = || {
        value
            .get("status")
            .and_then(as_number)
            .filter(|status| status.fract() == 0.0 && (400.0..=599.0).contains(status))
            .map(|status| status as u16)
    };
    match value.get("domain").and_then(Value::as_str) {
        Some("executor") => {
            let invalid = || protocol_error("Invalid executor RPC error");
            Ok(Rc::new(DomainError::new(
                is_error_code(code).ok_or_else(invalid)?,
                message,
                status().ok_or_else(invalid)?,
                retryable,
            )))
        }
        Some("git") => {
            let code = is_git_service_error_code(code)
                .ok_or_else(|| protocol_error("Invalid Git RPC error"))?;
            Ok(Rc::new(GitServiceError::new(code, message)))
        }
        Some("terminal") => {
            let invalid = || protocol_error("Invalid terminal RPC error");
            let frame = parse_terminal_stream_server_message(&json!({
                "type": "terminal-error", "code": code, "message": message,
            }))
            .ok_or_else(invalid)?;
            let TerminalStreamServerPayload::TerminalError { code, .. } = frame.payload else {
                return Err(invalid());
            };
            Ok(Rc::new(TerminalError::with_status(
                code,
                message,
                status().ok_or_else(invalid)?,
            )))
        }
        _ if value.get("domain").is_some() => Err(protocol_error("Invalid provider RPC error")),
        _ => {
            let code = is_agent_integration_error_code(code)
                .ok_or_else(|| protocol_error("Invalid provider RPC error"))?;
            if let Some(outcome) = outcome {
                Ok(Rc::new(AgentCallError::with_code(outcome, message, code)))
            } else {
                let details = value.get("details").and_then(Value::as_object).cloned();
                Ok(Rc::new(AgentIntegrationError::new(
                    code, message, retryable, details,
                )))
            }
        }
    }
}

pub fn own_rpc_error(error: SessionError) -> Box<dyn Error> {
    // The public services expose owned errors. Preserve the classes consumers
    // inspect rather than replacing transport failures with their display text.
    if let Some(error) = error.downcast_ref::<ExecutorSessionLostError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<AgentCallError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<TerminalError>() {
        return error.clone().into();
    }
    if let Some(error) = as_domain_error(error.as_ref()) {
        // The link's domain errors carry no cause; RPC does not transmit one.
        return DomainError {
            kind: error.kind.clone(),
            ..DomainError::new(
                error.code,
                error.message.clone(),
                error.status,
                error.retryable,
            )
        }
        .into();
    }
    let metadata = error_metadata(error.as_ref());
    Box::new(SharedDiagnosticError::new(Rc::clone(&error), metadata))
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum ReplyFrame<'a> {
    Result {
        id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<Opaque>,
    },
    Error {
        id: &'a str,
        error: Failure,
    },
}

impl<'a> ReplyFrame<'a> {
    pub(super) fn id(&self) -> &'a str {
        match self {
            Self::Result { id, .. } | Self::Error { id, .. } => id,
        }
    }
}

pub(super) fn protocol_error(message: &'static str) -> SessionError {
    Rc::new(ProtocolError(message))
}

pub(super) fn call_error(outcome: AgentDeliveryOutcome, message: &'static str) -> SessionError {
    Rc::new(AgentCallError::new(outcome, message))
}

pub(super) fn unconfirmed_handler() -> SessionError {
    call_error(
        AgentDeliveryOutcome::Unknown,
        "Executor RPC handler failed; its outcome could not be confirmed",
    )
}

pub(super) fn lost(outcome: AgentDeliveryOutcome, message: &'static str) -> SessionError {
    Rc::new(ExecutorSessionLostError::new(outcome, message))
}

pub(super) fn serialize(frame: impl Serialize) -> Result<String, SessionError> {
    garcon_js::json::to_string(&frame).map_err(|error| Rc::new(error) as SessionError)
}

pub(super) fn positive_sequence(value: &Value) -> Option<u64> {
    as_number(value)
        .filter(|seq| *seq >= 1.0 && is_safe_integer(*seq))
        .map(|seq| seq as u64)
}

pub(super) fn undeliverable_reply(id: &str) -> Result<String, SessionError> {
    let error = AgentCallError::new(
        AgentDeliveryOutcome::Unknown,
        "The executor's reply could not be delivered, so the outcome is unknown.",
    );
    serialize(ReplyFrame::Error {
        id,
        error: encode_failure(&error),
    })
}

pub(super) fn frame_reply(id: &str, result: RpcResult) -> ReplyFrame<'_> {
    match result {
        Ok(value) => ReplyFrame::Result { id, value },
        Err(error) => ReplyFrame::Error {
            id,
            error: encode_failure(error.as_ref()),
        },
    }
}

pub(super) fn controller_cli_body_token(mut raw: &str) -> Option<&str> {
    for key in ["request", "http", "body"] {
        let fields: HashMap<String, &RawValue> =
            garcon_js::json::from_raw_str_in_transcript_envelope(raw).ok()?;
        raw = fields.get(key)?.get();
    }
    Some(raw)
}

pub(super) fn raw_object(raw: &str) -> Result<HashMap<String, &RawValue>, serde_json::Error> {
    if raw.trim_start().starts_with('{') {
        garcon_js::json::from_raw_str_in_transcript_envelope(raw)
    } else {
        Ok(HashMap::new())
    }
}

pub(super) fn raw_string(raw: Option<&RawValue>) -> Result<Option<String>, serde_json::Error> {
    raw.filter(|value| value.get().starts_with('"'))
        .map(|value| garcon_js::json::from_raw_str_in_transcript_envelope(value.get()))
        .transpose()
}

pub(super) fn prompt_had_unpaired_surrogate(method: &str, raw: &str, frame: &Value) -> bool {
    matches!(method, "execution.start" | "execution.resume")
        && frame["request"]["prompt"]
            .as_str()
            .is_some_and(|prompt| prompt.contains('\u{fffd}'))
        && contains_unpaired_surrogate_escape(raw.as_bytes())
        && parse_transcript_envelope_replacing_unpaired_surrogate_values(raw, false)
            .is_ok_and(|marked| marked["request"]["prompt"] == Value::Bool(false))
}

pub(super) fn opaque_field(value: &Value, key: &str) -> Opaque {
    value
        .get(key)
        .map_or_else(Opaque::default, Opaque::from_ref)
}

pub(super) fn parse_producer_ack(frame: &Value) -> Option<Vec<ProducerAcknowledgement>> {
    frame
        .get("acknowledgements")?
        .as_array()?
        .iter()
        .map(|ack| {
            let binding_id = ack.get("bindingId")?.as_str()?.to_owned();
            let seq = ack
                .get("seq")
                .and_then(as_number)
                .filter(|seq| *seq >= 0.0 && is_safe_integer(*seq))? as u64;
            Some(ProducerAcknowledgement { binding_id, seq })
        })
        .collect()
}

pub(super) fn parse_outstanding(calls: Option<&Value>) -> Option<Vec<OutstandingCall>> {
    calls?
        .as_array()
        .filter(|calls| calls.len() <= RPC_CALL_LIMIT)?
        .iter()
        .map(|call| {
            Some(OutstandingCall {
                id: call.get("id")?.as_str()?.to_owned(),
                session: call.get("session")?.as_str()?.to_owned(),
                seq: positive_sequence(call.get("seq")?)?,
            })
        })
        .collect()
}
