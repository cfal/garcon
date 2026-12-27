use garcon_contract::agent_integration::{
    AgentDescriptor, AgentSettingDescriptor, AgentSettingsEnvelope,
};
use garcon_contract::gh::{GH_METHODS, GhMethod};
use garcon_contract::git::{GIT_METHODS, GitMethod};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_runtime::ExecutorInfo,
    integration::AgentIntegration,
    resources::{AgentResourceScope, ExecutorResult},
    services::{AgentAttachments, AgentGenerationModel, AgentLiteralExecution},
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::rpc_lane::RpcLane;

pub const EXECUTOR_PROTOCOL_REVISION: u32 = 143;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportWrite {
    pub name: String,
    pub offset: garcon_contract::js_safe_u64::JsSafeU64,
    pub data: String,
    pub last: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportRemove {
    pub name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportPublished {
    pub path: String,
    pub expires_at: u64,
}

pub const NULLABLE_AGENT_FACETS: &[&str] = &[
    "readiness",
    "auth",
    "commands",
    "compaction",
    "forking",
    "steering",
    "endpoints",
    "singleQuery",
    "nativeHistoryImport",
    "nativeAvailability",
    "nativeActivity",
    "nativeSessions",
    "configurationValidation",
    "sessionConfiguration",
    "projectPathUpdates",
    "usageHistory",
    "cliUpdates",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutorDescription {
    pub info: ExecutorInfo,
    pub integrations: Vec<IntegrationManifest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationManifest {
    pub descriptor: AgentDescriptor,
    pub scope: AgentResourceScope,
    pub settings: IntegrationManifestSettings,
    pub attachments: Option<AgentAttachments>,
    pub capabilities: IndexMap<String, bool>,
    pub literal_execution: Option<AgentLiteralExecution>,
    pub auth_methods: IntegrationManifestAuthMethods,
    pub single_query_runs_tools_without_permission: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<AgentGenerationModel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrationManifestSettings {
    pub descriptors: Vec<AgentSettingDescriptor>,
    pub defaults: AgentSettingsEnvelope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationManifestAuthMethods {
    pub launch_login: bool,
    pub complete_login: bool,
    pub login_status: bool,
}

impl IntegrationManifest {
    pub fn from_integration(integration: &AgentIntegration) -> ExecutorResult<Self> {
        let scope = integration.producers.scope()?;
        let settings = IntegrationManifestSettings {
            descriptors: integration.settings.describe().to_vec(),
            defaults: integration.settings.defaults()?,
        };
        let capabilities = [
            integration.readiness.is_some(),
            integration.auth.is_some(),
            integration.commands.is_some(),
            integration.compaction.is_some(),
            integration.forking.is_some(),
            integration.steering.is_some(),
            integration.endpoints.is_some(),
            integration.single_query.is_some(),
            integration.native_history_import.is_some(),
            integration.native_availability.is_some(),
            integration.native_activity.is_some(),
            integration.native_sessions.is_some(),
            integration.configuration_validation.is_some(),
            integration.session_configuration.is_some(),
            integration.project_path_updates.is_some(),
            integration.usage_history.is_some(),
            integration.cli_updates.is_some(),
        ];
        let auth = integration
            .auth
            .as_ref()
            .map(|auth| auth.login_capabilities())
            .unwrap_or_default();
        Ok(Self {
            descriptor: integration.descriptor.clone(),
            scope,
            settings,
            attachments: integration.attachments.clone(),
            capabilities: NULLABLE_AGENT_FACETS
                .iter()
                .zip(capabilities)
                .map(|(name, present)| ((*name).into(), present))
                .collect(),
            literal_execution: integration.literal_execution.clone(),
            auth_methods: IntegrationManifestAuthMethods {
                launch_login: auth.launch_login.is_some(),
                complete_login: auth.complete_login.is_some(),
                login_status: auth.login_status.is_some(),
            },
            single_query_runs_tools_without_permission: integration
                .single_query
                .as_ref()
                .is_some_and(|facet| facet.runs_tools_without_permission()),
            generation: integration.catalog.generation().cloned(),
        })
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RpcContinuity {
    Session,
    Launch,
    Journaled,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum RpcLanePolicy {
    Fixed(RpcLane),
    CallingLane,
    CliOperation,
}

macro_rules! declare_rpc_methods {
    ($($name:ident = $wire:literal, $continuity:ident, $lane:expr;)*) => {
        #[derive(Debug, Clone, Copy, Eq, Hash, PartialEq)]
        pub enum RpcMethod {
            $($name,)*
            Git(GitMethod),
            Gh(GhMethod),
        }

        impl RpcMethod {
            pub const DECLARED: &[Self] = &[$(Self::$name),*];

            pub fn parse(wire: &str) -> Option<Self> {
                match wire {
                    $($wire => Some(Self::$name),)*
                    _ => GIT_METHODS
                        .iter()
                        .find(|method| method.rpc_method() == wire)
                        .map(|method| Self::Git(*method))
                        .or_else(|| {
                            GH_METHODS
                                .iter()
                                .find(|method| method.rpc_method() == wire)
                                .map(|method| Self::Gh(*method))
                        }),
                }
            }

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$name => $wire,)*
                    Self::Git(method) => method.rpc_method(),
                    Self::Gh(method) => method.rpc_method(),
                }
            }

            pub(crate) const fn policy(self) -> (RpcContinuity, RpcLanePolicy) {
                use RpcLane::{Bulk, Primary};
                use RpcLanePolicy::{CallingLane, CliOperation, Fixed};
                match self {
                    $(Self::$name => (RpcContinuity::$continuity, $lane),)*
                    Self::Git(GitMethod::GetQuickSummary) => (RpcContinuity::Journaled, Fixed(Primary)),
                    Self::Git(_) | Self::Gh(_) => (RpcContinuity::Journaled, Fixed(Bulk)),
                }
            }
        }
    };
}

declare_rpc_methods! {
    ExecutorDescribe = "executor.describe", Session, Fixed(Primary);
    ApiProvidersDiscoverModels = "apiProviders.discoverModels", Journaled, Fixed(Primary);
    ProjectsInspect = "projects.inspect", Journaled, Fixed(Primary);
    ProjectsTicketProjectDefault = "projects.ticketProjectDefault", Journaled, Fixed(Primary);
    ProjectsResolveFileMentions = "projects.resolveFileMentions", Journaled, Fixed(Primary);
    ProducersBind = "producers.bind", Session, Fixed(Primary);
    ProducersClose = "producers.close", Journaled, Fixed(Primary);
    ProducersCancelLaunch = "producers.cancelLaunch", Journaled, Fixed(Primary);
    ProducersResume = "producers.resume", Session, Fixed(Primary);
    PermissionsRespond = "permissions.respond", Journaled, Fixed(Primary);
    ExecutionStart = "execution.start", Launch, Fixed(Primary);
    ExecutionResume = "execution.resume", Launch, Fixed(Primary);
    ExecutionAbort = "execution.abort", Journaled, Fixed(Primary);
    ExecutionRunningSessions = "execution.runningSessions", Journaled, Fixed(Primary);
    CatalogSnapshot = "catalog.snapshot", Journaled, Fixed(Primary);
    SettingsMigrate = "settings.migrate", Journaled, Fixed(Primary);
    LifecycleStart = "lifecycle.start", Session, Fixed(Primary);
    LifecycleStop = "lifecycle.stop", Session, Fixed(Primary);
    AuthStatus = "auth.status", Journaled, Fixed(Primary);
    ReadinessStatus = "readiness.status", Journaled, Fixed(Primary);
    AuthLaunchLogin = "auth.launchLogin", Journaled, Fixed(Primary);
    AuthCompleteLogin = "auth.completeLogin", Journaled, Fixed(Primary);
    AuthLoginStatus = "auth.loginStatus", Journaled, Fixed(Primary);
    CommandsDiscover = "commands.discover", Journaled, Fixed(Primary);
    CompactionCompact = "compaction.compact", Launch, Fixed(Primary);
    ForkingFork = "forking.fork", Session, Fixed(Primary);
    ForkingDiscard = "forking.discard", Journaled, Fixed(Primary);
    SteeringCaptureTarget = "steering.captureTarget", Journaled, Fixed(Primary);
    SteeringSteer = "steering.steer", Journaled, Fixed(Primary);
    EndpointsValidate = "endpoints.validate", Journaled, Fixed(Primary);
    SingleQueryRun = "singleQuery.run", Journaled, Fixed(Primary);
    HistoryOpen = "history.open", Session, Fixed(Bulk);
    ScriptExportWrite = "script.exportWrite", Session, Fixed(Bulk);
    ScriptExportRemove = "script.exportRemove", Session, Fixed(Bulk);
    HistoryNext = "history.next", Session, Fixed(Bulk);
    HistoryClose = "history.close", Session, Fixed(Bulk);
    NativeAvailabilityCheck = "nativeAvailability.check", Session, Fixed(Bulk);
    ScriptStep = "script.step", Session, Fixed(Bulk);
    NativeActivityLastActivity = "nativeActivity.lastActivity", Journaled, Fixed(Primary);
    NativeSessionsResolveNativeSession = "nativeSessions.resolveNativeSession", Journaled, Fixed(Primary);
    NativeSessionsDescribeSource = "nativeSessions.describeSource", Journaled, Fixed(Primary);
    NativeSessionsRelease = "nativeSessions.release", Journaled, Fixed(Primary);
    ConfigurationValidationValidate = "configurationValidation.validate", Journaled, Fixed(Primary);
    SessionConfigurationApply = "sessionConfiguration.apply", Journaled, Fixed(Primary);
    ProjectPathUpdatesPrepare = "projectPathUpdates.prepare", Session, Fixed(Primary);
    ProjectPathUpdatesCommit = "projectPathUpdates.commit", Journaled, Fixed(Primary);
    ProjectPathUpdatesRollback = "projectPathUpdates.rollback", Journaled, Fixed(Primary);
    UsageHistoryRead = "usageHistory.read", Journaled, Fixed(Bulk);
    CliUpdatesStatus = "cliUpdates.status", Journaled, Fixed(Primary);
    CliUpdatesStartUpdate = "cliUpdates.startUpdate", Journaled, Fixed(Primary);
    AgentProxyResolve = "agentProxy.resolve", Session, Fixed(Primary);
    CredentialsResolve = "credentials.resolve", Session, Fixed(Primary);
    CredentialsResolveDiscovery = "credentials.resolveDiscovery", Session, Fixed(Primary);
    CallsReconcile = "calls.reconcile", Session, CallingLane;
    TerminalsList = "terminals.list", Session, Fixed(Primary);
    TerminalsCreate = "terminals.create", Session, Fixed(Primary);
    TerminalsRename = "terminals.rename", Session, Fixed(Primary);
    TerminalsTerminate = "terminals.terminate", Session, Fixed(Primary);
    TerminalsAttach = "terminals.attach", Session, Fixed(Primary);
    TerminalsInput = "terminals.input", Session, Fixed(Primary);
    TerminalsResize = "terminals.resize", Session, Fixed(Primary);
    TerminalsDetach = "terminals.detach", Session, Fixed(Primary);
    BrowserSubscribe = "browser.subscribe", Session, Fixed(Primary);
    BrowserList = "browser.list", Session, Fixed(Primary);
    BrowserOpen = "browser.open", Session, Fixed(Primary);
    BrowserClose = "browser.close", Journaled, Fixed(Primary);
    BrowserNavigate = "browser.navigate", Session, Fixed(Primary);
    BrowserControl = "browser.control", Session, Fixed(Primary);
    BrowserDialog = "browser.dialog", Session, Fixed(Primary);
    BrowserWatch = "browser.watch", Session, Fixed(Bulk);
    BrowserInput = "browser.input", Session, Fixed(Primary);
    BrowserResize = "browser.resize", Session, Fixed(Primary);
    BrowserAutomate = "browser.automate", Session, Fixed(Bulk);
    ControllerCliDescribe = "controllerCli.describe", Session, Fixed(Primary);
    ControllerCliRequest = "controllerCli.request", Session, CliOperation;
    FilesIdentity = "files.identity", Journaled, Fixed(Primary);
    FilesRevision = "files.revision", Journaled, Fixed(Primary);
    FilesTree = "files.tree", Journaled, Fixed(Bulk);
    FilesBrowse = "files.browse", Journaled, Fixed(Bulk);
    FilesList = "files.list", Journaled, Fixed(Bulk);
    FilesRead = "files.read", Journaled, Fixed(Bulk);
    FilesSave = "files.save", Journaled, Fixed(Bulk);
    FilesCreateDirectory = "files.createDirectory", Journaled, Fixed(Bulk);
}

impl RpcMethod {
    pub const fn continuity(self) -> RpcContinuity {
        self.policy().0
    }
}

pub fn unknown_rpc_method() -> AgentCallError {
    AgentCallError::new(
        AgentDeliveryOutcome::Rejected,
        "Unknown executor RPC method",
    )
}

impl std::fmt::Display for RpcMethod {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for RpcMethod {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

pub(crate) const SESSION_INSTALLATION_METHODS: &[RpcMethod] = &[
    RpcMethod::ExecutorDescribe,
    RpcMethod::LifecycleStart,
    RpcMethod::ProducersResume,
    RpcMethod::CallsReconcile,
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename = "request", rename_all = "camelCase", tag = "type")]
pub struct ExecutorRpcRequest {
    pub id: String,
    pub seq: u64,
    pub integration_id: String,
    pub method: RpcMethod,
    pub request: Opaque,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutstandingCall {
    pub id: String,
    pub session: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutstandingCallStatus {
    Pending,
    NotReceived,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutstandingCallState {
    pub id: String,
    pub state: OutstandingCallStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename = "reply-ack", tag = "type")]
pub(crate) struct ReplyAckFrame {
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename = "producer", tag = "type")]
pub struct AgentProducerFrame<Notification = Opaque> {
    pub seq: u64,
    pub notification: Notification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProducerAcknowledgement {
    pub binding_id: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProducerResumeState<Handle = Opaque> {
    pub binding_id: String,
    pub replay_through_seq: u64,
    pub launch: Option<ProducerResumeLaunch<Handle>>,
    pub received_run_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProducerResumeLaunch<Handle = Opaque> {
    pub run_id: String,
    pub handle: Option<Handle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename = "producer-ack", tag = "type")]
pub(crate) struct ProducerAckFrame {
    pub acknowledgements: Vec<ProducerAcknowledgement>,
}
