mod chat_metadata;
mod command_responses;
mod search;

use std::{future::Future, time::Duration};

use garcon_contract::{
    agent_turn_receipt::{AgentTurnReceipt, parse_agent_turn_receipt},
    chat_command_contracts::{
        AgentRunCommandRequest, AgentStopCommandRequest, AgentStopResponse,
        AgentTurnCommandResponse, CommandAcceptedResponse, ForkChatCommandRequest,
        ForkChatResponse, ForkRunCommandRequest, ForkRunCommandResponse,
        PermissionDecisionCommandRequest, StartChatCommandRequest, StartChatCommandResponse,
        SteerCommandRequest,
    },
    chat_export_contracts::{
        TranscriptExportCategory, TranscriptExportFormat, TranscriptExportResponse,
        parse_transcript_export_response,
    },
    chat_handoff_artifact_contracts::{
        ChatHandoffArtifactResponse, parse_chat_handoff_artifact_response,
    },
    chat_list::{ChatListResponse, parse_chat_list_response},
    chat_parentage::ChatLineageKind,
    chat_snapshot::{ChatSnapshotResponse, parse_chat_snapshot_response},
    chat_title_contracts::{
        UpdateChatTitleRequest, UpdateChatTitleResponse, parse_update_chat_title_response,
    },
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
    ticket_commands::HttpTicketMutationRequest,
    ticket_query::ticket_search_params,
    ticket_records::parse_ticket_write_result,
    ticket_responses::{
        parse_ticket_bootstrap, parse_ticket_detail, parse_ticket_history_page, parse_ticket_page,
        parse_ticket_project_default,
    },
    ticket_validation::{TicketValidationError, ticket_invalid},
    tickets::{
        TicketActivity, TicketBootstrap, TicketDetail, TicketHistoryQuery, TicketListQuery,
        TicketPage, TicketProjectDefault, TicketReadQuery, TicketSequencePage, TicketWriteResult,
    },
};
use garcon_js::{Clock, SystemClock, date_parse::date_parse, json, string_to_number};
use garcon_outbound::provider_http::{
    Method, header, send_cli_request, sensitive_header, text_body,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::abortable_delay,
    chat_export::{export_category_name, format_name},
    discovery::{RuntimeConnection, probe_runtime},
    errors::{CliError, CliErrorPhase, CliExitCode},
    executor_responses::{
        ExecutorListingEntry, ExecutorProvider, executor_providers, executor_response_error,
        executor_snapshots,
    },
    schedule_responses::{schedule_creation, schedule_mutation, schedule_snapshot},
};
use command_responses::{parse_run_response, parse_start_response, submission_error};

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

fn executor_request_body(value: &impl serde::Serialize) -> Result<json::Opaque, GarconClientError> {
    let map_error = |error| executor_response_error().with_cause(error);
    let bytes = serde_json::to_vec(value).map_err(map_error)?;
    Ok(json::from_slice(&bytes).map_err(map_error)?)
}

fn encode_uri_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[(byte >> 4) as usize]));
            encoded.push(char::from(HEX[(byte & 15) as usize]));
        }
    }
    encoded
}

