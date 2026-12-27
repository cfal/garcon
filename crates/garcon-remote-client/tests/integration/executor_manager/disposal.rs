use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{log::create_logger, subscription::Subscription};
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::{ExecutorBulkStatus, ExecutorSnapshotAvailability},
};
use garcon_interface::{
    browser::ExecutionBrowserService,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};
use garcon_link::rpc_connection::RpcConnectionDiagnostics;
use garcon_remote_client::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_fixture::Factory,
    executor_manager_ports::{
        CreateRemoteExecutor, ManagedRemoteExecutor, RemoteExecutorFactory, RemoteExecutorInventory,
    },
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use serde_json::json;
use tokio::task::LocalSet;

struct ObserveUnsubscribe {
    inner: Rc<dyn ManagedRemoteExecutor>,
    disposed: Rc<Cell<bool>>,
    observe: Rc<dyn Fn(bool)>,
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for ObserveUnsubscribe {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn availability(&self) -> ExecutorAvailability {
        self.inner.availability()
    }

    async fn get_info(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        self.inner.get_info(options).await
    }

    async fn get_agent_integration(
        &self,
        agent_id: &str,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.inner.get_agent_integration(agent_id, options).await
    }

    async fn get_project_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.inner.get_project_service(options).await
    }

    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        self.inner
            .discover_api_provider_models(request, options)
            .await
    }

    async fn get_files_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.inner.get_files_service(options).await
    }

    async fn get_git_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        self.inner.get_git_service(options).await
    }

    async fn get_gh_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.inner.get_gh_service(options).await
    }

    async fn get_terminal_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        self.inner.get_terminal_service(options).await
    }

    async fn get_browser_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionBrowserService>> {
        self.inner.get_browser_service(options).await
    }

    fn on_availability_changed(&self, listener: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        self.inner.on_availability_changed(listener)
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        self.inner.dispose().await?;
        self.disposed.set(true);
        Ok(())
    }
}

impl ManagedRemoteExecutor for ObserveUnsubscribe {
    fn inventory(&self) -> Option<RemoteExecutorInventory> {
        self.inner.inventory()
    }

    fn bulk_status(&self) -> ExecutorBulkStatus {
        self.inner.bulk_status()
    }

    fn on_bulk_changed(&self, listener: Rc<dyn Fn(ExecutorBulkStatus)>) -> Subscription {
        let subscription = self.inner.on_bulk_changed(listener);
        let (disposed, observe) = (self.disposed.clone(), self.observe.clone());
        Subscription::new(move || {
            drop(subscription);
            observe(disposed.get());
        })
    }

    fn diagnostics(&self) -> Option<RpcConnectionDiagnostics> {
        self.inner.diagnostics()
    }

    fn worker_process_exited(&self, expected_instance_id: Option<&str>) -> bool {
        self.inner.worker_process_exited(expected_instance_id)
    }
}

struct ObservingFactory(Rc<dyn Fn(bool)>);

impl RemoteExecutorFactory for ObservingFactory {
    fn create(
        &self,
        options: CreateRemoteExecutor,
    ) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
        Ok(Rc::new(ObserveUnsubscribe {
            inner: Factory::default().create(options)?,
            disposed: Rc::default(),
            observe: self.0.clone(),
        }))
    }
}

#[tokio::test]
async fn remote_unsubscribe_can_list_after_runtime_disposal() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let remote = config
                .create(
                    json!({"direction": "executor-connects", "label": "Synthetic worker"}),
                    Some(
                        garcon_stores::executors::config_store::ExecutorPublicBase::Current(
                            "https://synthetic.test".into(),
                        ),
                    ),
                )
                .await
                .unwrap();
            let owner = Rc::new(RefCell::new(Weak::<ExecutorManager>::new()));
            let observations = Rc::new(RefCell::new(Vec::new()));
            let factory = ObservingFactory(Rc::new({
                let (owner, observations, id) =
                    (owner.clone(), observations.clone(), remote.id.clone());
                move |disposed| {
                    let manager = owner.borrow().upgrade().unwrap();
                    assert!(!manager.is_ready(&id));
                    let mapped = manager.list().iter().any(|entry| entry.id == id);
                    observations.borrow_mut().push((disposed, mapped));
                }
            }));
            let manager = ExecutorManager::start_without_local(ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(factory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("executor-manager-test")),
            })
            .await
            .unwrap();
            owner.replace(Rc::downgrade(&manager));
            assert!(manager.list().iter().any(|entry| entry.id == remote.id));

            manager.dispose().await.unwrap();
            manager.dispose().await.unwrap();

            assert_eq!(*observations.borrow(), [(true, false)]);
        })
        .await;
}

#[tokio::test]
async fn remote_factory_can_resolve_the_link_before_installing_the_runtime() {
    struct InspectingFactory<F>(F);

    impl<F: Fn(&CreateRemoteExecutor)> RemoteExecutorFactory for InspectingFactory<F> {
        fn create(
            &self,
            options: CreateRemoteExecutor,
        ) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
            (self.0)(&options);
            Factory::default().create(options)
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let owner = Rc::new(RefCell::new(Weak::<ExecutorManager>::new()));
            let observed_link = Rc::new(RefCell::new(None));
            let factory = InspectingFactory({
                let owner = owner.clone();
                let observed_link = observed_link.clone();
                move |options: &CreateRemoteExecutor| {
                    let manager = owner.borrow().upgrade().unwrap();
                    assert!(!manager.is_ready(&options.executor_id));
                    (options.report_setup_error)("Synthetic setup failure");
                    let link = manager
                        .inbound_link(&options.executor_id)
                        .filter(|link| Rc::ptr_eq(link, &options.link));
                    observed_link.replace(link.as_ref().map(Rc::downgrade));
                    let snapshot = manager
                        .list()
                        .into_iter()
                        .find(|entry| entry.id == options.executor_id)
                        .unwrap();
                    assert_eq!(snapshot.availability, ExecutorSnapshotAvailability::Offline);
                    assert!(manager.require_executor(&options.executor_id).is_err());
                }
            });
            let manager = ExecutorManager::start_without_local(ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(factory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("executor-manager-test")),
            })
            .await
            .unwrap();
            owner.replace(Rc::downgrade(&manager));

            let remote = manager
                .create(
                    json!({"direction": "executor-connects", "label": "Synthetic worker"}),
                    Some(
                        garcon_stores::executors::config_store::ExecutorPublicBase::Current(
                            "https://synthetic.test".into(),
                        ),
                    ),
                    None,
                )
                .await
                .unwrap();
            let installed_link = manager.inbound_link(&remote.id).unwrap();
            let installing_link = observed_link
                .take()
                .and_then(|link| link.upgrade())
                .expect("the factory must see its inbound link during installation");
            assert!(Rc::ptr_eq(&installed_link, &installing_link));
            manager.dispose().await.unwrap();
        })
        .await;
}
