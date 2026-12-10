use std::rc::Rc;

use garcon_contract::{error_codes::ErrorCode, executors::parse_executor_id};
use garcon_execution::ticket_project::resolve_ticket_project;
use garcon_interface::abort_signal::AbortSignal;
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::tickets::errors::ticket_error;
use http::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    routes::tickets::ticket_request,
    ticket_http::{read_ticket_body, require_ticket_principal, ticket_error_response, ticket_json},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectDefaultBody {
    directory: String,
    #[serde(default)]
    executor_id: Option<String>,
}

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
                    let signal = AbortSignal::from_token(request.body().cancellation().clone());
                    signal.throw_if_aborted()?;
                    let body: ProjectDefaultBody =
                        ticket_request(&read_ticket_body(&mut request).await?)?;
                    let executor =
                        parse_executor_id(&body.executor_id.map_or(Value::Null, Value::String))
                            .ok_or_else(|| {
                                ticket_error(
                                    ErrorCode::TICKET_VALIDATION_FAILED,
                                    "Invalid executor ID",
                                )
                            })?;
                    let project =
                        resolve_ticket_project(&executors, &executor, &body.directory, &signal)
                            .await?;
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
