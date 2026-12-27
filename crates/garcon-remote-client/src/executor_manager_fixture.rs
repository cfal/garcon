use std::{
    cell::{Cell, RefCell},
    io::Write,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{log::create_logger, subscription::Subscription};
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::{ExecutorBulkAvailability, ExecutorBulkStatus},
};
use garcon_interface::{
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};
use garcon_link::{
    rpc::{ExecutorRpc, ExecutorRpcContinuity},
    rpc_connection::RpcConnectionDiagnostics,
    websocket_link::WebSocketLink,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::oneshot;

use crate::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::{
        CreateRemoteExecutor, ManagedRemoteExecutor, RemoteBulkListener, RemoteExecutorFactory,
        RemoteExecutorInventory,
    },
};

pub fn browser_unsupported() -> garcon_interface::domain_error::DomainError {
    crate::remote_client::executor_client::browser_unsupported()
}

pub const ID: &str = "11111111-1111-4111-8111-111111111111";
pub const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
type AvailabilityListener = Rc<dyn Fn(ExecutorAvailability)>;

pub struct Runtime {
    id: String,
    pub info: RefCell<ExecutorInfo>,
    availability: Cell<ExecutorAvailability>,
    pub discovery_requests: RefCell<Option<Vec<ApiProviderDiscoveryRequest>>>,
    pub hold_discovery: RefCell<Option<oneshot::Receiver<()>>>,
    listener: RefCell<Option<AvailabilityListener>>,
    pub hold_info: RefCell<Option<oneshot::Receiver<()>>>,
    rpc: RefCell<Option<Rc<ExecutorRpc>>>,
    link: Option<Rc<WebSocketLink>>,
    subscription: RefCell<Option<Subscription>>,
}

impl Runtime {
    pub fn new(id: &str, availability: ExecutorAvailability) -> Self {
        Self {
            id: id.into(),
            info: RefCell::new(ExecutorInfo {
                executor_id: id.into(),
                instance_id: "synthetic-instance".into(),
                project_base_path: "/synthetic".into(),
                integration_ids: Vec::new(),
                services: ExecutorServices {
                    files: false,
                    git: false,
                    gh: false,
                    terminals: false,
                    directory_creation: id == "local",
                    browser: false,
                    script_evaluation: id == "local",
                },
            }),
            availability: Cell::new(availability),
            discovery_requests: RefCell::new(None),
            hold_discovery: RefCell::default(),
            listener: RefCell::default(),
            hold_info: RefCell::default(),
            rpc: RefCell::default(),
            link: None,
            subscription: RefCell::default(),
        }
    }

    pub fn set_availability(&self, availability: ExecutorAvailability) {
        self.availability.set(availability);
        let listener = self.listener.borrow().clone();
        if let Some(listener) = listener {
            listener(availability);
        }
    }
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for Runtime {
    fn id(&self) -> &str {
        &self.id
    }
    fn availability(&self) -> ExecutorAvailability {
        self.availability.get()
    }
    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        assert!(
            self.id != "local" || self.availability() == ExecutorAvailability::Ready,
            "offline Local has no runtime information to fetch"
        );
        let hold = self.hold_info.take();
        if let Some(hold) = hold {
            hold.await?;
        }
        Ok(self.info.borrow().clone())
    }
    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        Err("unexpected integration request".into())
    }
    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Err("unexpected project service request".into())
    }
    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        assert!(options.is_none());
        match self.discovery_requests.borrow_mut().as_mut() {
            Some(calls) => calls.push(request),
            None => return Err("unexpected discovery request".into()),
        }
        let hold = self.hold_discovery.take();
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        Ok(ApiProviderModelDiscoveryResponse {
            success: true,
            models: Some(vec![]),
            error: None,
        })
    }
    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Err("unexpected files service request".into())
    }
    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        Err("unexpected Git service request".into())
    }
    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        Err("unexpected GH service request".into())
    }
    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        Err("unexpected terminal service request".into())
    }
    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }
    fn on_availability_changed(&self, listener: AvailabilityListener) -> Subscription {
        self.listener.replace(Some(listener));
        Subscription::new(|| ())
    }
    async fn dispose(&self) -> ExecutorResult<()> {
        self.set_availability(ExecutorAvailability::Disposed);
        if let Some(link) = &self.link {
            link.dispose().await;
        }
        Ok(())
    }
}

