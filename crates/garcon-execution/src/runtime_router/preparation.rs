use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{registry_contracts::ChatRegistryEntry, store::ChatRegistry};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    execution_defaults::normalize_supported_thinking_mode,
    garcon_commands::user_message_provider_content,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::{AgentExecutionAdmission, AgentExecutionSubmission},
    integration::AgentIntegration,
};
use garcon_ledger::{
    contracts::{LedgerRow, LedgerRowData, LedgerUserInputDetail},
    service::TranscriptLedgerService,
    store::TranscriptLedgerStore,
};
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, PreviousModelSelectionInput, ResolvedModelSelection,
    assert_same_api_provider_boundary,
};
use indexmap::IndexSet;
use serde_json::Value;

use crate::{
    execution_planning::to_agent_endpoint_selection,
    file_mentions_port::ResolveFileMentions,
    interactive_read::read_before,
    registered_input::input_attachments,
    session_loss_retry::{SessionLossRetrySignal, retry_after_session_loss},
    session_types::{MissingChatExecutionConfig, PreparedAgentPrompt, RunAgentTurnOptions},
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

pub(super) fn require_chat_for_launch(
    chats: &ChatRegistry,
    chat_id: &str,
    model: Option<&str>,
) -> ExecutionOperationResult<ChatRegistryEntry> {
    let chat = chats
        .get_chat(chat_id)
        .ok_or_else(|| MissingChatExecutionConfig::Session(chat_id.into()))?;
    if chat.project_path.is_empty() {
        return Err(MissingChatExecutionConfig::ProjectPath(chat_id.into()).into());
    }
    if model.unwrap_or(&chat.model).is_empty() {
        return Err(MissingChatExecutionConfig::Model(chat_id.into()).into());
    }
    Ok(chat)
}

pub(super) fn resolve_execution_selection(
    resolver: &ApiProviderEndpointResolver,
    chat_id: &str,
    chat: &ChatRegistryEntry,
    opts: &RunAgentTurnOptions,
) -> ExecutionOperationResult<ResolvedModelSelection> {
    let (previous, selection) = resolve_run_selection(resolver, chat, opts)?;
    if let Some(expected) = &opts.approved_endpoint
        && selection
            .endpoint
            .as_ref()
            .and_then(|endpoint| endpoint.credential.as_ref())
            != Some(expected)
    {
        return Err(DomainError::new(
            ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
            "The approved workflow provider changed before dispatch.",
            409,
            false,
        )
        .into());
    }
    if let Some(guard) = &opts.run_dispatch_fence {
        guard.check_launch(chat_id, chat, opts, &previous, &selection)?;
    }
    Ok(selection)
}

pub(crate) fn resolve_run_selection(
    resolver: &ApiProviderEndpointResolver,
    chat: &ChatRegistryEntry,
    opts: &RunAgentTurnOptions,
) -> ExecutionOperationResult<(ResolvedModelSelection, ResolvedModelSelection)> {
    let input = opts.model_selection(chat);
    let previous = resolver.describe_previous(PreviousModelSelectionInput {
        model: if chat.model.is_empty() {
            input.model
        } else {
            &chat.model
        },
        api_provider_id: chat.api_provider_id.as_deref(),
        model_endpoint_id: chat.model_endpoint_id.as_deref(),
    })?;
    let selection = resolver.resolve_selection(input)?;
    assert_same_api_provider_boundary(&previous, &selection)?;
    Ok((previous, selection))
}

pub(super) async fn validate_endpoint(
    resolver: &ApiProviderEndpointResolver,
    integration: &AgentIntegration,
    selection: &ResolvedModelSelection,
    admission: Option<&dyn AgentExecutionAdmission>,
    deadline: Option<f64>,
) -> ExecutionOperationResult<()> {
    validate_endpoint_with_signal(
        resolver,
        integration,
        selection,
        retry_signal(admission),
        deadline,
    )
    .await
}

pub(super) async fn validate_endpoint_with_signal(
    resolver: &ApiProviderEndpointResolver,
    integration: &AgentIntegration,
    selection: &ResolvedModelSelection,
    signal: Option<SessionLossRetrySignal<'_>>,
    deadline: Option<f64>,
) -> ExecutionOperationResult<()> {
    let Some(endpoint) = to_agent_endpoint_selection(resolver, selection)? else {
        return Ok(());
    };
    let endpoints = integration.endpoints.as_ref().ok_or_else(|| {
        format!(
            "Agent integration {} does not accept API provider endpoints",
            integration.descriptor.id
        )
    })?;
    retry_after_session_loss(
        || {
            endpoints.validate(
                endpoint.clone(),
                Some(read_before(
                    deadline,
                    signal.map(|signal| signal.token.clone()),
                )),
            )
        },
        signal,
    )
    .await
}

pub(super) struct ExecutionConfiguration {
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub settings: AgentSettingsEnvelope,
    pub endpoint: Option<AgentEndpointSelection>,
}

pub(super) fn execution_configuration(
    directory: &AgentDirectory,
    resolver: &ApiProviderEndpointResolver,
    chat: &ChatRegistryEntry,
    selection: &ResolvedModelSelection,
    options: &RunAgentTurnOptions,
) -> ExecutionOperationResult<ExecutionConfiguration> {
    let integration = directory.require(&chat.agent_id, chat.executor_id.as_deref())?;
    let permission = options.permission_mode.unwrap_or(chat.permission_mode);
    let permission_mode = if integration
        .descriptor
        .supported_permission_modes
        .contains(&permission)
    {
        permission
    } else {
        PermissionMode::Default
    };
    if let Some(guard) = &options.run_dispatch_fence {
        guard.check_mode(permission_mode)?;
    }
    let thinking_mode = normalize_supported_thinking_mode(
        &Value::String(
            options
                .thinking_mode
                .unwrap_or(chat.thinking_mode)
                .as_str()
                .into(),
        ),
        &integration.descriptor.supported_thinking_modes,
    );
    let saved = match options
        .agent_settings
        .as_ref()
        .or_else(|| chat.agent_settings_by_id.get(&chat.agent_id))
    {
        Some(settings) => settings.clone(),
        None => integration.settings.defaults()?,
    };
    let settings = integration.settings.parse(saved)?;
    Ok(ExecutionConfiguration {
        permission_mode,
        thinking_mode,
        settings,
        endpoint: to_agent_endpoint_selection(resolver, selection)?,
    })
}

pub(super) struct LaunchTranscript<'a> {
    pub chats: &'a ChatRegistry,
    pub directory: &'a AgentDirectory,
    pub file_mentions: &'a dyn ResolveFileMentions,
    pub service: &'a TranscriptLedgerService,
    pub store: &'a TranscriptLedgerStore,
}

