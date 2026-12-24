use std::{cell::Cell, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::log::Logger;
use garcon_contract::{
    agent_auth::{AgentAuthLoginCompleteResult, AgentAuthLoginLaunchResult, AgentAuthLoginStatus},
    agent_cli_update::{AgentCliUpdateStatus, parse_agent_cli_update_status},
    agent_execution::{AgentAuthStatus, AgentEndpointSelection},
    agent_integration::{AgentSettingDescriptor, AgentSettingsEnvelope},
    input_format::is_input_format_by_model,
    slash_commands::SlashCommand,
    usage::{AgentUsageReport, parse_agent_usage_report},
};
use garcon_interface::{
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::{
        AgentConfigurationValidation, AgentConfigurationValidationRequest, AgentExecution,
        AgentExecutionHandle, AgentExecutionResumeRequest, AgentExecutionStartRequest,
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdates, AgentRunningSession, AgentSessionConfiguration,
        AgentSessionConfigurationUpdate, AgentSessionConfigurationUpdates,
    },
    integration::AgentIntegration,
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{
        AgentHistoryImportRequest, AgentNativeActivityProbe, AgentNativeActivityResult,
        AgentNativeSessionAccess, AgentNativeSessionReleaseRequest, NativeSessionAvailability,
        NativeSessionProbe,
    },
    producer::{AgentEstablishedSession, AgentPermissionRespondRequest, AgentPermissions},
    resources::{
        AgentInstanceCallOptions, AgentProjectPathPreparation, ExecutorCallOptions, ExecutorResult,
        assert_agent_resource_scope,
    },
    services::*,
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
    usage_history::{AgentUsageHistory, AgentUsageReadRequest},
    versioned_settings::VersionedSettings,
};
use garcon_js::{is_safe_integer, json::Opaque};
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::{
    message_session::SessionError,
    rpc::{RawProducerFrame, RpcCallOptions},
    rpc_lane::RpcLane,
    rpc_protocol::IntegrationManifest,
};
use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    remote_history::{HistorySource, RemoteHistory},
    remote_producers::RemoteProducers,
    sessions::{HeldCallOptions, RemoteSessionBacking, RemoteSessions, not_dispatched},
    wire::{decode, encode, own_rpc_error},
};

const SINGLE_QUERY_TIMEOUT: Duration = Duration::from_secs(120);
const SINGLE_QUERY_RPC_GRACE: Duration = Duration::from_secs(30);
const PERMISSION_RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct RemoteAgentIntegration {
    state: Rc<RemoteFacetClient>,
    api: Rc<AgentIntegration>,
}

