use std::{future::Future, time::Duration};

use garcon_contract::{
    agent_turn_receipt::{AgentTurnReceipt, parse_agent_turn_receipt},
    chat_export_contracts::{
        TranscriptExportCategory, TranscriptExportFormat, TranscriptExportResponse,
        parse_transcript_export_response,
    },
    chat_handoff_artifact_contracts::{
        ChatHandoffArtifactResponse, parse_chat_handoff_artifact_response,
    },
    chat_list::{ChatListResponse, parse_chat_list_response},
    chat_view::{
        ChatHistoryResponse, ChatMessagesRequest, TranscriptReadPurpose,
        parse_chat_history_response,
    },
    executors::{
        CreateExecutorRequest, ExecutorConnection, UpdateExecutorRequest, is_remote_executor_id,
        parse_executor_connection,
    },
    preambles::{PreamblesSnapshot, normalize_preambles_snapshot},
    scheduled_prompts::{
        CreateScheduledPromptResponse, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
    },
    server_runtime::{CLI_SERVER_INSTANCE_HEADER, parse_cli_context},
    settings::{RemoteSettingsSnapshot, normalize_remote_settings_snapshot},
};
use garcon_js::{Clock, SystemClock, date_parse::date_parse, json, string_to_number};
use garcon_outbound::provider_http::{
    Method, header, send_cli_request, sensitive_header, text_body,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    chat_export::{export_category_name, format_name},
    discovery::{RuntimeConnection, probe_runtime},
    errors::{CliError, CliErrorPhase, CliExitCode},
    executor_responses::{
        ExecutorListingEntry, ExecutorProvider, executor_providers, executor_response_error,
        executor_snapshots,
    },
    schedule_responses::{schedule_creation, schedule_mutation, schedule_snapshot},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOCUMENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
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

fn executor_request_body(value: &impl serde::Serialize) -> Result<json::Opaque, GarconClientError> {
    let map_error = |error| executor_response_error().with_cause(error);
    let bytes = serde_json::to_vec(value).map_err(map_error)?;
    Ok(json::from_slice(&bytes).map_err(map_error)?)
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

    pub async fn get_chat_messages(
        &self,
        request: &ChatMessagesRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatHistoryResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatRead;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("chatId", &request.chat_id).append_pair(
            "limit",
            &garcon_js::number_to_string(request.limit.map_or(50.0, |limit| limit.0)),
        );
        if let Some(before) = request.before_ordinal {
            query.append_pair("beforeOrdinal", &garcon_js::number_to_string(before.0));
        }
        if let Some(view) = &request.transcript_view_id {
            query.append_pair("transcriptViewId", view);
        }
        if let Some(TranscriptReadPurpose::Activation) = request.purpose {
            query.append_pair("purpose", "activation");
        }
        let route = format!("/api/v1/chats/messages?{}", query.finish());
        let value = self
            .request(
                phase,
                Method::GET,
                &route,
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(
            parse_chat_history_response(request, &value).map_err(|error| {
                CliError::new(
                    phase,
                    "server returned an invalid transcript page",
                    CliExitCode::ConnectionFailure,
                )
                .with_cause(error)
            })?,
        )
    }

    pub async fn get_transcript_export(
        &self,
        chat_id: &str,
        format: TranscriptExportFormat,
        exclusions: &[TranscriptExportCategory],
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptExportResponse, GarconClientError> {
        let phase = CliErrorPhase::Export;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("chatId", chat_id)
            .append_pair("format", format_name(format));
        for category in exclusions {
            query.append_pair("exclude", export_category_name(*category));
        }
        let route = format!("/api/v1/chats/export?{}", query.finish());
        let response = self
            .request(
                phase,
                Method::GET,
                &route,
                None,
                signal,
                Some(DOCUMENT_REQUEST_TIMEOUT),
            )
            .await?;
        let response = parse_transcript_export_response(&response).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid transcript export",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if response.chat_id.as_str() != chat_id
            || response.format != format
            || response.exclusions != exclusions
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated transcript export",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(response)
    }

    pub async fn get_chat_handoff_artifact(
        &self,
        chat_id: &str,
        context_window_tokens: u32,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatHandoffArtifactResponse, GarconClientError> {
        let phase = CliErrorPhase::HandoffArtifact;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("contextWindowTokens", &context_window_tokens.to_string())
            .finish();
        let response = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/handoff-artifact?{query}"),
                None,
                signal,
                Some(DOCUMENT_REQUEST_TIMEOUT),
            )
            .await?;
        let response = parse_chat_handoff_artifact_response(&response).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid handoff artifact",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if response.chat_id.as_str() != chat_id
            || response.context_window_tokens != context_window_tokens
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated handoff artifact",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(response)
    }

    pub async fn list_chats(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatListResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatDiscovery;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/chats",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        parse_chat_list_response(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid chat list",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
            .into()
        })
    }

    pub async fn get_settings(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<RemoteSettingsSnapshot, GarconClientError> {
        let phase = CliErrorPhase::CatalogResolution;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/app/settings",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        normalize_remote_settings_snapshot(&value)
            .map_err(|error| {
                CliError::new(
                    CliErrorPhase::Submission,
                    error.to_string(),
                    CliExitCode::ConnectionFailure,
                )
                .with_cause(error)
            })?
            .ok_or_else(|| {
                CliError::new(
                    phase,
                    "server returned invalid settings",
                    CliExitCode::ConnectionFailure,
                )
                .into()
            })
    }

    pub async fn get_preambles(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<PreamblesSnapshot, GarconClientError> {
        let phase = CliErrorPhase::CatalogResolution;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/preambles",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        normalize_preambles_snapshot(&value).ok_or_else(|| {
            CliError::new(
                phase,
                "server returned an invalid preamble catalog",
                CliExitCode::ConnectionFailure,
            )
            .into()
        })
    }

    pub async fn list_executors(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                "/api/v1/executors",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn create_executor(
        &self,
        request: &CreateExecutorRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<String, GarconClientError> {
        let body = executor_request_body(request)?;
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::POST,
                "/api/v1/executors",
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if parse_executor_connection(&value).is_none() {
            return Err(executor_response_error().into());
        }
        Ok(value["id"]
            .as_str()
            .filter(|_| is_remote_executor_id(&value["id"]))
            .ok_or_else(executor_response_error)?
            .into())
    }

    pub async fn update_executor(
        &self,
        id: &str,
        request: &UpdateExecutorRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let body = executor_request_body(request)?;
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::PATCH,
                &format!("/api/v1/executors/{id}"),
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn delete_executor(
        &self,
        id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::DELETE,
                &format!("/api/v1/executors/{id}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn get_executor_connection(
        &self,
        id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<ExecutorConnection, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                &format!("/api/v1/executors/{id}/connection"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_executor_connection(&value).ok_or_else(executor_response_error)?)
    }

    pub async fn get_executor_providers(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                "/api/v1/api-provider-assignments",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_providers(&value)?)
    }

    pub async fn assign_executor_provider(
        &self,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        self.executor_provider_assignment(Method::PUT, id, provider_id, signal)
            .await
    }

    pub async fn unassign_executor_provider(
        &self,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        self.executor_provider_assignment(Method::DELETE, id, provider_id, signal)
            .await
    }

    async fn executor_provider_assignment(
        &self,
        method: Method,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("executorId", id)
            .append_pair("apiProviderId", provider_id)
            .finish();
        let value = self
            .request(
                CliErrorPhase::Executors,
                method,
                &format!("/api/v1/api-provider-assignments?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_providers(&value)?)
    }

    pub async fn get_scheduled_prompts(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsSnapshot, GarconClientError> {
        let raw = self
            .request(
                CliErrorPhase::Schedules,
                Method::GET,
                "/api/v1/scheduled-prompts",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(schedule_snapshot(&raw)?)
    }

    pub async fn create_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<CreateScheduledPromptResponse, GarconClientError> {
        one_shot_mutation(
            CliErrorPhase::Schedules,
            signal,
            is_definitive_schedule_mutation_rejection,
            async {
                let raw = self
                    .request(
                        CliErrorPhase::Schedules,
                        Method::POST,
                        "/api/v1/scheduled-prompts",
                        Some(body),
                        signal,
                        Some(REQUEST_TIMEOUT),
                    )
                    .await?;
                Ok(schedule_creation(&raw)?)
            },
        )
        .await
    }

    pub async fn update_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(Method::PUT, "/api/v1/scheduled-prompts", body, signal)
            .await
    }

    pub async fn set_scheduled_prompt_enabled(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(
            Method::PUT,
            "/api/v1/scheduled-prompts/enabled",
            body,
            signal,
        )
        .await
    }

    pub async fn delete_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(Method::DELETE, "/api/v1/scheduled-prompts", body, signal)
            .await
    }

    async fn mutate_schedule(
        &self,
        method: Method,
        route: &str,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        one_shot_mutation(
            CliErrorPhase::Schedules,
            signal,
            is_definitive_schedule_mutation_rejection,
            async {
                let raw = self
                    .request(
                        CliErrorPhase::Schedules,
                        method,
                        route,
                        Some(body),
                        signal,
                        Some(REQUEST_TIMEOUT),
                    )
                    .await?;
                Ok(schedule_mutation(&raw)?)
            },
        )
        .await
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

    pub async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError> {
        let phase = CliErrorPhase::ReceiptPolling;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("turnId", turn_id)
            .finish();
        let value = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/turn-receipt?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_agent_turn_receipt(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid turn receipt",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?)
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
