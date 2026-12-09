//! The executor RPC protocol: its revision, method policies, and the payloads
//! that cross the link.

use garcon_contract::agent_integration::{
    AgentDescriptor, AgentSettingDescriptor, AgentSettingsEnvelope,
};
use garcon_interface::{
    execution_runtime::ExecutorInfo,
    integration::AgentIntegration,
    resources::{AgentResourceScope, ExecutorResult},
    services::{AgentAttachments, AgentGenerationModel, AgentLiteralExecution},
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::git_protocol::is_git_rpc_method;
use crate::rpc_lane::RpcLane;

pub const EXECUTOR_PROTOCOL_REVISION: u32 = 75;

pub const NULLABLE_AGENT_FACETS: &[&str] = &[
    "readiness",
    "auth",
    "commands",
    "compaction",
    "forking",
    "steering",
    "endpoints",
    "singleQuery",
    "legacyHistoryImport",
    "nativeHistoryImport",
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
    /// The catalog's generation defaults. The controller reads them for its
    /// managed Local worker, which chooses automatic generation (ADR-037).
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
            integration.legacy_history_import.is_some(),
            integration.native_history_import.is_some(),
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
        pub mod method {
            $(pub const $name: &str = $wire;)*
        }

        /// Declared wire names except the methods already listed by GitMethod and GhMethod.
        pub const RPC_METHODS: &[&str] = &[$(method::$name),*];

        pub(crate) fn rpc_method_policy(method: &str) -> Option<(RpcContinuity, RpcLanePolicy)> {
            use RpcLane::{Bulk, Primary};
            use RpcLanePolicy::{CallingLane, CliOperation, Fixed};
            match method {
                $(method::$name => Some((RpcContinuity::$continuity, $lane)),)*
                _ => None,
            }
        }
    };
}

