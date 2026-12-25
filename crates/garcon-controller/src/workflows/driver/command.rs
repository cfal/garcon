use garcon_contract::{
    agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
    chat_command_contracts::{ChatStartOrigin, CommandRoutingOverrides},
    chat_id::ChatId,
    workflows::{WorkflowAction, WorkflowData, WorkflowOperationKind},
};
use garcon_execution::{
    managed_operation::{
        ManagedAttemptFence, ManagedChatStart, ManagedCheckpoint, ManagedForkSettings,
        ManagedPointFork, ManagedStartKind, ManagedTurnKey,
    },
    start_commands::ChatStartInput,
};
use garcon_interface::execution::{WorkflowInputJson, WorkflowInputJsonError};
use garcon_stores::workflows::records::CheckpointCapture;

use super::ports::ApprovedLaunch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reservation {
    pub(super) chat_id: ChatId,
    pub(super) request_id: String,
    pub(super) turn_id: String,
    pub(super) client_message_id: String,
}

impl Reservation {
    pub(super) fn turn(&self) -> ManagedTurnKey {
        ManagedTurnKey {
            chat_id: self.chat_id.clone(),
            turn_id: self.turn_id.clone(),
        }
    }
}

pub(super) enum ManagedRequest {
    Start(Box<ManagedChatStart>),
    Fork(Box<ManagedPointFork>),
}

