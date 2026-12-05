use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::tickets::TicketProjectDefault;
use garcon_executor_facade::{ExecutorAbortSignal, OwnedExecutorError, backend::ProjectPort};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutionProjectInspectResponse, ExecutionRuntimeApi,
        ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};

use crate::local_island::{
    abort::with_local,
    request::{Lane, Operation},
    runtime::LocalBackend,
};

#[async_trait]
impl ProjectPort for LocalBackend {
    async fn inspect_project(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<ExecutionProjectInspectResponse, OwnedExecutorError> {
        self.call(Inspect(request, options)).await
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<String, OwnedExecutorError> {
        self.call(FileMentions(request, options)).await
    }

    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<ExecutorAbortSignal>>,
    ) -> Result<TicketProjectDefault, OwnedExecutorError> {
        self.call(TicketProject(request, options)).await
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
            Some(signal) => with_local(&signal, |local| run(Some(local))).await,
            None => run(None).await,
        }
    }
}