impl ManagedRemoteExecutor for Runtime {
    fn inventory(&self) -> Option<RemoteExecutorInventory> {
        Some(RemoteExecutorInventory {
            integrations: Vec::new(),
        })
    }
    fn bulk_status(&self) -> ExecutorBulkStatus {
        ExecutorBulkStatus {
            availability: ExecutorBulkAvailability::Offline,
            last_error: None,
        }
    }
    fn on_bulk_changed(&self, _: RemoteBulkListener) -> Subscription {
        Subscription::new(|| ())
    }
    fn diagnostics(&self) -> Option<RpcConnectionDiagnostics> {
        None
    }
    fn worker_process_exited(&self, expected_instance_id: Option<&str>) -> bool {
        if expected_instance_id.is_some_and(|expected| self.info.borrow().instance_id != expected) {
            return false;
        }
        self.set_availability(ExecutorAvailability::Offline);
        true
    }
}

#[derive(Default)]
pub struct Factory(RefCell<Option<Rc<Runtime>>>);

impl Factory {
    pub fn has_runtime(&self) -> bool {
        self.0.borrow().is_some()
    }

    pub fn take_runtime(&self) -> Option<Rc<Runtime>> {
        self.0.take()
    }

    pub fn controller_rpc(&self) -> Option<Rc<ExecutorRpc>> {
        self.0
            .borrow()
            .as_ref()
            .and_then(|runtime| runtime.rpc.borrow().clone())
    }
}

impl RemoteExecutorFactory for Factory {
    fn create(
        &self,
        options: CreateRemoteExecutor,
    ) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
        let runtime = Rc::new(Runtime {
            link: Some(options.link.clone()),
            ..Runtime::new(&options.executor_id, ExecutorAvailability::Offline)
        });
        let weak = Rc::downgrade(&runtime);
        let subscription = options
            .link
            .on_session(Rc::new(move |transport| {
                if let Some(runtime) = weak.upgrade() {
                    let rpc = ExecutorRpc::new(transport, ExecutorRpcContinuity::default());
                    (options.bind_reverse_requests)(rpc.clone());
                    runtime.rpc.replace(Some(rpc));
                    runtime.set_availability(ExecutorAvailability::Ready);
                }
                Ok(())
            }))
            .map_err(|error| error.to_string())?;
        runtime.subscription.replace(Some(subscription));
        self.0.replace(Some(runtime.clone()));
        Ok(runtime)
    }
}

pub async fn fixture() -> (TempDir, Rc<ExecutorManager>, Rc<Runtime>) {
    fixture_with_local(Rc::new(Runtime::new("local", ExecutorAvailability::Ready))).await
}

pub async fn fixture_with_local(local: Rc<Runtime>) -> (TempDir, Rc<ExecutorManager>, Rc<Runtime>) {
    fixture_with_logger(local, Rc::new(create_logger("executor-manager-test"))).await
}

pub async fn fixture_with_logger(
    local: Rc<Runtime>,
    logger: Rc<dyn garcon_base::log::Logger>,
) -> (TempDir, Rc<ExecutorManager>, Rc<Runtime>) {
    fixture_with_optional_local(Some(local), logger).await
}

pub async fn fixture_with_optional_local(
    local: Option<Rc<dyn ExecutionRuntimeApi>>,
    logger: Rc<dyn garcon_base::log::Logger>,
) -> (TempDir, Rc<ExecutorManager>, Rc<Runtime>) {
    let root = tempfile::tempdir().unwrap();
    let snapshot = json!({"version":1,"executors":[{
        "id":ID,"label":"Synthetic worker","enabled":true,
        "secret":SECRET,"noTls":true,
        "connection":{"kind":"executor-connects","advertisedUrl":null},
    }]});
    garcon_base::private_file::file_options()
        .create_new(true)
        .write(true)
        .open(root.path().join("executors.json"))
        .unwrap()
        .write_all(snapshot.to_string().as_bytes())
        .unwrap();
    let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
        .await
        .unwrap();
    let factory = Rc::new(Factory::default());
    let options = ExecutorManagerOptions {
        config,
        remote_factory: factory.clone(),
        credentials: Rc::new(crate::executor_manager::DeniedExecutorCredentials),
        logger,
    };
    let manager = match local {
        Some(local) => ExecutorManager::start_with_test_local(options, local).await,
        None => ExecutorManager::start_without_local(options).await,
    }
    .unwrap();
    let remote = factory.take_runtime().unwrap();
    (root, manager, remote)
}