impl LaunchTranscript<'_> {
    pub(crate) async fn prepare_prompt(
        &self,
        chat_id: &str,
        fallback: &str,
        options: &RunAgentTurnOptions,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<PreparedAgentPrompt> {
        let composition = self
            .service
            .take_prepared_input(chat_id, options.client_message_id.as_deref());
        if composition
            .as_ref()
            .is_some_and(|composition| !composition.inserted)
        {
            return Ok(PreparedAgentPrompt::NoDispatch);
        }
        let view = match composition.as_ref() {
            Some(composition) => composition.input.view_id.clone(),
            None => {
                self.store
                    .current_view(chat_id)?
                    .ok_or_else(|| format!("Transcript view is not initialized for {chat_id}"))?
                    .view_id
            }
        };
        let prompt_start_ordinal = composition.as_ref().map(|composition| {
            let earliest = composition
                .committed_rows
                .iter()
                .chain(&composition.prompt)
                .map(|row| row.ordinal)
                .min()
                .unwrap_or(composition.input.ordinal);
            let include_application_notice = composition.prompt.first().is_some_and(|row| {
                row.ordinal == earliest
                    && matches!(&row.data, LedgerRowData::UserInput { detail } if detail.preamble_prefix_receipt.is_some())
            });
            if include_application_notice {
                earliest.saturating_sub(1)
            } else {
                earliest
            }
        });
        let rows = match (options.native_fork.is_some(), composition.as_ref()) {
            (true, Some(composition)) => std::slice::from_ref(&composition.input),
            (_, Some(composition)) => composition.prompt.as_slice(),
            (_, None) => &[],
        };
        let excluded_ordinals: IndexSet<_> = rows.iter().map(|row| row.ordinal).collect();
        let mut attachments = Vec::<AgentAttachment>::new();
        let prompt = if rows.is_empty() {
            attachments = input_attachments(options.images.as_deref());
            fallback.to_owned()
        } else {
            let mut parts = Vec::with_capacity(rows.len());
            for row in rows {
                let detail = input_row(row)?;
                parts.push(user_message_provider_content(&detail.message).into_owned());
                attachments.extend(detail.attachments.iter().cloned());
            }
            parts.join("\n\n")
        };
        let chat = require_chat_for_launch(self.chats, chat_id, None)?;
        let integration = self
            .directory
            .require(&chat.agent_id, chat.executor_id.as_deref())?;
        let submitted = composition
            .as_ref()
            .map(|composition| -> ExecutionOperationResult<_> {
                Ok((&composition.input, input_row(&composition.input)?))
            })
            .transpose()?;
        if let Some(literal) = &integration.literal_execution {
            let submitted_content =
                submitted.map(|(_, detail)| user_message_provider_content(&detail.message));
            let source = literal_source(
                literal,
                options.model.as_deref().unwrap_or(&chat.model),
                submitted_content.as_deref(),
                fallback,
            )?
            .to_owned();
            return Ok(PreparedAgentPrompt::Dispatch {
                outbound_prompt: source.clone(),
                prompt: source,
                attachments,
                excluded_ordinals,
                view_id: view.to_string(),
                prompt_start_ordinal,
                submission: submitted.map(|(row, detail)| {
                    Box::new(AgentExecutionSubmission {
                        client_message_id: detail.client_message_id.clone(),
                        timestamp: row.at.clone(),
                        presentation: detail.message.presentation.clone(),
                        question_reply: None,
                        workflow_input_json: None,
                    })
                }),
            });
        }
        let signal = retry_signal(options.execution_admission.as_deref());
        let prompt = if options.literal_script_reply {
            prompt
        } else {
            retry_after_session_loss(
                || {
                    self.file_mentions.resolve(
                        &prompt,
                        &chat.project_path,
                        chat.executor_id.as_deref(),
                        read_before(deadline, signal.map(|signal| signal.token.clone())),
                    )
                },
                signal,
            )
            .await?
        };
        let prefix = composition
            .as_ref()
            .map_or("", |value| value.provider_prefix.as_str());
        let submission = submitted.and_then(|(row, detail)| {
            let reply = detail.message.metadata.as_ref()?.question_reply.clone()?;
            Some(Box::new(AgentExecutionSubmission {
                client_message_id: detail.client_message_id.clone(),
                timestamp: row.at.clone(),
                presentation: None,
                question_reply: Some(reply),
                workflow_input_json: None,
            }))
        });
        Ok(PreparedAgentPrompt::Dispatch {
            outbound_prompt: format!("{prefix}{prompt}"),
            prompt,
            attachments,
            excluded_ordinals,
            view_id: view.to_string(),
            prompt_start_ordinal,
            submission,
        })
    }
}

