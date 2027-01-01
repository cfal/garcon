use std::io::Write;

use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt,
    chat_command_contracts::{
        AgentHandoffRequest, AgentRunCommandRequest, AgentTurnAcknowledgement,
        AgentTurnCommandResponse, ClientChatStartOrigin, CommandRoutingOverrides,
        PermissionFallbackPolicy, StartChatCommandRequest, StartChatCommandResponse,
    },
    chat_id::{ChatId, InvalidChatIdError},
    chat_modes::is_thinking_mode,
    chat_snapshot::ChatSnapshotTranscript,
    chat_tag_mutations::CommandTagMutationOutcome,
    chat_title_contracts::{UpdateChatTitleRequest, UpdateChatTitleResponse},
    executors::effective_executor_id,
    start_selection::ExplicitModes,
    tags::normalize_tags,
    user_message_presentation::UserMessagePresentation,
};
use garcon_js::OptionalNullable;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    client::{GarconClient, GarconClientError},
    commands::{
        catalog_selection::{
            RequestedModelSelection, RequestedStartSelection, ResolvedModelSelection,
            resolve_handoff_selection, resolve_model_selection, resolve_start_selection,
            validate_explicit_modes,
        },
        receipt_poller::{ReceiptPollerDependencies, poll_accepted_turn},
    },
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::{CliOutput, terminal_receipt::write_terminal_result},
};

const START_CHAT_ID_ATTEMPTS: usize = 3;

#[derive(Debug, Default)]
pub struct ConsultationOptions {
    pub title: Option<String>,
    pub additional_tags: Vec<String>,
    pub user_message_presentation: Option<UserMessagePresentation>,
}

#[derive(Debug)]
pub struct StartInvocation {
    pub selection: RequestedStartSelection,
    pub cwd: String,
    pub executor_id: Option<String>,
    pub parent_chat_id: Option<ChatId>,
    pub ordered_preamble_ids: Option<Vec<String>>,
    pub options: ConsultationOptions,
}

#[derive(Debug)]
pub struct ResumeInvocation {
    pub chat_id: ChatId,
    pub agent_id: Option<String>,
    pub model_selection: Option<RequestedModelSelection>,
    pub modes: ExplicitModes,
    pub options: ConsultationOptions,
}

pub enum ConsultationInvocation<'a> {
    Start(&'a StartInvocation),
    Resume(&'a ResumeInvocation),
}

pub struct ConsultationDependencies<'a> {
    pub create_id: &'a dyn Fn() -> String,
    pub create_chat_id: &'a dyn Fn(&GarconClient) -> Result<ChatId, InvalidChatIdError>,
    pub poller: &'a dyn ReceiptPollerDependencies,
}

impl Default for ConsultationDependencies<'_> {
    fn default() -> Self {
        Self {
            create_id: &|| Uuid::new_v4().to_string(),
            create_chat_id: &GarconClient::create_chat_id,
            poller: &crate::commands::receipt_poller::SystemReceiptPollerDependencies,
        }
    }
}

pub enum ConsultationTitleUpdate {
    NotRequested,
    Succeeded(UpdateChatTitleResponse),
    Failed(GarconClientError),
}

pub struct ConsultationResult {
    pub accepted: AgentTurnCommandResponse,
    pub title_update: ConsultationTitleUpdate,
    pub turn_receipt: AgentTurnReceipt,
}

pub struct StartConsultationAsyncResult {
    pub accepted: StartChatCommandResponse,
    pub title_update: ConsultationTitleUpdate,
}

fn routing(selection: &ResolvedModelSelection) -> CommandRoutingOverrides {
    CommandRoutingOverrides {
        api_provider_id: selection.api_provider_id.clone().into(),
        model_endpoint_id: selection.model_endpoint_id.clone().into(),
        model_protocol: selection.model_protocol.into(),
    }
}

fn start_tags(tags: &[String]) -> Vec<String> {
    normalize_tags(
        &std::iter::once(json!("cli"))
            .chain(tags.iter().map(|tag| json!(tag)))
            .collect::<Vec<_>>(),
    )
}

fn resume_tags(tags: &[String]) -> Option<Vec<String>> {
    let mut tags = normalize_tags(&tags.iter().map(|tag| json!(tag)).collect::<Vec<_>>());
    tags.retain(|tag| tag != "cli");
    (!tags.is_empty()).then_some(tags)
}