pub(super) struct Dispatch<'a> {
    pub(super) signal: Option<&'a str>,
    pub(super) run_name: &'a str,
    pub(super) action: &'a WorkflowAction,
    pub(super) kind: WorkflowOperationKind,
    pub(super) data: &'a WorkflowData,
    pub(super) launch: &'a ApprovedLaunch,
    pub(super) script_permissions: Option<garcon_contract::script_permissions::ScriptPermissions>,
    pub(super) reservation: &'a Reservation,
    pub(super) source: Option<&'a CheckpointCapture>,
    pub(super) fence: &'a ManagedAttemptFence,
    pub(super) script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    pub(super) fork_permissions: garcon_execution::managed_operation::ManagedForkPermissionPolicy,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum CommandError {
    #[error("The declaration has no prompt.")]
    MissingPrompt,
    #[error("The approved provider route is incomplete.")]
    InvalidProviderRoute,
    #[error("The declaration has no script.")]
    MissingScript,
    #[error("The producer declaration has no schema for the subscribed signal.")]
    MissingSignalSchema,
    #[error("The producer signal schema could not be encoded.")]
    SignalSchema(#[from] serde_json::Error),
    #[error(transparent)]
    ShellInput(#[from] WorkflowInputJsonError),
    #[error("The operation kind cannot be dispatched with this source.")]
    InvalidSource,
    #[error("The fork checkpoint names an invalid chat.")]
    InvalidChat,
}

pub(super) fn managed_request(dispatch: &Dispatch<'_>) -> Result<ManagedRequest, CommandError> {
    match (dispatch.kind, dispatch.source) {
        (WorkflowOperationKind::Agent | WorkflowOperationKind::StartAgent, None)
            if dispatch.launch.agent_id != "shell" =>
        {
            fresh_start(
                dispatch,
                agent_command(dispatch.action, dispatch.signal, dispatch.data)?,
                ManagedStartKind::Agent,
            )
        }
        (WorkflowOperationKind::Shell | WorkflowOperationKind::StartAgent, None) => {
            let script = dispatch
                .action
                .script
                .as_ref()
                .ok_or(CommandError::MissingScript)?;
            let input = WorkflowInputJson::parse(
                &dispatch
                    .data
                    .get("data")
                    .map_or_else(|| "{}".to_owned(), canonical_input),
            )?;
            fresh_start(dispatch, script.clone(), ManagedStartKind::Shell(input))
        }
        (WorkflowOperationKind::Fork, Some(source)) => point_fork(
            dispatch,
            source,
            agent_command(dispatch.action, dispatch.signal, dispatch.data)?,
        ),
        _ => Err(CommandError::InvalidSource),
    }
}

fn canonical_input(value: &serde_json::Value) -> String {
    let mut input = value.clone();
    input.sort_all_objects();
    input.to_string()
}

pub(super) fn append_workflow_input(prompt: &mut String, data: &WorkflowData) {
    if let Some(input) = data.get("data") {
        prompt.push_str("\n\nWorkflow input (JSON):\n");
        prompt.push_str(&canonical_input(input));
    }
}

fn agent_command(
    action: &WorkflowAction,
    signal: Option<&str>,
    data: &WorkflowData,
) -> Result<String, CommandError> {
    let mut prompt = data
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| action.prompt.clone())
        .ok_or(CommandError::MissingPrompt)?;
    if let Some(signal) = signal {
        let schema = action
            .signals
            .get(signal)
            .ok_or(CommandError::MissingSignalSchema)?;
        let fields = serde_json::to_string(schema)?;
        prompt.push_str(&format!(r#"

For this turn, use only emit_signal("{signal}", key, data) in a Python <garcon-script> block. Put one emit_signal call per item, at most 64 items, into one block at the end of your response (tags on their own lines, outside Markdown fences, no tool call after it). Text before a tool call may be condensed, losing the block. Give each item a unique string key and a dictionary matching this schema {fields}."#));
    }
    append_workflow_input(&mut prompt, data);
    Ok(prompt)
}

fn launch_fence(dispatch: &Dispatch<'_>) -> Result<ManagedAttemptFence, CommandError> {
    let model = &dispatch.launch.selection.model_selection;
    match (
        &model.api_provider_id,
        &model.model_endpoint_id,
        dispatch.launch.provider_revision,
    ) {
        (None, None, None) => Ok(dispatch.fence.clone()),
        (Some(provider), Some(endpoint), Some(revision)) => Ok(dispatch
            .fence
            .with_approved_endpoint(AgentCredentialReference {
                kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                api_provider_id: provider.clone(),
                endpoint_id: endpoint.clone(),
                revision,
            })),
        _ => Err(CommandError::InvalidProviderRoute),
    }
}

fn routing(launch: &ApprovedLaunch) -> CommandRoutingOverrides {
    let model = &launch.selection.model_selection;
    CommandRoutingOverrides {
        api_provider_id: model.api_provider_id.clone().into(),
        model_endpoint_id: model.model_endpoint_id.clone().into(),
        model_protocol: model.model_protocol.into(),
    }
}

fn fresh_start(
    dispatch: &Dispatch<'_>,
    command: String,
    kind: ManagedStartKind,
) -> Result<ManagedRequest, CommandError> {
    let launch = dispatch.launch;
    let reservation = dispatch.reservation;
    Ok(ManagedRequest::Start(Box::new(ManagedChatStart {
        script_profile: dispatch.script_profile,
        script_permissions: dispatch.script_permissions.clone(),
        turn_id: reservation.turn_id.clone(),
        approved_project_path: launch.project_path.clone(),
        input: ChatStartInput {
            origin: ChatStartOrigin::Scheduled,
            title: Some(format!("{}: {}", dispatch.run_name, dispatch.action.id)),
            client_request_id: reservation.request_id.clone(),
            client_message_id: reservation.client_message_id.clone(),
            chat_id: reservation.chat_id.clone(),
            parent_chat_id: None,
            agent_id: launch.agent_id.clone(),
            project_path: launch.requested_project_path.clone(),
            executor_id: Some(launch.executor_id.clone()),
            model: launch.selection.model_selection.model.clone(),
            routing: routing(launch),
            permission_mode: launch.selection.permission_mode,
            thinking_mode: launch.selection.thinking_mode,
            agent_settings: Some(launch.selection.agent_settings.clone()),
            command,
            images: Some(Vec::new()),
            tags: Vec::new(),
            user_message_presentation: None,
            inter_agent_message: None,
            ordered_preamble_ids: None,
        },
        kind,
        fence: launch_fence(dispatch)?,
    })))
}

fn point_fork(
    dispatch: &Dispatch<'_>,
    source: &CheckpointCapture,
    command: String,
) -> Result<ManagedRequest, CommandError> {
    let chat_id = ChatId::parse_str(&source.chat_id).map_err(|_| CommandError::InvalidChat)?;
    let launch = dispatch.launch;
    let reservation = dispatch.reservation;
    Ok(ManagedRequest::Fork(Box::new(ManagedPointFork {
        permission_policy: dispatch.fork_permissions,
        child_agent_id: launch.agent_id.clone(),
        script_profile: dispatch.script_profile,
        script_permissions: dispatch.script_permissions.clone(),
        checkpoint: ManagedCheckpoint {
            route: source.route.clone(),
            source: ManagedTurnKey {
                chat_id,
                turn_id: source.source_turn_id.clone(),
            },
            transcript_view_id: source.view_id.clone(),
            ordinal: source.ordinal,
            anchor_ordinal: source.anchor_ordinal,
            agent_ownership_epoch: source.agent_ownership_epoch.clone(),
        },
        executor_id: launch.executor_id.clone(),
        project_path: launch.project_path.clone(),
        requested_project_path: launch.requested_project_path.clone(),
        chat_id: reservation.chat_id.clone(),
        client_request_id: reservation.request_id.clone(),
        client_message_id: reservation.client_message_id.clone(),
        turn_id: reservation.turn_id.clone(),
        command,
        settings: ManagedForkSettings {
            permission_mode: Some(launch.selection.permission_mode),
            thinking_mode: Some(launch.selection.thinking_mode),
            agent_settings: Some(launch.selection.agent_settings.clone()),
            model: Some(launch.selection.model_selection.model.clone()),
            routing: routing(launch),
        },
        fence: launch_fence(dispatch)?,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::test_support::agent_program;
    use garcon_contract::workflows::WorkflowFieldType;

    #[test]
    fn a_producer_keeps_its_prompt_signal_schema_and_input() {
        let mut program = agent_program();
        let action = &mut program.actions[0];
        action.signals.insert(
            "finding".into(),
            [
                ("claim".into(), WorkflowFieldType::Text),
                ("verified".into(), WorkflowFieldType::Boolean),
            ]
            .into(),
        );
        let data = WorkflowData::from([("data".into(), serde_json::json!({"topic":"sample"}))]);
        let command = agent_command(action, Some("finding"), &data).unwrap();
        assert_eq!(
            command,
            r#"Draft a synthetic note.

For this turn, use only emit_signal("finding", key, data) in a Python <garcon-script> block. Put one emit_signal call per item, at most 64 items, into one block at the end of your response (tags on their own lines, outside Markdown fences, no tool call after it). Text before a tool call may be condensed, losing the block. Give each item a unique string key and a dictionary matching this schema {"claim":"text","verified":"boolean"}.

Workflow input (JSON):
{"topic":"sample"}"#
        );
        assert_eq!(
            agent_command(action, None, &WorkflowData::new()).unwrap(),
            "Draft a synthetic note."
        );
    }

    #[test]
    fn an_undeclared_signal_cannot_produce_a_command() {
        assert!(matches!(
            agent_command(
                &agent_program().actions[0],
                Some("missing"),
                &WorkflowData::new()
            ),
            Err(CommandError::MissingSignalSchema)
        ));
    }
}
