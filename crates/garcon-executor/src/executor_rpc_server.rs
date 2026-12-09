//! The process services exposed on one authenticated executor session.

use garcon_base::subscription::Subscription;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_interface::execution_runtime::{ExecutionRuntimeApi, ExecutorInfo};
use garcon_interface::execution_v5::{
    AgentExecutionHandle, AgentResumeRequestV5, AgentStartRequestV5,
};
use garcon_interface::files::{ExecutionFileEntry, ExecutionFileTarget};
use garcon_interface::integration::AgentIntegration;
use garcon_interface::producer::{AgentPermissionRespondRequest, AgentProducerBindRequest};
use garcon_interface::resources::{AgentProducerBinding, ExecutorCallOptions, ExecutorResult};
use garcon_js::{
    is_safe_integer,
    json::{Opaque, as_number},
};
use garcon_link::file_protocol::{decode_file_text, invalid_file_data, validate_file_rpc_request};
use garcon_link::git_protocol::is_git_rpc_method;
use garcon_link::message_session::SessionError;
use garcon_link::rpc::{ExecutorRpc, ObserveUndeliveredReply, RpcResult};
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::method;
use garcon_link::rpc_protocol::{
    ExecutorDescription, ExecutorRpcRequest, IntegrationManifest, RpcContinuity, rpc_continuity,
};
use garcon_runtime::agents::integration_registry::UnknownAgentIntegration;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::git_rpc_server::GitRpcServer;
use crate::history_rpc_server::HistoryRpcServer;
use crate::network_proxy_rpc_server::NetworkProxyRpcServer;
use crate::producer_relay::{LaunchRequest, ProducerRelay, ProducerRelaySession, RelayIntegration};
use crate::terminal_rpc_server::TerminalRpcServer;
use crate::worker::ExecutorApi;

/// Services scoped to one bulk lane session.
#[derive(Clone)]
struct BulkServices {
    history: Rc<HistoryRpcServer>,
    network_proxy: Rc<NetworkProxyRpcServer>,
}

pub(crate) struct ExecutorRpcServer {
    api: Rc<ExecutorApi>,
    primary: Weak<ExecutorRpc>,
    relay: Rc<ProducerRelay>,
    producer_session: ProducerRelaySession,
    terminals: Rc<TerminalRpcServer>,
    git: GitRpcServer,
    histories: RefCell<HashMap<String, Rc<HistoryRpcServer>>>,
    network_proxies: RefCell<HashMap<String, Rc<NetworkProxyRpcServer>>>,
    handlers: TaskTracker,
    disposed: Cell<bool>,
    unsubscribe: RefCell<Vec<Subscription>>,
}

impl ExecutorRpcServer {
    pub(crate) fn new(
        api: Rc<ExecutorApi>,
        primary: &Rc<ExecutorRpc>,
        relay: Rc<ProducerRelay>,
        handlers: TaskTracker,
    ) -> Rc<Self> {
        let producer_session: ProducerRelaySession = Rc::new({
            let primary = Rc::downgrade(primary);
            move |payload| {
                primary
                    .upgrade()
                    .is_some_and(|primary| primary.offer_producer(payload))
            }
        });
        relay.shorten_suspended_grace();
        for integration in api.integrations() {
            relay.track(&RelayIntegration::from(integration.as_ref()));
        }
        let server = Rc::new(Self {
            terminals: TerminalRpcServer::new(api.terminals(), primary),
            git: GitRpcServer::new(api.clone()),
            histories: RefCell::default(),
            network_proxies: RefCell::default(),
            api,
            primary: Rc::downgrade(primary),
            relay,
            producer_session,
            handlers,
            disposed: Cell::new(false),
            unsubscribe: RefCell::default(),
        });
        let off_failure = primary.transport.on_failure(Rc::new({
            let server = Rc::downgrade(&server);
            move |_| {
                if let Some(server) = server.upgrade() {
                    server.dispose();
                }
            }
        }));
        let off_availability = primary.transport.on_availability(Rc::new({
            let server = Rc::downgrade(&server);
            move |connected| {
                if !connected && let Some(server) = server.upgrade() {
                    server.disconnect_terminals();
                }
            }
        }));
        server
            .unsubscribe
            .borrow_mut()
            .extend([off_failure, off_availability]);
        primary.set_producer_ack_handler(Rc::new({
            let server = Rc::downgrade(&server);
            move |acknowledgements| {
                if let Some(server) = server.upgrade() {
                    server
                        .relay
                        .acknowledge(&server.producer_session, acknowledgements);
                }
                Ok(())
            }
        }));
        primary.set_terminal_detach_handler(Rc::new({
            let server = Rc::downgrade(&server);
            move |request| {
                let server = server.upgrade();
                Box::pin(async move {
                    if let Some(server) = server.filter(|server| !server.disposed.get()) {
                        server
                            .terminals
                            .handle(method::TERMINALS_DETACH, &request)
                            .await?;
                    }
                    Ok(())
                })
            }
        }));
        server
    }

