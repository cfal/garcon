use std::cell::{Cell, RefCell};
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use futures::future::{LocalBoxFuture, join_all};
use garcon_base::errors::abort_error;
use garcon_base::event_loop_stalls::{ActivityTracker, EventLoopStallOptions};
use garcon_base::listener_set::ListenerSet;
use garcon_base::log::{Logger, create_logger};
use garcon_base::path_boundary::ProtectedRoots;
use garcon_base::private_file::{self, host_protected_paths};
use garcon_base::sensitive::SensitiveString;
use garcon_base::shutdown_signal::ShutdownSignal;
use garcon_base::subscription::Subscription;
use garcon_base::workspace_lease::{WorkspaceLeaseOptions, acquire_workspace_lease};
use garcon_contract::api_providers::{ApiProviderModelDiscoveryResponse, ModelDiscoveryKind};
use garcon_contract::cli_runtime_paths::executor_data_directory;
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_contract::git_execution::GitExecutorScope;
use garcon_contract::script::{ScriptStepReply, ScriptStepRequest};
use garcon_interface::browser::ExecutionBrowserService;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_interface::execution_runtime::{
    ApiProviderDiscoveryCredential, ApiProviderDiscoveryCredentialReply,
    ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
    ExecutorAvailability, ExecutorInfo, ExecutorServices,
};
use garcon_interface::files::ExecutionFilesService;
use garcon_interface::git::{ExecutionGhService, ExecutionGitService};
use garcon_interface::host::AgentResolvedCredential;
use garcon_interface::integration::{AgentIntegration, AgentIntegrationDefinition};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_interface::terminals::ExecutionTerminalService;
use garcon_ipc::{Endpoint, RuntimeKind};
use garcon_js::{Number, json::Opaque};
use garcon_link::link_handshake::LinkRole;
use garcon_link::message_session::SessionError;
use garcon_link::rpc::{ExecutorRpc, ExecutorRpcContinuity, RpcCallOptions, own_rpc_error};
use garcon_link::rpc_connection::{ExecutorRpcConnection, RpcConnectionOptions};
use garcon_link::rpc_journal::RpcReplyJournal;
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::session_transport::SessionTransport;
use garcon_link::websocket_link::{
    ExecutorListenerTls, WebSocketLink, WebSocketLinkOptions, should_log_link_failure,
};
use garcon_runtime::ChildEnvironment;
use garcon_runtime::agents::integration_host::{
    IntegrationHostFactory, IntegrationHostFactoryOptions, ReadIntegrationEnvironment,
    ResolveIntegrationCredential, ResolveIntegrationCredentialRequest, ResolveIntegrationProxy,
};
use garcon_runtime::agents::integration_registry::IntegrationRegistry;
#[cfg(unix)]
use garcon_runtime::browser::{BrowserRuntime, BrowserRuntimeOptions};
use garcon_runtime::files::service::{FilesService, FilesServiceOptions};
use garcon_runtime::git::review_document_registry::GitReviewDocumentRegistry;
use garcon_runtime::git::runtime::{GitRuntime, GitRuntimeOptions};
use garcon_runtime::projects::project_service::ProjectService;
use garcon_runtime::providers::discovery::{
    ApiProviderDiscoveryProbe, discover_api_provider_models,
};
use garcon_runtime::scripts::ScriptWorker;
use garcon_runtime::terminals::runtime::{TerminalRuntime, TerminalService};
use garcon_runtime::terminals::terminal_manager::TerminalManagerOptions;
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::cli::{environment_home, environment_value};
use crate::cli_gateway::CliGateway;
use crate::default_agent_integrations::default_agent_integrations;
use crate::executor_rpc_server::{
    ExecutorRpcServer, WorkerRpcTasks, decode_opaque, describe, not_dispatched,
};
use crate::listener_secret::load_listener_secret;
use crate::managed_local::{ManagedLocalBootstrap, ManagedLocalOptions};
use crate::producer_relay::ProducerRelay;

mod script_probe;

pub(crate) enum WorkerConnection {
    Dial {
        url: String,
        secret: String,
    },
    Listen {
        port: u16,
        bind_address: String,
        tls: Option<ExecutorListenerTls>,
    },
}

pub(crate) struct ExecutorWorkerOptions {
    pub config_dir: String,
    pub project_base_path: String,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
    pub connection: WorkerConnection,
    pub advertised_url: Option<String>,
}

pub(crate) struct ExecutorOptions {
    pub executor_id: String,
    pub project_base_path: String,
    pub protected_roots: ProtectedRoots,
    pub terminal_runtime_id: Option<String>,
    pub user_shell: Option<String>,
    pub child_environment: Option<ChildEnvironment>,
    pub integrations: Option<ExecutorIntegrationOptions>,
}

pub(crate) type ResolveDiscoveryCredential =
    dyn Fn(
        ApiProviderDiscoveryRequest,
        CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<SensitiveString>>;

pub(crate) struct ExecutorIntegrationOptions {
    pub workspace_dir: String,
    pub resolve_proxy: Rc<ResolveIntegrationProxy>,
    pub resolve_credential: Rc<ResolveIntegrationCredential>,
    pub resolve_discovery_credential: Rc<ResolveDiscoveryCredential>,
}

type AvailabilityListener = dyn Fn(ExecutorAvailability);

#[derive(Default)]
struct ExecutorLifetime {
    disposed: Cell<bool>,
    listeners: ListenerSet<AvailabilityListener>,
}

impl ExecutorLifetime {
    fn available(&self, options: Option<&ExecutorCallOptions>) -> ExecutorResult<()> {
        if options
            .and_then(|opts| opts.signal.as_ref())
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(abort_error());
        }
        if self.disposed.get() {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Executor is disposed",
            )
            .into());
        }
        Ok(())
    }
}

pub(crate) struct ExecutorApi {
    info: ExecutorInfo,
    integrations: IntegrationRegistry,
    pub(crate) projects: Rc<ProjectService>,
    pub(crate) files: Rc<FilesService>,
    git: Rc<GitRuntime>,
    terminals: Rc<TerminalService>,
    terminal_runtime: TerminalRuntime,
    scripts: ScriptWorker,
    #[cfg(unix)]
    browser: BrowserRuntime,
    script_probe: script_probe::ScriptProbe,
    lifetime: Rc<ExecutorLifetime>,
    discovery_credentials: Option<Rc<ResolveDiscoveryCredential>>,
}

impl ExecutorApi {
    pub(crate) fn info(&self) -> &ExecutorInfo {
        &self.info
    }

    pub(crate) fn projects(&self) -> &dyn ExecutionProjectService {
        self.projects.as_ref()
    }

    pub(crate) fn files(&self) -> &dyn ExecutionFilesService {
        self.files.as_ref()
    }

    pub(crate) fn terminals(&self) -> Rc<dyn ExecutionTerminalService> {
        self.terminals.clone()
    }

    #[cfg(unix)]
    pub(crate) fn browser(&self) -> Option<Rc<dyn ExecutionBrowserService>> {
        Some(Rc::new(self.browser.clone()))
    }

    #[cfg(not(unix))]
    pub(crate) fn browser(&self) -> Option<Rc<dyn ExecutionBrowserService>> {
        None
    }

    pub(crate) fn integrations(&self) -> Vec<Rc<AgentIntegration>> {
        self.integrations.list()
    }

