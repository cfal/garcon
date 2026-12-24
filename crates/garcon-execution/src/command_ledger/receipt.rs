use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    api_providers::ApiProtocol,
    chat_command_contracts::{SteerAcknowledgement, SteerDeliveryOutcome},
    chat_modes::{PermissionMode, ThinkingMode},
    chat_stop::ChatStopOutcome,
    script_permissions::ScriptPermissions,
    transcript_seed::NativeSeedReceipt,
};
use garcon_interface::{resources::AgentResourceScope, transcript::AgentNativeSessionRef};
use garcon_js::{OptionalNullable, json::Opaque};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};

use super::empty_payload;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandLedgerStatus {
    Accepted,
    Scheduled,
    Running,
    Finished,
    Failed,
    Rejected,
}

impl CommandLedgerStatus {
    pub(super) fn terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Failed | Self::Rejected)
    }

    pub(super) fn unsuccessful(self) -> bool {
        matches!(self, Self::Failed | Self::Rejected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandTerminalStatus {
    Finished,
    Failed,
}

impl From<CommandTerminalStatus> for CommandLedgerStatus {
    fn from(status: CommandTerminalStatus) -> Self {
        match status {
            CommandTerminalStatus::Finished => Self::Finished,
            CommandTerminalStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForkPreparationPhase {
    Creating,
    Created,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedAgentSession {
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub native_seed_receipt: Option<NativeSeedReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeForkCleanup {
    pub scope: AgentResourceScope,
    pub session: StartedAgentSession,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeferredForkSourceAffinity {
    pub agent_id: String,
    pub agent_ownership_epoch: String,
    pub executor_id: OptionalNullable<String>,
    pub project_path: String,
    pub agent_session_id: Option<String>,
    pub native_session: Option<AgentNativeSessionRef>,
    pub native_seed_receipt: Option<NativeSeedReceipt>,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub script_permissions: ScriptPermissions,
    pub chat_script_permissions: ScriptPermissions,
}

impl DeferredForkSourceAffinity {
    pub fn from_chat(source: &ChatRegistryEntry) -> Self {
        Self {
            agent_id: source.agent_id.clone(),
            agent_ownership_epoch: source.agent_ownership_epoch.clone(),
            executor_id: source.executor_id.clone(),
            project_path: source.project_path.clone(),
            agent_session_id: source.agent_session_id.clone(),
            native_session: source.native_session.clone(),
            native_seed_receipt: source.native_seed_receipt.clone(),
            model: source.model.clone(),
            api_provider_id: source.api_provider_id.as_ref().map(|id| id.as_str().into()),
            model_endpoint_id: source
                .model_endpoint_id
                .as_ref()
                .map(|id| id.as_str().into()),
            model_protocol: source.model_protocol,
            permission_mode: source.permission_mode,
            thinking_mode: source.thinking_mode,
            script_permissions: source.script_permissions.clone(),
            chat_script_permissions: source.chat_script_permissions.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeferredNativeFork {
    pub fork: Opaque,
    pub scope: AgentResourceScope,
    pub source: DeferredForkSourceAffinity,
    pub source_view_id: String,
    pub source_ordinal: u64,
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkPreparationState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_ownership_epoch: Option<String>,
    pub phase: ForkPreparationPhase,
    pub source_chat_id: String,
    #[serde(
        default = "absent_native_cleanup",
        skip_serializing_if = "OptionalNullable::is_absent"
    )]
    pub native_cleanup: OptionalNullable<NativeForkCleanup>,
    #[serde(skip)]
    pub deferred_native_fork: Option<DeferredNativeFork>,
}

fn absent_native_cleanup() -> OptionalNullable<NativeForkCleanup> {
    OptionalNullable::ABSENT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterruptionReason {
    UserStop,
    ChatDeleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnavailableTurnResultReason {
    NoFinalResponse,
    TooLarge,
    RetentionPressure,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "lowercase")]
pub enum CommandTurnResult {
    Available { text: String, bytes: usize },
    Unavailable { reason: UnavailableTurnResultReason },
}

impl CommandTurnResult {
    pub(super) fn unavailable(reason: UnavailableTurnResultReason) -> Self {
        Self::Unavailable { reason }
    }
}

macro_rules! record_details {
    ($($variant:ident($ty:ty) => $getter:ident, $key:literal);+ $(;)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum CommandLedgerDetail {
            $($variant(Option<$ty>)),+
        }

        impl CommandLedgerDetail {
            fn serialize_entry<M: SerializeMap>(&self, map: &mut M) -> Result<(), M::Error> {
                match self {
                    $(Self::$variant(Some(value)) => map.serialize_entry($key, value),)+
                    _ => Ok(()),
                }
            }
        }

        impl CommandLedgerRecord {
            $(pub fn $getter(&self) -> Option<&$ty> {
                self.details.iter().find_map(|detail| match detail {
                    CommandLedgerDetail::$variant(value) => value.as_ref(),
                    _ => None,
                })
            })+
        }
    };
}

record_details! {
    Error(String) => error, "error";
    ErrorCode(String) => error_code, "errorCode";
    SteerAcknowledgement(SteerAcknowledgement) => steer_acknowledgement, "steerAcknowledgement";
    DeliveryOutcome(SteerDeliveryOutcome) => delivery_outcome, "deliveryOutcome";
    ForkPreparation(Box<ForkPreparationState>) => fork_preparation, "forkPreparation";
    StopOutcome(ChatStopOutcome) => stop_outcome, "stopOutcome";
    RunTerminalObserved(bool) => run_terminal_observed, "runTerminalObserved";
    TurnResult(CommandTurnResult) => turn_result, "turnResult";
    InterruptionReason(InterruptionReason) => interruption_reason, "interruptionReason";
    PublicTerminalAt(String) => public_terminal_at, "publicTerminalAt";
    RetainedPrivateTerminal(bool) => retained_private_terminal, "retainedPrivateTerminal";
    TerminalRetentionOrdinal(u64) => terminal_retention_ordinal, "terminalRetentionOrdinal";
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommandLedgerRecord {
    pub key: String,
    pub command_type: String,
    pub chat_id: String,
    pub client_request_id: String,
    pub payload_hash: String,
    pub payload: Opaque,
    pub status: CommandLedgerStatus,
    pub accepted_at: String,
    pub updated_at: String,
    pub turn_id: Option<String>,
    pub entry_id: Option<String>,
    pub(crate) reached_scheduled: bool,
    pub(super) details: Vec<CommandLedgerDetail>,
    pub(super) payload_at_end: bool,
}

impl CommandLedgerRecord {
    pub(super) fn set_detail(&mut self, detail: CommandLedgerDetail) {
        let key = std::mem::discriminant(&detail);
        if let Some(slot) = self
            .details
            .iter_mut()
            .find(|slot| std::mem::discriminant(*slot) == key)
        {
            *slot = detail;
        } else {
            self.details.push(detail);
        }
    }

    pub(super) fn as_steer_tombstone(&self) -> Self {
        let mut result = self.clone();
        result.payload = empty_payload();
        result.payload_at_end = true;
        result.details.retain(|detail| {
            !matches!(
                detail,
                CommandLedgerDetail::ForkPreparation(_) | CommandLedgerDetail::StopOutcome(_)
            )
        });
        result
    }
}

impl Serialize for CommandLedgerRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        map.serialize_entry("commandType", &self.command_type)?;
        map.serialize_entry("chatId", &self.chat_id)?;
        map.serialize_entry("clientRequestId", &self.client_request_id)?;
        map.serialize_entry("payloadHash", &self.payload_hash)?;
        if !self.payload_at_end {
            map.serialize_entry("payload", &self.payload)?;
        }
        map.serialize_entry("status", &self.status)?;
        map.serialize_entry("acceptedAt", &self.accepted_at)?;
        map.serialize_entry("updatedAt", &self.updated_at)?;
        if let Some(turn_id) = &self.turn_id {
            map.serialize_entry("turnId", turn_id)?;
        }
        if let Some(entry_id) = &self.entry_id {
            map.serialize_entry("entryId", entry_id)?;
        }
        for detail in &self.details {
            detail.serialize_entry(&mut map)?;
        }
        if self.payload_at_end {
            map.serialize_entry("payload", &self.payload)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommandLedgerChange {
    CommandType(String),
    ClientRequestId(String),
    PayloadHash(String),
    Payload(Opaque),
    Status(CommandLedgerStatus),
    AcceptedAt(String),
    TurnId(Option<String>),
    EntryId(Option<String>),
    Detail(CommandLedgerDetail),
}

impl CommandLedgerChange {
    pub(super) fn apply(self, record: &mut CommandLedgerRecord) {
        match self {
            Self::CommandType(value) => record.command_type = value,
            Self::ClientRequestId(value) => record.client_request_id = value,
            Self::PayloadHash(value) => record.payload_hash = value,
            Self::Payload(value) => record.payload = value,
            Self::Status(value) => {
                record.reached_scheduled |= value == CommandLedgerStatus::Scheduled;
                record.status = value;
            }
            Self::AcceptedAt(value) => record.accepted_at = value,
            Self::TurnId(value) => record.turn_id = value,
            Self::EntryId(value) => record.entry_id = value,
            Self::Detail(value) => record.set_detail(value),
        }
    }
}