async fn submit_start(
    invocation: &StartInvocation,
    prompt: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ConsultationDependencies<'_>,
) -> Result<StartChatCommandResponse, GarconClientError> {
    let executor_id = invocation
        .executor_id
        .as_deref()
        .unwrap_or(client.default_executor_id());
    let (catalog, settings) = tokio::try_join!(
        client.get_model_catalog(
            Some(&invocation.selection.agent_id),
            signal,
            Some(executor_id)
        ),
        client.get_settings(signal),
    )?;
    let selection = resolve_start_selection(&catalog, &settings, &invocation.selection)?;
    let mut last_collision = None;
    for _ in 0..START_CHAT_ID_ATTEMPTS {
        let request = StartChatCommandRequest {
            origin: ClientChatStartOrigin::Cli,
            client_request_id: (dependencies.create_id)(),
            client_message_id: (dependencies.create_id)(),
            chat_id: (dependencies.create_chat_id)(client)
                .map_err(|error| submission_error(error.to_string()).with_cause(error))?,
            parent_chat_id: invocation.parent_chat_id.clone(),
            agent_id: invocation.selection.agent_id.clone(),
            project_path: invocation.cwd.clone(),
            executor_id: OptionalNullable::some(executor_id.into()),
            model: selection.model_selection.model.clone(),
            routing: routing(&selection.model_selection),
            permission_mode: selection.permission_mode,
            thinking_mode: selection.thinking_mode,
            agent_settings: selection.agent_settings.clone(),
            command: prompt.into(),
            images: None,
            tags: start_tags(&invocation.options.additional_tags),
            user_message_presentation: invocation.options.user_message_presentation.clone(),
            ordered_preamble_ids: invocation.ordered_preamble_ids.clone(),
        };
        match client.start_chat(&request, signal).await {
            Err(GarconClientError::Http(error))
                if error.error_code.as_deref() == Some("CHAT_ID_COLLISION") =>
            {
                last_collision = Some(error);
            }
            Err(GarconClientError::Http(error))
                if matches!(
                    error.error_code.as_deref(),
                    Some("PREAMBLE_NOT_FOUND" | "PREAMBLE_SELECTION_COMPOSITION_INVALID")
                ) =>
            {
                return Err(crate::errors::argument_error(format!(
                    "{}. Nothing was started. See: garcon-cli list prompts, garcon-cli list scripts",
                    error
                        .response_error
                        .as_deref()
                        .unwrap_or("Unknown prompt or script")
                        .trim_end_matches('.')
                ))
                .into());
            }
            result => return result,
        }
    }
    let error = submission_error(format!(
        "could not allocate a unique chat ID after {START_CHAT_ID_ATTEMPTS} attempts"
    ));
    Err(match last_collision {
        Some(cause) => error.with_cause(cause),
        None => error,
    }
    .into())
}

async fn submit_resume(
    invocation: &ResumeInvocation,
    prompt: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ConsultationDependencies<'_>,
) -> Result<AgentTurnCommandResponse, GarconClientError> {
    let snapshot = client
        .get_chat_snapshot(invocation.chat_id.as_str(), 1, signal)
        .await?;
    let ChatSnapshotTranscript::Available(transcript) = snapshot.transcript else {
        return Err(CliError::new(
            CliErrorPhase::ResumeAdmission,
            format!("chat {} transcript is unavailable", invocation.chat_id),
            CliExitCode::ConnectionFailure,
        )
        .into());
    };
    let chat = snapshot.chat;
    let executor_id = effective_executor_id(chat.executor_id.as_deref());
    let mut request = AgentRunCommandRequest {
        client_request_id: (dependencies.create_id)(),
        client_message_id: (dependencies.create_id)(),
        chat_id: invocation.chat_id.clone(),
        transcript_view_id: transcript.transcript_view_id,
        excluded_resend_ordinals: None,
        command: prompt.into(),
        images: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        model: None,
        routing: CommandRoutingOverrides {
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            model_protocol: OptionalNullable::ABSENT,
        },
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        tags_to_add: resume_tags(&invocation.options.additional_tags),
        permission_fallback_policy: Some(PermissionFallbackPolicy::RequireExplicitBypass),
        handoff: None,
        user_message_presentation: invocation.options.user_message_presentation.clone(),
        question_reply: None,
        add_preamble_ids: None,
    };
    if let Some(target_agent) = invocation
        .agent_id
        .as_deref()
        .filter(|agent| *agent != chat.agent_id)
    {
        let (catalog, settings) = tokio::try_join!(
            client.get_model_catalog(Some(target_agent), signal, Some(&executor_id)),
            client.get_settings(signal),
        )?;
        let selection = invocation.model_selection.as_ref();
        let mut target = resolve_handoff_selection(
            &catalog,
            &settings,
            target_agent,
            selection.map(|value| value.model.as_str()),
            selection.map_or(OptionalNullable::ABSENT, |value| value.provider_id.clone()),
            selection.and_then(|value| value.endpoint_id.clone()),
            &invocation.modes,
        )?;
        target.executor_id = Some(executor_id);
        request.handoff = Some(AgentHandoffRequest {
            target,
            expected_agent_ownership_epoch: chat.agent_ownership_epoch,
        });
    } else {
        request.expected_agent_id = invocation.agent_id.clone();
        if invocation.model_selection.is_some()
            || invocation.modes.permission_mode.is_some()
            || invocation.modes.thinking_mode.is_some()
        {
            let catalog = client
                .get_model_catalog(Some(&chat.agent_id), signal, Some(&executor_id))
                .await?;
            request.expected_agent_ownership_epoch = Some(chat.agent_ownership_epoch);
            validate_explicit_modes(&catalog, &chat.agent_id, &invocation.modes)?;
            if let Some(selection) = &invocation.model_selection {
                let selection = resolve_model_selection(&catalog, &chat.agent_id, selection)?;
                request.routing = routing(&selection);
                request.model = Some(selection.model);
            }
            request.permission_mode = invocation.modes.permission_mode;
            request.thinking_mode = invocation
                .modes
                .thinking_mode
                .as_ref()
                .and_then(|mode| is_thinking_mode(&json!(mode)));
        }
    }
    client.run_chat(&request, signal).await
}