    fn dispose_services(&self) -> bool {
        if self.lifetime.disposed.replace(true) {
            return false;
        }
        self.script_probe.close();
        self.scripts.close();
        self.git.dispose();
        self.terminals.dispose();
        self.terminal_runtime.shutdown();
        #[cfg(unix)]
        self.browser.shutdown();
        let listeners = &self.lifetime.listeners;
        for listener in listeners.snapshot() {
            if listeners
                .iter_live()
                .any(|registered| Rc::ptr_eq(&registered, &listener))
            {
                listener(ExecutorAvailability::Disposed);
            }
        }
        listeners.clear();
        true
    }
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for ExecutorApi {
    fn id(&self) -> &str {
        &self.info.executor_id
    }

    fn availability(&self) -> ExecutorAvailability {
        if self.lifetime.disposed.get() {
            ExecutorAvailability::Disposed
        } else {
            ExecutorAvailability::Ready
        }
    }

    async fn get_info(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        self.lifetime.available(options.as_ref())?;
        let mut info = self.info.clone();
        info.services.script_evaluation = self
            .script_probe
            .refresh(
                options.as_ref().and_then(|options| options.signal.as_ref()),
                garcon_eval_client::probe_with_cancel,
            )
            .await
            .ok_or_else(abort_error)?;
        self.lifetime.available(options.as_ref())?;
        Ok(info)
    }

    async fn step_script(
        &self,
        expected_instance_id: &str,
        request: ScriptStepRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ScriptStepReply> {
        if self.info.instance_id != expected_instance_id {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "The executor restarted before the script step was sent.",
            )
            .into());
        }
        self.lifetime.available(options.as_ref())?;
        if !self.script_probe.ready() {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Script evaluation is unavailable.",
            )
            .into());
        }
        let reply = self.scripts.step(request, options).await;
        if let Err(error) = &reply
            && garcon_link::script_protocol::evaluator_unavailable(error.as_ref())
        {
            self.script_probe.invalidate();
        }
        reply
    }

    async fn get_agent_integration(
        &self,
        agent_id: &str,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.lifetime.available(options.as_ref())?;
        self.integrations.require(agent_id)
    }

    async fn get_project_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.lifetime.available(options.as_ref())?;
        Ok(self.projects.clone())
    }

    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        self.lifetime.available(options.as_ref())?;
        let api_key = match (&request.credential, request.target.model_discovery) {
            (ApiProviderDiscoveryCredential::None, _) | (_, ModelDiscoveryKind::None) => None,
            (
                ApiProviderDiscoveryCredential::Saved { .. }
                | ApiProviderDiscoveryCredential::Draft { .. },
                _,
            ) => {
                let resolve = self.discovery_credentials.clone().ok_or_else(|| {
                    AgentCallError::new(
                        AgentDeliveryOutcome::Rejected,
                        "Provider credentials are unavailable on this executor",
                    )
                })?;
                let signal = options
                    .as_ref()
                    .and_then(|options| options.signal.clone())
                    .unwrap_or_default();
                match resolve(request.clone(), signal).await {
                    Ok(key) => Some(key),
                    Err(error) => {
                        return Ok(ApiProviderModelDiscoveryResponse {
                            success: false,
                            models: None,
                            error: Some(error.to_string()),
                        });
                    }
                }
            }
        };
        discover_api_provider_models(
            ApiProviderDiscoveryProbe {
                target: request.target,
                api_key,
            },
            options,
        )
        .await
    }

    async fn get_files_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.lifetime.available(options.as_ref())?;
        Ok(self.files.clone())
    }

    async fn get_git_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        self.lifetime.available(options.as_ref())?;
        Ok(self.git.clone())
    }

    async fn get_gh_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.lifetime.available(options.as_ref())?;
        Ok(self.git.clone())
    }

    async fn get_terminal_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        self.lifetime.available(options.as_ref())?;
        Ok(self.terminals())
    }

    async fn get_browser_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionBrowserService>> {
        self.lifetime.available(options.as_ref())?;
        self.browser()
            .ok_or_else(|| crate::browser_rpc_server::browser_unsupported().into())
    }

    fn on_availability_changed(&self, listener: Rc<AvailabilityListener>) -> Subscription {
        self.lifetime.listeners.subscribe_unique(listener)
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        let first = self.dispose_services();
        self.script_probe.join().await;
        if first {
            self.scripts.close_and_join().await;
            let log = &create_logger("executor");
            join_all(
                self.integrations
                    .list()
                    .into_iter()
                    .map(|integration| async move {
                        if let Err(error) = integration.lifecycle.stop().await {
                            log.error(&format!(
                                "Failed to stop integration {}: {error}",
                                integration.descriptor.id
                            ));
                        }
                    }),
            )
            .await;
        }
        Ok(())
    }
}

pub(crate) struct Executor {
    api: Rc<ExecutorApi>,
}

impl Executor {
    fn build_unstarted(
        options: ExecutorOptions,
        definitions: &[&dyn AgentIntegrationDefinition],
        coordination: &WorkerCoordination,
    ) -> ExecutorResult<Self> {
        let instance_id = Uuid::new_v4().to_string();
        let discovery_credentials = options
            .integrations
            .as_ref()
            .map(|integrations| integrations.resolve_discovery_credential.clone());
        let integrations = match options.integrations {
            Some(integrations) => {
                let host = IntegrationHostFactory::new(IntegrationHostFactoryOptions {
                    workspace_dir: integrations.workspace_dir,
                    executor_id: Some(options.executor_id.clone()),
                    instance_id: Some(instance_id.clone()),
                    resolve_proxy: integrations.resolve_proxy,
                    resolve_credential: integrations.resolve_credential,
                    read_environment: options.child_environment.as_ref().map(|environment| {
                        let environment = environment.clone();
                        Rc::new(move |name: &str| environment_value(&environment, name))
                            as Rc<ReadIntegrationEnvironment>
                    }),
                    logger_factory: None,
                });
                IntegrationRegistry::from_definitions(definitions, &host)?
            }
            None => IntegrationRegistry::from_instances([])?,
        };
        let lifetime: Rc<ExecutorLifetime> = Rc::default();
        let available = Rc::new({
            let lifetime = Rc::clone(&lifetime);
            move |options: Option<&ExecutorCallOptions>| lifetime.available(options)
        });
        let mut projects = ProjectService::new(&options.project_base_path, available.clone())?
            .with_protected_roots(options.protected_roots.clone());
        if let Some(environment) = options.child_environment.clone() {
            projects = projects.with_child_environment(environment);
        }
        let home_directory = options
            .child_environment
            .as_ref()
            .and_then(|environment| environment_home(environment))
            .map(|home| {
                let cwd = std::env::current_dir()?;
                Ok::<_, std::io::Error>(garcon_js::path::native::resolve(
                    &cwd.to_string_lossy(),
                    &[&home],
                ))
            })
            .transpose()?;
        let files = FilesService::new(FilesServiceOptions {
            coordination: coordination.files.clone(),
            executor_id: options.executor_id.clone(),
            project_base_path: options.project_base_path.clone(),
            protected_roots: options.protected_roots.clone(),
            home_directory,
            assert_available: Some(available.clone()),
            ..Default::default()
        });
        let mut terminal_options = TerminalManagerOptions::new(options.project_base_path);
        terminal_options.terminal_runtime_id = options.terminal_runtime_id;
        terminal_options.user_shell = options.user_shell;
        terminal_options.child_environment = options.child_environment.clone();
        #[cfg(unix)]
        let browser = BrowserRuntime::new({
            let mut browser_options = BrowserRuntimeOptions::new(
                terminal_options
                    .terminal_runtime_id
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            );
            browser_options.environment = options.child_environment.clone();
            browser_options
        });
        let terminal_runtime = TerminalRuntime::new(terminal_options);
        let terminals = Rc::new(terminal_runtime.service(&options.executor_id)?);
        let git = Rc::new(GitRuntime::with_coordination(
            GitRuntimeOptions {
                protected_roots: options.protected_roots.clone(),
                scope: GitExecutorScope {
                    executor_id: options.executor_id.clone(),
                    instance_id: instance_id.clone(),
                },
                project_base_path: projects.project_base_path.clone(),
                child_environment: options.child_environment,
                review_registry: Some(Rc::new(GitReviewDocumentRegistry::new(Default::default()))),
                assert_available: Some(available),
            },
            coordination.git.clone(),
        ));
        let info = ExecutorInfo {
            executor_id: options.executor_id,
            instance_id,
            integration_ids: integrations
                .list()
                .iter()
                .map(|integration| integration.descriptor.id.clone())
                .collect(),
            project_base_path: projects.project_base_path.clone(),
            services: ExecutorServices {
                files: true,
                git: true,
                gh: true,
                terminals: true,
                directory_creation: files.can_create_directories(),
                browser: cfg!(unix),
                script_evaluation: false,
            },
        };
        let api = Rc::new(ExecutorApi {
            info,
            integrations,
            projects: Rc::new(projects),
            files: Rc::new(files),
            git,
            terminals,
            terminal_runtime,
            scripts: ScriptWorker::default(),
            #[cfg(unix)]
            browser,
            script_probe: script_probe::ScriptProbe::default(),
            lifetime,
            discovery_credentials,
        });
        Ok(Self { api })
    }