    pub(crate) fn install(self: &Rc<Self>, endpoint: &Rc<ExecutorRpc>) -> Result<(), SessionError> {
        let bulk = if endpoint.transport.lane == RpcLane::Bulk {
            if self.disposed.get()
                || !self.primary.upgrade().is_some_and(|primary| {
                    endpoint.transport.primary_session_id == primary.transport.id
                })
            {
                return Err(not_dispatched(
                    "Bulk endpoint does not belong to this runtime generation",
                ));
            }
            let history = Rc::new(HistoryRpcServer::default());
            self.histories
                .borrow_mut()
                .insert(endpoint.transport.id.clone(), Rc::clone(&history));
            let network_proxy = Rc::new(NetworkProxyRpcServer::new(
                self.api.network_proxy(),
                endpoint,
            ));
            self.network_proxies
                .borrow_mut()
                .insert(endpoint.transport.id.clone(), Rc::clone(&network_proxy));
            let failure = endpoint.transport.on_failure(Rc::new({
                let server = Rc::downgrade(self);
                let id = endpoint.transport.id.clone();
                move |_| {
                    if let Some(server) = server.upgrade() {
                        let history = server.histories.borrow_mut().remove(&id);
                        if let Some(history) = history {
                            history.dispose();
                        }
                        let network_proxy = server.network_proxies.borrow_mut().remove(&id);
                        if let Some(network_proxy) = network_proxy {
                            network_proxy.dispose();
                        }
                    }
                }
            }));
            endpoint.retain_subscription(failure);
            Some(BulkServices {
                history,
                network_proxy,
            })
        } else {
            None
        };
        let server = Rc::clone(self);
        endpoint.handle(Rc::new(move |call, signal, _, observe| {
            let server = Rc::clone(&server);
            let bulk = bulk.clone();
            Box::pin(async move { server.handle(&call, signal, bulk.as_ref(), observe).await })
        }));
        Ok(())
    }

    fn disconnect_terminals(&self) {
        self.terminals.disconnect();
        self.api.terminals().disconnect();
    }

    pub(crate) fn dispose(&self) {
        if self.disposed.replace(true) {
            return;
        }
        self.relay.suspend(&self.producer_session);
        drop(self.unsubscribe.take());
        self.disconnect_terminals();
        for (_, history) in self.histories.take() {
            history.dispose();
        }
        for (_, network_proxy) in self.network_proxies.take() {
            network_proxy.dispose();
        }
        if let Some(primary) = self.primary.upgrade() {
            primary.retire_unknown();
        }
    }

