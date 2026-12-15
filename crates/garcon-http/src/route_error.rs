use std::{borrow::Cow, error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{
    errors::{ErrorInput, js_string},
    http_body::MalformedJsonError,
    http_error::status_code,
    json_file_store::as_corrupt_state_file_error,
    log::{Logger, create_logger},
};
use garcon_contract::{error_codes::ErrorCode, http_error::HttpErrorResponse};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error, transcript_unavailable_message},
    errors::{
        AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        executor_disconnect::as_agent_call_error,
    },
};
use garcon_js::json::Opaque;
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionError;
use http::{HeaderValue, Response, StatusCode, header};
use indexmap::IndexMap;
use serde::Serialize;

use crate::{
    http_route_types::{LoggedRouteFailure, RouteResponse, RouteResult},
    json_route::{InvalidRequestBody, json_response},
};

const DEFAULT_INTERNAL_ERROR_MESSAGE: &str = "Internal server error";

pub(crate) enum RouteError {
    Envelope(Envelope),
    Reported(Box<dyn Error>, Option<StatusCode>),
    ReportedShared(Rc<Box<dyn Error>>),
    Propagated(Box<dyn Error>),
}

pub(crate) struct Envelope {
    status: StatusCode,
    base: Base,
    extra: IndexMap<&'static str, Opaque>,
}

enum Base {
    RetryableFromStatus {
        message: String,
        code: Cow<'static, str>,
    },
    Fixed(HttpErrorResponse),
}

#[derive(Serialize)]
struct ExtendedBody<'a> {
    #[serde(flatten)]
    base: &'a HttpErrorResponse,
    #[serde(flatten)]
    extra: &'a IndexMap<&'static str, Opaque>,
}

impl RouteError {
    pub(crate) fn envelope(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self::from(Envelope::new(status, code, message, retryable))
    }

    pub(crate) fn refusal(refusal: garcon_contract::public_refusal::PublicRefusal<'_>) -> Self {
        Self::from(Envelope::refusal(refusal))
    }

    pub(crate) fn envelope_with_details(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
        retryable: bool,
        details: impl Into<String>,
    ) -> Self {
        let code: Cow<'static, str> = code.into();
        Self::from(Envelope::fixed(
            status,
            HttpErrorResponse::new(message, code, retryable, Some(details.into())),
        ))
    }

    pub(crate) fn envelope_defaulting_retryable(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
    ) -> Self {
        Self::Envelope(Envelope {
            status,
            base: Base::RetryableFromStatus {
                message: message.into(),
                code: code.into(),
            },
            extra: IndexMap::new(),
        })
    }

    pub(crate) fn reported(error: Box<dyn Error>) -> Self {
        Self::Reported(error, None)
    }

    pub(crate) fn reported_with_status(error: Box<dyn Error>, status: StatusCode) -> Self {
        Self::Reported(error, Some(status))
    }

    pub(crate) fn bad_request_unless_corrupt_state(error: Box<dyn Error>) -> Self {
        if as_corrupt_state_file_error(error.as_ref()).is_some() {
            return Self::reported(error);
        }
        Self::reported_with_status(error, StatusCode::BAD_REQUEST)
    }

    pub(crate) fn reported_shared(error: Rc<Box<dyn Error>>) -> Self {
        Self::ReportedShared(error)
    }

    pub(crate) fn into_response(self) -> RouteResult {
        match self {
            Self::Envelope(envelope) => envelope.into_response(),
            Self::Reported(error, status) => reported_response(error.as_ref(), status),
            Self::ReportedShared(error) => reported_response(error.as_ref().as_ref(), None),
            Self::Propagated(error) => propagated_response(error),
        }
    }
}

fn reported_response(error: &(dyn Error + 'static), status: Option<StatusCode>) -> RouteResult {
    if let Some(refusal) = model_selection_refusal(error) {
        return Ok(refusal);
    }
    match status {
        Some(status) if !error.is::<LoggedRouteFailure>() => {
            Ok(
                json_error_from_unknown(ErrorInput::Error(error), Some(status), None, None)
                    .map(Some),
            )
        }
        _ => unknown_error_response(error),
    }
}

fn unknown_error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if error.is::<LoggedRouteFailure>() {
        return Ok(internal_server_error());
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None).map(Some))
}

