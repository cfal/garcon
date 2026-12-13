use std::{borrow::Cow, error::Error};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_body::MalformedJsonError,
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::error_codes::ErrorCode;
use http::StatusCode;

use crate::{
    http_route::{malformed_json_response, shutting_down},
    http_route_types::{LoggedRouteFailure, RouteResult},
    json_route::{InvalidRequestBody, unknown_error_response},
};

pub(crate) enum RouteError {
    Envelope(Envelope),
    Reported(Box<dyn Error>, Option<StatusCode>),
    Propagated(Box<dyn Error>),
}

pub(crate) struct Envelope {
    message: String,
    status: StatusCode,
    code: Cow<'static, str>,
    retryable: Option<bool>,
}

impl RouteError {
    pub(crate) fn envelope(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self::Envelope(Envelope {
            message: message.into(),
            status,
            code: code.into(),
            retryable: Some(retryable),
        })
    }

    pub(crate) fn envelope_defaulting_retryable(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
    ) -> Self {
        Self::Envelope(Envelope {
            message: message.into(),
            status,
            code: code.into(),
            retryable: None,
        })
    }

    pub(crate) fn reported(error: Box<dyn Error>) -> Self {
        Self::Reported(error, None)
    }

    pub(crate) fn reported_with_status(error: Box<dyn Error>, status: StatusCode) -> Self {
        Self::Reported(error, Some(status))
    }

    pub(crate) fn into_response(self) -> RouteResult {
        match self {
            Self::Envelope(envelope) => Ok(json_error(
                envelope.message,
                envelope.status,
                Some(envelope.code.as_ref()),
                envelope.retryable,
                None,
            )
            .map(Some)),
            Self::Reported(error, status) => reported_response(error, status),
            Self::Propagated(error) => propagated_response(error),
        }
    }
}

fn reported_response(error: Box<dyn Error>, status: Option<StatusCode>) -> RouteResult {
    match status {
        Some(status) if !error.is::<LoggedRouteFailure>() => Ok(json_error_from_unknown(
            ErrorInput::Error(error.as_ref()),
            Some(status),
            None,
            None,
        )
        .map(Some)),
        _ => unknown_error_response(error.as_ref()),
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
