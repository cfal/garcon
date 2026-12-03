//! Ports `server/legacy/server/controller/routes/agent-cli-updates.ts`.

use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_contract::executors::{LOCAL_EXECUTOR_ID, parse_executor_id};
use garcon_execution::cli_update_service::AgentCliUpdateService;
use garcon_js::trim;
use http::{Method, Response, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

use super::{
    executor_target::{query_value, requested_executor},
    usage::no_store,
};

pub fn create_cli_update_routes(updates: Rc<AgentCliUpdateService>) -> RouteMap<Route> {
    let get = Route::new(Default::default(), {
        let updates = updates.clone();
        move |request, url, _| {
            let updates = updates.clone();
            async move {
                let signal = request.body().cancellation();
                let result: RouteResult = async {
                    let executor = requested_executor(&url)?;
                    let agents: Vec<_> = url
                        .query_pairs()
                        .filter_map(|(name, value)| (name == "agent").then(|| value.into_owned()))
                        .collect();
                    let refresh = query_value(&url, "refresh").as_deref() == Some("1");
                    Ok(json_response(
                        StatusCode::OK,
                        &updates
                            .statuses(
                                executor.as_deref().unwrap_or(LOCAL_EXECUTOR_ID),
                                refresh,
                                (!agents.is_empty()).then_some(agents.as_slice()),
                                Some(signal),
                            )
                            .await?,
                    )?)
                }
                .await;
                let result = match result {
                    Err(_) if signal.is_cancelled() => {
                        Ok(Response::builder().status(499).body(None)?)
                    }
                    other => other,
                };
                uncached(result)
            }
        }
    });
    let post = Route::new(Default::default(), move |request, _, _| {
        let updates = updates.clone();
        async move {
            let body = read_json_body(request).await?;
            uncached(
                async {
                    let executor = parse_executor_id(&body["executorId"])
                        .ok_or_else(|| DomainError::new_validation("Invalid executor ID"))?;
                    let agent = body["agentId"]
                        .as_str()
                        .map(trim)
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| DomainError::new_validation("agentId is required"))?;
                    Ok(json_response(
                        StatusCode::OK,
                        &updates.start(&executor, agent).await?,
                    )?)
                }
                .await,
            )
        }
    });
    RouteMap::from([(
        "/api/v1/agents/cli-updates".into(),
        [
            (Method::GET, get),
            (Method::POST, post.workspace_mutation()),
        ]
        .into(),
    )])
}

fn uncached(result: RouteResult) -> RouteResult {
    let mut response = match result {
        Ok(response) => response,
        Err(error) => unknown_error_response(error.as_ref())?,
    };
    no_store(&mut response);
    Ok(response)
}

#[cfg(test)]
mod tests;
