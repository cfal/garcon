//! The producer and permission facets: published events, run outcomes, remote
//! delivery receipts, and permission responses.

use std::{borrow::Cow, ops::RangeInclusive, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_types::{ChatMessage, ToolUseChatMessage, parse_chat_message, parse_tool_use_message},
    command_output::{CommandWorkingDirectory, parse_command_working_directory},
    transcript_seed::NativeSeedReceipt,
};
use garcon_js::json::Opaque;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    execution_v5::AgentExecutionHandle,
    resources::{
        AgentPermissionResponseRef, AgentProducerBinding, AgentResourceScope, ExecutorCallOptions,
        ExecutorResult,
    },
    transcript::AgentNativeSessionRef,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProducedRow {
    #[serde(deserialize_with = "deserialize_message")]
    pub message: ChatMessage,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_provider_meta"
    )]
    pub provider_meta: Option<Opaque>,
}

pub(crate) fn deserialize_message<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<ChatMessage, D::Error> {
    let raw = Value::deserialize(wire)?;
    parse_chat_message(&raw)
        .map_err(D::Error::custom)?
        .ok_or_else(|| D::Error::custom("Unknown normalized message"))
}

pub(crate) fn deserialize_provider_meta<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<Option<Opaque>, D::Error> {
    let metadata = Option::<Opaque>::deserialize(wire)?;
    if metadata.as_ref().is_some_and(|value| !value.is_object()) {
        return Err(D::Error::custom("providerMeta must be an object"));
    }
    Ok(metadata)
}

fn deserialize_requested_tool<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<Box<ToolUseChatMessage>, D::Error> {
    let raw = Value::deserialize(wire)?;
    parse_tool_use_message(&raw)
        .map(Box::new)
        .ok_or_else(|| D::Error::custom("Invalid permission tool"))
}