    pub(crate) async fn serve(
        options: ExecutorWorkerOptions,
        environment: Vec<(OsString, OsString)>,
    ) -> ExecutorResult<()> {
        Self::serve_with_gateway(
            options,
            environment,
            CancellationToken::new(),
            start_gateway,
            |url, advertised_url| {
                frame(
                    "executor-listening",
                    Listening {
                        url: url.as_str(),
                        advertised_url,
                    },
                );
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn serve_managed_local(
        options: ManagedLocalOptions,
        bootstrap: ManagedLocalBootstrap,
    ) -> ExecutorResult<()> {
        let signal = ShutdownSignal::register()?;
        let ManagedLocalBootstrap {
            url,
            secret,
            parent_exited,
        } = bootstrap;
        let mut link_options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
        link_options.no_tls = true;
        let link = WebSocketLink::new(link_options)?;
        serve_worker(
            Worker::managed_local(link, options),
            parent_exited,
            signal,
            async |_| None,
            async move |link| link.dial(&url).map_err(startup_link_error),
        )
        .await
    }

    async fn serve_with_gateway(
        options: ExecutorWorkerOptions,
        environment: Vec<(OsString, OsString)>,
        stop: CancellationToken,
        start_gateway: impl AsyncFnOnce(&Endpoint, &Rc<Worker>) -> ExecutorResult<CliGateway>,
        on_listening: impl FnOnce(&Url, Option<&str>) -> ExecutorResult<()>,
    ) -> ExecutorResult<()> {
        let signal = ShutdownSignal::register()?;
        let data_dir = executor_data_directory(&options.config_dir);
        private_file::async_directory_builder()
            .recursive(true)
            .create(&data_dir)
            .await?;
        let lease = acquire_workspace_lease(
            &data_dir,
            WorkspaceLeaseOptions {
                on_compromised: Some(Box::new({
                    let stop = stop.clone();
                    move |error| {
                        stop.cancel();
                        eprintln!("Executor storage lease was compromised: {error}");
                    }
                })),
                ..Default::default()
            },
        )
        .await?;
        let environment =
            crate::cli::Environment::from(environment).for_worker(&options.config_dir);
        let result = serve_leased(
            options,
            environment.into(),
            &lease.workspace_dir,
            stop,
            signal,
            start_gateway,
            on_listening,
        )
        .await;
        let release = lease.release().await.map_err(Box::<dyn Error>::from);
        result.and(release)
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.api.dispose_services();
    }
}

struct Serving {
    _subscriptions: [Subscription; 3],
    connection: Rc<ExecutorRpcConnection>,
    server: Rc<ExecutorRpcServer>,
}

enum WorkerRole {
    Standalone { child_environment: ChildEnvironment },
    ManagedLocal { user_shell: String },
}

#[derive(Default)]
struct WorkerCoordination {
    files: Rc<garcon_runtime::files::service::FileCoordination>,
    git: Rc<garcon_runtime::git::runtime::GitCoordination>,
}

struct Worker {
    coordination: WorkerCoordination,
    link: Rc<WebSocketLink>,
    role: WorkerRole,
    project_base_path: String,
    protected_roots: ProtectedRoots,
    data_dir: String,
    exports: crate::script_exports::ScriptExports,
    executor: RefCell<Option<Executor>>,
    serving: RefCell<Option<Serving>>,
    mismatched: RefCell<Option<Rc<ExecutorRpc>>>,
    relay: Rc<ProducerRelay>,
    journal: Rc<RpcReplyJournal>,
    rpc_tasks: Rc<WorkerRpcTasks>,
    activity: Rc<ActivityTracker>,
}

#[cfg(feature = "test-support")]
#[path = "worker_fixture.rs"]
pub mod testing;

impl Worker {
    fn new(
        link: Rc<WebSocketLink>,
        project_base_path: String,
        protected_roots: ProtectedRoots,
        data_dir: String,
        child_environment: ChildEnvironment,
    ) -> Rc<Self> {
        Self::with_role(
            link,
            WorkerRole::Standalone { child_environment },
            project_base_path,
            protected_roots,
            data_dir,
        )
    }

    fn managed_local(link: Rc<WebSocketLink>, options: ManagedLocalOptions) -> Rc<Self> {
        Self::with_role(
            link,
            WorkerRole::ManagedLocal {
                user_shell: options.user_shell,
            },
            options.project_base_path,
            host_protected_paths(&options.config_dir, Some(&options.workspace_dir)),
            options.workspace_dir,
        )
    }

    fn with_role(
        link: Rc<WebSocketLink>,
        role: WorkerRole,
        project_base_path: String,
        protected_roots: ProtectedRoots,
        data_dir: String,
    ) -> Rc<Self> {
        Rc::new(Self {
            coordination: WorkerCoordination::default(),
            link,
            role,
            project_base_path,
            protected_roots,
            exports: crate::script_exports::ScriptExports::start(Path::new(&data_dir)),
            data_dir,
            executor: RefCell::default(),
            serving: RefCell::default(),
            mismatched: RefCell::default(),
            relay: ProducerRelay::new(Default::default()),
            journal: RpcReplyJournal::new(Default::default()),
            rpc_tasks: Rc::default(),
            activity: Rc::new(ActivityTracker::default()),
        })
    }

    fn on_session(self: &Rc<Self>) -> Result<Subscription, SessionError> {
        let worker = Rc::downgrade(self);
        self.link.on_session(Rc::new(move |transport| {
            if let Some(worker) = worker.upgrade() {
                worker.install(transport)
            } else {
                Err(not_dispatched("Worker session retired"))
            }
        }))
    }

    fn install(self: &Rc<Self>, transport: Rc<SessionTransport>) -> Result<(), SessionError> {
        if let Some(prior) = self.serving.take() {
            prior.server.dispose();
        }
        if let Some(prior) = self.mismatched.take() {
            prior.retire_unknown();
        }
        let api = self
            .executor
            .borrow()
            .as_ref()
            .map(|executor| Rc::clone(&executor.api));
        let api = if let Some(api) = api {
            api
        } else {
            let executor = self
                .build_executor(&transport.executor_id)
                .map_err(Rc::from)?;
            let api = Rc::clone(&executor.api);
            self.executor.replace(Some(executor));
            api
        };
        if api.info().executor_id != transport.executor_id {
            let rpc = ExecutorRpc::new(transport, ExecutorRpcContinuity::default());
            rpc.handle(Rc::new(move |call, _, _, _| {
                let api = Rc::clone(&api);
                Box::pin(async move {
                    if call.method == RpcMethod::ExecutorDescribe {
                        describe(api.info(), &[])
                    } else {
                        Err(not_dispatched(
                            "Restart the worker to serve a different executor",
                        ))
                    }
                })
            }));
            rpc.activate();
            self.mismatched.replace(Some(rpc));
            return Ok(());
        }
        let connection = ExecutorRpcConnection::new(
            Rc::clone(&self.link),
            Rc::clone(&transport),
            RpcConnectionOptions {
                admission: Rc::clone(&self.rpc_tasks.admission),
                journal: Some(Rc::clone(&self.journal)),
                activity: Some(Rc::clone(&self.activity)),
                bulk_failed: Some(Rc::new(|failure| {
                    if failure
                        .failure
                        .retries
                        .checked_add(1)
                        .is_some_and(usize::is_power_of_two)
                    {
                        warn_frame("executor-bulk-failed", failure);
                    }
                })),
                ..Default::default()
            },
        )?;
        let server = ExecutorRpcServer::new(
            api,
            &connection.primary,
            Rc::clone(&self.relay),
            self.rpc_tasks.clone(),
            self.exports.clone(),
        );
        let endpoint = connection.on_endpoint(Rc::new({
            let server = Rc::downgrade(&server);
            move |endpoint| {
                if let Some(server) = server.upgrade() {
                    server.install(&endpoint)?;
                }
                Ok(())
            }
        }))?;
        let failure = transport.on_failure(Rc::new({
            let worker = Rc::downgrade(self);
            let connection = Rc::downgrade(&connection);
            move |_| {
                if let Some((worker, connection)) = worker.upgrade().zip(connection.upgrade()) {
                    let current = worker
                        .serving
                        .borrow()
                        .as_ref()
                        .is_some_and(|current| Rc::ptr_eq(&current.connection, &connection));
                    if current {
                        worker.serving.take();
                    }
                }
            }
        }));
        let availability = transport.on_availability(Rc::new({
            let executor_id = transport.executor_id.clone();
            let runtime_id = self.link.runtime_id.clone();
            let announced = matches!(self.role, WorkerRole::Standalone { .. });
            move |available| {
                if available && announced {
                    frame(
                        "executor-connected",
                        Connected {
                            executor_id: &executor_id,
                            runtime_id: &runtime_id,
                        },
                    );
                }
            }
        }));
        self.serving.replace(Some(Serving {
            _subscriptions: [endpoint, failure, availability],
            connection,
            server,
        }));
        Ok(())
    }

    fn build_executor(self: &Rc<Self>, named_executor_id: &str) -> ExecutorResult<Executor> {
        let (executor_id, user_shell, child_environment) = match &self.role {
            WorkerRole::Standalone { child_environment } => (
                named_executor_id.to_owned(),
                None,
                Some(Rc::clone(child_environment)),
            ),
            WorkerRole::ManagedLocal { user_shell } => {
                (LOCAL_EXECUTOR_ID.to_owned(), Some(user_shell.clone()), None)
            }
        };
        Executor::build_unstarted(
            ExecutorOptions {
                executor_id,
                project_base_path: self.project_base_path.clone(),
                protected_roots: self.protected_roots.clone(),
                terminal_runtime_id: Some(self.link.runtime_id.clone()),
                user_shell,
                child_environment,
                integrations: Some(self.integration_options()),
            },
            &default_agent_integrations(),
            &self.coordination,
        )
    }

    fn integration_options(self: &Rc<Self>) -> ExecutorIntegrationOptions {
        let worker = Rc::downgrade(self);
        let current = move || {
            worker.upgrade().and_then(|worker| {
                worker
                    .serving
                    .borrow()
                    .as_ref()
                    .map(|serving| serving.connection.clone())
            })
        };
        ExecutorIntegrationOptions {
            workspace_dir: self.data_dir.clone(),
            resolve_credential: Rc::new({
                let current = current.clone();
                move |request| Box::pin(resolve_credential(current(), request))
            }),
            resolve_discovery_credential: Rc::new({
                let current = current.clone();
                move |request, signal| {
                    Box::pin(resolve_discovery_credential(current(), request, signal))
                }
            }),
            resolve_proxy: Rc::new(move |agent, signal| {
                Box::pin(resolve_proxy(current(), agent, signal))
            }),
        }
    }
}

async fn resolve_proxy(
    connection: Option<Rc<ExecutorRpcConnection>>,
    agent: String,
    signal: CancellationToken,
) -> ExecutorResult<garcon_contract::provider_proxy::ProviderProxyPolicy> {
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let connection = connection.ok_or_else(|| {
        AgentCallError::new(
            AgentDeliveryOutcome::Rejected,
            "Executor controller is disconnected",
        )
    })?;
    let result = connection
        .primary
        .call(
            &agent,
            RpcMethod::AgentProxyResolve,
            Opaque::from_value(json!({})),
            RpcCallOptions {
                signal: Some(signal.clone()),
                ..Default::default()
            },
        )
        .await;
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let unavailable = || {
        AgentCallError::new(
            AgentDeliveryOutcome::Rejected,
            "Agent proxy settings are unavailable",
        )
    };
    let reply = result.map_err(|_| unavailable())?.ok_or_else(unavailable)?;
    decode_opaque(&reply).map_err(|_| unavailable().into())
}

async fn resolve_credential(
    connection: Option<Rc<ExecutorRpcConnection>>,
    request: ResolveIntegrationCredentialRequest,
) -> ExecutorResult<Option<AgentResolvedCredential>> {
    if request.signal.is_cancelled() {
        return Err(abort_error());
    }
    let connection = connection.ok_or_else(|| {
        AgentCallError::new(
            AgentDeliveryOutcome::NotDispatched,
            "Executor controller is disconnected",
        )
    })?;
    let signal = request.signal.clone();
    let value = connection
        .primary
        .call(
            &request.agent_id,
            RpcMethod::CredentialsResolve,
            Opaque::from_value(json!({"reference": request.reference})),
            RpcCallOptions {
                signal: Some(request.signal),
                ..Default::default()
            },
        )
        .await;
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let value = value.map_err(own_rpc_error)?;
    Ok(value
        .as_ref()
        .map(decode_opaque::<Option<AgentResolvedCredential>>)
        .transpose()
        .map_err(|_| "Invalid provider credential reply")?
        .flatten())
}

async fn resolve_discovery_credential(
    connection: Option<Rc<ExecutorRpcConnection>>,
    request: ApiProviderDiscoveryRequest,
    signal: CancellationToken,
) -> ExecutorResult<SensitiveString> {
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let connection = connection.ok_or_else(|| {
        AgentCallError::new(
            AgentDeliveryOutcome::NotDispatched,
            "Executor controller is disconnected",
        )
    })?;
    let value = connection
        .primary
        .call(
            "",
            RpcMethod::CredentialsResolveDiscovery,
            Opaque::from_value(serde_json::to_value(&request)?),
            RpcCallOptions {
                signal: Some(signal.clone()),
                ..Default::default()
            },
        )
        .await;
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let reply = value
        .map_err(own_rpc_error)?
        .as_ref()
        .map(decode_opaque::<ApiProviderDiscoveryCredentialReply>)
        .transpose()
        .map_err(|_| "Invalid provider credential reply")?
        .ok_or("Invalid provider credential reply")?;
    Ok(SensitiveString::new(reply.api_key))
}

async fn start_gateway(endpoint: &Endpoint, worker: &Rc<Worker>) -> ExecutorResult<CliGateway> {
    let worker = Rc::downgrade(worker);
    CliGateway::start(
        endpoint,
        Rc::new(move || {
            worker.upgrade().and_then(|worker| {
                worker
                    .serving
                    .borrow()
                    .as_ref()
                    .map(|serving| Rc::clone(&serving.connection))
            })
        }),
    )
    .await
}

async fn serve_leased(
    options: ExecutorWorkerOptions,
    child_environment: ChildEnvironment,
    data_dir: &Path,
    stop: CancellationToken,
    signal: ShutdownSignal,
    start_gateway: impl AsyncFnOnce(&Endpoint, &Rc<Worker>) -> ExecutorResult<CliGateway>,
    on_listening: impl FnOnce(&Url, Option<&str>) -> ExecutorResult<()>,
) -> ExecutorResult<()> {
    let data_dir = data_dir.to_string_lossy();
    let endpoint =
        match Endpoint::resolve(Path::new(&options.config_dir), RuntimeKind::Executor).await {
            Err(error @ garcon_ipc::Error::PathTooLong { .. }) => return Err(error.into()),
            endpoint => endpoint,
        };
    let secret = match &options.connection {
        WorkerConnection::Dial { secret, .. } => secret.clone(),
        WorkerConnection::Listen { .. } => load_listener_secret(&data_dir).await?,
    };
    let mut link_options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
    link_options.no_tls = options.no_tls;
    link_options.allow_unverified_tls = options.allow_unverified_tls;
    let link = WebSocketLink::new(link_options)?;
    let worker = Worker::new(
        link,
        options.project_base_path,
        host_protected_paths(&options.config_dir, None),
        data_dir.to_string(),
        child_environment,
    );
    let (connection, advertised_url) = (options.connection, options.advertised_url);
    serve_worker(
        worker,
        stop,
        signal,
        async move |worker| match async { start_gateway(&endpoint?, worker).await }.await {
            Ok(gateway) => Some(gateway),
            Err(error) => {
                warn_frame(
                    "executor-cli-unavailable",
                    serde_json::json!({ "message": error.to_string() }),
                );
                None
            }
        },
        async move |link| -> ExecutorResult<()> {
            match connection {
                WorkerConnection::Listen {
                    port,
                    bind_address,
                    tls,
                } => {
                    let url = link
                        .listen(port, &bind_address, tls)
                        .await
                        .map_err(startup_link_error)?;
                    let mut url = Url::parse(&url)?;
                    if bind_address == "0.0.0.0" {
                        url.set_host(Some(&bind_address))?;
                    }
                    on_listening(&url, advertised_url.as_deref())?;
                }
                WorkerConnection::Dial { url, .. } => {
                    link.dial(&url).map_err(startup_link_error)?;
                    frame(
                        "executor-started",
                        serde_json::json!({ "direction": "executor-connects" }),
                    );
                }
            }
            Ok(())
        },
    )
    .await
}

async fn serve_worker(
    worker: Rc<Worker>,
    stop: CancellationToken,
    signal: ShutdownSignal,
    start_gateway: impl AsyncFnOnce(&Rc<Worker>) -> Option<CliGateway>,
    connect: impl AsyncFnOnce(&Rc<WebSocketLink>) -> ExecutorResult<()>,
) -> ExecutorResult<()> {
    let link = Rc::clone(&worker.link);
    let stop_monitor = worker.activity.monitor_event_loop_stalls(
        |stall| {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Stalled {
                stall_ms: Number,
                heap_used_mb: u64,
                activities: Vec<String>,
            }
            warn_frame(
                "executor-event-loop-stalled",
                Stalled {
                    stall_ms: Number(stall.stall_ms),
                    heap_used_mb: stall.heap_used_mb,
                    activities: stall.activities,
                },
            )
        },
        EventLoopStallOptions::default(),
    );
    let gateway = start_gateway(&worker).await;
    let link_error = link.on_error(Rc::new(|failure| {
        if should_log_link_failure(failure) {
            warn_frame("executor-unavailable", failure);
        }
    }));
    let link_closure = link.on_closure(Rc::new({
        let worker = Rc::downgrade(&worker);
        move |closure| {
            let diagnostics = worker.upgrade().and_then(|worker| {
                worker
                    .serving
                    .borrow()
                    .as_ref()
                    .map(|current| current.connection.diagnostics())
            });
            #[derive(Serialize)]
            struct Closed<'a> {
                #[serde(flatten)]
                closure: &'a garcon_link::websocket_link::LinkClosure,
                #[serde(flatten)]
                diagnostics: Option<garcon_link::rpc_connection::RpcConnectionDiagnostics>,
            }
            warn_frame(
                "executor-link-closed",
                Closed {
                    closure,
                    diagnostics,
                },
            );
        }
    }));
    let session = worker.on_session();
    let result = async {
        let _session = session.map_err(startup_link_error)?;
        connect(&link).await?;
        tokio::select! {
            () = stop.cancelled() => {}
            () = signal.wait() => {}
            () = link.wait_for_listener_failure() => {
                return Err("Executor link listener could not recover".into());
            }
        }
        Ok(())
    }
    .await;
    worker.rpc_tasks.handlers.close();
    stop_monitor();
    let gateway_cleanup = match gateway {
        Some(gateway) => gateway.dispose().await,
        None => Ok(()),
    };
    link.dispose().await;
    drop((link_error, link_closure));
    if let Some(serving) = worker.serving.take() {
        serving.server.dispose();
    }
    if let Some(rpc) = worker.mismatched.take() {
        rpc.retire_unknown();
    }
    worker.relay.dispose();
    worker.journal.dispose();
    let executor = worker.executor.take();
    let executor_cleanup = match executor {
        Some(executor) => executor.api.dispose().await,
        None => Ok(()),
    };
    worker.rpc_tasks.handlers.wait().await;
    gateway_cleanup.and(executor_cleanup).and(result)
}

fn startup_link_error(error: SessionError) -> Box<dyn Error> {
    error.to_string().into()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listening<'a> {
    url: &'a str,
    advertised_url: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Connected<'a> {
    executor_id: &'a str,
    runtime_id: &'a str,
}

fn frame(kind: &str, payload: impl Serialize) {
    if let Ok(line) = wire_frame(kind, payload) {
        println!("{line}");
    }
}

fn warn_frame(kind: &str, payload: impl Serialize) {
    if let Ok(line) = wire_frame(kind, payload) {
        eprintln!("{line}");
    }
}

fn wire_frame(kind: &str, payload: impl Serialize) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct Frame<'a, T> {
        r#type: &'a str,
        #[serde(flatten)]
        payload: T,
    }
    garcon_js::json::to_string(&Frame {
        r#type: kind,
        payload,
    })
}

