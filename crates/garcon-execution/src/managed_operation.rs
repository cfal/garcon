use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::CommandRoutingOverrides,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    command_output::CommandCapture,
};
use serde::{Deserialize, Serialize};

use crate::start_commands::ChatStartInput;

pub mod observer;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedTurnKey {
    pub chat_id: ChatId,
    pub turn_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCheckpoint {
    pub source: ManagedTurnKey,
    pub transcript_view_id: String,
    pub ordinal: u64,
    pub anchor_ordinal: u64,
    pub agent_ownership_epoch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCommandOutcome {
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
    ObserverClosed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedTurnEvidence {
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
pub struct ManagedSignalOccurrence {
    pub turn: ManagedTurnKey,
    pub transcript_view_id: String,
    pub request_ordinal: u64,
    pub signal: String,
    pub key: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedTurnEvent {
    Signal { occurrence: ManagedSignalOccurrence },
    Settled { evidence: ManagedTurnEvidence },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCommandInput {
    pub canonical_json: String,
}

pub struct ManagedChatStart {
    pub turn_id: String,
    pub input: ChatStartInput,
    pub command_input: Option<ManagedCommandInput>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedForkSettings {
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings: Option<AgentSettingsEnvelope>,
    pub model: Option<String>,
    pub routing: CommandRoutingOverrides,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedPointFork {
    pub checkpoint: ManagedCheckpoint,
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub client_message_id: String,
    pub turn_id: String,
    pub command: String,
    pub settings: ManagedForkSettings,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedStopOutcome {
    NotCurrent,
    AlreadyIdle,
    InterruptRequested,
    Failed,
}
