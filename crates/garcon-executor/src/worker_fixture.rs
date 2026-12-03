//! Runs the production worker with synthetic provider facets in integration tests.

use super::*;
use garcon_interface::{host::AgentHost, integration::AGENT_INTEGRATION_API_VERSION};

struct FixtureClass<'a, F> {
    id: &'a str,
    create: Cell<Option<F>>,
}

impl<F: FnOnce(AgentHost) -> AgentIntegration> AgentIntegrationClass for FixtureClass<'_, F> {
    fn integration_id(&self) -> &str {
        self.id
    }

    fn api_version(&self) -> u64 {
        AGENT_INTEGRATION_API_VERSION
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        self.create.take().unwrap()(host)
    }
}

pub struct WorkerFixture {
    _session: Subscription,
    worker: Rc<Worker>,
    gateway: RefCell<Option<CliGateway>>,
}

#[derive(Clone, Copy, Default)]
pub struct WorkerFixtureRelayOptions {
    pub grace_ms: Option<u64>,
    pub superseded_grace_ms: Option<u64>,
    pub retained_bytes: Option<usize>,
}

impl WorkerFixture {
    pub fn start(
        link: Rc<WebSocketLink>,
        executor_id: &str,
        project: &str,
        environment: ChildEnvironment,
        integration_id: &str,
        relay: WorkerFixtureRelayOptions,
        create: impl FnOnce(AgentHost) -> AgentIntegration,
    ) -> ExecutorResult<Self> {
        let mut worker = Worker::new(
            link.clone(),
            project.into(),
            project.into(),
            environment.clone(),
        );
        Rc::get_mut(&mut worker).unwrap().relay = ProducerRelay::with_test_limits(
            relay.grace_ms,
            relay.superseded_grace_ms,
            relay.retained_bytes,
        );
        let class = FixtureClass {
            id: integration_id,
            create: Cell::new(Some(create)),
        };
        let executor = Executor::build_unstarted(
            ExecutorOptions {
                executor_id: executor_id.into(),
                project_base_path: project.into(),
                terminal_runtime_id: Some(link.runtime_id.clone()),
                user_shell: None,
                child_environment: Some(environment),
                integrations: Some(ExecutorIntegrationOptions {
                    workspace_dir: project.into(),
                    resolve_credential: Rc::new({
                        let worker = Rc::downgrade(&worker);
                        move |request| {
                            let connection = worker.upgrade().and_then(|worker| {
                                worker
                                    .serving
                                    .borrow()
                                    .as_ref()
                                    .map(|serving| serving.connection.clone())
                            });
                            Box::pin(resolve_credential(connection, request))
                        }
                    }),
                }),
            },
            &[&class],
        )?;
        worker.executor.replace(Some(executor));
        let session = worker.on_session().map_err(own_rpc_error)?;
        Ok(Self {
            _session: session,
            worker,
            gateway: RefCell::default(),
        })
    }

    pub async fn start_cli_gateway(
        &self,
        config_dir: &str,
    ) -> ExecutorResult<garcon_ipc::Endpoint> {
        assert!(
            self.gateway.borrow().is_none(),
            "fixture gateway already started"
        );
        let root = std::path::Path::new(config_dir);
        tokio::fs::create_dir_all(root.join("executor")).await?;
        let endpoint =
            garcon_ipc::Endpoint::resolve(root, garcon_ipc::RuntimeKind::Executor).await?;
        let worker = Rc::downgrade(&self.worker);
        let gateway = CliGateway::start(
            &endpoint,
            Rc::new(move || {
                worker.upgrade().and_then(|worker| {
                    worker
                        .serving
                        .borrow()
                        .as_ref()
                        .map(|serving| serving.connection.clone())
                })
            }),
        )
        .await?;
        self.gateway.replace(Some(gateway));
        Ok(endpoint)
    }

    pub fn journal_size(&self) -> usize {
        self.worker.journal.size()
    }

    pub fn running_journaled_calls(&self) -> usize {
        self.worker.journal.running()
    }

    pub fn relay_binding_count(&self) -> usize {
        self.worker.relay.test_binding_count()
    }

    pub async fn dispose(self) {
        if let Some(gateway) = self.gateway.into_inner() {
            gateway.dispose().await.unwrap();
        }
        self.worker.link.dispose().await;
        if let Some(serving) = self.worker.serving.take() {
            serving.server.dispose();
        }
        self.worker.relay.dispose();
        self.worker.journal.dispose();
        let executor = self.worker.executor.take();
        if let Some(executor) = executor {
            let _ = executor.api.dispose().await;
        }
    }
}
