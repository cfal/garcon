use std::rc::Rc;

use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode,
    project_resolution::ProjectResolution,
    slash_commands::{SlashCommand, SlashCommandsResponse},
};
use garcon_execution::{agent_registry::AgentRegistry, types::ExecutionOperationResult};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_js::trim;
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, Response, StatusCode};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    route_error::RouteError,
};

use super::{
    executor_target::{capture_executor, query_value},
    project_path_resolver::{UnavailableProject, check_binding, project_path},
};

pub fn create_commands_routes(
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
    agents: Rc<AgentRegistry>,
) -> RouteMap<Route> {
    commands_routes(
        registry,
        async move |path, executor, signal| {
            executors
                .inspect_project(
                    path,
                    Some(executor),
                    Some(ExecutorCallOptions {
                        signal: Some(signal),
                        ..Default::default()
                    }),
                )
                .await
        },
        async move |agent, project, executor| {
            agents
                .get_slash_commands(agent, project, Some(executor))
                .await
        },
    )
}

fn commands_routes(
    registry: Rc<ChatRegistry>,
    inspect: impl AsyncFn(
        String,
        &str,
        CancellationToken,
    ) -> ExecutionOperationResult<ProjectResolution>
    + 'static,
    discover: impl AsyncFn(&str, &str, &str) -> ExecutionOperationResult<Vec<SlashCommand>> + 'static,
) -> RouteMap<Route> {
    let inspect = Rc::new(inspect);
    let discover = Rc::new(discover);
    let route = Route::new(Default::default(), move |request, url, _| {
        let (registry, inspect, discover) = (registry.clone(), inspect.clone(), discover.clone());
        async move {
            let signal = request.body().cancellation();
            let result: RouteResult = async {
                let target = capture_executor(&url, &registry)?;
                let path = project_path(&target, &url)?;
                let resolution =
                    inspect(path.0.clone(), &target.executor_id, signal.clone()).await?;
                check_binding(&registry, &target)?;
                let project_path = match resolution {
                    ProjectResolution::Available {
                        effective_project_key,
                    } => effective_project_key,
                    ProjectResolution::Unavailable { reason } => {
                        return UnavailableProject { path, reason }.response();
                    }
                };
                if signal.is_cancelled() {
                    return Ok(Response::builder().status(499).body(None)?);
                }
                let agent = query_value(&url, "agent");
                let Some(agent) = agent.as_deref().map(trim).filter(|agent| !agent.is_empty())
                else {
                    return RouteError::envelope(
                        StatusCode::BAD_REQUEST,
                        ErrorCode::VALIDATION_FAILED.as_str(),
                        "agent is required",
                        false,
                    )
                    .into_response();
                };
                let commands = discover(agent, &project_path, &target.executor_id).await?;
                Ok(json_response(
                    StatusCode::OK,
                    &SlashCommandsResponse { commands },
                )?)
            }
            .await;
            match result {
                Ok(response) => Ok(response),
                Err(_) if signal.is_cancelled() => {
                    Ok(Response::builder().status(499).body(None)?)
                }
                Err(error) => RouteError::reported(error).into_response(),
            }
        }
    });
    RouteMap::from([("/api/v1/commands".into(), [(Method::GET, route)].into())])
}

#[cfg(test)]
mod tests;