impl RemoteAgentIntegration {
    pub(crate) fn new(
        manifest: IntegrationManifest,
        sessions: Rc<RemoteSessions>,
        logger: Rc<dyn Logger>,
    ) -> ExecutorResult<Rc<Self>> {
        if let Some(literal) = &manifest.literal_execution
            && !is_input_format_by_model(encode(&literal.input_format_by_model)?.as_value())
        {
            return Err("Invalid literal input formats in executor manifest".into());
        }
        let id = &manifest.descriptor.id;
        let producers = RemoteProducers::new(id.clone(), sessions.clone(), logger);
        let settings = VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: id.clone(),
                ..manifest.settings.defaults.clone()
            },
            manifest.settings.descriptors.clone(),
            None,
        );
        let state = Rc::new(RemoteFacetClient {
            manifest,
            sessions,
            producers: producers.clone(),
            settings,
            started: Cell::new(false),
        });
        let manifest = &state.manifest;
        let capability = |name: &str| manifest.capabilities.get(name).copied().unwrap_or(false);
        let history = |source| {
            Rc::new(RemoteHistory {
                sessions: state.sessions.clone(),
                integration_id: manifest.descriptor.id.clone(),
                source,
            })
        };
        macro_rules! facet {
            ($name:literal, $facet:ident) => {
                capability($name).then(|| -> Rc<dyn $facet> { state.clone() })
            };
        }
        let api = Rc::new(AgentIntegration {
            descriptor: manifest.descriptor.clone(),
            literal_execution: manifest.literal_execution.clone(),
            attachments: manifest.attachments.clone(),
            execution: state.clone(),
            producers,
            permissions: state.clone(),
            catalog: state.clone(),
            settings: state.clone(),
            lifecycle: state.clone(),
            readiness: facet!("readiness", AgentReadiness),
            auth: capability("auth")
                .then(|| Rc::new(RemoteAuth(state.clone())) as Rc<dyn AgentAuth>),
            commands: facet!("commands", AgentCommands),
            compaction: facet!("compaction", AgentCompaction),
            forking: facet!("forking", AgentNativeFork),
            steering: facet!("steering", AgentSteering),
            endpoints: facet!("endpoints", AgentEndpoints),
            single_query: facet!("singleQuery", AgentSingleQuery),
            native_history_import: capability("nativeHistoryImport").then(|| {
                history(HistorySource::NativeHistoryImport)
                    as Rc<dyn garcon_interface::native_history::AgentHistoryImport>
            }),
            native_availability: facet!("nativeAvailability", NativeSessionProbe),
            native_activity: facet!("nativeActivity", AgentNativeActivityProbe),
            native_sessions: facet!("nativeSessions", AgentNativeSessionAccess),
            configuration_validation: facet!(
                "configurationValidation",
                AgentConfigurationValidation
            ),
            session_configuration: facet!("sessionConfiguration", AgentSessionConfigurationUpdates),
            project_path_updates: facet!("projectPathUpdates", AgentProjectPathUpdates),
            usage_history: facet!("usageHistory", AgentUsageHistory),
            cli_updates: facet!("cliUpdates", AgentCliUpdates),
        });
        Ok(Rc::new(Self { state, api }))
    }

    pub(crate) fn api(&self) -> Rc<AgentIntegration> {
        self.api.clone()
    }

    pub(crate) fn manifest(&self) -> &IntegrationManifest {
        &self.state.manifest
    }

    pub(crate) async fn initialize_replacement(
        &self,
        backing: &RemoteSessionBacking,
        initial: bool,
    ) -> Result<(), SessionError> {
        let rpc = &backing.rpc;
        let id = self.state.id();
        if initial || self.state.started.get() {
            rpc.call(
                id,
                RpcMethod::LifecycleStart,
                Opaque::from_value(Value::Null),
                RpcCallOptions::default(),
            )
            .await?;
        }
        if initial {
            self.state.started.set(true);
        }
        Ok(())
    }

    pub(crate) fn retire(&self) {
        self.state.producers.retire();
    }

    pub(crate) async fn resume(
        &self,
        backing: &Rc<RemoteSessionBacking>,
    ) -> Result<(), SessionError> {
        self.state.producers.resume(backing).await
    }

    pub(crate) fn receive(
        &self,
        frame: RawProducerFrame<'_>,
        backing: &Rc<RemoteSessionBacking>,
    ) -> Result<(), SessionError> {
        self.state.producers.receive(frame, backing)
    }
}

struct RemoteFacetClient {
    manifest: IntegrationManifest,
    sessions: Rc<RemoteSessions>,
    producers: Rc<RemoteProducers>,
    settings: VersionedSettings,
    started: Cell<bool>,
}

impl RemoteFacetClient {
    fn id(&self) -> &str {
        &self.manifest.descriptor.id
    }