struct CorrelatedSubmission<'a> {
    route: &'a str,
    timeout: Option<Duration>,
    description: String,
    ambiguous: fn(&GarconClientError) -> bool,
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

    pub async fn get_chat_snapshot(
        &self,
        chat_id: &str,
        message_limit: u64,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatSnapshotResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatStatus;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("limit", &message_limit.to_string())
            .finish();
        let value = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/snapshot?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        let snapshot = parse_chat_snapshot_response(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid chat snapshot",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if snapshot.chat.id.as_str() != chat_id
            || snapshot.message_limit != message_limit
            || snapshot.control.server_instance_id != self.instance_id
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated chat snapshot",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(snapshot)
    }

    pub async fn update_chat_title(
        &self,
        request: &UpdateChatTitleRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<UpdateChatTitleResponse, GarconClientError> {
        let phase = CliErrorPhase::TitleUpdate;
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let body = serde_json::to_value(request)
                .map(json::Opaque::from)
                .map_err(|error| {
                    CliError::new(phase, error.to_string(), CliExitCode::ConnectionFailure)
                        .with_cause(error)
                })?;
            let value = self
                .request(
                    phase,
                    Method::PUT,
                    "/api/v1/app/session-name",
                    Some(&body),
                    signal,
                    Some(REQUEST_TIMEOUT),
                )
                .await?;
            parse_update_chat_title_response(&value)
                .filter(|response| {
                    response.chat_id == request.chat_id
                        && response.title == garcon_js::trim(&request.title)
                })
                .ok_or_else(|| {
                    CliError::new(
                        phase,
                        "server returned an invalid title update response",
                        CliExitCode::ConnectionFailure,
                    )
                    .into()
                })
        })
        .await
    }

    pub async fn start_chat(
        &self,
        request: &StartChatCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<StartChatCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/start",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_start_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "chat-start",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn run_chat(
        &self,
        request: &AgentRunCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/run",
            timeout: Some(if request.handoff.is_some() {
                HANDOFF_REQUEST_TIMEOUT
            } else {
                REQUEST_TIMEOUT
            }),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_run_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "agent-run",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn steer_chat(
        &self,
        request: &SteerCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/steer",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_steer_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_run_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "steer",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn stop_chat(
        &self,
        request: &AgentStopCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentStopResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/stop",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the stop command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_stop_response(value)?;
            command_responses::require_command_correlation(
                &response.accepted,
                "agent-stop",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn decide_permission(
        &self,
        request: &PermissionDecisionCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<CommandAcceptedResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/permissions/decision",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the permission decision for chat {}", request.chat_id),
            ambiguous: is_ambiguous_permission_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_command_accepted(value)?;
            command_responses::require_command_correlation(
                &response,
                "permission-decision",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn fork_chat(
        &self,
        request: &ForkChatCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ForkChatResponse, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| {
                submission_error("could not encode the submitted command").with_cause(error)
            })?;
        let result = self
            .request(
                CliErrorPhase::Submission,
                Method::POST,
                "/api/v1/chats/fork",
                Some(&body),
                signal,
                None,
            )
            .await
            .and_then(|value| {
                let response = command_responses::parse_fork_response(&value)?;
                if response.chat.id != request.chat_id
                    || response.chat.lineage.as_ref().is_none_or(|lineage| {
                        lineage.kind != ChatLineageKind::Fork
                            || lineage.source_chat_id != request.source_chat_id
                    })
                {
                    return Err(
                        submission_error("server returned an uncorrelated forked chat").into(),
                    );
                }
                Ok(response)
            });
        match result {
            Err(error) if !signal.is_some_and(CancellationToken::is_cancelled) && is_ambiguous_submission_error(&error) => {
                Err(submission_recovery_error(format!("the fork into chat {} may have reached Garcon; inspect that chat before retrying", request.chat_id))
                    .with_cause(error).into())
            }
            result => result,
        }
    }

    pub async fn fork_run(
        &self,
        request: &ForkRunCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ForkRunCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/fork-run",
            timeout: None,
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_fork_run_response(value)?;
            if response.chat.id != request.chat_id
                || response.chat.lineage.as_ref().is_none_or(|lineage| {
                    lineage.kind != ChatLineageKind::Fork
                        || lineage.source_chat_id != request.source_chat_id
                })
                || response.relationships.lineage.as_option() != response.chat.lineage.as_ref()
            {
                return Err(submission_error(
                    "server returned an uncorrelated fork-run response",
                ));
            }
            command_responses::require_correlation(
                &response.accepted,
                "fork-run",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    async fn submit_correlated<T>(
        &self,
        options: CorrelatedSubmission<'_>,
        request: &impl serde::Serialize,
        signal: Option<&CancellationToken>,
        parse: impl Fn(&Value) -> Result<T, CliError>,
    ) -> Result<T, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| {
                submission_error("could not encode the submitted command").with_cause(error)
            })?;
        let description = &options.description;
        for attempt in 0..SUBMISSION_ATTEMPTS {
            let error = match self
                .request(
                    CliErrorPhase::Submission,
                    Method::POST,
                    options.route,
                    Some(&body),
                    signal,
                    options.timeout,
                )
                .await
                .and_then(|value| parse(&value).map_err(Into::into))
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
            let same_runtime = self.verify_runtime(signal).await.map_err(|cause| {
                submission_recovery_error(format!(
                    "{description} may still be running, but Garcon could not be verified before retry"
                )).with_cause(cause)
            })?;
            if !same_runtime {
                return Err(submission_recovery_error(format!(
                    "{description} may have been accepted, but Garcon restarted after submission; the command was not retried"
                )).into());
            }
        }
        Err(submission_recovery_error("submission recovery exhausted unexpectedly").into())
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
        let id = encode_uri_component(id);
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
        let id = encode_uri_component(id);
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
        let id = encode_uri_component(id);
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

    pub async fn get_ticket_bootstrap(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketBootstrap, GarconClientError> {
        self.ticket_response(
            Method::GET,
            "/bootstrap",
            None,
            parse_ticket_bootstrap,
            signal,
        )
        .await
    }

    pub async fn get_ticket_project_default(
        &self,
        directory: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketProjectDefault, GarconClientError> {
        let body = json::Opaque::from(serde_json::json!({
            "directory": directory, "executorId": self.default_executor_id
        }));
        self.ticket_response(
            Method::POST,
            "/project-default",
            Some(&body),
            parse_ticket_project_default,
            signal,
        )
        .await
    }

    pub async fn list_tickets(
        &self,
        query: &TicketListQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketPage, GarconClientError> {
        let query = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("?{query}"),
            None,
            parse_ticket_page,
            signal,
        )
        .await
    }

    pub async fn read_ticket(
        &self,
        query: &TicketReadQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketDetail, GarconClientError> {
        let params = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("/detail?{params}"),
            None,
            |value| {
                let detail = parse_ticket_detail(value)?;
                if detail.ticket.id != query.ticket_id {
                    return ticket_invalid("Ticket ID disagrees with the request");
                }
                Ok(detail)
            },
            signal,
        )
        .await
    }

    pub async fn get_ticket_history(
        &self,
        query: &TicketHistoryQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketSequencePage<TicketActivity>, GarconClientError> {
        let params = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("/history?{params}"),
            None,
            |value| {
                let page = parse_ticket_history_page(value)?;
                if page
                    .items
                    .iter()
                    .any(|item| item.base.ticket_id != query.ticket_id)
                {
                    return ticket_invalid("History belongs to another ticket");
                }
                Ok(page)
            },
            signal,
        )
        .await
    }

    pub async fn mutate_ticket(
        &self,
        request: &HttpTicketMutationRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketWriteResult, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(ticket_response_error)?;
        self.ticket_response(
            Method::POST,
            "/mutate",
            Some(&body),
            |value| {
                let result = parse_ticket_write_result(value)?;
                if result.version.store_id != request.expected_store_id
                    || body
                        .get("payload")
                        .and_then(|payload| payload.get("ticketId"))
                        .and_then(Value::as_str)
                        .is_some_and(|id| result.ticket.id != id)
                {
                    return ticket_invalid("Mutation result does not match the request");
                }
                Ok(result)
            },
            signal,
        )
        .await
    }

    async fn ticket_response<T>(
        &self,
        method: Method,
        suffix: &str,
        body: Option<&json::Opaque>,
        parse: impl FnOnce(&Value) -> Result<T, TicketValidationError>,
        signal: Option<&CancellationToken>,
    ) -> Result<T, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Tickets,
                method,
                &format!("/api/v1/tickets{suffix}"),
                body,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse(&value).map_err(ticket_response_error)?)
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

fn ticket_response_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::Tickets,
        "server returned an invalid ticket response",
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
