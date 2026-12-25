use std::{error::Error, fmt, rc::Rc, time::Duration};

use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::{
    chat_command_contracts::{AgentRunCommandRequest, CommandRoutingOverrides},
    chat_id::ChatId,
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    executors::effective_executor_id,
    garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
    workflows::WorkflowBrowserActor,
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::integration::AgentIntegration;
use garcon_js::OptionalNullable;
use garcon_ledger::contracts::transcript_view_id;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::workflows::limits::MAX_ID_BYTES;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::command_ledger_key,
    managed_operation::{
        ManagedDispatchError, ManagedStopOutcome, ManagedTurnKey,
        dispatch::classify_dispatch_failure,
    },
    session_commands::SessionCommands,
    turn_identity::TurnIdentity,
    types::ExecutionOperationResult,
};

mod observed;
#[cfg(test)]
mod tests;
pub use observed::{WorkflowObservedResume, WorkflowResumeOptions};

pub fn require_workflow_conversation(
    directory: &AgentDirectory,
    agent_id: &str,
    executor_id: Option<&str>,
    model: &str,
) -> ExecutionOperationResult<()> {
    let integration = directory.require(agent_id, executor_id)?;
    assert_workflow_conversation(&integration, model)
}

pub(crate) fn assert_workflow_conversation(
    integration: &AgentIntegration,
    model: &str,
) -> ExecutionOperationResult<()> {
    if model.is_empty()
        || integration
            .literal_execution
            .as_ref()
            .is_some_and(|literal| literal.runs_commands(model))
    {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "This workflow operation requires an existing conversational chat, not a literal command mode.",
            422,
            false,
        ).into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowControlIdentity {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    #[serde(flatten)]
    pub actor: WorkflowControlActor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowControlActor {
    ApprovedBy(String),
    StartingChatId(ChatId),
}

impl WorkflowControlActor {
    pub fn for_run(starting_chat: Option<&ChatId>, approved_by: &str) -> Self {
        match starting_chat {
            Some(id) => Self::StartingChatId(id.clone()),
            None => Self::ApprovedBy(approved_by.to_owned()),
        }
    }
}

impl WorkflowControlIdentity {
    pub(crate) fn validate(&self) -> ExecutionOperationResult<()> {
        let valid_id = |id: &str| {
            !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control)
        };
        let valid_actor = match &self.actor {
            WorkflowControlActor::StartingChatId(_) => true,
            WorkflowControlActor::ApprovedBy(actor) => {
                valid_id(actor)
                    && match WorkflowBrowserActor::parse(actor) {
                        Some(WorkflowBrowserActor::Local) => true,
                        Some(WorkflowBrowserActor::Account(owner)) => !owner.trim().is_empty(),
                        None => false,
                    }
            }
        };
        if !valid_id(&self.run_id)
            || !valid_id(&self.operation_id)
            || self.attempt == 0
            || !valid_actor
        {
            return Err(DomainError::new_validation("Invalid workflow control identity").into());
        }
        Ok(())
    }

    fn request_id(&self) -> ExecutionOperationResult<String> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        Ok(format!("workflow-resume-{:x}", Sha256::digest(bytes)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowControlTarget {
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub agent_ownership_epoch: String,
    pub executor_id: String,
    pub executor_instance_id: String,
}

pub struct WorkflowControlFence {
    pub deadline: f64,
    pub signal: CancellationToken,
    pub is_current: Rc<dyn Fn() -> bool>,
}

impl WorkflowControlFence {
    pub(crate) fn check(&self, now: f64) -> ExecutionOperationResult<()> {
        if !self.deadline.is_finite()
            || !now.is_finite()
            || now >= self.deadline
            || self.signal.is_cancelled()
            || !(self.is_current)()
        {
            return Err(stale_control().into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct WorkflowTurnReservation {
    pub turn_id: String,
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
}

#[derive(Clone)]
pub struct WorkflowControlCheck {
    pub(crate) reserved_turn: Option<WorkflowTurnReservation>,
    check: Rc<dyn Fn() -> ExecutionOperationResult<()>>,
}

impl fmt::Debug for WorkflowControlCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorkflowControlCheck")
    }
}

impl PartialEq for WorkflowControlCheck {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.check, &other.check)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct WorkflowControlRefused(#[source] Box<dyn Error>);

impl WorkflowControlCheck {
    pub(crate) fn new(check: impl Fn() -> ExecutionOperationResult<()> + 'static) -> Self {
        Self {
            reserved_turn: None,
            check: Rc::new(check),
        }
    }

    pub(crate) fn bind_run(self, options: &mut crate::session_types::RunAgentTurnOptions) {
        options.managed_script_origin = true;
        options.script_profile = self
            .reserved_turn
            .as_ref()
            .map(|turn| turn.script_profile)
            .unwrap_or_default();
        options.workflow_control_guard = Some(self);
    }

    pub(crate) fn check(&self) -> ExecutionOperationResult<()> {
        (self.check)().map_err(|error| Box::new(WorkflowControlRefused(error)) as Box<dyn Error>)
    }

    pub(crate) fn is_current(&self) -> bool {
        (self.check)().is_ok()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStopReceipt {
    pub workflow: WorkflowControlIdentity,
    pub chat_id: ChatId,
    pub turn_id: String,
    pub outcome: ManagedStopOutcome,
}

pub struct WorkflowChatControls {
    commands: Rc<SessionCommands>,
    coordinator: Rc<ChatExecutionCoordinator>,
    executors: Rc<ExecutorManager>,
    ownership: Rc<AgentOwnershipJournal>,
}

impl WorkflowChatControls {
    pub fn new(
        commands: Rc<SessionCommands>,
        coordinator: Rc<ChatExecutionCoordinator>,
        executors: Rc<ExecutorManager>,
        ownership: Rc<AgentOwnershipJournal>,
    ) -> Rc<Self> {
        Rc::new(Self {
            commands,
            coordinator,
            executors,
            ownership,
        })
    }

    pub async fn capture_target(
        &self,
        chat_id: ChatId,
        fence: &WorkflowControlFence,
    ) -> ExecutionOperationResult<WorkflowControlTarget> {
        let now = (self.commands.support.now)();
        fence.check(now)?;
        self.commands.support.require_chat(&chat_id)?;
        let store = &self.commands.transcripts;
        let key = store.capture_chat_key(&chat_id)?;
        let wait = Duration::from_secs_f64(((fence.deadline - now) / 1000.0).min(10.0));
        let _pin = tokio::select! {
            biased;
            _ = fence.signal.cancelled() => return Err(stale_control().into()),
            result = tokio::time::timeout(wait, store.probe_existing_pinned(&key)) => {
                result.map_err(|_| stale_control())??
            }
        };
        fence.check((self.commands.support.now)())?;
        let chat = self
            .commands
            .support
            .chats
            .get_chat(&chat_id)
            .ok_or_else(chat_missing)?;
        let view = store
            .existing_current_view(&chat_id)?
            .ok_or_else(stale_view)?;
        let executor_id = effective_executor_id(chat.executor_id.as_deref());
        let executor_instance_id = self.executors.ready_instance_id(&executor_id)?;
        Ok(WorkflowControlTarget {
            chat_id,
            transcript_view_id: view.view_id.to_string(),
            agent_ownership_epoch: chat.agent_ownership_epoch,
            executor_id,
            executor_instance_id,
        })
    }

    pub fn capture_stop_turn(&self, target: &WorkflowControlTarget) -> Option<String> {
        self.coordinator.workflow_stop_turn(&target.chat_id)
    }

    pub async fn capture_conversational_target(
        &self,
        chat_id: ChatId,
        fence: &WorkflowControlFence,
    ) -> ExecutionOperationResult<WorkflowControlTarget> {
        let target = self.capture_target(chat_id, fence).await?;
        self.check_target(&target, TargetUse::Conversation)?;
        Ok(target)
    }

    pub async fn stop(
        self: &Rc<Self>,
        workflow: WorkflowControlIdentity,
        target: WorkflowControlTarget,
        turn_id: String,
        fence: WorkflowControlFence,
    ) -> Result<WorkflowStopReceipt, ManagedDispatchError> {
        workflow.validate().map_err(ManagedDispatchError::Refused)?;
        if turn_id.is_empty() || turn_id.len() > 128 {
            return Err(ManagedDispatchError::Refused(
                DomainError::new_validation("An exact workflow stop turn is required").into(),
            ));
        }
        let chat_id = target.chat_id.clone();
        let guard = self.guard(target, fence, TargetUse::Stop);
        let coordinator = self.coordinator.clone();
        let turn = TurnIdentity {
            turn_id: Some(turn_id.clone()),
            client_request_id: None,
        };
        let stop_chat = chat_id.clone();
        let outcome = self
            .commands
            .support
            .with_chat_mutation_locks(std::slice::from_ref(&chat_id), move |_| async move {
                coordinator
                    .stop_workflow_turn(&stop_chat, &turn, &guard)
                    .await
            })
            .await;
        match outcome {
            Ok(outcome) => Ok(WorkflowStopReceipt {
                workflow,
                chat_id,
                turn_id,
                outcome,
            }),
            Err(error) if error.is::<WorkflowControlRefused>() => {
                Err(ManagedDispatchError::Refused(error))
            }
            Err(error) => Err(ManagedDispatchError::Uncertain(error)),
        }
    }

    fn guard(
        self: &Rc<Self>,
        target: WorkflowControlTarget,
        fence: WorkflowControlFence,
        usage: TargetUse,
    ) -> WorkflowControlCheck {
        let controls = self.clone();
        WorkflowControlCheck::new(move || {
            fence.check((controls.commands.support.now)())?;
            controls.check_target(&target, usage)
        })
    }

    fn check_target(
        &self,
        target: &WorkflowControlTarget,
        usage: TargetUse,
    ) -> ExecutionOperationResult<()> {
        if self.ownership.has_pending(&target.chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let chat = self
            .commands
            .support
            .chats
            .get_chat(&target.chat_id)
            .ok_or_else(chat_missing)?;
        if target.agent_ownership_epoch != chat.agent_ownership_epoch
            || target.executor_id != effective_executor_id(chat.executor_id.as_deref())
        {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Workflow chat ownership or executor changed",
                409,
                false,
            )
            .into());
        }
        if !matches!(usage, TargetUse::Stop) {
            if matches!(usage, TargetUse::Conversation)
                && matches!(
                    chat.permission_mode,
                    PermissionMode::ManualBypass | PermissionMode::BypassPermissions
                )
            {
                return Err(DomainError::new(
                    ErrorCode::EXPLICIT_BYPASS_REQUIRED,
                    "A workflow conversational operation cannot use saved bypass permissions",
                    422,
                    false,
                )
                .into());
            }
            require_workflow_conversation(
                &self.commands.directory,
                &chat.agent_id,
                chat.executor_id.as_deref(),
                &chat.model,
            )?;
        }
        let current = self
            .commands
            .transcripts
            .existing_current_view(&target.chat_id)?;
        if current.is_none_or(|view| view.view_id.as_str() != target.transcript_view_id) {
            return Err(stale_view().into());
        }
        if self.executors.ready_instance_id(&target.executor_id)? != target.executor_instance_id {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Workflow executor instance changed",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum TargetUse {
    ApprovedConversation,
    Conversation,
    Stop,
}

fn resume_input(
    target: &WorkflowControlTarget,
    command: String,
    request_id: String,
) -> AgentRunCommandRequest {
    AgentRunCommandRequest {
        chat_id: target.chat_id.clone(),
        client_message_id: request_id.clone(),
        client_request_id: request_id,
        transcript_view_id: target.transcript_view_id.clone(),
        command,
        images: None,
        excluded_resend_ordinals: None,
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
        expected_agent_ownership_epoch: Some(target.agent_ownership_epoch.clone()),
        tags_to_add: None,
        permission_fallback_policy: None,
        handoff: None,
        user_message_presentation: None,
        inter_agent_message: None,
        question_reply: None,
    }
}

fn chat_missing() -> DomainError {
    DomainError::new(ErrorCode::SESSION_NOT_FOUND, "Chat not found", 404, false)
}

fn stale_view() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "Workflow chat view changed or is not initialized",
        409,
        false,
    )
}

fn stale_control() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_CONFLICT,
        "Workflow control admission is no longer current",
        409,
        false,
    )
}
