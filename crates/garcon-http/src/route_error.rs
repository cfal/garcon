use std::error::Error;

use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    executor_disconnect::as_agent_call_error,
    http_body::MalformedJsonError,
    http_error::{json_error, status_code},
};
use garcon_contract::{error_codes::ErrorCode, git_error::GitServiceError};
use garcon_stores::error::StoreError;
use http::StatusCode;

use crate::{
    http_route::{malformed_json_response, shutting_down},
    http_route_types::RouteResult,
    json_route::{InvalidRequestBody, unknown_error_response},
};

pub(crate) enum RouteError {
    Envelope(Envelope),
    Reported(Box<dyn Error>),
    Propagated(Box<dyn Error>),
}

pub(crate) struct Envelope {
    message: String,
    status: StatusCode,
    code: &'static str,
    retryable: Option<bool>,
}

impl RouteError {
    pub(crate) fn git(error: Box<dyn Error>) -> Self {
        if let Some(error) = error.downcast_ref::<GitServiceError>() {
            return Self::Envelope(Envelope {
                message: error.message.clone(),
                status: status_code(error.status),
                code: error.code.as_str(),
                retryable: Some(false),
            });
        }
        if as_agent_call_error(error.as_ref()).is_some()
            || as_domain_error(error.as_ref()).is_some()
        {
            return Self::Reported(error);
        }
        Self::Envelope(Envelope {
            message: "Internal server error".into(),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "INTERNAL_ERROR",
            retryable: Some(false),
        })
    }

    pub(crate) fn canvas(error: StoreError) -> Self {
        let Some(canvas) = error.canvas_error() else {
            return Self::Reported(error.into());
        };
        let status = status_code(canvas.status);
        Self::Envelope(Envelope {
            message: canvas.message.clone(),
            status,
            code: canvas.code,
            retryable: None,
        })
    }

    pub(crate) fn into_response(self) -> RouteResult {
        match self {
            Self::Envelope(envelope) => Ok(json_error(
                envelope.message,
                envelope.status,
                Some(envelope.code),
                envelope.retryable,
                None,
            )
            .map(Some)),
            Self::Reported(error) => unknown_error_response(error.as_ref()),
            Self::Propagated(error) => propagated_response(error),
        }
    }
}

impl From<Box<dyn Error>> for RouteError {
    fn from(error: Box<dyn Error>) -> Self {
        Self::Propagated(error)
    }
}

fn propagated_response(error: Box<dyn Error>) -> RouteResult {
    if error
        .downcast_ref::<DomainError>()
        .is_some_and(|error| error.code == ErrorCode::SERVER_SHUTTING_DOWN)
    {
        return Ok(shutting_down());
    }
    if let Some(malformed) = error.downcast_ref::<MalformedJsonError>() {
        return Ok(malformed_json_response(*malformed));
    }
    match error.downcast::<InvalidRequestBody>() {
        Ok(invalid) => Ok(invalid.response()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
