use garcon_base::subscription::Subscription;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_interface::execution::{
    AgentExecutionHandle, AgentExecutionResumeRequest, AgentExecutionStartRequest,
};
use garcon_interface::execution_runtime::{ExecutionRuntimeApi, ExecutorInfo};
use garcon_interface::files::{ExecutionFileEntry, ExecutionFileTarget};
use garcon_interface::integration::AgentIntegration;
use garcon_interface::producer::{AgentPermissionRespondRequest, AgentProducerBindRequest};
use garcon_interface::resources::{AgentProducerBinding, ExecutorCallOptions, ExecutorResult};
use garcon_js::{
    is_safe_integer,
    json::{Opaque, as_number},
};
use garcon_link::file_protocol::{decode_file_text, invalid_file_data, validate_file_rpc_request};
use garcon_link::message_session::SessionError;
use garcon_link::rpc::{ExecutorRpc, ObserveUndeliveredReply, RpcResult};
use garcon_link::rpc_admission::RpcAdmissionBudgets;
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::{
    ExecutorDescription, ExecutorRpcRequest, IntegrationManifest, RpcContinuity, RpcMethod,
};
use garcon_link::script_protocol::{
    decode_request as decode_script_request, encode_reply as encode_script_reply,
};
use garcon_runtime::agents::integration_registry::UnknownAgentIntegration;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::browser_rpc_server::{BrowserFrameRoute, BrowserRpcServer};
use crate::git_rpc_server::GitRpcServer;
use crate::history_rpc_server::HistoryRpcServer;
use crate::producer_relay::{LaunchRequest, ProducerRelay, ProducerRelaySession, RelayIntegration};
use crate::terminal_rpc_server::TerminalRpcServer;
use crate::worker::ExecutorApi;

struct BulkSession {
    history: Rc<HistoryRpcServer>,
    frames: Rc<BrowserFrameRoute>,
}

impl BulkSession {
    fn dispose(&self, browser: &BrowserRpcServer) {
        self.history.dispose();
        browser.end_frames(&self.frames);
    }
}

#[derive(Default)]
pub(crate) struct WorkerRpcTasks {
    pub(crate) handlers: TaskTracker,
    pub(crate) admission: Rc<RpcAdmissionBudgets>,
    pub(crate) history_readers: RefCell<HashMap<String, TaskTracker>>,
}

pub(crate) struct ExecutorRpcServer {
    api: Rc<ExecutorApi>,
    primary: Weak<ExecutorRpc>,
    relay: Rc<ProducerRelay>,
    producer_session: ProducerRelaySession,
    terminals: Rc<TerminalRpcServer>,
    browser: BrowserRpcServer,
    git: GitRpcServer,
    bulk_sessions: RefCell<HashMap<String, Rc<BulkSession>>>,
    tasks: Rc<WorkerRpcTasks>,
    exports: crate::script_exports::ScriptExports,
    disposed: Cell<bool>,
    unsubscribe: RefCell<Vec<Subscription>>,
}

impl ExecutorRpcServer {
    pub(crate) fn new(
        api: Rc<ExecutorApi>,
        primary: &Rc<ExecutorRpc>,
        relay: Rc<ProducerRelay>,
        tasks: Rc<WorkerRpcTasks>,
        exports: crate::script_exports::ScriptExports,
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
            browser: BrowserRpcServer::new(api.browser(), primary),
            git: GitRpcServer::new(api.clone()),
            bulk_sessions: RefCell::default(),
            api,
            primary: Rc::downgrade(primary),
            relay,
            producer_session,
            tasks,
            exports,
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
                            .handle(RpcMethod::TerminalsDetach, &request)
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
            let session = Rc::new(BulkSession {
                history: Rc::new(HistoryRpcServer::new(self.tasks.clone())),
                frames: BrowserFrameRoute::new(endpoint),
            });
            self.bulk_sessions
                .borrow_mut()
                .insert(endpoint.transport.id.clone(), Rc::clone(&session));
            let failure = endpoint.transport.on_failure(Rc::new({
                let server = Rc::downgrade(self);
                let id = endpoint.transport.id.clone();
                move |_| {
                    if let Some(server) = server.upgrade() {
                        let session = server.bulk_sessions.borrow_mut().remove(&id);
                        if let Some(session) = session {
                            session.dispose(&server.browser);
                        }
                    }
                }
            }));
            endpoint.retain_subscription(failure);
            Some(session)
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
        self.browser.disconnect();
    }