fn deserialize_working_directory<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<Option<CommandWorkingDirectory>, D::Error> {
    let raw = Value::deserialize(wire)?;
    parse_command_working_directory(&raw)
        .map(Some)
        .ok_or_else(|| D::Error::custom("Invalid completion working directory"))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEstablishedSession {
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub native_seed_receipt: Option<NativeSeedReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Opaque")]
pub struct AgentPermissionOption(Opaque);

impl TryFrom<Opaque> for AgentPermissionOption {
    type Error = &'static str;

    fn try_from(option: Opaque) -> Result<Self, Self::Error> {
        if option.get("id").is_some_and(Value::is_string)
            && option.get("label").is_some_and(Value::is_string)
        {
            Ok(Self(option))
        } else {
            Err("permission option must have a string id and label")
        }
    }
}

impl AgentPermissionOption {
    pub fn as_json(&self) -> &Opaque {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AgentRequestedPermission {
    Requested {
        permission_occurrence_id: String,
        #[serde(deserialize_with = "deserialize_requested_tool")]
        requested_tool: Box<ToolUseChatMessage>,
        options: Vec<AgentPermissionOption>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AgentTerminalPermission {
    Cancelled {
        permission_occurrence_id: String,
        reason: Option<String>,
    },
    Expired {
        permission_occurrence_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentProviderPermissionLifecycle {
    Requested(AgentRequestedPermission),
    Terminal(AgentTerminalPermission),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AgentResolvedPermission {
    Resolved {
        permission_occurrence_id: String,
        decision: PermissionDecisionPayload,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentPermissionLifecycle {
    Provider(AgentProviderPermissionLifecycle),
    Resolved(AgentResolvedPermission),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionResponseCapability {
    pub permission_occurrence_id: String,
    pub response: AgentPermissionResponseRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AgentProducerPermission {
    Requested {
        lifecycle: AgentRequestedPermission,
        decision: AgentPermissionResponseCapability,
    },
    Terminal {
        lifecycle: AgentTerminalPermission,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRunFailureDetail {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AgentFinalResponse {
    Text { text: String },
    LiteralText { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AgentRunOutcome {
    Finished {
        #[serde(skip_serializing_if = "Option::is_none")]
        final_response: Option<AgentFinalResponse>,
    },
    Failed {
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<AgentRunFailureDetail>,
    },
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum AgentProducerEvent {
    Rows {
        rows: Vec<AgentProducedRow>,
    },
    Session {
        session: AgentEstablishedSession,
    },
    Permission {
        run_id: String,
        #[serde(flatten)]
        permission: AgentProducerPermission,
    },
    Notice {
        run_id: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    RunEnded {
        run_id: String,
        #[serde(flatten)]
        outcome: AgentRunOutcome,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_working_directory"
        )]
        working_directory: Option<CommandWorkingDirectory>,
    },
}

pub trait AgentProducerSink {
    fn publish(&self, event: AgentProducerEvent) -> ExecutorResult<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AgentLaunchOutcome {
    Started { handle: AgentExecutionHandle },
    Failed { error: AgentRunFailureDetail },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum AgentProducerControlEvent {
    Started {
        run_id: String,
    },
    Steerable {
        run_id: String,
    },
    PublicationFailed {
        error: AgentRunFailureDetail,
    },
    PublicationGap,
    LaunchSettled {
        run_id: String,
        #[serde(flatten)]
        outcome: AgentLaunchOutcome,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentProducerNotificationEvent {
    Provider(AgentProducerEvent),
    Control(AgentProducerControlEvent),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentProducerNotification {
    pub binding: AgentProducerBinding,
    pub event: AgentProducerNotificationEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProducerBindRequest {
    pub binding: AgentProducerBinding,
    pub chat_id: String,
}

/// Additional bytes charged for each admitted frame's queue entry and allocations.
pub const REMOTE_PRODUCER_FRAME_OVERHEAD_BYTES: usize = 768;

/// Controller-local admission, not a wire message. The binding's scope
/// identifies the worker instance; the connection identifies this delivery.
pub struct RemoteProducerFrame<'wire> {
    pub binding: AgentProducerBinding,
    pub connection_id: String,
    pub seq: u64,
    pub missing_before: Option<RangeInclusive<u64>>,
    pub raw_event: Option<Cow<'wire, str>>,
    pub wire_bytes: usize,
}

impl RemoteProducerFrame<'_> {
    /// Copies raw bytes only after the consumer has reserved admission credit.
    pub fn into_owned(self) -> RemoteProducerFrame<'static> {
        RemoteProducerFrame {
            binding: self.binding,
            connection_id: self.connection_id,
            seq: self.seq,
            missing_before: self.missing_before,
            raw_event: self.raw_event.map(|event| Cow::Owned(event.into_owned())),
            wire_bytes: self.wire_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteProducerDisposition {
    Registered,
    NoOp,
    Gap,
    Failed,
}

pub struct RemoteProducerSettlement {
    pub disposition: RemoteProducerDisposition,
    pub preceding_gap_registered: bool,
    pub finished_launch: Option<String>,
    pub failure: Option<AgentRunFailureDetail>,
}

pub struct RemoteProducerReceipt {
    lifetime: CancellationToken,
    complete: Box<dyn FnOnce(RemoteProducerSettlement)>,
}

impl RemoteProducerReceipt {
    pub fn new(
        lifetime: CancellationToken,
        complete: impl FnOnce(RemoteProducerSettlement) + 'static,
    ) -> Self {
        Self {
            lifetime,
            complete: Box::new(complete),
        }
    }

    /// Checked before committing. Reconnect or retiring only ingress does
    /// not revoke an admitted frame; closing the lease or replacing the binding does.
    pub fn can_settle(&self) -> bool {
        !self.lifetime.is_cancelled()
    }

    pub fn settle(self, result: RemoteProducerSettlement) {
        if self.can_settle() {
            (self.complete)(result);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteProducerOfferRefusal {
    Overloaded,
    /// Includes stale ingress and a revoked binding lifetime.
    Closed,
}

pub trait RemoteProducerConsumer {
    /// The link checks the delivering connection before this call. A refusal
    /// returns the unsettled receipt without admitting the frame.
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)>;

    /// Orders the failure after the admitted prefix. Ingress is already closed,
    /// but the admitted work remains authorized on the lease.
    fn binding_failed(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail);

    fn binding_lost(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        self.binding_failed(binding, error);
    }

    fn notify(&self, notification: AgentProducerNotification);
}

#[async_trait(?Send)]
pub trait AgentProducers {
    /// Captures the scope of the currently available executor instance.
    fn scope(&self) -> ExecutorResult<AgentResourceScope>;
    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
    async fn close(
        &self,
        binding: AgentProducerBinding,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
    fn detach(&self, binding: AgentProducerBinding);
    /// Only the controller-side remote facet installs this consumer.
    fn install_remote_consumer(
        &self,
        _consumer: Rc<dyn RemoteProducerConsumer>,
    ) -> Option<Box<dyn Fn()>> {
        None
    }
    fn fence_remote(&self, _binding: AgentProducerBinding) {}
    #[cfg(feature = "test-support")]
    fn install_fixture_consumer(&self) {}
    fn subscribe(
        &self,
        listener: Rc<dyn Fn(AgentProducerNotification) -> ExecutorResult<()>>,
    ) -> Box<dyn Fn()>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPermissionRespondRequest {
    pub response: AgentPermissionResponseRef,
    pub decision: PermissionDecisionPayload,
}

#[async_trait(?Send)]
pub trait AgentPermissions {
    async fn respond(
        &self,
        request: AgentPermissionRespondRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
}
