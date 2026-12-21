use std::{error::Error, io};

use bytes::Bytes;
use garcon_base::errors::ErrorInput;
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::error_codes::is_error_code;
use garcon_interface::{
    diagnostics::error_metadata,
    domain_error::{DomainError, as_domain_error},
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError,
        is_agent_integration_error_code,
    },
};
use http::{Response, StatusCode, header};
use serde_json::{Value, json};

use super::{json_error, json_error_from_unknown};

fn required_text<'a>(function: &str, value: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, value)?.ok_or_else(|| CaseError::unhandled(function))
}

fn status(function: &str, value: Option<&Value>) -> Result<StatusCode, CaseError> {
    value
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
        .and_then(|status| StatusCode::from_u16(status).ok())
        .ok_or_else(|| CaseError::unhandled(function))
}

fn http_response(function: &str, response: Response<Bytes>) -> Result<Value, CaseError> {
    let field = |key| {
        response
            .headers()
            .get(key)
            .and_then(|value| value.to_str().ok())
    };
    let text = std::str::from_utf8(response.body()).map_err(|_| CaseError::unhandled(function))?;
    Ok(json!({
        "status": response.status().as_u16(),
        "contentType": field(header::CONTENT_TYPE),
        "cacheControl": field(header::CACHE_CONTROL),
        "body": text,
    }))
}

fn dispatch_unknown_http_error(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    let spec = unknown(function, args.first())?;
    let kind = required_text(function, spec.get("kind"))?;
    let status = args
        .get(1)
        .map(|arg| status(function, Some(arg)))
        .transpose()?;
    let error: Box<dyn Error> = match kind {
        "unknown" => {
            let response =
                json_error_from_unknown(ErrorInput::Json(&spec["value"]), status, None, None);
            return http_response(function, response);
        }
        "call" | "integration" => {
            let code = is_agent_integration_error_code(&spec["code"])
                .ok_or_else(|| CaseError::unhandled(function))?;
            let message = required_text(function, spec.get("message"))?;
            if kind == "call" {
                let outcome = match spec["outcome"].as_str() {
                    Some("not-dispatched") => AgentDeliveryOutcome::NotDispatched,
                    Some("rejected") => AgentDeliveryOutcome::Rejected,
                    Some("unknown") => AgentDeliveryOutcome::Unknown,
                    _ => return Err(CaseError::unhandled(function)),
                };
                Box::new(AgentCallError::with_code(outcome, message, code))
            } else {
                let retryable = spec["retryable"]
                    .as_bool()
                    .ok_or_else(|| CaseError::unhandled(function))?;
                Box::new(AgentIntegrationError::new(code, message, retryable, None))
            }
        }
        "domain" => {
            let code =
                is_error_code(&spec["code"]).ok_or_else(|| CaseError::unhandled(function))?;
            let status = spec["status"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(|| CaseError::unhandled(function))?;
            let retryable = spec["retryable"]
                .as_bool()
                .ok_or_else(|| CaseError::unhandled(function))?;
            Box::new(DomainError::new(
                code,
                required_text(function, spec.get("message"))?,
                status,
                retryable,
            ))
        }
        "error" => Box::new(io::Error::other(
            required_text(function, spec.get("message"))?.to_owned(),
        )),
        _ => return Err(CaseError::unhandled(function)),
    };
    let response = json_error_from_unknown(ErrorInput::Error(error.as_ref()), status, None, None);
    http_response(function, response)
}

#[test]
fn http_error_cases_match() {
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/http-error"),
        |function, args| match function {
            "jsonErrorFixture" => {
                let response = json_error(
                    required_text(function, args.first())?,
                    status(function, args.get(1))?,
                    text(function, args.get(2))?,
                    args.get(3).and_then(Value::as_bool),
                    text(function, args.get(4))?.map(str::to_owned),
                );
                http_response(function, response)
            }
            "unknownHttpErrorFixture" => dispatch_unknown_http_error(function, args),
            _ => Err(CaseError::unhandled(function)),
        },
    );
    assert_eq!(stats.total, 13);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn ownership_transfer_pending_error_keeps_its_metadata_and_http_response_after_erasure() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/ownership-transfer-error"
        ),
        |function, args| {
            if function != "ownershipTransferError" {
                return Err(CaseError::unhandled(function));
            }
            let mut error = DomainError::new_ownership_transfer_pending();
            if let Some(cause) = text(function, args.first())? {
                error = error.with_cause(Box::new(io::Error::other(cause.to_owned())));
            }
            let error: Box<dyn Error> = Box::new(error);
            let domain = as_domain_error(error.as_ref());
            let metadata = error_metadata(error.as_ref());
            let response =
                json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None);
            let body = std::str::from_utf8(response.body())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            Ok(json!({
                "recognized": domain.is_some(),
                "name": metadata.name,
                "code": metadata.code,
                "status": domain.map(|error| error.status),
                "message": error.to_string(),
                "retryable": domain.map(|error| error.retryable),
                "cause": error.source().map(ToString::to_string),
                "responseStatus": response.status().as_u16(),
                "response": body,
            }))
        },
    );
}
