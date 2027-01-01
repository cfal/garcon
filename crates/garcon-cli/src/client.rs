pub mod discovery;
pub(crate) mod executor_responses;
pub(crate) mod ipc_http;
pub(crate) mod schedule_responses;

mod browser;
mod catalog;
pub use catalog::LibraryQuery;
mod chat_commands;
mod chat_metadata;
mod chat_reads;
mod command_responses;
mod executors;
mod schedules;
mod search;
mod tickets;

#[cfg(test)]
pub(crate) mod fake_runtime;

use garcon_base::performance_clock::{performance_now_ms, performance_time_origin_ms};
use garcon_contract::{
    chat_id::{ChatId, InvalidChatIdError},
    client_chat_id::ClientChatIdGenerator,
};
use std::{cell::RefCell, future::Future, time::Duration};

use garcon_contract::error_codes::ErrorCode;
use garcon_contract::{server_runtime::CLI_SERVER_INSTANCE_HEADER, strict_json};
use garcon_ipc::{Endpoint, Error as IpcError, Generation};
use garcon_js::{Clock, SystemClock, date_parse::date_parse, json, string_to_number};
use http::{Method, header};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::abortable_delay,
    errors::{CliError, CliErrorPhase, CliExitCode},
};
pub(crate) use browser::browser_response_error;
use command_responses::submission_error;
use discovery::{RuntimeConnection, runtime_name};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOCUMENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const HANDOFF_REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_RETRY_AFTER_MS: u64 = 5_000;
const SUBMISSION_ATTEMPTS: u64 = 3;