    fn expected_instance(
        &self,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<Option<String>> {
        if let Some(options) = options {
            assert_agent_resource_scope(&self.sessions.scope(self.id())?, &options.expected_scope)
                .map_err(|error| *error)?;
            Ok(Some(options.expected_scope.instance_id))
        } else {
            Ok(None)
        }
    }

    fn instance_options(
        &self,
        options: Option<ExecutorCallOptions>,
        preparation: Option<&AgentProjectPathPreparation>,
    ) -> ExecutorResult<HeldCallOptions> {
        let scope = self.sessions.scope(self.id())?;
        if let Some(preparation) = preparation {
            assert_agent_resource_scope(&scope, &preparation.scope).map_err(|error| *error)?;
        }
        Ok(HeldCallOptions {
            instance_id: Some(scope.instance_id),
            ..options.into()
        })
    }

    async fn call_raw(
        &self,
        method: RpcMethod,
        request: impl Serialize,
        options: HeldCallOptions,
    ) -> ExecutorResult<Option<Opaque>> {
        self.sessions
            .call(self.id(), method, encode(request)?, options)
            .await
    }

    async fn call<R: DeserializeOwned>(
        &self,
        method: RpcMethod,
        request: impl Serialize,
        options: impl Into<HeldCallOptions>,
    ) -> ExecutorResult<R> {
        let reply = self.call_raw(method, request, options.into()).await?;
        decode(reply.as_ref())
    }

    async fn new_resource<T: DeserializeOwned + 'static>(
        &self,
        method: RpcMethod,
        request: impl Serialize,
        options: HeldCallOptions,
        cleanup_method: RpcMethod,
        cleanup: impl Fn(T) -> ExecutorResult<Option<Opaque>> + 'static,
    ) -> ExecutorResult<T> {
        let held = self.sessions.acquire(RpcLane::Primary, &options).await?;
        let rpc = &held.backing.rpc;
        let mut call = held.rpc_options(&options);
        let owner = Rc::downgrade(rpc);
        let id = self.id().to_owned();
        let cleanup = Rc::new(cleanup);
        call.on_late_result = Some(Rc::new(move |reply| {
            let rpc = owner.upgrade();
            let id = id.clone();
            let cleanup = cleanup.clone();
            Box::pin(async move {
                if let Some(rpc) = rpc {
                    let reply = decode(reply.as_ref()).map_err(Rc::from)?;
                    if let Some(request) = cleanup(reply).map_err(Rc::from)? {
                        rpc.call(&id, cleanup_method, request, RpcCallOptions::default())
                            .await?;
                    }
                }
                Ok(())
            })
        }));
        let reply = rpc
            .call(self.id(), method, encode(request)?, call)
            .await
            .map_err(own_rpc_error)?;
        decode(reply.as_ref())
    }
}

#[async_trait(?Send)]
impl AgentExecution for RemoteFacetClient {
    async fn start(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let payload = encode(&request)?;
        self.producers
            .launch(
                RpcMethod::ExecutionStart,
                &request.context.producer_binding,
                &request.context.run_id,
                payload,
                options,
            )
            .await
    }

