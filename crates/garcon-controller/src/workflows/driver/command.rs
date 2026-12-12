use garcon_contract::{
    chat_command_contracts::{ChatStartOrigin, CommandRoutingOverrides},
    chat_id::ChatId,
    workflows::{WorkflowAction, WorkflowData, WorkflowOperationKind, workflow_data_json},
};
use garcon_execution::{
    managed_operation::{
        ManagedAttemptFence, ManagedChatStart, ManagedCheckpoint, ManagedForkSettings,
        ManagedPointFork, ManagedStartKind, ManagedTurnKey,
    },
    start_commands::ChatStartInput,
};
use garcon_interface::execution_v5::WorkflowInputJson;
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
    pub(super) run_name: &'a str,
    pub(super) action: &'a WorkflowAction,
    pub(super) kind: WorkflowOperationKind,
    pub(super) data: &'a WorkflowData,
    pub(super) launch: &'a ApprovedLaunch,
    pub(super) reservation: &'a Reservation,
    pub(super) source: Option<&'a CheckpointCapture>,
    pub(super) fence: &'a ManagedAttemptFence,
    pub(super) fork_permissions: garcon_execution::managed_operation::ManagedForkPermissionPolicy,
}

pub(super) fn managed_request(dispatch: &Dispatch<'_>) -> Result<ManagedRequest, String> {
    match (dispatch.kind, dispatch.source) {
        (WorkflowOperationKind::Agent | WorkflowOperationKind::StartAgent, None) => {
            let prompt = required(dispatch.action.prompt.as_deref(), "prompt")?;
            Ok(fresh_start(
                dispatch,
                agent_command(prompt, dispatch.data),
                ManagedStartKind::Agent,
            ))
        }
        (WorkflowOperationKind::Shell, None) => {
            let script = required(dispatch.action.script.as_deref(), "script")?;
            let input = WorkflowInputJson::parse(&workflow_data_json(dispatch.data))
                .map_err(|error| error.to_string())?;
            Ok(fresh_start(
                dispatch,
                script.to_owned(),
                ManagedStartKind::Shell(input),
            ))
        }
        (WorkflowOperationKind::Fork, Some(source)) => {
            let prompt = required(dispatch.action.prompt.as_deref(), "prompt")?;
            point_fork(dispatch, source, agent_command(prompt, dispatch.data))
        }
        _ => Err("The operation kind cannot be dispatched with this source.".into()),
    }
}

fn required<'a>(value: Option<&'a str>, field: &str) -> Result<&'a str, String> {
    value.ok_or_else(|| format!("The declaration has no {field}."))
}

fn agent_command(prompt: &str, data: &WorkflowData) -> String {
    if data.is_empty() {
        return prompt.to_owned();
    }
    format!(
        "{prompt}\n\nWorkflow input (JSON):\n{}",
        workflow_data_json(data)
    )
}

fn routing(launch: &ApprovedLaunch) -> CommandRoutingOverrides {
    let model = &launch.selection.model_selection;
    CommandRoutingOverrides {
        api_provider_id: model.api_provider_id.clone().into(),
        model_endpoint_id: model.model_endpoint_id.clone().into(),
        model_protocol: model.model_protocol.into(),
    }
}

fn fresh_start(dispatch: &Dispatch<'_>, command: String, kind: ManagedStartKind) -> ManagedRequest {
    let launch = dispatch.launch;
    let reservation = dispatch.reservation;
    ManagedRequest::Start(Box::new(ManagedChatStart {
        script_permissions: launch.script_permissions.clone(),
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
            ordered_preamble_ids: None,
        },
        kind,
        fence: dispatch.fence.clone(),
    }))
}

fn point_fork(
    dispatch: &Dispatch<'_>,
    source: &CheckpointCapture,
    command: String,
) -> Result<ManagedRequest, String> {
    let chat_id = ChatId::parse_str(&source.chat_id)
        .map_err(|_| "The fork checkpoint names an invalid chat.".to_owned())?;
    let launch = dispatch.launch;
    let reservation = dispatch.reservation;
    Ok(ManagedRequest::Fork(Box::new(ManagedPointFork {
        permission_policy: dispatch.fork_permissions,
        expected_source_agent_id: launch.agent_id.clone(),
        expected_source_model: launch.selection.model_selection.clone(),
        script_permissions: launch.script_permissions.clone(),
        checkpoint: ManagedCheckpoint {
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
        fence: dispatch.fence.clone(),
    })))
}
