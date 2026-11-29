use garcon_base::errors::abort_error;
use garcon_contract::{
    error_codes::ErrorCode, ticket_responses::parse_ticket_project_default,
    tickets::TicketProjectDefault,
};
use garcon_interface::{
    execution_runtime::TicketProjectDefaultRequest,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_stores::tickets::errors::ticket_error;
use tokio_util::sync::CancellationToken;

use crate::executor_manager::ExecutorManager;

pub async fn resolve_ticket_project(
    executors: &ExecutorManager,
    executor: &str,
    directory: &str,
    signal: &CancellationToken,
) -> ExecutorResult<TicketProjectDefault> {
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let result: ExecutorResult<_> = async {
        let service = executors.project_service(executor).await?;
        let project = service
            .ticket_project_default(
                TicketProjectDefaultRequest {
                    project_path: directory.into(),
                },
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            )
            .await?;
        Ok(parse_ticket_project_default(&serde_json::to_value(
            project,
        )?)?)
    }
    .await;
    match result {
        Ok(project) => Ok(project),
        Err(_) if signal.is_cancelled() => Err(abort_error()),
        Err(_) => Err(ticket_error(
            ErrorCode::TICKET_PROJECT_UNAVAILABLE,
            "Cannot resolve the project default. Check the context directory, or enter an explicit project.",
        )),
    }
}