#[cfg(test)]
mod tests {
    mod gateway_lifecycle;

    use std::time::Duration;

    use garcon_base::{errors::NamedError, executor_secret::create_executor_secret};
    use garcon_contract::error_codes::ErrorCode;
    use garcon_interface::{
        domain_error::{DomainError, as_domain_error},
        errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    };
    use garcon_interface::{host::AgentHost, services::AgentLifecycle};
    use garcon_js::json::Opaque;
    use garcon_link::rpc::{RpcCallOptions, RpcTimeout};
    use serde_json::json;
    use tokio::{sync::mpsc, task::LocalSet, time::timeout};

    use super::*;

    impl Executor {
        pub(crate) async fn start(options: ExecutorOptions) -> ExecutorResult<Self> {
            Self::start_with_integrations(options, &default_agent_integrations()).await
        }

        async fn start_with_integrations(
            options: ExecutorOptions,
            definitions: &[&dyn AgentIntegrationDefinition],
        ) -> ExecutorResult<Self> {
            let executor =
                Self::build_unstarted(options, definitions, &WorkerCoordination::default())?;
            executor.api.integrations.start().await?;
            Ok(executor)
        }

        pub(crate) fn api(&self) -> Rc<dyn ExecutionRuntimeApi> {
            self.api.clone()
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        pub(crate) async fn start_shell_for_test(
            options: ExecutorOptions,
        ) -> ExecutorResult<(Self, Rc<ExecutorApi>)> {
            let shell = default_agent_integrations()
                .into_iter()
                .find(|integration| integration.integration_id() == "shell")
                .expect("Shell is in the fixture platform's worker roster");
            let executor = Self::start_with_integrations(options, &[shell]).await?;
            let api = Rc::clone(&executor.api);
            Ok((executor, api))
        }
    }

