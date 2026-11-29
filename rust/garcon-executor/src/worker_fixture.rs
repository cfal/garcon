//! Runs the production worker with synthetic provider facets in integration tests.

use super::*;
use garcon_interface::resources::AgentResourceScope;

pub struct WorkerFixture {
    _session: Subscription,
    worker: Rc<Worker>,
}

impl WorkerFixture {
    pub fn start(
        link: Rc<WebSocketLink>,
        executor_id: &str,
        project: &str,
        environment: ChildEnvironment,
        integration_id: &str,
        grace_ms: Option<u64>,
        create: impl FnOnce(AgentResourceScope) -> AgentIntegration,
    ) -> ExecutorResult<Self> {
        let mut worker = Worker::new(
            link.clone(),
            project.into(),
            project.into(),
            environment.clone(),
        );
        if let Some(ms) = grace_ms {
            Rc::get_mut(&mut worker).unwrap().relay = ProducerRelay::with_test_grace(ms);
        }
        let instance_id = Uuid::new_v4().to_string();
        let integration = create(AgentResourceScope {
            executor_id: executor_id.into(),
            instance_id: instance_id.clone(),
            integration_id: integration_id.into(),
        });
        let executor = Executor::start_with_integrations(
            ExecutorOptions {
                executor_id: executor_id.into(),
                project_base_path: project.into(),
                terminal_runtime_id: Some(link.runtime_id.clone()),
                user_shell: None,
                child_environment: Some(environment),
                integrations: None,
            },
            instance_id,
            IntegrationRegistry::from_instances([Rc::new(integration)])?,
        )?;
        worker.executor.replace(Some(executor));
        let session = worker.on_session().map_err(own_rpc_error)?;
        Ok(Self {
            _session: session,
            worker,
        })
    }

    pub async fn dispose(self) {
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