// Git and GitHub use their existing typed method lists. Every other method
// declares its wire name, continuity and routing policy here.
declare_rpc_methods! {
    EXECUTOR_DESCRIBE = "executor.describe", Session, Fixed(Primary);
    API_PROVIDERS_DISCOVER_MODELS = "apiProviders.discoverModels", Journaled, Fixed(Primary);
    PROJECTS_INSPECT = "projects.inspect", Journaled, Fixed(Primary);
    PROJECTS_TICKET_PROJECT_DEFAULT = "projects.ticketProjectDefault", Journaled, Fixed(Primary);
    PROJECTS_RESOLVE_FILE_MENTIONS = "projects.resolveFileMentions", Journaled, Fixed(Primary);
    PRODUCERS_BIND = "producers.bind", Session, Fixed(Primary);
    PRODUCERS_CLOSE = "producers.close", Journaled, Fixed(Primary);
    PRODUCERS_CANCEL_LAUNCH = "producers.cancelLaunch", Journaled, Fixed(Primary);
    PRODUCERS_RESUME = "producers.resume", Session, Fixed(Primary);
    PERMISSIONS_RESPOND = "permissions.respond", Journaled, Fixed(Primary);
    EXECUTION_START = "execution.start", Launch, Fixed(Primary);
    EXECUTION_RESUME = "execution.resume", Launch, Fixed(Primary);
    EXECUTION_ABORT = "execution.abort", Journaled, Fixed(Primary);
    EXECUTION_RUNNING_SESSIONS = "execution.runningSessions", Journaled, Fixed(Primary);
    CATALOG_SNAPSHOT = "catalog.snapshot", Journaled, Fixed(Primary);
    SETTINGS_MIGRATE = "settings.migrate", Journaled, Fixed(Primary);
    LIFECYCLE_START = "lifecycle.start", Session, Fixed(Primary);
    LIFECYCLE_STOP = "lifecycle.stop", Session, Fixed(Primary);
    LIFECYCLE_MIGRATE_OWNED_STORAGE = "lifecycle.migrateOwnedStorage", Session, Fixed(Primary);
    MIGRATION_TRANSLATE_LEGACY_MODEL = "migration.translateLegacyModel", Journaled, Fixed(Primary);
    MIGRATION_TRANSLATE_LEGACY_NATIVE_SESSION = "migration.translateLegacyNativeSession", Journaled, Fixed(Primary);
    MIGRATION_TRANSLATE_LEGACY_SETTINGS = "migration.translateLegacySettings", Journaled, Fixed(Primary);
    AUTH_STATUS = "auth.status", Journaled, Fixed(Primary);
    READINESS_STATUS = "readiness.status", Journaled, Fixed(Primary);
    AUTH_LAUNCH_LOGIN = "auth.launchLogin", Journaled, Fixed(Primary);
    AUTH_COMPLETE_LOGIN = "auth.completeLogin", Journaled, Fixed(Primary);
    AUTH_LOGIN_STATUS = "auth.loginStatus", Journaled, Fixed(Primary);
    COMMANDS_DISCOVER = "commands.discover", Journaled, Fixed(Primary);
    COMPACTION_COMPACT = "compaction.compact", Launch, Fixed(Primary);
    FORKING_FORK = "forking.fork", Session, Fixed(Primary);
    FORKING_DISCARD = "forking.discard", Journaled, Fixed(Primary);
    STEERING_CAPTURE_TARGET = "steering.captureTarget", Journaled, Fixed(Primary);
    STEERING_STEER = "steering.steer", Journaled, Fixed(Primary);
    ENDPOINTS_VALIDATE = "endpoints.validate", Journaled, Fixed(Primary);
    SINGLE_QUERY_RUN = "singleQuery.run", Journaled, Fixed(Primary);
    HISTORY_OPEN = "history.open", Session, Fixed(Bulk);
    HISTORY_NEXT = "history.next", Session, Fixed(Bulk);
    HISTORY_CLOSE = "history.close", Session, Fixed(Bulk);
    NATIVE_ACTIVITY_LAST_ACTIVITY = "nativeActivity.lastActivity", Journaled, Fixed(Primary);
    NATIVE_SESSIONS_RESOLVE_NATIVE_SESSION = "nativeSessions.resolveNativeSession", Journaled, Fixed(Primary);
    NATIVE_SESSIONS_DESCRIBE_SOURCE = "nativeSessions.describeSource", Journaled, Fixed(Primary);
    NATIVE_SESSIONS_RELEASE = "nativeSessions.release", Journaled, Fixed(Primary);
    CONFIGURATION_VALIDATION_VALIDATE = "configurationValidation.validate", Journaled, Fixed(Primary);
    SESSION_CONFIGURATION_APPLY = "sessionConfiguration.apply", Journaled, Fixed(Primary);
    PROJECT_PATH_UPDATES_PREPARE = "projectPathUpdates.prepare", Session, Fixed(Primary);
    PROJECT_PATH_UPDATES_COMMIT = "projectPathUpdates.commit", Journaled, Fixed(Primary);
    PROJECT_PATH_UPDATES_ROLLBACK = "projectPathUpdates.rollback", Journaled, Fixed(Primary);
    USAGE_HISTORY_READ = "usageHistory.read", Journaled, Fixed(Bulk);
    CLI_UPDATES_STATUS = "cliUpdates.status", Journaled, Fixed(Primary);
    CLI_UPDATES_START_UPDATE = "cliUpdates.startUpdate", Journaled, Fixed(Primary);
    CREDENTIALS_RESOLVE = "credentials.resolve", Session, Fixed(Primary);
    CALLS_RECONCILE = "calls.reconcile", Session, CallingLane;
    TERMINALS_LIST = "terminals.list", Session, Fixed(Primary);
    TERMINALS_CREATE = "terminals.create", Session, Fixed(Primary);
    TERMINALS_RENAME = "terminals.rename", Session, Fixed(Primary);
    TERMINALS_TERMINATE = "terminals.terminate", Session, Fixed(Primary);
    TERMINALS_ATTACH = "terminals.attach", Session, Fixed(Primary);
    TERMINALS_INPUT = "terminals.input", Session, Fixed(Primary);
    TERMINALS_RESIZE = "terminals.resize", Session, Fixed(Primary);
    TERMINALS_DETACH = "terminals.detach", Session, Fixed(Primary);
    CONTROLLER_CLI_DESCRIBE = "controllerCli.describe", Session, Fixed(Primary);
    CONTROLLER_CLI_REQUEST = "controllerCli.request", Session, CliOperation;
    FILES_IDENTITY = "files.identity", Journaled, Fixed(Primary);
    FILES_REVISION = "files.revision", Journaled, Fixed(Primary);
    FILES_TREE = "files.tree", Journaled, Fixed(Bulk);
    FILES_BROWSE = "files.browse", Journaled, Fixed(Bulk);
    FILES_LIST = "files.list", Journaled, Fixed(Bulk);
    FILES_READ = "files.read", Journaled, Fixed(Bulk);
    FILES_SAVE = "files.save", Journaled, Fixed(Bulk);
    FILES_CREATE_DIRECTORY = "files.createDirectory", Journaled, Fixed(Bulk);
}

pub const SESSION_INSTALLATION_METHODS: &[&str] = &[
    method::EXECUTOR_DESCRIBE,
    method::LIFECYCLE_MIGRATE_OWNED_STORAGE,
    method::LIFECYCLE_START,
    method::PRODUCERS_RESUME,
    method::CALLS_RECONCILE,
];

pub fn rpc_continuity(method: &str) -> RpcContinuity {
    rpc_method_policy(method).map_or_else(
        || {
            if method.starts_with("files.") || is_git_rpc_method(method) {
                RpcContinuity::Journaled
            } else {
                RpcContinuity::Session
            }
        },
        |(continuity, _)| continuity,
    )
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename = "request", rename_all = "camelCase", tag = "type")]
pub struct ExecutorRpcRequest {
    pub id: String,
    pub seq: u64,
    pub integration_id: String,
    pub method: String,
    pub request: Opaque,
    /// Inbound metadata from the original JSON text; not a wire field.
    #[serde(skip)]
    pub prompt_had_unpaired_surrogate: bool,
    /// Original CLI body token when normalization would replace an unpaired surrogate.
    #[serde(skip)]
    pub controller_cli_raw_body: Option<Box<str>>,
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
pub struct ReplyAckFrame {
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
pub struct ProducerAckFrame {
    pub acknowledgements: Vec<ProducerAcknowledgement>,
}