    type LifecycleEvents = Rc<RefCell<Vec<(String, &'static str)>>>;

    struct ObservedIntegration<'a> {
        definition: &'a dyn AgentIntegrationDefinition,
        events: LifecycleEvents,
        fail_start: bool,
        fail_stop: bool,
    }

    impl AgentIntegrationDefinition for ObservedIntegration<'_> {
        fn integration_id(&self) -> &str {
            self.definition.integration_id()
        }

        fn create(&self, host: AgentHost) -> AgentIntegration {
            let mut integration = self.definition.create(host);
            integration.lifecycle = Rc::new(ObservedLifecycle {
                id: integration.descriptor.id.clone(),
                delegate: integration.lifecycle,
                events: self.events.clone(),
                fail_start: self.fail_start,
                fail_stop: self.fail_stop,
            });
            integration
        }
    }

    struct ObservedLifecycle {
        id: String,
        delegate: Rc<dyn AgentLifecycle>,
        events: LifecycleEvents,
        fail_start: bool,
        fail_stop: bool,
    }

    #[async_trait(?Send)]
    impl AgentLifecycle for ObservedLifecycle {
        async fn start(&self) -> ExecutorResult<()> {
            tokio::task::yield_now().await;
            self.events.borrow_mut().push((self.id.clone(), "start"));
            if self.fail_start {
                return Err("synthetic integration start failure".into());
            }
            self.delegate.start().await
        }

        async fn stop(&self) -> ExecutorResult<()> {
            tokio::task::yield_now().await;
            self.delegate.stop().await?;
            self.events.borrow_mut().push((self.id.clone(), "stop"));
            if self.fail_stop {
                return Err("synthetic unconfirmed child exit".into());
            }
            Ok(())
        }
    }

    fn local_options(root: &str) -> ExecutorOptions {
        ExecutorOptions {
            executor_id: "local".into(),
            project_base_path: root.into(),
            protected_roots: Default::default(),
            terminal_runtime_id: None,
            user_shell: None,
            child_environment: None,
            integrations: Some(ExecutorIntegrationOptions {
                workspace_dir: root.into(),
                resolve_proxy: Rc::new(|_, _| Box::pin(async { Ok(Default::default()) })),
                resolve_credential: Rc::new(|_| Box::pin(async { Ok(None) })),
                resolve_discovery_credential: Rc::new(|_, _| {
                    Box::pin(async { Err("Discovery credentials are unavailable".into()) })
                }),
            }),
        }
    }

