use std::{cell::Cell, rc::Rc};

use garcon_contract::{
    agent_execution::AgentCredentialReference,
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::CommandRoutingOverrides,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    command_output::{CommandCapture, CommandOutcomeKind},
    error_codes::ErrorCode,
    executors::ExecutorId,
    script_permissions::ScriptPermissions,
    start_selection::ResolvedModelSelection,
};
use garcon_interface::{execution::WorkflowInputJson, integration::AgentIntegration};
use serde::{Deserialize, Serialize};

use crate::{
    command_support::validation, command_validation_error::CommandValidationError,
    start_commands::ChatStartInput,
};

pub mod dispatch;
pub mod observer;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedTurnKey {
    pub chat_id: ChatId,
    pub turn_id: String,
}

pub(crate) fn checkpoint_route(
    chat: &garcon_chats::registry_contracts::ChatRegistryEntry,
) -> garcon_stores::workflows::records::CheckpointRoute {
    garcon_stores::workflows::records::CheckpointRoute {
        agent_id: chat.agent_id.clone(),
        selection: ResolvedModelSelection {
            model: chat.model.clone(),
            api_provider_id: chat.api_provider_id.as_deref().map(str::to_owned),
            model_endpoint_id: chat.model_endpoint_id.as_deref().map(str::to_owned),
            model_protocol: chat.model_protocol,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCheckpoint {
    pub route: Box<garcon_stores::workflows::records::CheckpointRoute>,
    pub source: ManagedTurnKey,
    pub transcript_view_id: String,
    pub ordinal: u64,
    pub anchor_ordinal: u64,
    pub agent_ownership_epoch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCommandOutcome {
    pub outcome: CommandOutcomeKind,
    pub exit_code: Option<u64>,
    pub signal: Option<String>,
    pub capture: CommandCapture,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedUnknownReason {
    TranscriptAbandoned,
    ViewReplaced,
    PublicationGap,
    CommandOutcomeUnknown,
    SignalLimitExceeded,
    SignalSourceLimitExceeded,
    ResultTooLarge,
    CoreTerminal,
    DispatchUncertain,
    LateAttach,
    ObserverClosed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedTurnEvidence {
    AgentText {
        text: String,
    },
    AgentSucceeded {
        text: String,
        checkpoint: ManagedCheckpoint,
    },
    CommandSettled {
        outcome: ManagedCommandOutcome,
    },
    Failed {
        code: String,
        message: Option<String>,
    },
    Interrupted,
    MissingResponse,
    Unknown {
        reason: ManagedUnknownReason,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSignalScript {
    pub turn: ManagedTurnKey,
    pub invocation_id: String,
    pub transcript_view_id: String,
    pub request_ordinal: u64,
    pub agent_ownership_epoch: String,
    pub executor_id: ExecutorId,
    #[serde(skip)]
    pub source: Result<String, garcon_contract::script_frame::ScriptFrameError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedSignalIntake {
    None,
    EmitOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedTurnEvent {
    SignalScript { occurrence: ManagedSignalScript },
    Uncertain { reason: ManagedUnknownReason },
    Settled { evidence: ManagedTurnEvidence },
}

#[derive(Clone, Default)]
pub struct ManagedAttemptFence {
    authority: Option<Rc<dyn Fn() -> bool>>,
    approved_endpoint: Option<AgentCredentialReference>,
    closed: Rc<Cell<bool>>,
    child: Rc<std::cell::OnceCell<garcon_chats::store::WorkflowChildReservation>>,
}

#[derive(Debug, thiserror::Error)]
#[error("The managed attempt was stopped before dispatch")]
pub struct ManagedAttemptFenced;

impl std::fmt::Debug for ManagedAttemptFence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedAttemptFence")
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl ManagedAttemptFence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn approved_endpoint(&self) -> Option<&AgentCredentialReference> {
        self.approved_endpoint.as_ref()
    }

    pub fn with_approved_endpoint(&self, approved_endpoint: AgentCredentialReference) -> Self {
        Self {
            approved_endpoint: Some(approved_endpoint),
            ..self.clone()
        }
    }

    pub fn with_authority(mut self, check: impl Fn() -> bool + 'static) -> Self {
        self.authority = Some(Rc::new(check));
        self
    }

    pub fn close(&self) {
        self.closed.set(true);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get() || self.authority.as_ref().is_some_and(|check| !check())
    }

    pub fn bind_child(
        &self,
        child: garcon_chats::store::WorkflowChildReservation,
    ) -> Result<(), ManagedAttemptFenced> {
        self.check()?;
        self.child.set(child).map_err(|_| ManagedAttemptFenced)
    }

    #[cfg(feature = "test-support")]
    pub fn reserved_child(&self) -> Option<&garcon_chats::store::WorkflowChildReservation> {
        self.child()
    }

    pub(crate) fn child(&self) -> Option<&garcon_chats::store::WorkflowChildReservation> {
        self.child.get()
    }

    pub(crate) fn check(&self) -> Result<(), ManagedAttemptFenced> {
        if self.is_closed() {
            Err(ManagedAttemptFenced)
        } else {
            Ok(())
        }
    }
}

pub struct ManagedChatStart {
    pub turn_id: String,
    pub input: ChatStartInput,
    pub approved_project_path: String,
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    pub script_permissions: Option<ScriptPermissions>,
    pub kind: ManagedStartKind,
    pub fence: ManagedAttemptFence,
}

pub enum ManagedStartKind {
    Agent,
    Shell(WorkflowInputJson),
}

impl ManagedStartKind {
    pub(crate) fn validate_model(
        &self,
        integration: &AgentIntegration,
        model: &str,
    ) -> Result<(), CommandValidationError> {
        let runs_commands = integration
            .literal_execution
            .as_ref()
            .is_some_and(|literal| literal.runs_commands(model));
        let message = match (self, runs_commands) {
            (Self::Agent, true) => {
                "A workflow agent or fork cannot use a literal command mode. Declare a Shell action instead."
            }
            (Self::Shell(_), false) => "A workflow Shell action requires a literal command mode.",
            _ => return Ok(()),
        };
        Err(validation(ErrorCode::VALIDATION_FAILED, message, 422))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedForkSettings {
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings: Option<AgentSettingsEnvelope>,
    pub model: Option<String>,
    pub routing: CommandRoutingOverrides,
}

#[derive(Debug, Clone)]
pub struct ManagedPointFork {
    pub checkpoint: ManagedCheckpoint,
    pub child_agent_id: String,
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    pub script_permissions: Option<ScriptPermissions>,
    pub permission_policy: ManagedForkPermissionPolicy,
    pub executor_id: ExecutorId,
    pub project_path: String,
    pub requested_project_path: String,
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub client_message_id: String,
    pub turn_id: String,
    pub command: String,
    pub settings: ManagedForkSettings,
    pub fence: ManagedAttemptFence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedForkPermissionPolicy {
    SourceCeiling,
    ApprovedDestination,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedDispatch {
    pub turn: ManagedTurnKey,
    pub accepted_at: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ManagedDispatchError {
    #[error("{0}")]
    Refused(Box<dyn std::error::Error>),
    #[error("{0}")]
    Uncertain(Box<dyn std::error::Error>),
    #[error("{0}")]
    ForkCopyUncertain(Box<dyn std::error::Error>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectDispatchCertainty {
    Definite,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedStopOutcome {
    NotCurrent,
    AlreadyIdle,
    InterruptRequested,
    Failed,
}