async fn settle_requested_title(
    title: Option<&str>,
    chat_id: &ChatId,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
) -> ConsultationTitleUpdate {
    let Some(title) = title else {
        return ConsultationTitleUpdate::NotRequested;
    };
    match client
        .update_chat_title(
            &UpdateChatTitleRequest {
                chat_id: chat_id.to_string(),
                title: title.into(),
            },
            signal,
        )
        .await
    {
        Ok(response) => ConsultationTitleUpdate::Succeeded(response),
        Err(error) => ConsultationTitleUpdate::Failed(error),
    }
}

pub async fn start_consultation_async(
    invocation: &StartInvocation,
    prompt: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ConsultationDependencies<'_>,
) -> Result<StartConsultationAsyncResult, GarconClientError> {
    let accepted = submit_start(invocation, prompt, client, signal, dependencies).await?;
    let title_update = settle_requested_title(
        invocation.options.title.as_deref(),
        &accepted.accepted.chat_id,
        client,
        signal,
    )
    .await;
    Ok(StartConsultationAsyncResult {
        accepted,
        title_update,
    })
}

pub async fn settle_consultation(
    invocation: ConsultationInvocation<'_>,
    prompt: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ConsultationDependencies<'_>,
    on_accepted: impl FnOnce(&AgentTurnAcknowledgement) -> Result<(), GarconClientError>,
) -> Result<ConsultationResult, GarconClientError> {
    let (accepted, title) = match invocation {
        ConsultationInvocation::Start(invocation) => {
            let response = submit_start(invocation, prompt, client, signal, dependencies).await?;
            (
                AgentTurnCommandResponse {
                    accepted: response.accepted,
                    relationships: response.relationships,
                    chat: response.chat.into(),
                },
                invocation.options.title.as_deref(),
            )
        }
        ConsultationInvocation::Resume(invocation) => (
            submit_resume(invocation, prompt, client, signal, dependencies).await?,
            invocation.options.title.as_deref(),
        ),
    };
    on_accepted(&accepted.accepted)?;
    let title_update =
        settle_requested_title(title, &accepted.accepted.chat_id, client, signal).await;
    let turn_receipt =
        poll_accepted_turn(client, &accepted.accepted, signal, dependencies.poller).await?;
    Ok(ConsultationResult {
        accepted,
        title_update,
        turn_receipt,
    })
}

pub async fn run_consultation(
    invocation: ConsultationInvocation<'_>,
    prompt: &str,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    dependencies: &ConsultationDependencies<'_>,
) -> Result<(), GarconClientError> {
    let result = settle_consultation(
        invocation,
        prompt,
        client,
        signal,
        dependencies,
        |accepted| {
            output
                .accepted(accepted.chat_id.as_str(), &accepted.turn_id)
                .map_err(output_error)?;
            report_tag_mutation_outcome(accepted.tag_mutation.as_ref(), output)
                .map_err(output_error)?;
            Ok(())
        },
    )
    .await?;
    write_terminal_result(&result.turn_receipt, output)?;
    title_update_result(result.title_update)
}

pub fn report_tag_mutation_outcome(
    outcome: Option<&CommandTagMutationOutcome>,
    output: &mut CliOutput<impl Write, impl Write>,
) -> std::io::Result<()> {
    match outcome {
        None | Some(CommandTagMutationOutcome::Applied { .. }) => Ok(()),
        Some(CommandTagMutationOutcome::NotApplied { .. }) => output.diagnostic(
            "The run was accepted, but its requested tags were not saved. Add the tags separately; do not resubmit the run.",
        ),
        Some(CommandTagMutationOutcome::Unknown { .. }) => output.diagnostic(
            "The run was accepted, but its requested tags could not be confirmed. Check the chat's saved tags before adding them separately; do not resubmit the run.",
        ),
    }
}

pub fn title_update_result(result: ConsultationTitleUpdate) -> Result<(), GarconClientError> {
    match result {
        ConsultationTitleUpdate::Failed(error) => Err(error),
        _ => Ok(()),
    }
}

fn submission_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn output_error(error: std::io::Error) -> CliError {
    submission_error(error.to_string()).with_cause(error)
}