#[derive(Debug, thiserror::Error)]
#[error("{diagnostic}")]
pub struct GarconHttpError {
    pub diagnostic: CliError,
    pub status: u16,
    pub error_code: Option<String>,
    pub retryable: bool,
    pub retry_after_ms: Option<u64>,
    pub response_error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GarconTransportError(pub CliError);

#[derive(Debug, thiserror::Error)]
pub enum GarconClientError {
    #[error(transparent)]
    Cli(#[from] CliError),
    #[error(transparent)]
    Http(#[from] Box<GarconHttpError>),
    #[error(transparent)]
    BeforeDispatch(CliError),
    #[error(transparent)]
    Transport(#[from] GarconTransportError),
}

impl GarconClientError {
    pub fn diagnostic(&self) -> &CliError {
        match self {
            Self::Cli(error) | Self::BeforeDispatch(error) => error,
            Self::Http(error) => &error.diagnostic,
            Self::Transport(error) => &error.0,
        }
    }

    pub(crate) fn is_retryable_before_dispatch(&self) -> bool {
        let Self::BeforeDispatch(error) = self else {
            return false;
        };
        matches!(
            error
                .cause
                .as_deref()
                .and_then(|cause| cause.downcast_ref::<IpcError>()),
            Some(IpcError::Absent(_) | IpcError::Stale(_) | IpcError::Busy(_))
        )
    }

    pub(crate) fn is_generation_mismatch(&self) -> bool {
        match self {
            Self::BeforeDispatch(error) => matches!(
                error
                    .cause
                    .as_deref()
                    .and_then(|cause| cause.downcast_ref::<IpcError>()),
                Some(IpcError::GenerationMismatch)
            ),
            Self::Http(error) => error.error_code.as_deref() == Some("CLI_CONTROLLER_CHANGED"),
            _ => false,
        }
    }
}

pub fn is_definitive_mutation_rejection(error: &GarconClientError) -> bool {
    if matches!(error, GarconClientError::BeforeDispatch(_)) {
        return true;
    }
    let GarconClientError::Http(error) = error else {
        return false;
    };
    let Some(code) = error.error_code.as_deref() else {
        return false;
    };
    (400..500).contains(&error.status)
        || matches!(
            code,
            "CLI_CONTROLLER_UNAVAILABLE" | "CLI_SERVICE_BUSY" | "SERVER_SHUTTING_DOWN"
        )
}

pub fn is_definitive_schedule_mutation_rejection(error: &GarconClientError) -> bool {
    is_definitive_mutation_rejection(error)
        || matches!(error, GarconClientError::Http(error)
        if error.status == 503 && error.error_code.as_deref() == Some("EXECUTOR_UNAVAILABLE"))
}

async fn one_shot_mutation<T>(
    phase: CliErrorPhase,
    signal: Option<&CancellationToken>,
    definitive: impl Fn(&GarconClientError) -> bool,
    submit: impl Future<Output = Result<T, GarconClientError>>,
) -> Result<T, GarconClientError> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(CliError::new(phase, "terminal interrupted", CliExitCode::Interrupted).into());
    }
    submit.await.map_err(|error| {
        if definitive(&error) { error } else {
            CliError::new(phase, "mutation outcome is unknown; inspect the current value or operation status before retrying. No automatic retry was made.", CliExitCode::ConnectionFailure)
                .with_cause(error).into()
        }
    })
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorReply {
    #[serde(default, deserialize_with = "tolerant_scalar")]
    error: Option<String>,
    #[serde(default, deserialize_with = "tolerant_scalar")]
    error_code: Option<String>,
    #[serde(default, deserialize_with = "tolerant_scalar")]
    retryable: Option<bool>,
}

fn tolerant_scalar<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(T::deserialize(deserializer).ok())
}

impl ErrorReply {
    fn decode(value: &Value) -> Self {
        strict_json::decode(value).unwrap_or_default()
    }
}

fn http_exit_code(phase: CliErrorPhase, status: u16, code: Option<&str>) -> CliExitCode {
    use CliErrorPhase::*;
    let input_code = matches!(
        code,
        Some(
            "SESSION_NOT_FOUND"
                | "NATIVE_SESSION_NOT_FOUND"
                | "NATIVE_SESSION_AMBIGUOUS"
                | "UNSUPPORTED_AGENT"
                | "EXPECTED_AGENT_MISMATCH"
                | "EXPLICIT_BYPASS_REQUIRED"
                | "TRANSCRIPT_SEARCH_DISABLED"
        )
    );
    let input_status = status == 400
        && matches!(
            phase,
            CatalogResolution | TitleUpdate | Export | HandoffArtifact | ChatSearch | Browser
        );
    if phase != Schedules && (input_code || input_status) {
        CliExitCode::InvalidArguments
    } else {
        CliExitCode::ConnectionFailure
    }
}

fn retry_after_milliseconds(value: &str, clock: &dyn Clock) -> Option<u64> {
    let seconds = string_to_number(value);
    if seconds.is_finite() && seconds >= 0.0 {
        return Some((seconds * 1_000.0).ceil().min(MAX_RETRY_AFTER_MS as f64) as u64);
    }
    let date = date_parse(value)?;
    Some(
        date.saturating_sub(clock.now_ms())
            .max(0)
            .min(MAX_RETRY_AFTER_MS as i64) as u64,
    )
}

fn transport_error(phase: CliErrorPhase, message: impl Into<String>) -> GarconTransportError {
    GarconTransportError(CliError::new(
        phase,
        message,
        CliExitCode::ConnectionFailure,
    ))
}

fn is_ambiguous_submission_error(error: &GarconClientError) -> bool {
    match error {
        GarconClientError::Transport(_) => true,
        GarconClientError::Http(error) => {
            !error
                .error_code
                .as_deref()
                .is_some_and(|code| code.starts_with("CLI_"))
                && (matches!(error.status, 408 | 425 | 429) || error.status >= 500)
        }
        GarconClientError::Cli(error) => error.phase == CliErrorPhase::Submission,
        GarconClientError::BeforeDispatch(_) => false,
    }
}

fn is_ambiguous_steer_submission_error(error: &GarconClientError) -> bool {
    match error {
        GarconClientError::Http(error) => {
            error.error_code.is_none()
                && (matches!(error.status, 408 | 425 | 429) || error.status >= 500)
        }
        error => is_ambiguous_submission_error(error),
    }
}

fn is_ambiguous_permission_submission_error(error: &GarconClientError) -> bool {
    is_ambiguous_submission_error(error)
        && !matches!(error, GarconClientError::Http(error)
            if matches!(error.error_code.as_deref(), Some("PERMISSION_DECISION_OUTCOME_UNKNOWN" | "PERMISSION_DECISION_NOT_DELIVERED")))
}

fn submission_recovery_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::TransportRecovery,
        message,
        CliExitCode::ConnectionFailure,
    )
}

struct CorrelatedSubmission<'a> {
    route: &'a str,
    timeout: Option<Duration>,
    description: String,
    ambiguous: fn(&GarconClientError) -> bool,
}

pub struct GarconClient {
    chat_ids: RefCell<ClientChatIdGenerator>,
    endpoint: Endpoint,
    generation: Generation,
    instance_id: String,
    default_executor_id: String,
    workspace_name: Option<String>,
}

impl GarconClient {
    pub fn new(connection: RuntimeConnection) -> Self {
        Self {
            chat_ids: RefCell::default(),
            endpoint: connection.endpoint,
            generation: connection.generation,
            instance_id: connection.instance_id,
            default_executor_id: connection.default_executor_id,
            workspace_name: connection.workspace_name,
        }
    }

