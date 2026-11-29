use std::time::Duration;

use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, parse_cli_context};
use garcon_js::{Clock, SystemClock, date_parse::date_parse, json, string_to_number};
use garcon_outbound::provider_http::{
    Method, header, send_cli_request, sensitive_header, text_body,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    discovery::{RuntimeConnection, probe_runtime},
    errors::{CliError, CliErrorPhase, CliExitCode},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RETRY_AFTER_MS: u64 = 5_000;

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
    Transport(#[from] GarconTransportError),
}

impl GarconClientError {
    pub fn diagnostic(&self) -> &CliError {
        match self {
            Self::Cli(error) => error,
            Self::Http(error) => &error.diagnostic,
            Self::Transport(error) => &error.0,
        }
    }
}

pub fn is_definitive_mutation_rejection(error: &GarconClientError) -> bool {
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
            CatalogResolution | TitleUpdate | Export | HandoffArtifact | ChatSearch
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

pub struct GarconClient {
    base_url: String,
    instance_id: String,
    endpoint_instance_id: String,
    capability: String,
    pub default_executor_id: String,
    pub workspace_name: Option<String>,
}

impl GarconClient {
    pub fn new(connection: RuntimeConnection) -> Self {
        Self {
            base_url: connection.base_url,
            instance_id: connection.instance_id,
            endpoint_instance_id: connection.endpoint_instance_id,
            default_executor_id: connection.default_executor_id,
            workspace_name: connection.workspace_name,
            capability: connection.local_capability,
        }
    }

    pub fn server_instance_id(&self) -> &str {
        &self.instance_id
    }

    pub async fn get_model_catalog(
        &self,
        agent_id: Option<&str>,
        signal: Option<&CancellationToken>,
        executor_id: Option<&str>,
    ) -> Result<Value, GarconClientError> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(agent_id) = agent_id {
            query.append_pair("agent", agent_id);
        }
        query.append_pair(
            "executorId",
            executor_id.unwrap_or(&self.default_executor_id),
        );
        let route = format!("/api/v1/models?{}", query.finish());
        let value = self
            .request(
                CliErrorPhase::CatalogResolution,
                Method::GET,
                &route,
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        let catalog = value.get("catalog");
        if !catalog
            .and_then(|value| value.get("agents"))
            .is_some_and(Value::is_array)
            || !catalog
                .and_then(|value| value.get("apiProviders"))
                .is_some_and(Value::is_array)
        {
            return Err(CliError::new(
                CliErrorPhase::CatalogResolution,
                "server returned an invalid model catalog",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(value)
    }

    pub async fn verify_runtime(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<bool, GarconClientError> {
        let phase = CliErrorPhase::RuntimeVerification;
        if !probe_runtime(
            &self.base_url,
            &self.endpoint_instance_id,
            &self.capability,
            signal,
        )
        .await?
        {
            return Ok(false);
        }
        let raw = match self
            .request(
                phase,
                Method::GET,
                "/api/v1/cli/context",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await
        {
            Ok(raw) => raw,
            Err(GarconClientError::Http(error))
                if error.error_code.as_deref() == Some("CLI_CONTROLLER_CHANGED") =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let context = parse_cli_context(&raw).map_err(|error| {
            CliError::new(phase, error.to_string(), CliExitCode::ConnectionFailure)
                .with_cause(error)
        })?;
        Ok(context.server_instance_id == self.instance_id
            && context.default_executor_id == self.default_executor_id)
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
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        let no_response = || transport_error(phase, "no confirmed response from the Garcon server");
        let unreadable = || transport_error(phase, "the Garcon response body could not be read");
        let map_request_error = |error| GarconTransportError(no_response().0.with_cause(error));
        headers.insert(
            header::AUTHORIZATION,
            sensitive_header(&format!("Bearer {}", self.capability)).map_err(map_request_error)?,
        );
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
        let url = format!("{}{route}", self.base_url);
        let response = tokio::select! {
            biased;
            () = &mut aborted => return Err(interrupted().into()),
            () = &mut expired => return Err(no_response().into()),
            response = send_cli_request(method, &url, headers, body) => response.map_err(map_request_error)?,
        };
        let status = response.status().as_u16();
        let retry_after_ms = {
            let values = response.headers().get_all(header::RETRY_AFTER);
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
            text = text_body(response) => text.map_err(|error| GarconTransportError(unreadable().0.with_cause(error)))?,
        };
        let value: Value = json::from_str(&text).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let error_code = value.get("errorCode").and_then(Value::as_str);
            let response_error = value.get("error").and_then(Value::as_str);
            let message = response_error
                .filter(|value| !value.is_empty())
                .map_or_else(
                    || format!("Garcon server returned HTTP {status}"),
                    str::to_owned,
                );
            if error_code == Some("CLI_OUTCOME_UNKNOWN") {
                return Err(transport_error(phase, message).into());
            }
            let phase = if matches!(status, 401 | 403) {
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
                error_code: error_code.map(str::to_owned),
                retryable: value
                    .get("retryable")
                    .and_then(Value::as_bool)
                    .unwrap_or(status >= 500),
                retry_after_ms,
                response_error: response_error.map(str::to_owned),
            })
            .into());
        }
        if value.is_null() {
            return Err(CliError::new(
                phase,
                "server returned invalid JSON",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(value)
    }
}