    async fn resume(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let payload = encode(&request)?;
        self.producers
            .launch(
                RpcMethod::ExecutionResume,
                &request.context.producer_binding,
                &request.context.run_id,
                payload,
                options,
            )
            .await
    }

    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        self.call(RpcMethod::ExecutionAbort, handle, options).await
    }

    async fn running_sessions(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        self.call(RpcMethod::ExecutionRunningSessions, (), options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentCompaction for RemoteFacetClient {
    async fn compact(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.producers
            .launch(
                RpcMethod::CompactionCompact,
                &request.context.producer_binding,
                &request.context.run_id,
                encode(&request)?,
                options,
            )
            .await
    }
}

#[async_trait(?Send)]
impl AgentPermissions for RemoteFacetClient {
    async fn respond(
        &self,
        request: AgentPermissionRespondRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let mut options = options.unwrap_or_default();
        let cap_ms = PERMISSION_RESPONSE_TIMEOUT.as_millis() as f64;
        let timeout = options.timeout_ms.unwrap_or(cap_ms);
        if !is_safe_integer(timeout) || timeout <= 0.0 {
            return Err(garcon_base::errors::NamedError {
                name: "TypeError".into(),
                code: None,
                message: "Permission timeout must be a positive safe integer".into(),
            }
            .into());
        }
        options.timeout_ms = Some(timeout.min(cap_ms));
        self.call(RpcMethod::PermissionsRespond, request, Some(options))
            .await
    }
}

#[async_trait(?Send)]
impl AgentCatalog for RemoteFacetClient {
    fn generation(&self) -> Option<&AgentGenerationModel> {
        self.manifest.generation.as_ref()
    }

    async fn snapshot(&self, request: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        let options = Some(ExecutorCallOptions {
            signal: Some(request.signal.clone()),
            timeout_ms: request.timeout_ms,
            dispatch_deadline: request.dispatch_deadline,
        });
        self.call(RpcMethod::CatalogSnapshot, request, options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentSettings for RemoteFacetClient {
    fn describe(&self) -> &[AgentSettingDescriptor] {
        self.settings.describe()
    }
    fn defaults(&self) -> ExecutorResult<AgentSettingsEnvelope> {
        self.settings.defaults()
    }
    fn parse(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        self.settings.parse(input)
    }
    async fn migrate(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        self.call(RpcMethod::SettingsMigrate, input, None).await
    }
    fn apply_patch(
        &self,
        current: AgentSettingsEnvelope,
        patch: IndexMap<String, Opaque>,
    ) -> ExecutorResult<AgentSettingsEnvelope> {
        self.settings.apply_patch(current, patch)
    }
}

#[async_trait(?Send)]
impl AgentLifecycle for RemoteFacetClient {
    async fn start(&self) -> ExecutorResult<()> {
        if !self.started.get() {
            self.call::<()>(RpcMethod::LifecycleStart, (), None).await?;
            self.started.set(true);
        }
        Ok(())
    }

    async fn stop(&self) -> ExecutorResult<()> {
        self.started.set(false);
        self.call(RpcMethod::LifecycleStop, (), None).await
    }
}

#[async_trait(?Send)]
impl AgentReadiness for RemoteFacetClient {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentReadinessStatus> {
        self.call(RpcMethod::ReadinessStatus, (), with_signal(signal))
            .await
    }
}

struct RemoteAuth(Rc<RemoteFacetClient>);

#[async_trait(?Send)]
impl AgentAuth for RemoteAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        self.0
            .call(RpcMethod::AuthStatus, (), with_signal(signal))
            .await
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        let methods = &self.0.manifest.auth_methods;
        AgentAuthLoginCapabilities {
            launch_login: methods
                .launch_login
                .then(|| self.0.clone() as Rc<dyn AgentAuthLaunchLogin>),
            complete_login: methods
                .complete_login
                .then(|| self.0.clone() as Rc<dyn AgentAuthCompleteLogin>),
            login_status: methods
                .login_status
                .then(|| self.0.clone() as Rc<dyn AgentAuthLoginStatusReader>),
        }
    }
}

#[async_trait(?Send)]
impl AgentAuthLaunchLogin for RemoteFacetClient {
    async fn launch_login(&self) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        self.call(RpcMethod::AuthLaunchLogin, (), None).await
    }
}

#[async_trait(?Send)]
impl AgentAuthCompleteLogin for RemoteFacetClient {
    async fn complete_login(
        &self,
        session_id: &str,
        code: &str,
    ) -> ExecutorResult<AgentAuthLoginCompleteResult> {
        self.call(
            RpcMethod::AuthCompleteLogin,
            json!({"sessionId": session_id, "code": code}),
            None,
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentAuthLoginStatusReader for RemoteFacetClient {
    async fn login_status(
        &self,
        expected_session_id: Option<&str>,
    ) -> ExecutorResult<AgentAuthLoginStatus> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct LoginStatus<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            expected_session_id: Option<&'a str>,
        }
        self.call(
            RpcMethod::AuthLoginStatus,
            LoginStatus {
                expected_session_id,
            },
            None,
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentCommands for RemoteFacetClient {
    async fn discover(
        &self,
        project_path: &str,
        signal: CancellationToken,
    ) -> ExecutorResult<Vec<SlashCommand>> {
        self.call(
            RpcMethod::CommandsDiscover,
            json!({"projectPath": project_path}),
            with_signal(signal),
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for RemoteFacetClient {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        let options = HeldCallOptions {
            signal: Some(request.signal.clone()),
            instance_id: self.expected_instance(options)?,
            ..Default::default()
        };
        self.new_resource(
            RpcMethod::ForkingFork,
            request,
            options,
            RpcMethod::ForkingDiscard,
            |outcome| match outcome {
                AgentNativeForkOutcome::Materialized { session } => encode(session).map(Some),
                AgentNativeForkOutcome::Unmaterialized | AgentNativeForkOutcome::OnStart { .. } => {
                    Ok(None)
                }
            },
        )
        .await
    }

    async fn discard(
        &self,
        session: AgentEstablishedSession,
        signal: CancellationToken,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        let options = HeldCallOptions {
            signal: Some(signal),
            instance_id: self.expected_instance(options)?,
            ..Default::default()
        };
        self.call(RpcMethod::ForkingDiscard, session, options).await
    }
}

#[async_trait(?Send)]
impl AgentSteering for RemoteFacetClient {
    async fn capture_target(
        &self,
        request: AgentSteerTargetRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentSteerTarget>> {
        self.call(RpcMethod::SteeringCaptureTarget, request, options)
            .await
    }

    async fn steer(
        &self,
        request: AgentSteerRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentSteerResult> {
        self.call(RpcMethod::SteeringSteer, request, options).await
    }
}

#[async_trait(?Send)]
impl AgentEndpoints for RemoteFacetClient {
    async fn validate(
        &self,
        request: AgentEndpointSelection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.call(RpcMethod::EndpointsValidate, request, options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentSingleQuery for RemoteFacetClient {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        let grace_ms = SINGLE_QUERY_RPC_GRACE.as_millis() as f64;
        let timeout = request
            .timeout_ms
            .map_or(SINGLE_QUERY_TIMEOUT.as_millis() as f64, |timeout| timeout.0);
        if !(timeout > 0.0 && timeout <= f64::from(i32::MAX) - grace_ms) {
            return Err(not_dispatched("Single-query timeout is invalid").into());
        }
        let options = Some(ExecutorCallOptions {
            signal: Some(request.signal.token().clone()),
            timeout_ms: Some(timeout + grace_ms),
            dispatch_deadline: None,
        });
        self.call(RpcMethod::SingleQueryRun, request, options).await
    }

    fn runs_tools_without_permission(&self) -> bool {
        self.manifest.single_query_runs_tools_without_permission
    }
}

#[async_trait(?Send)]
impl NativeSessionProbe for RemoteFacetClient {
    async fn availability(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<NativeSessionAvailability> {
        let options = with_signal(request.signal.clone());
        self.call(RpcMethod::NativeAvailabilityCheck, request, options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentNativeActivityProbe for RemoteFacetClient {
    async fn last_activity(
        &self,
        native_session: AgentNativeSessionRef,
        signal: CancellationToken,
    ) -> ExecutorResult<AgentNativeActivityResult> {
        self.call(
            RpcMethod::NativeActivityLastActivity,
            native_session,
            with_signal(signal),
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for RemoteFacetClient {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        let options = with_signal(request.signal.clone());
        self.call(
            RpcMethod::NativeSessionsResolveNativeSession,
            request,
            options,
        )
        .await
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        let options = with_signal(request.signal.clone());
        self.call(RpcMethod::NativeSessionsDescribeSource, request, options)
            .await
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let options = with_signal(request.request.signal.clone());
        self.call(RpcMethod::NativeSessionsRelease, request, options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentConfigurationValidation for RemoteFacetClient {
    async fn validate(
        &self,
        request: AgentSessionConfiguration,
        agent_session_id: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.call(
            RpcMethod::ConfigurationValidationValidate,
            AgentConfigurationValidationRequest {
                configuration: request,
                agent_session_id: agent_session_id.map(str::to_owned),
            },
            self.instance_options(options, None)?,
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for RemoteFacetClient {
    async fn apply(
        &self,
        agent_session_id: &str,
        configuration: AgentSessionConfigurationUpdate,
        previous_configuration: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        #[derive(Serialize)]
        struct Apply<'a> {
            args: (
                &'a str,
                AgentSessionConfigurationUpdate,
                AgentSessionConfiguration,
            ),
        }
        self.call(
            RpcMethod::SessionConfigurationApply,
            Apply {
                args: (agent_session_id, configuration, previous_configuration),
            },
            self.instance_options(options, None)?,
        )
        .await
    }
}

#[async_trait(?Send)]
impl AgentProjectPathUpdates for RemoteFacetClient {
    async fn prepare(
        &self,
        request: AgentPrepareProjectPathUpdateRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentPreparedProjectPathUpdate>> {
        self.new_resource(
            RpcMethod::ProjectPathUpdatesPrepare,
            request,
            self.instance_options(options, None)?,
            RpcMethod::ProjectPathUpdatesRollback,
            |prepared: Option<AgentPreparedProjectPathUpdate>| {
                prepared
                    .map(|prepared| encode(prepared.preparation))
                    .transpose()
            },
        )
        .await
    }

    async fn commit(
        &self,
        preparation: AgentProjectPathPreparation,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let options = self.instance_options(options, Some(&preparation))?;
        self.call(RpcMethod::ProjectPathUpdatesCommit, preparation, options)
            .await
    }

    async fn rollback(
        &self,
        preparation: AgentProjectPathPreparation,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let options = self.instance_options(options, Some(&preparation))?;
        self.call(RpcMethod::ProjectPathUpdatesRollback, preparation, options)
            .await
    }
}

#[async_trait(?Send)]
impl AgentUsageHistory for RemoteFacetClient {
    async fn read(&self, request: AgentUsageReadRequest) -> ExecutorResult<AgentUsageReport> {
        let signal = request.signal.clone();
        let options = Some(ExecutorCallOptions {
            signal: signal.as_ref().map(|signal| signal.token().clone()),
            ..Default::default()
        });
        let reply = self
            .call_raw(RpcMethod::UsageHistoryRead, request, options.into())
            .await
            .map_err(|error| {
                signal
                    .as_ref()
                    .and_then(|signal| signal.reason())
                    .map_or(error, Into::into)
            })?;
        parse_agent_usage_report(reply.as_deref().unwrap_or(&Value::Null))
            .ok_or_else(|| provider_failure("Executor returned an invalid usage report").into())
    }
}

#[async_trait(?Send)]
impl AgentCliUpdates for RemoteFacetClient {
    async fn status(
        &self,
        request: AgentCliUpdateStatusRequest,
    ) -> ExecutorResult<AgentCliUpdateStatus> {
        let options = Some(ExecutorCallOptions {
            signal: request.signal.clone(),
            ..Default::default()
        });
        let reply = self
            .call_raw(RpcMethod::CliUpdatesStatus, request, options.into())
            .await?;
        cli_update(reply)
    }

    async fn start_update(&self) -> ExecutorResult<AgentCliUpdateStatus> {
        cli_update(
            self.call_raw(
                RpcMethod::CliUpdatesStartUpdate,
                (),
                HeldCallOptions::default(),
            )
            .await?,
        )
    }
}

fn cli_update(reply: Option<Opaque>) -> ExecutorResult<AgentCliUpdateStatus> {
    parse_agent_cli_update_status(reply.as_deref().unwrap_or(&Value::Null))
        .ok_or_else(|| provider_failure("Executor returned an invalid CLI update status").into())
}

fn provider_failure(message: &str) -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::PROVIDER_FAILURE,
        message,
        false,
        None,
    )
}

fn with_signal(signal: CancellationToken) -> HeldCallOptions {
    HeldCallOptions {
        signal: Some(signal),
        ..Default::default()
    }
}
