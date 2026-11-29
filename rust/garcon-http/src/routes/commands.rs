//! Ports `server/controller/routes/commands.ts`.

use std::rc::Rc;

use garcon_base::{errors::ErrorInput, http_error::json_error_from_unknown};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    project_resolution::ProjectResolution, slash_commands::SlashCommandsResponse,
};
use garcon_execution::{agent_registry::AgentRegistry, executor_manager::ExecutorManager};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_js::trim;
use http::{Method, Response, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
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
    let route = Route::new(Default::default(), move |request, url, _| {
        let (registry, executors, agents) = (registry.clone(), executors.clone(), agents.clone());
        async move {
            let signal = request.body().cancellation();
            let result: RouteResult = async {
                let target = capture_executor(&url, &registry)?;
                let path = project_path(&target, &url)?;
                let resolution = executors
                    .inspect_project(
                        path.clone(),
                        Some(&target.executor_id),
                        Some(ExecutorCallOptions {
                            signal: Some(signal.clone()),
                            ..Default::default()
                        }),
                    )
                    .await?;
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
                    return Ok(route_error("agent is required", 400.0, None, None));
                };
                let commands = agents
                    .get_slash_commands(agent, &project_path, Some(&target.executor_id))
                    .await?;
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
                Err(error) => Ok(json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    None,
                    None,
                    None,
                )?
                .map(Some)),
            }
        }
    });
    RouteMap::from([("/api/v1/commands".into(), [(Method::GET, route)].into())])
}
