use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::errors::abort_error;
use garcon_chats::carryover::segments::carry_over_revision;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::{
    domain_error::{DomainError, transcript_unavailable_message},
    errors::executor_disconnect::as_agent_integration_error,
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode,
    native_fork::{AgentNativeForkOutcome, AgentNativeForkRequest},
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, assert_agent_resource_scope},
};
use garcon_js::{Clock, json::Opaque};
use garcon_ledger::contracts::LedgerRowDraft;
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ModelSelectionInput,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    fork_chat::{ForkSessionRequest, ForkSessions},
    fork_native_history_reader::{ForkNativeHistoryInput, read_forked_native_history},
    integration_chat_reference::to_agent_chat_reference,
    session_loss_retry::SessionLossRetrySignal,
    session_types::{
        ForkedAgentSessionOutcome, MissingChatExecutionConfig, NativeForkCleanup,
        RunAgentTurnOptions, StartedAgentSession,
    },
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

use super::preparation::{execution_configuration, validate_endpoint_with_signal};

pub struct ScopedForkSessions {
    pub directory: Rc<AgentDirectory>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub clock: Rc<dyn Clock>,
}

impl ScopedForkSessions {
    pub async fn fork_agent_session(
        &self,
        request: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>> {
        if request
            .point
            .as_ref()
            .is_some_and(|point| !(1..=9_007_199_254_740_991).contains(&point.ordinal))
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                "messageOrdinal must be a positive safe integer",
                400,
                false,
            )
            .into());
        }
        match self.fork_native(request).await {
            Ok(outcome) => Ok(outcome),
            Err(error) => match fork_failure(error.as_ref()) {
                ForkFailure::Unsupported => Ok(None),
                ForkFailure::Domain(error) => Err(error.into()),
                ForkFailure::Other => Err(error),
            },
        }
    }

    async fn fork_native(
        &self,
        request: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>> {
        let source = request.source;
        if source.project_path.is_empty() {
            return Err(MissingChatExecutionConfig::ProjectPath(
                request.source_chat_id.to_string(),
            )
            .into());
        }
        if source.model.is_empty() {
            return Err(
                MissingChatExecutionConfig::Model(request.source_chat_id.to_string()).into(),
            );
        }
        let executor = source.executor_id.as_deref();
        if self
            .directory
            .get(&source.agent_id, executor)
            .is_some_and(|integration| integration.forking.is_none())
        {
            return Ok(None);
        }
        let integration = self.directory.require(&source.agent_id, executor)?;
        let Some(forking) = &integration.forking else {
            return Ok(None);
        };
        let scope = integration.producers.scope()?;
        let selection = self.endpoints.resolve_selection(ModelSelectionInput {
            executor_id: executor,
            agent_id: Some(&source.agent_id),
            model: &source.model,
            api_provider_id: source.api_provider_id.as_deref(),
            model_endpoint_id: source.model_endpoint_id.as_deref(),
        })?;
        let signal = request.signal.token();
        validate_endpoint_with_signal(
            &self.endpoints,
            &integration,
            &selection,
            Some(SessionLossRetrySignal {
                token: signal,
                reason: &abort_error,
            }),
            None,
        )
        .await?;
        assert_agent_resource_scope(&integration.producers.scope()?, &scope)
            .map_err(|error| *error)?;
        let source_reference = to_agent_chat_reference(
            &integration.descriptor.id,
            integration.settings.as_ref(),
            request.source_chat_id,
            source,
            &carry_over_revision(
                &source.carry_over_segments,
                source.carry_over_migration_quarantine.as_ref(),
            ),
        )?;
        let config = execution_configuration(
            &self.directory,
            &self.endpoints,
            source,
            &selection,
            &RunAgentTurnOptions::default(),
        )?;
        let outcome = forking
            .fork(
                AgentNativeForkRequest {
                    expected_project_path: request.expected_project_path.map(str::to_owned),
                    chat_id: request.target_chat_id.to_string(),
                    project_path: source.project_path.clone(),
                    model: selection.model,
                    permission_mode: config.permission_mode,
                    thinking_mode: config.thinking_mode,
                    settings: config.settings,
                    endpoint: config.endpoint,
                    signal: signal.clone(),
                    source: source_reference,
                    prompted: request.prompted,
                    prompted_tip_meta: request.prompted_tip_meta,
                    at_user_input: request
                        .point
                        .as_ref()
                        .is_some_and(|point| point.at_user_input),
                    provider_meta: request.point.map(|point| {
                        point
                            .provider_meta
                            .cloned()
                            .unwrap_or_else(|| Opaque::from_value(json!({})))
                    }),
                },
                Some(AgentInstanceCallOptions {
                    expected_scope: scope.clone(),
                }),
            )
            .await?;
        Ok(Some(match outcome {
            AgentNativeForkOutcome::Unmaterialized => ForkedAgentSessionOutcome::Unmaterialized,
            AgentNativeForkOutcome::OnStart { fork } => {
                ForkedAgentSessionOutcome::OnStart { fork, scope }
            }
            AgentNativeForkOutcome::Materialized { session } => {
                let session = StartedAgentSession {
                    agent_session_id: session.agent_session_id,
                    native_session: session.native_session,
                    native_seed_receipt: session.native_seed_receipt,
                };
                ForkedAgentSessionOutcome::Materialized {
                    cleanup: Box::new(NativeForkCleanup {
                        scope,
                        session: session.clone(),
                    }),
                    session,
                }
            }
        }))
    }

    pub async fn discard_forked_agent_session(
        &self,
        cleanup: &NativeForkCleanup,
    ) -> ExecutionOperationResult<()> {
        let scope = &cleanup.scope;
        let integration = self
            .directory
            .require(&scope.integration_id, Some(&scope.executor_id))?;
        assert_agent_resource_scope(&integration.producers.scope()?, scope)
            .map_err(|error| *error)?;
        if let Some(forking) = &integration.forking {
            forking
                .discard(
                    AgentEstablishedSession {
                        agent_session_id: cleanup.session.agent_session_id.clone(),
                        native_session: cleanup.session.native_session.clone(),
                        native_seed_receipt: cleanup.session.native_seed_receipt.clone(),
                    },
                    CancellationToken::new(),
                    Some(AgentInstanceCallOptions {
                        expected_scope: scope.clone(),
                    }),
                )
                .await?;
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl ForkSessions for ScopedForkSessions {
    async fn fork(
        &self,
        request: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>> {
        self.fork_agent_session(request).await
    }

    async fn discard(&self, cleanup: &NativeForkCleanup) -> ExecutionOperationResult<()> {
        self.discard_forked_agent_session(cleanup).await
    }

    async fn read_history(
        &self,
        input: ForkNativeHistoryInput<'_>,
    ) -> ExecutionOperationResult<Option<Vec<LedgerRowDraft>>> {
        read_forked_native_history(&self.directory, self.clock.as_ref(), input).await
    }
}

enum ForkFailure {
    Unsupported,
    Domain(DomainError),
    Other,
}

fn fork_failure(error: &(dyn Error + 'static)) -> ForkFailure {
    let Some(error) = as_agent_integration_error(error) else {
        return ForkFailure::Other;
    };
    ForkFailure::Domain(match error.code {
        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED => return ForkFailure::Unsupported,
        AgentIntegrationErrorCode::SOURCE_REVISION_CHANGED => DomainError::new(
            ErrorCode::SOURCE_REVISION_CHANGED,
            &error.message,
            409,
            error.retryable,
        ),
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE => {
            match error
                .details
                .as_ref()
                .and_then(|details| details["nativeForkReason"].as_str())
            {
                Some("source-missing") => DomainError::new(
                    ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
                    "The agent's native session for this chat is unavailable right now. Retry, or fork without it.",
                    409,
                    true,
                ),
                Some("not-settled") => DomainError::new(
                    ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
                    "The selected message is not in the agent's native history yet. Try again shortly.",
                    409,
                    true,
                ),
                Some("source-not-found") => DomainError::new(
                    ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
                    "The agent's session file for this chat was not found. Let a turn finish in this chat and fork again, or fork without the native session.",
                    409,
                    true,
                ),
                _ => DomainError::new(
                    ErrorCode::TRANSCRIPT_UNAVAILABLE,
                    transcript_unavailable_message(error.retryable),
                    422,
                    error.retryable,
                ),
            }
        }
        _ => return ForkFailure::Other,
    })
}