    pub(crate) fn create_chat_id(&self) -> Result<ChatId, InvalidChatIdError> {
        self.chat_ids.borrow_mut().create(
            Some(performance_time_origin_ms() + performance_now_ms()),
            &SystemClock,
        )
    }

    pub fn server_instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn default_executor_id(&self) -> &str {
        &self.default_executor_id
    }

    pub fn workspace_name(&self) -> Option<&str> {
        self.workspace_name.as_deref()
    }

    async fn submit_correlated<T>(
        &self,
        options: CorrelatedSubmission<'_>,
        request: &impl serde::Serialize,
        signal: Option<&CancellationToken>,
        parse: impl Fn(&Value) -> Result<T, CliError>,
    ) -> Result<T, GarconClientError> {
        self.submit_correlated_decoded(options, request, signal, |text| {
            parse(&response_value(text, CliErrorPhase::Submission)?)
        })
        .await
    }

    async fn submit_correlated_decoded<T>(
        &self,
        options: CorrelatedSubmission<'_>,
        request: &impl serde::Serialize,
        signal: Option<&CancellationToken>,
        decode: impl Fn(&str) -> Result<T, CliError>,
    ) -> Result<T, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| {
                submission_error("could not encode the submitted command").with_cause(error)
            })?;
        let description = &options.description;
        for attempt in 0..SUBMISSION_ATTEMPTS {
            let error = match self
                .request_text(
                    CliErrorPhase::Submission,
                    Method::POST,
                    options.route,
                    Some(&body),
                    signal,
                    options.timeout,
                )
                .await
                .and_then(|text| decode(&text).map_err(Into::into))
            {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            if !(options.ambiguous)(&error) || signal.is_some_and(CancellationToken::is_cancelled) {
                return Err(if attempt == 0 {
                    error
                } else {
                    submission_recovery_error(format!(
                        "{description} may have been accepted; recovery stopped: {error}"
                    ))
                    .with_cause(error)
                    .into()
                });
            }
            if attempt == SUBMISSION_ATTEMPTS - 1 {
                return Err(submission_recovery_error(format!(
                    "{description} may still be running in Garcon; exact submission recovery was exhausted"
                )).with_cause(error).into());
            }
            let retry_after_ms = match error {
                GarconClientError::Http(http) => http.retry_after_ms.unwrap_or(0),
                _ => 0,
            };
            abortable_delay(
                Duration::from_millis((100 * (attempt + 1)).max(retry_after_ms)),
                signal,
            )
            .await
            .map_err(|_| {
                CliError::new(
                    CliErrorPhase::Submission,
                    "terminal interrupted",
                    CliExitCode::Interrupted,
                )
            })?;
        }
        Err(submission_recovery_error("submission recovery exhausted unexpectedly").into())
    }

    async fn request(
        &self,
        phase: CliErrorPhase,
        method: Method,
        route: &str,
        body: Option<&json::Opaque>,
        signal: Option<&CancellationToken>,
        timeout: Option<Duration>,
    ) -> Result<Value, GarconClientError> {
        let text = self
            .request_text(phase, method, route, body, signal, timeout)
            .await?;
        Ok(response_value(&text, phase)?)
    }

    async fn request_json<T: DeserializeOwned>(
        &self,
        invalid: CliError,
        method: Method,
        route: &str,
        body: Option<&json::Opaque>,
        signal: Option<&CancellationToken>,
        timeout: Option<Duration>,
    ) -> Result<T, GarconClientError> {
        let text = self
            .request_text(invalid.phase, method, route, body, signal, timeout)
            .await?;
        Ok(decode_response_json(&text, invalid)?)
    }

    async fn request_text(
        &self,
        phase: CliErrorPhase,
        method: Method,
        route: &str,
        body: Option<&json::Opaque>,
        signal: Option<&CancellationToken>,
        timeout: Option<Duration>,
    ) -> Result<String, GarconClientError> {
        let mut headers = header::HeaderMap::new();
        let no_response = || transport_error(phase, "no confirmed response from the Garcon server");
        let unreadable = || transport_error(phase, "the Garcon response body could not be read");
        let map_request_error = |error| GarconTransportError(no_response().0.with_cause(error));
        headers.insert(
            header::HeaderName::from_bytes(CLI_SERVER_INSTANCE_HEADER.as_bytes())
                .map_err(|error| GarconTransportError(no_response().0.with_cause(error)))?,
            header::HeaderValue::from_str(&self.instance_id)
                .map_err(|error| GarconTransportError(no_response().0.with_cause(error)))?,
        );
        let body = if let Some(body) = body {
            headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json"),
            );
            Some(
                serde_json::to_vec(body)
                    .map_err(|error| GarconTransportError(no_response().0.with_cause(error)))?,
            )
        } else {
            None
        };

        let deadline = timeout.map(|duration| tokio::time::Instant::now() + duration);
        let aborted = async {
            if let Some(signal) = signal {
                signal.cancelled().await
            } else {
                std::future::pending().await
            }
        };
        tokio::pin!(aborted);
        let expired = async {
            if let Some(deadline) = deadline {
                tokio::time::sleep_until(deadline).await
            } else {
                std::future::pending().await
            }
        };
        tokio::pin!(expired);
        let interrupted = || CliError::new(phase, "terminal interrupted", CliExitCode::Interrupted);
        let connected = tokio::select! {
            biased;
            () = &mut aborted => return Err(GarconClientError::BeforeDispatch(interrupted())),
            () = &mut expired => return Err(GarconClientError::BeforeDispatch(CliError::new(
                phase, "timed out before opening the Garcon CLI endpoint", CliExitCode::ConnectionFailure,
            ))),
            connected = self.endpoint.connect(Some(self.generation)) => connected.map_err(|cause| {
                GarconClientError::BeforeDispatch(CliError::new(
                    phase,
                    format!("{} runtime at {}: {cause}; request not sent",
                        runtime_name(self.endpoint.role()), self.endpoint.locator()),
                    CliExitCode::ConnectionFailure,
                ).with_cause(cause))
            })?,
        };
        let response = tokio::select! {
            biased;
            () = &mut aborted => return Err(interrupted().into()),
            () = &mut expired => return Err(no_response().into()),
            response = ipc_http::send(connected.stream, method, route, headers, body) => response.map_err(map_request_error)?,
        };
        let status = response.head.status().as_u16();
        let retry_after_ms = {
            let values = response.head.headers().get_all(header::RETRY_AFTER);
            let mut values = values.iter().peekable();
            values
                .peek()
                .is_some()
                .then(|| {
                    values
                        .map(|value| String::from_utf8_lossy(value.as_bytes()).trim().to_owned())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .and_then(|value| retry_after_milliseconds(&value, &SystemClock))
        };
        let text = tokio::select! {
            biased;
            () = &mut aborted => return Err(unreadable().into()),
            () = &mut expired => return Err(unreadable().into()),
            text = response.text() => text.map_err(|error| GarconTransportError(unreadable().0.with_cause(error)))?,
        };
        if !(200..300).contains(&status) {
            let value: Value = json::from_str_in_transcript_envelope(&text).unwrap_or(Value::Null);
            let reply = ErrorReply::decode(&value);
            let error_code = reply.error_code.as_deref();
            let response_error = reply.error.as_deref();
            let message = response_error
                .filter(|value| !value.is_empty())
                .map_or_else(
                    || format!("Garcon server returned HTTP {status}"),
                    str::to_owned,
                );
            if error_code == Some("CLI_OUTCOME_UNKNOWN") {
                return Err(transport_error(phase, message).into());
            }
            let site_policy = error_code == Some(ErrorCode::BROWSER_SITE_DENIED.as_str());
            let phase = if matches!(status, 401 | 403) && !site_policy {
                CliErrorPhase::Authentication
            } else {
                phase
            };
            let code_display = error_code
                .filter(|code| !code.is_empty())
                .map_or_else(String::new, |code| format!(", {code}"));
            return Err(Box::new(GarconHttpError {
                diagnostic: CliError::new(
                    phase,
                    format!("{message} (HTTP {status}{code_display})"),
                    http_exit_code(phase, status, error_code),
                ),
                status,
                error_code: reply.error_code,
                retryable: reply.retryable.unwrap_or(status >= 500),
                retry_after_ms,
                response_error: reply.error,
            })
            .into());
        }
        Ok(text)
    }
}

fn response_value(text: &str, phase: CliErrorPhase) -> Result<Value, CliError> {
    let value: Value = json::from_str_in_transcript_envelope(text).unwrap_or(Value::Null);
    if value.is_null() {
        return Err(CliError::new(
            phase,
            "server returned invalid JSON",
            CliExitCode::ConnectionFailure,
        ));
    }
    Ok(value)
}

fn decode_response_json<T: DeserializeOwned>(text: &str, invalid: CliError) -> Result<T, CliError> {
    let value = response_value(text, invalid.phase)?;
    let decoded = strict_json::decode(&value);
    json::drop_value(value);
    decoded.map_err(|error| invalid.with_cause(error))
}

#[cfg(test)]
mod tests;
