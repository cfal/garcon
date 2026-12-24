use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_contract::api_providers::ApiProviderModelDiscoveryResponse;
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

enum RuntimeState {
    Ready(ExecutorInfo),
    Offline { id: String, reason: &'static str },
}

pub struct RuntimeFake {
    state: RuntimeState,
    project: Option<Box<dyn Fn() -> Rc<dyn ExecutionProjectService>>>,
    files: Option<Box<dyn Fn() -> Rc<dyn ExecutionFilesService>>>,
}

impl RuntimeFake {
    pub fn ready(info: ExecutorInfo) -> Self {
        Self {
            state: RuntimeState::Ready(info),
            project: None,
            files: None,
        }
    }

    pub fn offline(id: impl Into<String>, reason: &'static str) -> Self {
        Self {
            state: RuntimeState::Offline {
                id: id.into(),
                reason,
            },
            project: None,
            files: None,
        }
    }

    pub fn with_project(
        mut self,
        project: impl Fn() -> Rc<dyn ExecutionProjectService> + 'static,
    ) -> Self {
        self.project = Some(Box::new(project));
        self
    }

    pub fn with_files(
        mut self,
        files: impl Fn() -> Rc<dyn ExecutionFilesService> + 'static,
    ) -> Self {
        self.files = Some(Box::new(files));
        self
    }
}

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for RuntimeFake {
    fn id(&self) -> &str {
        match &self.state {
            RuntimeState::Ready(info) => &info.executor_id,
            RuntimeState::Offline { id, .. } => id,
        }
    }

    fn availability(&self) -> ExecutorAvailability {
        match self.state {
            RuntimeState::Ready(_) => ExecutorAvailability::Ready,
            RuntimeState::Offline { .. } => ExecutorAvailability::Offline,
        }
    }

    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        match &self.state {
            RuntimeState::Ready(info) => Ok(info.clone()),
            RuntimeState::Offline { reason, .. } => Err((*reason).into()),
        }
    }

    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        panic!("unexpected agent lookup")
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Ok(self.project.as_ref().expect("unexpected project lookup")())
    }

    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        panic!("unexpected model discovery")
    }

    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Ok(self.files.as_ref().expect("unexpected Files lookup")())
    }

    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        panic!("unexpected Git lookup")
    }

    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        panic!("unexpected GH lookup")
    }

    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        panic!("unexpected terminal lookup")
    }

    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }

    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}