    pub(crate) fn dispose(&self) {
        if self.disposed.replace(true) {
            return;
        }
        self.relay.suspend(&self.producer_session);
        drop(self.unsubscribe.take());
        self.disconnect_terminals();
        for (_, session) in self.bulk_sessions.take() {
            session.dispose(&self.browser);
        }
        if let Some(primary) = self.primary.upgrade() {
            primary.retire_unknown();
        }
    }

    async fn handle(
        &self,
        call: &ExecutorRpcRequest,
        signal: CancellationToken,
        bulk: Option<&Rc<BulkSession>>,
        observe: ObserveUndeliveredReply,
    ) -> RpcResult {
        if self.tasks.handlers.is_closed() {
            return Err(not_dispatched("Worker is shutting down"));
        }
        if signal.is_cancelled()
            || self.disposed.get() && call.method.continuity() != RpcContinuity::Journaled
        {
            return Err(not_dispatched(
                "Worker session retired or request cancelled",
            ));
        }
        let _admitted = self.tasks.handlers.token();
        let method = call.method;
        let request = &call.request;
        match method {
            RpcMethod::ExecutorDescribe => {
                let info = self.api.get_info(options(signal)).await.map_err(Rc::from)?;
                describe(&info, &self.api.integrations())
            }
            RpcMethod::ScriptExportWrite | RpcMethod::ScriptExportRemove => {
                use crate::script_exports::Operation;
                use garcon_link::rpc_protocol::{
                    ScriptExportPublished, ScriptExportRemove, ScriptExportWrite,
                };
                if bulk.is_none() || !call.integration_id.is_empty() {
                    return Err(rejected("Script exports require executor bulk transport"));
                }
                let operation = if method == RpcMethod::ScriptExportWrite {
                    let piece: ScriptExportWrite = decode(request.as_value())
                        .map_err(|_| rejected("Invalid script export piece"))?;
                    Operation::Write {
                        name: piece.name,
                        offset: piece.offset.get(),
                        data: piece.data.into(),
                        last: piece.last,
                    }
                } else {
                    let input: ScriptExportRemove = integration_request(request)?;
                    Operation::Remove { name: input.name }
                };
                let written = match &operation {
                    Operation::Write { name, .. } => Some(name.clone()),
                    Operation::Remove { .. } => None,
                };
                let published = self
                    .exports
                    .run(operation)
                    .await
                    .map_err(|_| rejected("Cannot update script export file"))?;
                if let Some(name) = written {
                    if signal.is_cancelled() {
                        if self.exports.run(Operation::Remove { name }).await.is_err()
                            && published.is_some()
                        {
                            return Err(shared_error(AgentCallError::new(
                                AgentDeliveryOutcome::Unknown,
                                "Cannot confirm removal of cancelled script export",
                            )));
                        }
                        return Err(rejected("Script export cancelled"));
                    }
                    let exports = self.exports.clone();
                    observe(Rc::new(move || {
                        let exports = exports.clone();
                        let name = name.clone();
                        tokio::spawn(async move {
                            let _ = exports.run(Operation::Remove { name }).await;
                        });
                    }));
                }
                match published {
                    None => Ok(None),
                    Some((path, expires)) => reply(Ok(ScriptExportPublished {
                        path: path.to_string_lossy().into_owned(),
                        expires_at: expires
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                    })),
                }
            }
            RpcMethod::ScriptStep => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Script evaluation is an executor service"));
                }
                let request = decode_script_request(request)
                    .map_err(|_| rejected("Invalid script step request"))?;
                let reply = self
                    .api
                    .step_script(&self.api.info().instance_id, request, options(signal))
                    .await
                    .map_err(Rc::from)?;
                Ok(Some(encode_script_reply(&reply).map_err(shared_error)?))
            }
            RpcMethod::ControllerCliDescribe | RpcMethod::ControllerCliRequest => {
                Err(rejected("CLI dispatch is controller-owned"))
            }
            RpcMethod::CredentialsResolveDiscovery => {
                Err(rejected("Credential resolution is controller-owned"))
            }
            RpcMethod::ApiProvidersDiscoverModels => {
                let request = decode_opaque(request)
                    .map_err(|_| rejected("Invalid model discovery request"))?;
                reply(
                    self.api
                        .discover_api_provider_models(request, options(signal))
                        .await,
                )
            }
            RpcMethod::ProjectsInspect => {
                let request =
                    decode(request).map_err(|_| rejected("Invalid project inspection request"))?;
                reply(self.api.projects().inspect(request, options(signal)).await)
            }
            RpcMethod::ProjectsTicketProjectDefault => {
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
            RpcMethod::ProjectsResolveFileMentions => {
                let request =
                    decode(request).map_err(|_| rejected("Invalid file mention request"))?;
                reply(
                    self.api
                        .projects()
                        .resolve_file_mentions(request, options(signal))
                        .await,
                )
            }
            RpcMethod::TerminalsList
            | RpcMethod::TerminalsCreate
            | RpcMethod::TerminalsRename
            | RpcMethod::TerminalsTerminate
            | RpcMethod::TerminalsAttach
            | RpcMethod::TerminalsInput
            | RpcMethod::TerminalsResize
            | RpcMethod::TerminalsDetach => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Terminals are executor services"));
                }
                self.terminals.handle(method, request).await
            }
            RpcMethod::BrowserSubscribe
            | RpcMethod::BrowserList
            | RpcMethod::BrowserOpen
            | RpcMethod::BrowserClose
            | RpcMethod::BrowserNavigate
            | RpcMethod::BrowserControl
            | RpcMethod::BrowserDialog
            | RpcMethod::BrowserWatch
            | RpcMethod::BrowserInput
            | RpcMethod::BrowserResize
            | RpcMethod::BrowserAutomate => {
                if !call.integration_id.is_empty() {
                    return Err(rejected("Browser tabs are executor services"));
                }
                let frames = bulk.map(|session| Rc::clone(&session.frames));
                self.browser.handle(method, request, signal, frames).await
            }
            RpcMethod::HistoryOpen | RpcMethod::HistoryNext | RpcMethod::HistoryClose => {
                let integration = resolve_worker_integration(
                    self.api.as_ref(),
                    &call.integration_id,
                    signal.clone(),
                )
                .await?;
                let history = bulk.map(|session| &session.history).ok_or_else(|| {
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
            RpcMethod::ProducersBind
            | RpcMethod::ProducersClose
            | RpcMethod::ProducersResume
            | RpcMethod::ProducersCancelLaunch
            | RpcMethod::ExecutionStart
            | RpcMethod::ExecutionResume
            | RpcMethod::ExecutionAbort
            | RpcMethod::ExecutionRunningSessions
            | RpcMethod::CompactionCompact
            | RpcMethod::PermissionsRespond => self.handle_producer(call, signal, observe).await,
            RpcMethod::FilesIdentity
            | RpcMethod::FilesRevision
            | RpcMethod::FilesTree
            | RpcMethod::FilesBrowse
            | RpcMethod::FilesList
            | RpcMethod::FilesRead
            | RpcMethod::FilesSave
            | RpcMethod::FilesCreateDirectory => {
                if !call.integration_id.is_empty() {
                    return Err(shared_error(invalid_file_data()));
                }
                validate_file_rpc_request(method.as_str(), request).map_err(shared_error)?;
                self.handle_files(method, request, signal).await
            }
            RpcMethod::Git(_) | RpcMethod::Gh(_) if !call.integration_id.is_empty() => {
                Err(rejected("Git operations are executor services"))
            }
            RpcMethod::Git(method) => self.git.handle_git(method, request, signal).await,
            RpcMethod::Gh(method) => self.git.handle_gh(method, request, signal).await,
            RpcMethod::CatalogSnapshot
            | RpcMethod::SettingsMigrate
            | RpcMethod::LifecycleStart
            | RpcMethod::LifecycleStop
            | RpcMethod::AuthStatus
            | RpcMethod::AuthLaunchLogin
            | RpcMethod::AuthCompleteLogin
            | RpcMethod::AuthLoginStatus
            | RpcMethod::ReadinessStatus
            | RpcMethod::CommandsDiscover
            | RpcMethod::ForkingFork
            | RpcMethod::ForkingDiscard
            | RpcMethod::SteeringCaptureTarget
            | RpcMethod::SteeringSteer
            | RpcMethod::EndpointsValidate
            | RpcMethod::SingleQueryRun
            | RpcMethod::NativeAvailabilityCheck
            | RpcMethod::NativeActivityLastActivity
            | RpcMethod::NativeSessionsResolveNativeSession
            | RpcMethod::NativeSessionsDescribeSource
            | RpcMethod::NativeSessionsRelease
            | RpcMethod::ConfigurationValidationValidate
            | RpcMethod::SessionConfigurationApply
            | RpcMethod::ProjectPathUpdatesPrepare
            | RpcMethod::ProjectPathUpdatesCommit
            | RpcMethod::ProjectPathUpdatesRollback
            | RpcMethod::UsageHistoryRead
            | RpcMethod::CliUpdatesStatus
            | RpcMethod::CliUpdatesStartUpdate
            | RpcMethod::AgentProxyResolve
            | RpcMethod::CredentialsResolve
            | RpcMethod::CallsReconcile => {
                let integration = resolve_worker_integration(
                    self.api.as_ref(),
                    &call.integration_id,
                    signal.clone(),
                )
                .await?;
                handle_integration(
                    self.api.as_ref(),
                    integration.as_ref(),
                    method,
                    request,
                    signal,
                )
                .await
            }
        }
    }

    async fn handle_files(
        &self,
        method: RpcMethod,
        request: &Value,
        signal: CancellationToken,
    ) -> RpcResult {
        let files = self.api.files();
        let options = options(signal);
        let invalid = |_| shared_error(invalid_file_data());
        match method {
            RpcMethod::FilesTree => {
                reply(files.tree(decode(request).map_err(invalid)?, options).await)
            }
            RpcMethod::FilesBrowse => reply(
                files
                    .browse(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            RpcMethod::FilesList => {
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
            RpcMethod::FilesIdentity => reply(
                files
                    .identity(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            RpcMethod::FilesRevision => reply(
                files
                    .revision(decode(request).map_err(invalid)?, options)
                    .await,
            ),
            RpcMethod::FilesRead => {
                #[derive(Serialize)]
                struct Read {
                    path: String,
                    revision: String,
                    data: String,
                }
                reply(
                    files
                        .read_bounded(decode(request).map_err(invalid)?, options)
                        .await
                        .map(|result| Read {
                            path: result.path,
                            revision: result.revision,
                            data: STANDARD.encode(result.bytes),
                        }),
                )
            }
            RpcMethod::FilesSave => {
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
            RpcMethod::FilesCreateDirectory => reply(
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
        let method = call.method;
        let request = &call.request;
        let integration =
            resolve_worker_integration(self.api.as_ref(), &call.integration_id, signal.clone())
                .await?;
        let owner = RelayIntegration::from(integration.as_ref());
        let session = &self.producer_session;
        let invalid = |_| rejected("Invalid producer or execution request");
        match method {
            RpcMethod::ProducersBind => {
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
            RpcMethod::ProducersClose => {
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
            RpcMethod::ProducersCancelLaunch => {
                let (Some(binding), Some(run_id)) =
                    (request["binding"]["id"].as_str(), request["runId"].as_str())
                else {
                    return Err(rejected("Invalid launch cancellation request"));
                };
                self.relay.cancel_launch(&owner, binding, run_id);
                Ok(None)
            }
            RpcMethod::ProducersResume => {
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
            RpcMethod::ExecutionStart => {
                let request: AgentExecutionStartRequest =
                    decode_opaque(request).map_err(invalid)?;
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
            RpcMethod::ExecutionResume | RpcMethod::CompactionCompact => {
                let request: AgentExecutionResumeRequest =
                    decode_opaque(request).map_err(invalid)?;
                let producer_binding = request.context.producer_binding.clone();
                let run_id = request.context.run_id.clone();
                let launch = LaunchRequest {
                    producer_binding: &producer_binding,
                    run_id: &run_id,
                };
                if method == RpcMethod::CompactionCompact {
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
            RpcMethod::ExecutionAbort => reply(
                integration
                    .execution
                    .abort(decode_opaque(request).map_err(invalid)?, options(signal))
                    .await,
            ),
            RpcMethod::ExecutionRunningSessions => reply(
                integration
                    .execution
                    .running_sessions(options(signal))
                    .await,
            ),
            RpcMethod::PermissionsRespond => {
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
    api: &ExecutorApi,
    integration: &AgentIntegration,
    method: RpcMethod,
    request: &Opaque,
    signal: CancellationToken,
) -> RpcResult {
    use garcon_interface::{
        cli_updates::AgentCliUpdateStatusRequest,
        execution::{
            AgentConfigurationValidationRequest, AgentSessionConfiguration,
            AgentSessionConfigurationUpdate,
        },
        native_fork::AgentNativeForkRequest,
        native_history::{AgentHistoryImportRequest, AgentNativeSessionReleaseRequest},
        services::{AgentCatalogRequest, AgentSingleQueryRequest},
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
        RpcMethod::CatalogSnapshot => {
            let mut request: AgentCatalogRequest = integration_request(request)?;
            request.signal = signal;
            reply(integration.catalog.snapshot(request).await)
        }
        RpcMethod::SettingsMigrate => reply(
            integration
                .settings
                .migrate(integration_request(request)?)
                .await,
        ),
        RpcMethod::LifecycleStart => reply_void(integration.lifecycle.start().await),
        RpcMethod::LifecycleStop => reply_void(integration.lifecycle.stop().await),
        RpcMethod::AuthStatus => reply(capability(&integration.auth)?.status(signal).await),
        RpcMethod::AuthLaunchLogin => {
            let auth = capability(&integration.auth)?.login_capabilities();
            reply(capability(&auth.launch_login)?.launch_login().await)
        }
        RpcMethod::AuthCompleteLogin => {
            let auth = capability(&integration.auth)?.login_capabilities();
            let operation = capability(&auth.complete_login)?;
            let request: CompleteAuthLogin = integration_request(request)?;
            reply(
                operation
                    .complete_login(&request.session_id, &request.code)
                    .await,
            )
        }
        RpcMethod::AuthLoginStatus => {
            let auth = capability(&integration.auth)?.login_capabilities();
            let operation = capability(&auth.login_status)?;
            let request: AuthLoginStatus = integration_request(request)?;
            reply(
                operation
                    .login_status(request.expected_session_id.as_deref())
                    .await,
            )
        }
        RpcMethod::ReadinessStatus => {
            reply(capability(&integration.readiness)?.status(signal).await)
        }
        RpcMethod::CommandsDiscover => {
            let commands = capability(&integration.commands)?;
            let request: CommandDiscovery = integration_request(request)?;
            reply(commands.discover(&request.project_path, signal).await)
        }
        RpcMethod::ForkingFork => {
            let facet = capability(&integration.forking)?;
            let mut request: AgentNativeForkRequest = integration_request(request)?;
            if let Some(expected) = request.expected_project_path.as_deref() {
                let inspection = api
                    .projects()
                    .inspect(
                        garcon_interface::execution_runtime::ExecutionProjectInspectRequest {
                            project_path: request.project_path.clone(),
                            include_git_repository: None,
                        },
                        options(signal.clone()),
                    )
                    .await
                    .map_err(Rc::from)?;
                garcon_interface::native_fork::validate_fork_project(
                    &request.project_path,
                    expected,
                    inspection.resolution,
                )
                .map_err(shared_error)?;
            }
            request.signal = signal;
            reply(facet.fork(request, None).await)
        }
        RpcMethod::ForkingDiscard => reply_void(
            capability(&integration.forking)?
                .discard(integration_request(request)?, signal, None)
                .await,
        ),
        RpcMethod::SteeringCaptureTarget => reply(
            capability(&integration.steering)?
                .capture_target(integration_request(request)?, options(signal))
                .await,
        ),
        RpcMethod::SteeringSteer => reply(
            capability(&integration.steering)?
                .steer(integration_request(request)?, options(signal))
                .await,
        ),
        RpcMethod::EndpointsValidate => reply_void(
            capability(&integration.endpoints)?
                .validate(integration_request(request)?, None)
                .await,
        ),
        RpcMethod::SingleQueryRun => {
            let facet = capability(&integration.single_query)?;
            let mut request: AgentSingleQueryRequest = integration_request(request)?;
            request.signal = AbortSignal::from_token(signal);
            reply(facet.run(request).await)
        }
        RpcMethod::NativeAvailabilityCheck => {
            let mut request: AgentHistoryImportRequest = integration_request(request)?;
            request.signal = signal;
            reply(
                capability(&integration.native_availability)?
                    .availability(request)
                    .await,
            )
        }
        RpcMethod::NativeActivityLastActivity => reply(
            capability(&integration.native_activity)?
                .last_activity(integration_request(request)?, signal)
                .await,
        ),
        RpcMethod::NativeSessionsResolveNativeSession | RpcMethod::NativeSessionsDescribeSource => {
            let facet = capability(&integration.native_sessions)?;
            let mut request: AgentHistoryImportRequest = integration_request(request)?;
            request.signal = signal;
            if method == RpcMethod::NativeSessionsResolveNativeSession {
                reply(facet.resolve_native_session(request).await)
            } else {
                reply(facet.describe_source(request).await)
            }
        }
        RpcMethod::NativeSessionsRelease => {
            let facet = capability(&integration.native_sessions)?;
            let mut request: AgentNativeSessionReleaseRequest = integration_request(request)?;
            request.request.signal = signal;
            reply_void(facet.release(request).await)
        }
        RpcMethod::ConfigurationValidationValidate => {
            let input: AgentConfigurationValidationRequest = integration_request(request)?;
            reply_void(
                capability(&integration.configuration_validation)?
                    .validate(input.configuration, input.agent_session_id.as_deref(), None)
                    .await,
            )
        }
        RpcMethod::SessionConfigurationApply => {
            let facet = capability(&integration.session_configuration)?;
            let SessionConfigurationArgs {
                args: (id, configuration, previous),
            } = integration_request(request)?;
            reply_void(facet.apply(&id, configuration, previous, None).await)
        }
        RpcMethod::ProjectPathUpdatesPrepare => reply(
            capability(&integration.project_path_updates)?
                .prepare(integration_request(request)?, None)
                .await,
        ),
        RpcMethod::ProjectPathUpdatesCommit => reply_void(
            capability(&integration.project_path_updates)?
                .commit(integration_request(request)?, options(signal))
                .await,
        ),
        RpcMethod::ProjectPathUpdatesRollback => reply_void(
            capability(&integration.project_path_updates)?
                .rollback(integration_request(request)?, options(signal))
                .await,
        ),
        RpcMethod::UsageHistoryRead => {
            let facet = capability(&integration.usage_history)?;
            let mut request: AgentUsageReadRequest = integration_request(request)?;
            request.signal = Some(AbortSignal::from_token(signal));
            reply(facet.read(request).await)
        }
        RpcMethod::CliUpdatesStatus => {
            let facet = capability(&integration.cli_updates)?;
            let mut request: AgentCliUpdateStatusRequest = integration_request(request)?;
            request.signal = Some(signal);
            reply(facet.status(request).await)
        }
        RpcMethod::CliUpdatesStartUpdate => {
            reply(capability(&integration.cli_updates)?.start_update().await)
        }
        RpcMethod::AgentProxyResolve => Err(rejected("Agent proxy resolution is controller-owned")),
        RpcMethod::CredentialsResolve => Err(rejected("Credential resolution is controller-owned")),
        RpcMethod::CallsReconcile => Err(rejected("Call reconciliation belongs to the RPC layer")),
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

pub(crate) fn reply_void(result: ExecutorResult<()>) -> RpcResult {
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

fn unknown_method(method: RpcMethod) -> SessionError {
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