pub(crate) fn is_model_selection_refusal(error: &(dyn Error + 'static)) -> bool {
    error.is::<ModelSelectionError>()
}

fn model_selection_refusal(error: &(dyn Error + 'static)) -> Option<RouteResponse> {
    let refusal = error.downcast_ref::<ModelSelectionError>()?;
    Some(
        json_error(
            &refusal.message,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(ErrorCode::MODEL_SELECTION_ERROR.as_str()),
            Some(false),
            None,
        )
        .map(Some),
    )
}

pub(crate) fn json_error(
    error: impl Into<String>,
    status: StatusCode,
    error_code: Option<&str>,
    retryable: Option<bool>,
    details: Option<String>,
) -> Response<Bytes> {
    let payload =
        HttpErrorResponse::for_status(error, status.as_u16(), error_code, retryable, details);
    let mut response = Response::new(Bytes::from(payload.to_json()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    response
}

pub(crate) fn json_error_from_unknown(
    error: ErrorInput<'_>,
    status: Option<StatusCode>,
    error_code: Option<&str>,
    retryable: Option<bool>,
) -> Response<Bytes> {
    if let Some(error) = error.as_error() {
        if let Some(error) = as_agent_call_error(error) {
            let (status, retryable) = match (error.outcome, error.code) {
                (AgentDeliveryOutcome::NotDispatched, AgentIntegrationErrorCode::EXECUTOR_BUSY) => {
                    (StatusCode::TOO_MANY_REQUESTS, true)
                }
                (_, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED) => {
                    (StatusCode::NOT_IMPLEMENTED, false)
                }
                _ => (StatusCode::SERVICE_UNAVAILABLE, false),
            };
            return json_error(
                &error.message,
                status,
                Some(error.code.as_str()),
                Some(retryable),
                None,
            );
        }
        if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
            let policy = match error.code {
                AgentIntegrationErrorCode::BINARY_NOT_FOUND => Some((
                    StatusCode::SERVICE_UNAVAILABLE,
                    false,
                    error.message.as_str(),
                )),
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE => Some((
                    StatusCode::SERVICE_UNAVAILABLE,
                    error.retryable,
                    transcript_unavailable_message(error.retryable),
                )),
                AgentIntegrationErrorCode::INVALID_SETTINGS
                | AgentIntegrationErrorCode::INVALID_ENDPOINT
                | AgentIntegrationErrorCode::OPERATION_UNSUPPORTED => Some((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    false,
                    error.message.as_str(),
                )),
                _ => None,
            };
            if let Some((status, retryable, message)) = policy {
                return json_error(
                    message,
                    status,
                    Some(error.code.as_str()),
                    Some(retryable),
                    None,
                );
            }
        }
        if let Some(error) = as_domain_error(error) {
            return json_error(
                &error.message,
                status_code(error.status),
                Some(error.code.as_str()),
                Some(error.retryable),
                None,
            );
        }
    }
    let status = status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = if status.as_u16() >= 500 {
        create_logger("http:error").error(&format!("Unhandled route error: {}", js_string(error)));
        DEFAULT_INTERNAL_ERROR_MESSAGE.into()
    } else {
        js_string(error)
    };
    json_error(message, status, error_code, retryable, None)
}

pub(crate) fn shutting_down() -> RouteResponse {
    fixed_reply(
        StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::SERVER_SHUTTING_DOWN,
        "The server is shutting down",
        true,
    )
}

pub(crate) fn cli_controller_changed() -> RouteResponse {
    fixed_reply(
        StatusCode::CONFLICT,
        ErrorCode::CLI_CONTROLLER_CHANGED,
        "Garcon restarted; start a new CLI invocation",
        false,
    )
}

pub(crate) fn cli_target_changed() -> RouteResponse {
    fixed_reply(
        StatusCode::CONFLICT,
        ErrorCode::CLI_OUTCOME_UNKNOWN,
        "CLI target changed after dispatch; inspect the result before retrying",
        false,
    )
}

pub fn malformed_json_response(error: MalformedJsonError) -> RouteResponse {
    fixed_reply(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED,
        error.message(),
        false,
    )
}

pub(crate) fn body_read_refusal(error: &(dyn Error + 'static)) -> Option<RouteResponse> {
    let malformed = error.downcast_ref::<MalformedJsonError>()?;
    Some(malformed_json_response(*malformed))
}

pub(crate) fn internal_server_error() -> RouteResponse {
    fixed_reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::INTERNAL_ERROR,
        "Internal server error",
        true,
    )
}

pub(crate) fn invalid_token() -> RouteResponse {
    fixed_reply(
        StatusCode::UNAUTHORIZED,
        ErrorCode::AUTH_SESSION_INVALID,
        "Invalid token",
        false,
    )
}

pub(crate) fn invalid_absolute_target() -> RouteResponse {
    fixed_reply(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED,
        "Invalid absolute request target",
        false,
    )
}

fn fixed_reply(
    status: StatusCode,
    code: ErrorCode,
    message: &'static str,
    retryable: bool,
) -> RouteResponse {
    json_error(message, status, Some(code.as_str()), Some(retryable), None).map(Some)
}

impl From<Envelope> for RouteError {
    fn from(envelope: Envelope) -> Self {
        Self::Envelope(envelope)
    }
}

impl From<Box<dyn Error>> for RouteError {
    fn from(error: Box<dyn Error>) -> Self {
        Self::Propagated(error)
    }
}

impl Envelope {
    pub(crate) fn new(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        let code: Cow<'static, str> = code.into();
        Self::fixed(
            status,
            HttpErrorResponse::new(message, code, retryable, None),
        )
    }

    pub(crate) fn refusal(refusal: garcon_contract::public_refusal::PublicRefusal<'_>) -> Self {
        Self::new(
            status_code(refusal.status),
            refusal.code.to_owned(),
            refusal.message,
            refusal.retryable,
        )
    }

    fn fixed(status: StatusCode, base: HttpErrorResponse) -> Self {
        Self {
            status,
            base: Base::Fixed(base),
            extra: IndexMap::new(),
        }
    }

    pub(crate) fn with_field<V: Serialize + ?Sized>(
        mut self,
        name: &'static str,
        value: Option<&V>,
    ) -> Result<Self, serde_json::Error> {
        if let Some(value) = value {
            self.extra
                .insert(name, Opaque::parse(&garcon_js::json::to_string(value)?)?);
        }
        Ok(self)
    }

    fn into_response(self) -> RouteResult {
        match self.base {
            Base::RetryableFromStatus { message, code } => {
                Ok(json_error(message, self.status, Some(code.as_ref()), None, None).map(Some))
            }
            Base::Fixed(base) if self.extra.is_empty() => Ok(json_error(
                base.error,
                self.status,
                Some(base.error_code.as_str()),
                Some(base.retryable),
                base.details,
            )
            .map(Some)),
            Base::Fixed(base) => Ok(json_response(
                self.status,
                &ExtendedBody {
                    base: &base,
                    extra: &self.extra,
                },
            )?),
        }
    }
}

fn propagated_response(error: Box<dyn Error>) -> RouteResult {
    if error
        .downcast_ref::<DomainError>()
        .is_some_and(|error| error.code == ErrorCode::SERVER_SHUTTING_DOWN)
    {
        return Ok(shutting_down());
    }
    if let Some(refusal) = body_read_refusal(error.as_ref()) {
        return Ok(refusal);
    }
    if let Some(refusal) = model_selection_refusal(error.as_ref()) {
        return Ok(refusal);
    }
    match error.downcast::<InvalidRequestBody>() {
        Ok(invalid) => Ok(invalid.response()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod recorded_case_tests;
#[cfg(test)]
mod tests;