    #[tokio::test]
    async fn discovery_without_a_protocol_releases_no_credential_and_never_succeeds() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let resolved = Rc::new(Cell::new(0));
                let mut options = local_options(root.path().to_str().unwrap());
                options
                    .integrations
                    .as_mut()
                    .unwrap()
                    .resolve_discovery_credential = Rc::new({
                    let resolved = resolved.clone();
                    move |_, _| {
                        resolved.set(resolved.get() + 1);
                        Box::pin(async { Ok(SensitiveString::new("synthetic-key".into())) })
                    }
                });
                let executor = Executor::start_with_integrations(options, &[]).await.unwrap();
                let api = executor.api();
                for credential in [
                    ApiProviderDiscoveryCredential::Saved {
                        reference: garcon_contract::agent_execution::AgentCredentialReference {
                            kind: garcon_contract::agent_execution::AgentCredentialReferenceKind::ApiProviderEndpoint,
                            api_provider_id: "synthetic".into(),
                            endpoint_id: "synthetic_openai".into(),
                            revision: 1,
                        },
                    },
                    ApiProviderDiscoveryCredential::Draft {
                        grant: "synthetic-grant".into(),
                    },
                ] {
                    let response = api
                        .discover_api_provider_models(
                            ApiProviderDiscoveryRequest {
                                target: garcon_interface::execution_runtime::ApiProviderDiscoveryTarget {
                                    proxy: Default::default(),
                                    protocol: garcon_contract::api_providers::ApiProtocol::OpenAiCompatible,
                                    base_url: "http://127.0.0.1:9/v1".into(),
                                    model_discovery: ModelDiscoveryKind::None,
                                },
                                credential,
                            },
                            None,
                        )
                        .await
                        .unwrap();
                    assert!(!response.success);
                    assert_eq!(
                        response.error.as_deref(),
                        Some("This endpoint does not support model discovery.")
                    );
                }
                assert_eq!(resolved.get(), 0);
                api.dispose().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn local_awaits_each_integration_start_and_stop_once() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let events: LifecycleEvents = Rc::default();
                let definitions = default_agent_integrations()
                    .into_iter()
                    .map(|definition| ObservedIntegration {
                        definition,
                        events: events.clone(),
                        fail_start: false,
                        fail_stop: false,
                    })
                    .collect::<Vec<_>>();
                let roster: Vec<&dyn AgentIntegrationDefinition> = definitions
                    .iter()
                    .map(|definition| definition as &dyn AgentIntegrationDefinition)
                    .collect();
                let executor = Executor::start_with_integrations(
                    local_options(root.path().to_str().unwrap()),
                    &roster,
                )
                .await
                .unwrap();
                let expected = roster
                    .iter()
                    .map(|definition| (definition.integration_id().to_owned(), "start"))
                    .collect::<Vec<_>>();
                assert_eq!(*events.borrow(), expected);
                let api = executor.api();
                assert!(Rc::ptr_eq(&api, &executor.api()));
                api.dispose().await.unwrap();
                api.dispose().await.unwrap();
                let mut stopped = events.borrow()[expected.len()..].to_vec();
                let mut expected_stops = roster
                    .iter()
                    .map(|definition| (definition.integration_id().to_owned(), "stop"))
                    .collect::<Vec<_>>();
                stopped.sort();
                expected_stops.sort();
                assert_eq!(stopped, expected_stops);
            })
            .await;
    }

    #[tokio::test]
    async fn dispose_logs_a_failed_stop_and_joins_every_integration() {
        const CHILD: &str = "GARCON_TEST_EXECUTOR_STOP_LOG";
        let definitions = default_agent_integrations();
        if std::env::var_os(CHILD).is_none() {
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "worker::tests::dispose_logs_a_failed_stop_and_joins_every_integration",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env(garcon_base::log::LOG_LEVEL_VARIABLE, "error");
            let output = garcon_cases::child_test::run_passing_child_test(child).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            let failures: Vec<_> = stderr
                .lines()
                .filter(|line| line.contains("Failed to stop integration"))
                .collect();
            assert_eq!(
                failures,
                [format!(
                    "[executor] Failed to stop integration {}: synthetic unconfirmed child exit",
                    definitions[0].integration_id()
                )]
            );
            return;
        }

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let events: LifecycleEvents = Rc::default();
                let failing = ObservedIntegration {
                    definition: definitions[0],
                    events: events.clone(),
                    fail_start: false,
                    fail_stop: true,
                };
                let other = ObservedIntegration {
                    definition: definitions[1],
                    events: events.clone(),
                    fail_start: false,
                    fail_stop: false,
                };
                let executor = Executor::start_with_integrations(
                    local_options(root.path().to_str().unwrap()),
                    &[&failing, &other],
                )
                .await
                .unwrap();
                events.borrow_mut().clear();
                executor.api().dispose().await.unwrap();

                let stops = events.borrow();
                assert_eq!(stops.len(), 2);
                assert!(stops.contains(&(failing.integration_id().into(), "stop")));
                assert!(stops.contains(&(other.integration_id().into(), "stop")));
            })
            .await;
    }

    #[tokio::test]
    async fn local_start_failure_rolls_back_started_integrations() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let events: LifecycleEvents = Rc::default();
                let definitions = default_agent_integrations();
                let first = ObservedIntegration {
                    definition: definitions[0],
                    events: events.clone(),
                    fail_start: false,
                    fail_stop: false,
                };
                let second = ObservedIntegration {
                    definition: definitions[1],
                    events: events.clone(),
                    fail_start: true,
                    fail_stop: false,
                };
                let error = Executor::start_with_integrations(
                    local_options(root.path().to_str().unwrap()),
                    &[&first, &second],
                )
                .await
                .err()
                .expect("startup failed");
                assert_eq!(error.to_string(), "synthetic integration start failure");
                assert_eq!(
                    *events.borrow(),
                    [
                        (first.integration_id().into(), "start"),
                        (second.integration_id().into(), "start"),
                        (first.integration_id().into(), "stop"),
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn invalidated_evaluator_refuses_the_next_step_with_a_refreshable_error() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let executor = Executor::build_unstarted(
                    local_options(root.path().to_str().unwrap()),
                    &[],
                    &WorkerCoordination::default(),
                )
                .unwrap();
                let api = &executor.api;
                assert_eq!(api.script_probe.refresh(None, |_| true).await, Some(true));
                api.script_probe.invalidate();
                let request = ScriptStepRequest {
                    libraries: vec![],
                    version: garcon_contract::script::SCRIPT_VERSION,
                    source: "return 1".into(),
                    profile: garcon_contract::script::ScriptProfile::EmitOnly,
                    answers: Vec::new(),
                };
                let stale = api
                    .step_script("retired", request.clone(), None)
                    .await
                    .unwrap_err();
                assert!(!garcon_link::script_protocol::evaluator_unavailable(
                    stale.as_ref()
                ));
                let refusal = api
                    .step_script(&api.info().instance_id, request, None)
                    .await
                    .unwrap_err();
                assert!(garcon_link::script_protocol::evaluator_unavailable(
                    refusal.as_ref()
                ));
                api.dispose().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn cancelled_description_leaves_other_listeners_and_disposal_joins_the_probe() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let executor = Executor::build_unstarted(
                    local_options(root.path().to_str().unwrap()),
                    &[],
                    &WorkerCoordination::default(),
                )
                .unwrap();
                let api = &executor.api;
                let (release, blocked) = tokio::sync::oneshot::channel();
                let (stopped, exited) = tokio::sync::oneshot::channel();
                let mut shared = Box::pin(api.script_probe.refresh(None, move |cancelled| {
                    blocked.blocking_recv().unwrap();
                    stopped
                        .send(cancelled.load(std::sync::atomic::Ordering::Acquire))
                        .unwrap();
                    true
                }));
                assert!(futures::poll!(&mut shared).is_pending());
                let signal = CancellationToken::new();
                let mut description = Box::pin(api.get_info(Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                })));
                assert!(futures::poll!(&mut description).is_pending());
                signal.cancel();
                let error = description.await.unwrap_err();
                assert!(garcon_interface::diagnostics::is_abort_error(
                    error.as_ref()
                ));
                assert!(futures::poll!(&mut shared).is_pending());
                let mut shutdown = Box::pin(api.dispose());
                assert!(futures::poll!(&mut shutdown).is_pending());
                release.send(()).unwrap();
                shutdown.await.unwrap();
                assert!(exited.await.unwrap());
                assert_eq!(shared.await, None);
                assert!(!api.script_probe.ready());
            })
            .await;
    }

    #[tokio::test]
    async fn shared_runtime_api_returns_stable_services_and_notifies_disposal_once() {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        LocalSet::new()
            .run_until(async {
                let project = tempfile::tempdir().unwrap();
                let root = project.path().to_str().unwrap();
                let executor = Executor::start(ExecutorOptions {
                    executor_id: "local".to_owned(),
                    project_base_path: root.to_owned(),
                    protected_roots: Default::default(),
                    terminal_runtime_id: None,
                    user_shell: None,
                    child_environment: None,
                    integrations: None,
                })
                .await
                .unwrap();
                let api: Rc<dyn ExecutionRuntimeApi> = executor.api();
                assert_eq!(api.id(), "local");
                assert_eq!(api.availability(), ExecutorAvailability::Ready);
                let info = api.get_info(None).await.unwrap();
                assert!(info.services.files && info.services.terminals);
                assert!(info.services.git && info.services.gh);
                assert_eq!(
                    info.services.directory_creation,
                    garcon_runtime::files::directory_creation::descriptor_paths_directory()
                        .is_some(),
                );
                assert!(Rc::ptr_eq(
                    &api.get_project_service(None).await.unwrap(),
                    &api.get_project_service(None).await.unwrap(),
                ));
                assert!(Rc::ptr_eq(
                    &api.get_files_service(None).await.unwrap(),
                    &api.get_files_service(None).await.unwrap(),
                ));
                assert!(Rc::ptr_eq(
                    &api.get_terminal_service(None).await.unwrap(),
                    &api.get_terminal_service(None).await.unwrap(),
                ));
                assert!(Rc::ptr_eq(
                    &api.get_git_service(None).await.unwrap(),
                    &api.get_git_service(None).await.unwrap()
                ));
                assert!(Rc::ptr_eq(
                    &api.get_gh_service(None).await.unwrap(),
                    &api.get_gh_service(None).await.unwrap()
                ));
                let unknown = api
                    .get_agent_integration("missing", None)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(
                    unknown.to_string(),
                    "Unsupported agent integration: missing"
                );

                let changes = Rc::new(RefCell::new(Vec::new()));
                let off = api.on_availability_changed(Rc::new(|_| panic!("unsubscribed callback")));
                drop(off);
                let projects = api.get_project_service(None).await.unwrap();
                let _off = api.on_availability_changed(Rc::new({
                    let api = Rc::clone(&api);
                    let changes = Rc::clone(&changes);
                    move |state| {
                        assert_eq!(api.availability(), state);
                        changes.borrow_mut().push(state);
                    }
                }));
                api.dispose().await.unwrap();
                drop(executor);
                assert_eq!(&*changes.borrow(), &[ExecutorAvailability::Disposed]);
                let error = projects
                    .inspect(
                        garcon_interface::execution_runtime::ExecutionProjectInspectRequest {
                            project_path: root.to_owned(),
                            include_git_repository: None,
                        },
                        None,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "Executor is disposed");
                let signal = CancellationToken::new();
                signal.cancel();
                let error = api
                    .get_info(Some(ExecutorCallOptions {
                        signal: Some(signal),
                        ..Default::default()
                    }))
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.downcast_ref::<NamedError>().unwrap().name,
                    "AbortError"
                );
            })
            .await;
    }

    #[tokio::test]
    async fn replacement_executors_use_their_workers_files_and_git_coordination() {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let mut options =
                    WebSocketLinkOptions::new(LinkRole::Worker, create_executor_secret().unwrap());
                options.no_tls = true;
                let link = WebSocketLink::new(options).unwrap();
                let worker = Worker::new(
                    link.clone(),
                    path.into(),
                    Default::default(),
                    path.into(),
                    Vec::new().into(),
                );
                let id = "22222222-2222-4222-8222-222222222222";
                let first = worker.build_executor(id).unwrap();
                let replacement = worker.build_executor(id).unwrap();
                assert_eq!(Rc::strong_count(&worker.coordination.files), 3);
                assert_eq!(Rc::strong_count(&worker.coordination.git), 3);
                first.api.dispose().await.unwrap();
                replacement.api.dispose().await.unwrap();
                link.dispose().await;
            })
            .await;
    }

    struct ManagedPair {
        worker: Rc<Worker>,
        link: Rc<WebSocketLink>,
        controller: Rc<WebSocketLink>,
        connection: Rc<ExecutorRpcConnection>,
        _sessions: [Subscription; 2],
    }

    impl ManagedPair {
        async fn connect(root: &str, named: &str) -> Self {
            garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
            let secret = create_executor_secret().unwrap();
            let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret.clone());
            options.no_tls = true;
            let link = WebSocketLink::new(options).unwrap();
            let worker = Worker::managed_local(
                Rc::clone(&link),
                ManagedLocalOptions {
                    config_dir: root.into(),
                    workspace_dir: root.into(),
                    project_base_path: root.into(),
                    user_shell: "/bin/sh".into(),
                },
            );
            let worker_session = worker.on_session().unwrap();
            let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret);
            options.no_tls = true;
            options.executor_id = Some(named.into());
            let controller = WebSocketLink::new(options).unwrap();
            let (send, mut recv) = mpsc::unbounded_channel();
            let controller_session = controller
                .on_session(Rc::new({
                    let controller = Rc::downgrade(&controller);
                    move |session| {
                        let connection = ExecutorRpcConnection::new(
                            controller.upgrade().unwrap(),
                            session,
                            Default::default(),
                        )?;
                        let _ = send.send(connection);
                        Ok(())
                    }
                }))
                .unwrap();
            link.dial(&controller.listen(0, "127.0.0.1", None).await.unwrap())
                .unwrap();
            let connection = timeout(Duration::from_secs(5), recv.recv())
                .await
                .unwrap()
                .unwrap();
            timeout(Duration::from_secs(5), connection.primary.transport.ready())
                .await
                .unwrap()
                .unwrap();
            Self {
                worker,
                link,
                controller,
                connection,
                _sessions: [worker_session, controller_session],
            }
        }
    }

    fn credential_request(signal: CancellationToken) -> ResolveIntegrationCredentialRequest {
        ResolveIntegrationCredentialRequest {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            agent_id: "direct-openai-compatible".into(),
            reference: serde_json::from_value(json!({
                "kind": "api-provider-endpoint", "apiProviderId": "provider",
                "endpointId": "endpoint", "revision": 1,
            }))
            .unwrap(),
            signal,
        }
    }

    #[tokio::test]
    async fn cancelled_provider_reads_fail_as_aborts() {
        LocalSet::new()
            .run_until(async {
                let project = tempfile::tempdir().unwrap();
                let pair =
                    ManagedPair::connect(project.path().to_str().unwrap(), LOCAL_EXECUTOR_ID).await;
                let (received, mut calls) = mpsc::unbounded_channel();
                pair.connection
                    .primary
                    .handle(Rc::new(move |call, _, _, _| {
                        let _ = received.send(call.method);
                        Box::pin(std::future::pending())
                    }));
                pair.connection.activate().unwrap();
                let current = || {
                    pair.worker
                        .serving
                        .borrow()
                        .as_ref()
                        .map(|serving| serving.connection.clone())
                };
                timeout(Duration::from_secs(5), async {
                    while current().is_none() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();

                let aborted = |result: ExecutorResult<Option<AgentResolvedCredential>>| {
                    result.err().is_some_and(|error| {
                        garcon_interface::diagnostics::is_abort_error(error.as_ref())
                    })
                };
                let cancelled = CancellationToken::new();
                cancelled.cancel();
                assert!(aborted(
                    resolve_credential(current(), credential_request(cancelled.clone())).await
                ));
                assert!(aborted(
                    resolve_credential(None, credential_request(cancelled)).await
                ));
                assert!(calls.try_recv().is_err());

                let signal = CancellationToken::new();
                let pending = tokio::task::spawn_local(resolve_credential(
                    current(),
                    credential_request(signal.clone()),
                ));
                let method = timeout(Duration::from_secs(5), calls.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(method, RpcMethod::CredentialsResolve);
                signal.cancel();
                assert!(aborted(
                    timeout(Duration::from_secs(5), pending)
                        .await
                        .unwrap()
                        .unwrap()
                ));
                let signal = CancellationToken::new();
                let pending = tokio::task::spawn_local(resolve_proxy(
                    current(),
                    "claude".into(),
                    signal.clone(),
                ));
                assert_eq!(
                    timeout(Duration::from_secs(5), calls.recv()).await.unwrap(),
                    Some(RpcMethod::AgentProxyResolve)
                );
                signal.cancel();
                let error = timeout(Duration::from_secs(5), pending)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert!(garcon_interface::diagnostics::is_abort_error(
                    error.as_ref()
                ));
                pair.controller.dispose().await;
                pair.link.dispose().await;
            })
            .await;
    }

    #[tokio::test]
    async fn managed_local_worker_serves_only_local_and_resolves_credentials_through_the_link() {
        LocalSet::new()
            .run_until(async {
                let project = tempfile::tempdir().unwrap();
                let root = project.path().to_str().unwrap();
                for named in [LOCAL_EXECUTOR_ID, "22222222-2222-4222-8222-222222222222"] {
                    let ManagedPair {
                        worker,
                        link,
                        controller,
                        connection,
                        _sessions,
                    } = ManagedPair::connect(root, named).await;
                    connection.primary.handle(Rc::new(|call, _, _, _| {
                        Box::pin(async move {
                            if call.method == RpcMethod::AgentProxyResolve {
                                assert_eq!(call.request.as_value(), &json!({}));
                                return match call.integration_id.as_str() {
                                    "missing" => Ok(None),
                                    "malformed" => {
                                        Ok(Some(Opaque::from_value(json!({"mode":"invalid"}))))
                                    }
                                    _ => Err(Rc::new(AgentCallError::new(
                                        AgentDeliveryOutcome::Rejected,
                                        "synthetic refusal",
                                    ))
                                        as SessionError),
                                };
                            }
                            assert_eq!(call.method, RpcMethod::CredentialsResolve);
                            Ok(Some(Opaque::from_value(
                                json!({"apiKey": "synthetic-secret", "headers": {}}),
                            )))
                        })
                    }));
                    connection.activate().unwrap();
                    let call = |method: RpcMethod| {
                        connection.primary.call(
                            "",
                            method,
                            Opaque::from_value(json!({ "projectPath": root })),
                            RpcCallOptions {
                                timeout: RpcTimeout::Milliseconds(2000),
                                ..Default::default()
                            },
                        )
                    };
                    if named == LOCAL_EXECUTOR_ID {
                        let described = call(RpcMethod::ExecutorDescribe).await.unwrap().unwrap();
                        assert_eq!(described["info"]["executorId"], LOCAL_EXECUTOR_ID);
                        assert!(!described["integrations"].as_array().unwrap().is_empty());
                        let current = worker.serving.borrow().as_ref().unwrap().connection.clone();
                        for agent in ["missing", "malformed", "denied", "disconnected"] {
                            let connection = (agent != "disconnected").then(|| current.clone());
                            let error =
                                resolve_proxy(connection, agent.into(), CancellationToken::new())
                                    .await
                                    .unwrap_err();
                            let rejected = error.downcast_ref::<AgentCallError>().unwrap();
                            assert_eq!(rejected.outcome, AgentDeliveryOutcome::Rejected);
                            assert!(!rejected.message.contains("synthetic"));
                        }
                        let credential = resolve_credential(
                            Some(current),
                            credential_request(CancellationToken::new()),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                        assert_eq!(credential.api_key, "synthetic-secret");
                        let inspected = call(RpcMethod::ProjectsInspect).await.unwrap().unwrap();
                        assert_eq!(inspected["resolution"]["kind"], "available");
                    } else {
                        assert!(call(RpcMethod::ProjectsInspect).await.is_err());
                        assert!(worker.serving.borrow().is_none());
                        let built = worker.executor.borrow();
                        assert_eq!(
                            built.as_ref().unwrap().api.info().executor_id,
                            LOCAL_EXECUTOR_ID
                        );
                    }
                    controller.dispose().await;
                    link.dispose().await;
                }
            })
            .await;
    }

    #[tokio::test]
    async fn authenticated_worker_describes_its_services_and_resolves_credentials() {
        verify_worker_credentials(LinkRole::Controller).await;
        verify_worker_credentials(LinkRole::Worker).await;
    }

    async fn verify_worker_credentials(dialer: LinkRole) {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        LocalSet::new()
            .run_until(async {
                let secret = create_executor_secret().unwrap();
                let project = tempfile::tempdir().unwrap();
                let root = project.path().to_str().unwrap();
                let mut listener = WebSocketLinkOptions::new(LinkRole::Worker, secret.clone());
                listener.no_tls = true;
                let listener = WebSocketLink::new(listener).unwrap();
                let worker = Worker::new(Rc::clone(&listener), root.to_owned(), Default::default(), root.to_owned(), Vec::new().into());
                let _unsubscribe = worker.on_session().unwrap();

                let executor_id = "22222222-2222-4222-8222-222222222222";
                let mut controller = WebSocketLinkOptions::new(LinkRole::Controller, secret);
                controller.no_tls = true;
                controller.executor_id = Some(executor_id.to_owned());
                let controller = WebSocketLink::new(controller).unwrap();
                let (send, mut recv) = mpsc::unbounded_channel();
                let _unsubscribe = controller
                    .on_session(Rc::new({
                        let weak = Rc::downgrade(&controller);
                        move |session| {
                            let controller = weak.upgrade().unwrap();
                            let connection = ExecutorRpcConnection::new(
                                controller,
                                session,
                                Default::default(),
                            )?;
                            let _ = send.send(connection);
                            Ok(())
                        }
                    }))
                    .unwrap();
                let (dialing, listening) = match dialer {
                    LinkRole::Controller => (&controller, &listener),
                    LinkRole::Worker => (&listener, &controller),
                };
                let address = listening.listen(0, "127.0.0.1", None).await.unwrap();
                dialing.dial(&address).unwrap();
                let connection = timeout(Duration::from_secs(5), recv.recv())
                    .await
                    .unwrap()
                    .unwrap();
                timeout(Duration::from_secs(5), connection.primary.transport.ready())
                    .await
                    .unwrap()
                    .unwrap();
                let credential_requests = Rc::new(Cell::new(0));
                let reference = json!({"kind":"api-provider-endpoint","apiProviderId":"provider","endpointId":"endpoint","revision":7});
                connection.primary.handle(Rc::new({
                    let credential_requests = credential_requests.clone();
                    let reference = reference.clone();
                    move |call, _, _, _| {
                        let credential_requests = credential_requests.clone();
                        let reference = reference.clone();
                        Box::pin(async move {
                            assert_eq!(call.method, RpcMethod::CredentialsResolve);
                            assert_eq!(call.integration_id, "direct-openai-compatible");
                            assert_eq!(call.request, Opaque::from_value(json!({"reference":reference})));
                            let count = credential_requests.get();
                            credential_requests.set(count + 1);
                            match count {
                                0 => Ok(Some(Opaque::from_value(json!({"apiKey":"synthetic-secret","headers":{}})))),
                                1 => Err(Rc::new(AgentIntegrationError::new(
                                    AgentIntegrationErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
                                    "Fixture profile changed", false, None,
                                )) as SessionError),
                                3 => Err(Rc::new(DomainError::new(
                                    ErrorCode::EXECUTOR_UNAVAILABLE, "Fixture credentials unavailable", 503, true,
                                )) as SessionError),
                                _ => Ok(Some(Opaque::from_value(json!("synthetic-malformed-credential")))),
                            }
                        })
                    }
                }));
                connection.activate().unwrap();
                let options = || RpcCallOptions {
                    timeout: RpcTimeout::Milliseconds(2000),
                    ..Default::default()
                };
                let request = || Opaque::from_value(json!({}));
                let describe = connection
                    .primary
                    .call(
                        "",
                        RpcMethod::ExecutorDescribe,
                        request(),
                        RpcCallOptions {
                            timeout: RpcTimeout::Milliseconds(5000),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(describe["info"]["executorId"], executor_id);
                assert_eq!(describe["info"]["services"]["files"], true);
                assert!(describe["info"]["services"]["scriptEvaluation"].is_boolean());
                assert_eq!(describe["info"]["services"]["terminals"], true);
                assert_eq!(describe["info"]["services"]["gh"], true);
                let id = "direct-openai-compatible";
                let manifests = describe["integrations"].as_array().unwrap();
                let advertised_ids: Vec<_> = manifests.iter().map(|entry| entry["descriptor"]["id"].as_str().unwrap()).collect();
                assert_eq!(describe["info"]["integrationIds"], json!(advertised_ids));
                let manifest = manifests.iter().find(|entry| entry["descriptor"]["id"] == id).unwrap();
                assert_eq!(manifest["scope"]["instanceId"], describe["info"]["instanceId"]);
                assert_eq!(manifest["capabilities"]["singleQuery"], true);
                assert_eq!(manifest["capabilities"]["forking"], false);
                let catalog = connection.primary.call(id, RpcMethod::CatalogSnapshot, Opaque::from_value(json!({"strict":false})), options()).await.unwrap().unwrap();
                assert_eq!(&catalog["generation"], Opaque::from_value(json!({"priority":50,"model":""})).as_value());
                let settings = Opaque::from_value(json!({"ownerId":id,"schemaVersion":1,"values":{}}));
                assert_eq!(connection.primary.call(id, RpcMethod::SettingsMigrate, settings.clone(), options()).await.unwrap(), Some(settings));
                assert!(connection.primary.call(id, RpcMethod::LifecycleStart, request(), options()).await.unwrap().is_none());
                assert!(connection.primary.call(id, RpcMethod::LifecycleStop, request(), options()).await.unwrap().is_none());
                let absent = connection.primary.call(id, RpcMethod::ForkingFork, request(), options()).await.unwrap_err();
                let absent = absent.downcast_ref::<AgentCallError>().unwrap();
                assert_eq!(absent.outcome, AgentDeliveryOutcome::Rejected);
                assert_eq!(absent.code, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED);
                assert_eq!(absent.message, "Integration capability unavailable");
                let current = worker.serving.borrow().as_ref().unwrap().connection.clone();
                let credential = resolve_credential(Some(current), ResolveIntegrationCredentialRequest {
                    executor_id: executor_id.into(), agent_id: id.into(),
                    reference: serde_json::from_value(reference.clone()).unwrap(), signal: CancellationToken::new(),
                }).await.unwrap().unwrap();
                assert_eq!(credential.api_key, "synthetic-secret");
                let denied = connection.primary.call(id, RpcMethod::SingleQueryRun, Opaque::from_value(json!({
                    "prompt":"synthetic", "model":"fixture", "thinkingMode":"none",
                    "settings":{"ownerId":id,"schemaVersion":1,"values":{}},
                    "endpoint":{
                        "proxy":{"mode":"inherit"},"apiProviderId":"provider", "endpointId":"endpoint", "providerLabel":"Synthetic", "protocol":"openai-compatible",
                        "baseUrl":"http://127.0.0.1:0/v1", "model":"fixture", "isLocal":true, "headers":{}, "capabilities":null, "credential":reference,
                    },
                })), options()).await.unwrap_err();
                let denied = denied.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(denied.code, AgentIntegrationErrorCode::API_PROVIDER_CONFIGURATION_CHANGED);
                assert_eq!(denied.message, "Fixture profile changed");
                let current = worker.serving.borrow().as_ref().unwrap().connection.clone();
                let malformed = resolve_credential(Some(current), ResolveIntegrationCredentialRequest {
                    executor_id: executor_id.into(), agent_id: id.into(),
                    reference: serde_json::from_value(reference.clone()).unwrap(), signal: CancellationToken::new(),
                }).await.err().unwrap();
                assert_eq!(malformed.to_string(), "Invalid provider credential reply");
                let current = worker.serving.borrow().as_ref().unwrap().connection.clone();
                let unavailable = resolve_credential(Some(current), ResolveIntegrationCredentialRequest {
                    executor_id: executor_id.into(), agent_id: id.into(),
                    reference: serde_json::from_value(reference).unwrap(), signal: CancellationToken::new(),
                }).await.err().unwrap();
                let unavailable = as_domain_error(unavailable.as_ref()).expect("credential RPC preserves DomainError");
                assert_eq!(unavailable.code, ErrorCode::EXECUTOR_UNAVAILABLE);
                assert_eq!(unavailable.message, "Fixture credentials unavailable");
                assert_eq!(unavailable.status, 503);
                assert!(unavailable.retryable);
                assert_eq!(credential_requests.get(), 4);
                let inspected = connection
                    .primary
                    .call(
                        "",
                        RpcMethod::ProjectsInspect,
                        Opaque::from_value(json!({ "projectPath": root })),
                        options(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(inspected["resolution"]["kind"], "available");
                for path in [project.path().join("missing"), project.path().parent().unwrap().into()] {
                    let error = connection.primary.call(
                        "", RpcMethod::ProjectsTicketProjectDefault,
                        Opaque::from_value(json!({"projectPath": path.to_str().unwrap()})),
                        options(),
                    ).await.unwrap_err();
                    let error = error.downcast_ref::<DomainError>().unwrap();
                    assert_eq!(error.code, ErrorCode::TICKET_PROJECT_UNAVAILABLE);
                    assert_eq!(error.status, 503);
                    assert!(error.retryable);
                    assert_eq!(error.message, "Cannot resolve the project default. Check the context directory, or enter an explicit project.");
                }
                for (request, message) in [
                    (json!({"projectPath": root, "extra": true}), "Unexpected ticket field."),
                    (json!({}), "projectPath must be well-formed Unicode text."),
                    (json!({"projectPath": 3}), "projectPath must be well-formed Unicode text."),
                ] {
                    let error = connection.primary.call(
                        "", RpcMethod::ProjectsTicketProjectDefault, Opaque::from_value(request), options(),
                    ).await.unwrap_err();
                    let error = error.downcast_ref::<garcon_interface::errors::AgentIntegrationError>().unwrap();
                    assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
                    assert_eq!(error.message, message);
                    assert!(!error.retryable);
                }
                let error = connection
                    .primary
                    .call(
                        "unknown-integration",
                        RpcMethod::ExecutionStart,
                        request(),
                        options(),
                    )
                    .await
                    .unwrap_err();
                let error = error.downcast_ref::<AgentCallError>().unwrap();
                assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
                assert_eq!(error.code, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED);
                assert_eq!(error.message, "Unknown integration");
                let discovery = connection
                    .primary
                    .call(
                        "",
                        RpcMethod::ApiProvidersDiscoverModels,
                        Opaque::from_value(json!({"target":{"proxy":{"mode":"inherit"},"protocol":"openai-compatible","baseUrl":"","modelDiscovery":"none"},"credential":{"kind":"none"}})),
                        options(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    discovery.as_value(),
                    &json!({"success":false,"error":"This endpoint does not support model discovery."})
                );
                assert!(connection.primary.active());
                let retired = worker.serving.borrow_mut().take().unwrap();
                let retained_connection = retired.connection.clone();
                let registered = Rc::weak_count(&worker);
                retired.server.dispose();
                drop(retired);
                assert!(Rc::weak_count(&worker) < registered);
                drop(retained_connection);
                controller.dispose().await;
                listener.dispose().await;
            })
            .await;
    }
}