    async fn handle(
        &self,
        call: &ExecutorRpcRequest,
        signal: CancellationToken,
        bulk: Option<&BulkServices>,
        observe: ObserveUndeliveredReply,
    ) -> RpcResult {
        if self.handlers.is_closed() {
            return Err(not_dispatched("Worker is shutting down"));
        }
        if signal.is_cancelled()
            || self.disposed.get() && rpc_continuity(&call.method) != RpcContinuity::Journaled
        {
            return Err(not_dispatched(
                "Worker session retired or request cancelled",
            ));
        }
        let _admitted = self.handlers.token();
        let method = call.method.as_str();
        let request = &call.request;
        match method {
            method::EXECUTOR_DESCRIBE => describe(self.api.info(), &self.api.integrations()),
            method::CONTROLLER_CLI_DESCRIBE | method::CONTROLLER_CLI_REQUEST => {
                Err(rejected("CLI dispatch is controller-owned"))
            }
            method::API_PROVIDERS_DISCOVER_MODELS => {
                let request =
                    decode(request).map_err(|_| rejected("Invalid model discovery request"))?;
                reply(
                    self.api
                        .discover_api_provider_models(request, options(signal))
                        .await,
                )
            }
            method::PROJECTS_INSPECT => {
                let request =
                    decode(request).map_err(|_| rejected("Invalid project inspection request"))?;
                reply(self.api.projects().inspect(request, options(signal)).await)
            }
            method::PROJECTS_TICKET_PROJECT_DEFAULT => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Project operations are executor services"));
                }
                reply(
                    self.api
                        .projects
                        .ticket_project_default_raw(
                            request,
                            Some(ExecutorCallOptions {
                                signal: Some(AbortSignal::from_token(signal)),
                                ..Default::default()
                            }),
                        )
                        .await,
                )
            }
            method::PROJECTS_RESOLVE_FILE_MENTIONS => {
                let request =
                    decode(request).map_err(|_| rejected("Invalid file mention request"))?;
                reply(
                    self.api
                        .projects()
                        .resolve_file_mentions(request, options(signal))
                        .await,
                )
            }
            method::TERMINALS_LIST
            | method::TERMINALS_CREATE
            | method::TERMINALS_RENAME
            | method::TERMINALS_TERMINATE
            | method::TERMINALS_ATTACH
            | method::TERMINALS_INPUT
            | method::TERMINALS_RESIZE
            | method::TERMINALS_DETACH => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Terminals are executor services"));
                }
                self.terminals.handle(method, request).await
            }
            method::NETWORK_PROXY_OPEN
            | method::NETWORK_PROXY_SEND
            | method::NETWORK_PROXY_CLOSE => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Network proxy sessions are executor services"));
                }
                let bulk =
                    bulk.ok_or_else(|| rejected("Network proxy sessions use the bulk lane"))?;
                bulk.network_proxy.handle(method, request).await
            }
            method::HISTORY_OPEN | method::HISTORY_NEXT | method::HISTORY_CLOSE => {
                let integration = resolve_worker_integration(
                    self.api.as_ref(),
                    &call.integration_id,
                    signal.clone(),
                )
                .await?;
                let history = bulk.map(|bulk| &bulk.history).ok_or_else(|| {
                    shared_error(AgentCallError::with_code(
                        AgentDeliveryOutcome::Rejected,
                        "Integration capability unavailable",
                        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                    ))
                })?;
                history
                    .handle(integration.as_ref().into(), call, signal)
                    .await
            }
            method::PRODUCERS_BIND
            | method::PRODUCERS_CLOSE
            | method::PRODUCERS_RESUME
            | method::PRODUCERS_CANCEL_LAUNCH
            | method::EXECUTION_START
            | method::EXECUTION_RESUME
            | method::EXECUTION_ABORT
            | method::EXECUTION_RUNNING_SESSIONS
            | method::COMPACTION_COMPACT
            | method::PERMISSIONS_RESPOND => self.handle_producer(call, signal, observe).await,
            method if method.starts_with("files.") => {
                if !call.integration_id.is_empty() {
                    return Err(shared_error(invalid_file_data()));
                }
                validate_file_rpc_request(method, request).map_err(shared_error)?;
                self.handle_files(method, request, signal).await
            }
            method if is_git_rpc_method(method) => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Git operations are executor services"));
                }
                self.git.handle(call, signal).await
            }
            method::CATALOG_SNAPSHOT
            | method::SETTINGS_MIGRATE
            | method::LIFECYCLE_START
            | method::LIFECYCLE_STOP
            | method::LIFECYCLE_MIGRATE_OWNED_STORAGE
            | method::MIGRATION_TRANSLATE_LEGACY_MODEL
            | method::MIGRATION_TRANSLATE_LEGACY_NATIVE_SESSION
            | method::MIGRATION_TRANSLATE_LEGACY_SETTINGS
            | method::AUTH_STATUS
            | method::AUTH_LAUNCH_LOGIN
            | method::AUTH_COMPLETE_LOGIN
            | method::AUTH_LOGIN_STATUS
            | method::READINESS_STATUS
            | method::COMMANDS_DISCOVER
            | method::FORKING_FORK
            | method::FORKING_DISCARD
            | method::STEERING_CAPTURE_TARGET
            | method::STEERING_STEER
            | method::ENDPOINTS_VALIDATE
            | method::SINGLE_QUERY_RUN
            | method::NATIVE_ACTIVITY_LAST_ACTIVITY
            | method::NATIVE_SESSIONS_RESOLVE_NATIVE_SESSION
            | method::NATIVE_SESSIONS_DESCRIBE_SOURCE
            | method::NATIVE_SESSIONS_RELEASE
            | method::CONFIGURATION_VALIDATION_VALIDATE
            | method::SESSION_CONFIGURATION_APPLY
            | method::PROJECT_PATH_UPDATES_PREPARE
            | method::PROJECT_PATH_UPDATES_COMMIT
            | method::PROJECT_PATH_UPDATES_ROLLBACK
            | method::USAGE_HISTORY_READ
            | method::CLI_UPDATES_STATUS
            | method::CLI_UPDATES_START_UPDATE
            | method::CREDENTIALS_RESOLVE
            | method::CALLS_RECONCILE => {
                let integration = resolve_worker_integration(
                    self.api.as_ref(),
                    &call.integration_id,
                    signal.clone(),
                )
                .await?;
                handle_integration(integration.as_ref(), method, request, signal).await
            }
            method => Err(unknown_method(method)),
        }
    }

    async fn handle_files(
        &self,
        method: &str,
        request: &Value,
        signal: CancellationToken,
    ) -> RpcResult {
        let files = self.api.files();
        let options = options(signal);
        let invalid = |_| shared_error(invalid_file_data());
        match method {
            method::FILES_TREE => {
                reply(files.tree(decode(request).map_err(invalid)?, options).await)
            }
            method::FILES_BROWSE => reply(
                files
                    .browse(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            method::FILES_LIST => {
                #[derive(Serialize)]
                struct Listed {
                    files: Vec<ExecutionFileEntry>,
                    truncated: bool,
                }
                reply(
                    files
                        .list(decode(request).map_err(invalid)?, options)
                        .await
                        .map(|result| Listed {
                            files: result.files,
                            truncated: result.truncated,
                        }),
                )
            }
            method::FILES_IDENTITY => reply(
                files
                    .identity(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            method::FILES_REVISION => reply(
                files
                    .revision(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            method::FILES_READ => {
                #[derive(Serialize)]
                struct Read {
                    path: String,
                    revision: String,
                    data: String,
                }
                reply(
                    files
                        .read(decode(request).map_err(invalid)?, options)
                        .await
                        .map(|result| Read {
                            path: result.path,
                            revision: result.revision,
                            data: STANDARD.encode(result.bytes),
                        }),
                )
            }
            method::FILES_SAVE => {
                let target: ExecutionFileTarget = decode(request).map_err(invalid)?;
                let content = decode_file_text(&request["data"]).map_err(shared_error)?;
                let request = Value::Object(
                    [
                        ("content".to_owned(), Value::String(content)),
                        (
                            "expectedRevision".to_owned(),
                            request["expectedRevision"].clone(),
                        ),
                        (
                            "conflictResolution".to_owned(),
                            request["conflictResolution"].clone(),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                );
                reply(self.api.files.save_raw(target, request, options).await)
            }
            method::FILES_CREATE_DIRECTORY => reply(
                files
                    .create_directory(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            method => Err(unknown_method(method)),
        }
    }
    async fn handle_producer(
        &self,
        call: &ExecutorRpcRequest,
        signal: CancellationToken,
        observe: ObserveUndeliveredReply,
    ) -> RpcResult {
        let method = call.method.as_str();
        let request = &call.request;
        let integration =
            resolve_worker_integration(self.api.as_ref(), &call.integration_id, signal.clone())
                .await?;
        let owner = RelayIntegration::from(integration.as_ref());
        let session = &self.producer_session;
        let invalid = |_| rejected("Invalid producer or execution request");
        match method {
            method::PRODUCERS_BIND => {
                let request: AgentProducerBindRequest = decode_opaque(request).map_err(invalid)?;
                let binding = request.binding.clone();
                integration
                    .producers
                    .bind(request, options(signal))
                    .await
                    .map_err(SessionError::from)?;
                if self.disposed.get() {
                    integration.producers.detach(binding);
                } else {
                    self.relay.track(&owner);
                    self.relay.bind(session, &owner, binding);
                }
                Ok(None)
            }
            method::PRODUCERS_CLOSE => {
                let stale = || {
                    shared_error(AgentCallError::with_code(
                        AgentDeliveryOutcome::Rejected,
                        "Producer binding belongs to a retired session",
                        AgentIntegrationErrorCode::STALE_RESOURCE,
                    ))
                };
                let binding: AgentProducerBinding = decode_opaque(request).map_err(|_| stale())?;
                if !self.relay.owns(session, &owner, &binding)
                    && !self.relay.suspended(&owner, &binding)
                {
                    return Err(stale());
                }
                integration
                    .producers
                    .close(binding.clone(), options(signal))
                    .await
                    .map_err(SessionError::from)?;
                self.relay.close(&binding);
                Ok(None)
            }
            method::PRODUCERS_CANCEL_LAUNCH => {
                let (Some(binding), Some(run_id)) =
                    (request["binding"]["id"].as_str(), request["runId"].as_str())
                else {
                    return Err(rejected("Invalid launch cancellation request"));
                };
                self.relay.cancel_launch(&owner, binding, run_id);
                Ok(None)
            }
            method::PRODUCERS_RESUME => {
                #[derive(Serialize)]
                struct Resumed {
                    resumed:
                        Vec<garcon_link::rpc_protocol::ProducerResumeState<AgentExecutionHandle>>,
                }
                reply(Ok(Resumed {
                    resumed: self
                        .relay
                        .resume(session, &owner, producer_resume_requests(request)?),
                }))
            }
            method::EXECUTION_START => {
                let mut request: AgentStartRequestV5 = decode_opaque(request).map_err(invalid)?;
                request.prompt_had_unpaired_surrogate = call.prompt_had_unpaired_surrogate;
                let producer_binding = request.context.producer_binding.clone();
                let run_id = request.context.run_id.clone();
                reply(
                    self.relay
                        .launch(
                            session,
                            &owner,
                            LaunchRequest {
                                producer_binding: &producer_binding,
                                run_id: &run_id,
                            },
                            signal,
                            observe,
                            |signal| integration.execution.start(request, options(signal)),
                        )
                        .await,
                )
            }
            method::EXECUTION_RESUME | method::COMPACTION_COMPACT => {
                let mut request: AgentResumeRequestV5 = decode_opaque(request).map_err(invalid)?;
                request.prompt_had_unpaired_surrogate = call.prompt_had_unpaired_surrogate;
                let producer_binding = request.context.producer_binding.clone();
                let run_id = request.context.run_id.clone();
                let launch = LaunchRequest {
                    producer_binding: &producer_binding,
                    run_id: &run_id,
                };
                if method == method::COMPACTION_COMPACT {
                    let compaction = integration.compaction.as_ref().ok_or_else(|| {
                        shared_error(AgentCallError::with_code(
                            AgentDeliveryOutcome::Rejected,
                            "Integration capability unavailable",
                            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                        ))
                    })?;
                    reply(
                        self.relay
                            .launch(session, &owner, launch, signal, observe, |signal| {
                                compaction.compact(request, options(signal))
                            })
                            .await,
                    )
                } else {
                    reply(
                        self.relay
                            .launch(session, &owner, launch, signal, observe, |signal| {
                                integration.execution.resume(request, options(signal))
                            })
                            .await,
                    )
                }
            }
            method::EXECUTION_ABORT => reply(
                integration
                    .execution
                    .abort(decode_opaque(request).map_err(invalid)?, options(signal))
                    .await,
            ),
            method::EXECUTION_RUNNING_SESSIONS => reply(
                integration
                    .execution
                    .running_sessions(options(signal))
                    .await,
            ),
            method::PERMISSIONS_RESPOND => {
                let request: AgentPermissionRespondRequest =
                    decode_opaque(request).map_err(invalid)?;
                integration
                    .permissions
                    .respond(request, options(signal))
                    .await
                    .map_err(SessionError::from)?;
                Ok(None)
            }
            _ => Err(unknown_method(method)),
        }
    }
}

async fn handle_integration(
    integration: &AgentIntegration,
    method: &str,
    request: &Opaque,
    signal: CancellationToken,
) -> RpcResult {
    use garcon_interface::{
        cli_updates::AgentCliUpdateStatusRequest,
        execution::{AgentSessionConfiguration, AgentSessionConfigurationUpdate},
        native_fork::AgentNativeForkRequest,
        native_history::{AgentHistoryImportRequest, AgentNativeSessionReleaseRequest},
        services::{
            AgentCatalogRequest, AgentSingleQueryRequest, AgentTranslateLegacyModelRequest,
            AgentTranslateLegacyNativeSessionRequest, AgentTranslateLegacySettingsRequest,
        },
        usage_history::AgentUsageReadRequest,
    };

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CompleteAuthLogin {
        session_id: String,
        code: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct AuthLoginStatus {
        expected_session_id: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CommandDiscovery {
        project_path: String,
    }
    #[derive(Deserialize)]
    struct SessionConfigurationArgs {
        args: (
            String,
            AgentSessionConfigurationUpdate,
            AgentSessionConfiguration,
        ),
    }

    match method {
        method::CATALOG_SNAPSHOT => {
            let mut request: AgentCatalogRequest = integration_request(request)?;
            request.signal = signal;
            reply(integration.catalog.snapshot(request).await)
        }
        method::SETTINGS_MIGRATE => reply(
            integration
                .settings
                .migrate(integration_request(request)?)
                .await,
        ),
        method::LIFECYCLE_START => reply_void(integration.lifecycle.start().await),
        method::LIFECYCLE_STOP => reply_void(integration.lifecycle.stop().await),
        method::LIFECYCLE_MIGRATE_OWNED_STORAGE => {
            reply_void(integration.lifecycle.migrate_owned_storage().await)
        }
        method::MIGRATION_TRANSLATE_LEGACY_MODEL => {
            let mut request: AgentTranslateLegacyModelRequest = integration_request(request)?;
            request.signal = signal;
            reply(integration.migration.translate_legacy_model(request).await)
        }
        method::MIGRATION_TRANSLATE_LEGACY_NATIVE_SESSION => {
            let mut request: AgentTranslateLegacyNativeSessionRequest =
                integration_request(request)?;
            request.signal = signal;
            reply(
                integration
                    .migration
                    .translate_legacy_native_session(request)
                    .await,
            )
        }
        method::MIGRATION_TRANSLATE_LEGACY_SETTINGS => {
            let mut request: AgentTranslateLegacySettingsRequest = integration_request(request)?;
            request.signal = signal;
            reply(
                integration
                    .migration
                    .translate_legacy_settings(request)
                    .await,
            )
        }
        method::AUTH_STATUS => reply(capability(&integration.auth)?.status(signal).await),
        method::AUTH_LAUNCH_LOGIN => {
            let auth = capability(&integration.auth)?.login_capabilities();
            reply(capability(&auth.launch_login)?.launch_login().await)
        }
        method::AUTH_COMPLETE_LOGIN => {
            let auth = capability(&integration.auth)?.login_capabilities();
            let operation = capability(&auth.complete_login)?;
            let request: CompleteAuthLogin = integration_request(request)?;
            reply(
                operation
                    .complete_login(&request.session_id, &request.code)
                    .await,
            )
        }
        method::AUTH_LOGIN_STATUS => {
            let auth = capability(&integration.auth)?.login_capabilities();
            let operation = capability(&auth.login_status)?;
            let request: AuthLoginStatus = integration_request(request)?;
            reply(
                operation
                    .login_status(request.expected_session_id.as_deref())
                    .await,
            )
        }
        method::READINESS_STATUS => reply(capability(&integration.readiness)?.status(signal).await),
        method::COMMANDS_DISCOVER => {
            let commands = capability(&integration.commands)?;
            let request: CommandDiscovery = integration_request(request)?;
            reply(commands.discover(&request.project_path, signal).await)
        }
        method::FORKING_FORK => {
            let facet = capability(&integration.forking)?;
            let mut request: AgentNativeForkRequest = integration_request(request)?;
            request.signal = signal;
            reply(facet.fork(request, None).await)
        }
        method::FORKING_DISCARD => reply_void(
            capability(&integration.forking)?
                .discard(integration_request(request)?, signal, None)
                .await,
        ),
        method::STEERING_CAPTURE_TARGET => reply(
            capability(&integration.steering)?
                .capture_target(integration_request(request)?, options(signal))
                .await,
        ),
        method::STEERING_STEER => reply(
            capability(&integration.steering)?
                .steer(integration_request(request)?, options(signal))
                .await,
        ),
        method::ENDPOINTS_VALIDATE => reply_void(
            capability(&integration.endpoints)?
                .validate(integration_request(request)?, None)
                .await,
        ),
        method::SINGLE_QUERY_RUN => {
            let facet = capability(&integration.single_query)?;
            let mut request: AgentSingleQueryRequest = integration_request(request)?;
            request.signal = AbortSignal::from_token(signal);
            reply(facet.run(request).await)
        }
        method::NATIVE_ACTIVITY_LAST_ACTIVITY => reply(
            capability(&integration.native_activity)?
                .last_activity(integration_request(request)?, signal)
                .await,
        ),
        method::NATIVE_SESSIONS_RESOLVE_NATIVE_SESSION
        | method::NATIVE_SESSIONS_DESCRIBE_SOURCE => {
            let facet = capability(&integration.native_sessions)?;
            let mut request: AgentHistoryImportRequest = integration_request(request)?;
            request.signal = signal;
            if method == method::NATIVE_SESSIONS_RESOLVE_NATIVE_SESSION {
                reply(facet.resolve_native_session(request).await)
            } else {
                reply(facet.describe_source(request).await)
            }
        }
        method::NATIVE_SESSIONS_RELEASE => {
            let facet = capability(&integration.native_sessions)?;
            let mut request: AgentNativeSessionReleaseRequest = integration_request(request)?;
            request.request.signal = signal;
            reply_void(facet.release(request).await)
        }
        method::CONFIGURATION_VALIDATION_VALIDATE => reply_void(
            capability(&integration.configuration_validation)?
                .validate(integration_request(request)?, None)
                .await,
        ),
        method::SESSION_CONFIGURATION_APPLY => {
            let facet = capability(&integration.session_configuration)?;
            let SessionConfigurationArgs {
                args: (id, configuration, previous),
            } = integration_request(request)?;
            reply_void(facet.apply(&id, configuration, previous, None).await)
        }
        method::PROJECT_PATH_UPDATES_PREPARE => reply(
            capability(&integration.project_path_updates)?
                .prepare(integration_request(request)?, None)
                .await,
        ),
        method::PROJECT_PATH_UPDATES_COMMIT => reply_void(
            capability(&integration.project_path_updates)?
                .commit(integration_request(request)?, options(signal))
                .await,
        ),
        method::PROJECT_PATH_UPDATES_ROLLBACK => reply_void(
            capability(&integration.project_path_updates)?
                .rollback(integration_request(request)?, options(signal))
                .await,
        ),
        method::USAGE_HISTORY_READ => {
            let facet = capability(&integration.usage_history)?;
            let mut request: AgentUsageReadRequest = integration_request(request)?;
            request.signal = Some(AbortSignal::from_token(signal));
            reply(facet.read(request).await)
        }
        method::CLI_UPDATES_STATUS => {
            let facet = capability(&integration.cli_updates)?;
            let mut request: AgentCliUpdateStatusRequest = integration_request(request)?;
            request.signal = Some(signal);
            reply(facet.status(request).await)
        }
        method::CLI_UPDATES_START_UPDATE => {
            reply(capability(&integration.cli_updates)?.start_update().await)
        }
        method::CREDENTIALS_RESOLVE => Err(rejected("Credential resolution is controller-owned")),
        method::CALLS_RECONCILE => Err(rejected("Call reconciliation belongs to the RPC layer")),
        _ => Err(unknown_method(method)),
    }
}

fn capability<T>(value: &Option<T>) -> Result<&T, SessionError> {
    value.as_ref().ok_or_else(|| {
        shared_error(AgentCallError::with_code(
            AgentDeliveryOutcome::Rejected,
            "Integration capability unavailable",
            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
        ))
    })
}

fn integration_request<T: DeserializeOwned>(value: &Opaque) -> Result<T, SessionError> {
    decode_opaque(value).map_err(|_| rejected("Invalid integration request"))
}

fn reply_void(result: ExecutorResult<()>) -> RpcResult {
    result.map(|()| None).map_err(Rc::from)
}

async fn resolve_worker_integration(
    api: &dyn ExecutionRuntimeApi,
    integration_id: &str,
    signal: CancellationToken,
) -> Result<Rc<AgentIntegration>, SessionError> {
    api.get_agent_integration(integration_id, options(signal))
        .await
        .map_err(|error| {
            if error.is::<UnknownAgentIntegration>() {
                shared_error(AgentCallError::with_code(
                    AgentDeliveryOutcome::NotDispatched,
                    "Unknown integration",
                    AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                ))
            } else {
                Rc::from(error)
            }
        })
}

fn producer_resume_requests(request: &Value) -> Result<Vec<(String, u64)>, SessionError> {
    let invalid = || rejected("Invalid producer resume request");
    let entries = request["bindings"].as_array().ok_or_else(invalid)?;
    let mut requests = Vec::new();
    for entry in entries {
        let binding = &entry["binding"];
        let present = match binding {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(_) => as_number(binding).is_some_and(|number| number != 0.0),
            Value::String(value) => !value.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        };
        let seq = as_number(&entry["acknowledgedSeq"])
            .filter(|seq| is_safe_integer(*seq) && *seq >= 0.0)
            .filter(|_| present)
            .ok_or_else(invalid)?;
        if let Some(id) = binding["id"].as_str() {
            requests.push((id.to_owned(), seq as u64));
        }
    }
    Ok(requests)
}

fn decode<T: DeserializeOwned>(request: &Value) -> Result<T, serde_json::Error> {
    T::deserialize(request)
}

pub(crate) fn decode_opaque<T: DeserializeOwned>(request: &Opaque) -> Result<T, serde_json::Error> {
    // Opaque keeps JavaScript numbers as doubles; its wire form writes integral fields without ".0".
    garcon_js::json::from_slice_in_transcript_envelope(&garcon_js::json::to_vec(request)?)
}

fn options(signal: CancellationToken) -> Option<ExecutorCallOptions> {
    Some(ExecutorCallOptions {
        signal: Some(signal),
        ..Default::default()
    })
}

pub(crate) fn reply<T: Serialize>(value: ExecutorResult<T>) -> RpcResult {
    let value = value.map_err(Rc::from)?;
    let bytes = garcon_js::json::to_vec(&value).map_err(shared_error)?;
    Ok(Some(
        garcon_js::json::from_slice_in_transcript_envelope::<Opaque>(&bytes)
            .map_err(shared_error)?,
    ))
}

pub(crate) fn shared_error(error: impl std::error::Error + 'static) -> SessionError {
    Rc::new(error)
}

pub(crate) fn not_dispatched(message: &str) -> SessionError {
    shared_error(AgentCallError::new(
        AgentDeliveryOutcome::NotDispatched,
        message,
    ))
}

fn rejected(message: &str) -> SessionError {
    shared_error(AgentCallError::new(AgentDeliveryOutcome::Rejected, message))
}

fn unknown_method(method: &str) -> SessionError {
    shared_error(AgentCallError::with_code(
        AgentDeliveryOutcome::NotDispatched,
        format!("Unknown executor RPC method: {method}"),
        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
    ))
}

pub(crate) fn describe(info: &ExecutorInfo, integrations: &[Rc<AgentIntegration>]) -> RpcResult {
    let integrations = integrations
        .iter()
        .map(|integration| IntegrationManifest::from_integration(integration))
        .collect::<ExecutorResult<_>>();
    reply(integrations.map(|integrations| ExecutorDescription {
        info: info.clone(),
        integrations,
    }))
}

#[cfg(test)]
mod tests;