fn literal_source<'a>(
    literal: &garcon_interface::services::AgentLiteralExecution,
    model: &str,
    submitted: Option<&'a str>,
    fallback: &'a str,
) -> ExecutionOperationResult<&'a str> {
    if let Some(source) = submitted {
        return Ok(source);
    }
    if literal.runs_commands(model)
        && garcon_contract::garcon_commands::parse_garcon_message(fallback).is_some()
    {
        return Err("Inter-agent messages cannot execute literal commands".into());
    }
    Ok(fallback)
}

fn input_row(row: &LedgerRow) -> ExecutionOperationResult<&LedgerUserInputDetail> {
    match &row.data {
        LedgerRowData::UserInput { detail } => Ok(detail),
        _ => Err("Prepared transcript row is not a user input".into()),
    }
}

pub(super) fn retry_signal(
    admission: Option<&dyn AgentExecutionAdmission>,
) -> Option<SessionLossRetrySignal<'_>> {
    fn abort_reason() -> Box<dyn std::error::Error> {
        Box::new(LockAborted)
    }
    admission.map(|admission| SessionLossRetrySignal {
        token: admission.signal(),
        reason: &abort_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_control_messages_cannot_become_literal_commands() {
        let literal = garcon_interface::services::AgentLiteralExecution {
            selection_label: "Synthetic".into(),
            input_format_by_model: serde_json::json!({}).into(),
            command_models: vec!["command".into()],
        };
        let sender = garcon_contract::chat_id::ChatId::parse_str("1796000000000002").unwrap();
        for from in [Some(&sender), None] {
            let message =
                garcon_contract::garcon_commands::garcon_message_content(from, "Synthetic message");
            assert!(literal_source(&literal, "command", None, &message).is_err());
            assert_eq!(
                literal_source(&literal, "command", Some("submitted"), &message).unwrap(),
                "submitted"
            );
            assert_eq!(
                literal_source(&literal, "notes", None, &message).unwrap(),
                message
            );
        }
    }
}
