//! Resolves the ticket project default on its selected executor.

use std::rc::Rc;

use garcon_base::ticket_error::validate_ticket_input;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::parse_executor_id,
    ticket_responses::parse_ticket_project_default,
    ticket_validation::{ticket_record, ticket_string},
    tickets::TicketProjectDefault,
};
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{
    execution_runtime::TicketProjectDefaultRequest,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_stores::tickets::errors::ticket_error;
use http::{Method, StatusCode};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    ticket_http::{read_ticket_body, require_ticket_principal, ticket_error_response, ticket_json},
};

pub fn create_ticket_project_routes(executors: Rc<ExecutorManager>) -> RouteMap<Route> {
    let post = Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        move |mut request, _, context| {
            let executors = executors.clone();
            async move {
                let result: RouteResult = async {
                    require_ticket_principal(&context)?;
                    let signal = request.body().cancellation().clone();
                    check_cancellation(&signal)?;
                    let raw = read_ticket_body(&mut request).await?;
                    let directory = validate_ticket_input(|| {
                        let input = ticket_record(&raw, &["directory", "executorId"])?;
                        ticket_string(input.get("directory").unwrap_or(&Value::Null), "directory")
                    })?;
                    let executor = parse_executor_id(&raw["executorId"]).ok_or_else(|| {
                        ticket_error(ErrorCode::TICKET_VALIDATION_FAILED, "Invalid executor ID")
                    })?;
                    let project = resolve(&executors, &executor, directory, &signal).await?;
                    ticket_json(&project, StatusCode::OK)
                }
                .await;
                match result {
                    Ok(reply) => Ok(reply),
                    Err(error) => ticket_error_response(error.as_ref()),
                }
            }
        },
    );
    RouteMap::from([(
        "/api/v1/tickets/project-default".into(),
        [(Method::POST, post)].into(),
    )])
}

async fn resolve(
    executors: &ExecutorManager,
    executor: &str,
    directory: &str,
    signal: &CancellationToken,
) -> ExecutorResult<TicketProjectDefault> {
    check_cancellation(signal)?;
    let result: ExecutorResult<TicketProjectDefault> = async {
        let service = executors.project_service(executor).await?;
        let project = service
            .ticket_project_default(
                TicketProjectDefaultRequest {
                    project_path: directory.to_owned(),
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
        Err(_) => {
            check_cancellation(signal)?;
            Err(ticket_error(
                ErrorCode::TICKET_PROJECT_UNAVAILABLE,
                "Cannot resolve the project default. Check the context directory, or enter an explicit project.",
            ))
        }
    }
}

fn check_cancellation(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err("The operation was aborted.".into());
    }
    Ok(())
}
