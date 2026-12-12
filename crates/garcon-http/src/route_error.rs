use std::{borrow::Cow, error::Error};

use garcon_base::{
    domain_error::DomainError, http_body::MalformedJsonError, http_error::json_error,
};
use garcon_contract::error_codes::ErrorCode;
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
        Self::Reported(error)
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
