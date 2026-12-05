use std::rc::Rc;

use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse, tickets::TicketProjectDefault,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest,
        ExecutionProjectInspectResponse, ExecutionRuntimeApi, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};

use crate::local_island::{
    ExecutorAbortSignal, ExecutorFacade, OwnedExecutorError,
    request::{Lane, Operation},
};

impl ExecutorFacade {
    pub async fn inspect_project(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<ExecutionProjectInspectResponse, OwnedExecutorError> {
        self.call(Inspect(request, options)).await
    }

    pub async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<String, OwnedExecutorError> {
        self.call(FileMentions(request, options)).await
    }

    pub async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<ExecutorAbortSignal>>,
    ) -> Result<TicketProjectDefault, OwnedExecutorError> {
        self.call(TicketProject(request, options)).await
    }

    pub async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<ApiProviderModelDiscoveryResponse, OwnedExecutorError> {
        self.call(DiscoverModels(request, options)).await
    }
}

struct Inspect(ExecutionProjectInspectRequest, Option<ExecutorCallOptions>);

impl Operation for Inspect {
    const LANE: Lane = Lane::Work;
    type Output = ExecutionProjectInspectResponse;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<Self::Output> {
        api.get_project_service(None)
            .await?
            .inspect(self.0, self.1)
            .await
    }
}

struct FileMentions(ResolveFileMentionsRequest, Option<ExecutorCallOptions>);

impl Operation for FileMentions {
    const LANE: Lane = Lane::Work;
    type Output = String;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<Self::Output> {
        api.get_project_service(None)
            .await?
            .resolve_file_mentions(self.0, self.1)
            .await
    }
}

struct TicketProject(
    TicketProjectDefaultRequest,
    Option<ExecutorCallOptions<ExecutorAbortSignal>>,
);

impl Operation for TicketProject {
    const LANE: Lane = Lane::Work;
    type Output = TicketProjectDefault;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<Self::Output> {
        let service = api.get_project_service(None).await?;
        let Some(ExecutorCallOptions {
            signal,
            timeout_ms,
            dispatch_deadline,
        }) = self.1
        else {
            return service.ticket_project_default(self.0, None).await;
        };
        let run = async |signal: Option<AbortSignal>| {
            service
                .ticket_project_default(
                    self.0,
                    Some(ExecutorCallOptions {
                        signal,
                        timeout_ms,
                        dispatch_deadline,
                    }),
                )
                .await
        };
        match signal {
            Some(signal) => signal.with_local(|local| run(Some(local))).await,
            None => run(None).await,
        }
    }
}

struct DiscoverModels(ApiProviderDiscoveryRequest, Option<ExecutorCallOptions>);

impl Operation for DiscoverModels {
    const LANE: Lane = Lane::Work;
    type Output = ApiProviderModelDiscoveryResponse;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<Self::Output> {
        api.discover_api_provider_models(self.0, self.1).await
    }
}
