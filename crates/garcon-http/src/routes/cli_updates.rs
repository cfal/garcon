use std::rc::Rc;

use garcon_contract::{
    agent_cli_update::AgentCliUpdateRequest,
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, is_executor_id_text, parse_executor_id},
};
use garcon_execution::cli_update_service::AgentCliUpdateService;
use garcon_interface::domain_error::DomainError;
use garcon_js::json::drop_value;
use http::{Method, Response, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{deserialize_request, json_response, read_json_body},
    route_error::RouteError,
};

use super::{
    executor_target::{query_value, requested_executor},
    usage::no_store,
};

fn start_request(body: Value) -> Result<AgentCliUpdateRequest, DomainError> {
    let result =
        deserialize_request::<AgentCliUpdateRequest>(&body, ErrorCode::VALIDATION_FAILED.as_str())
            .map_err(|_| {
                if parse_executor_id(&body["executorId"]).is_none() {
                    DomainError::new_validation("Invalid executor ID")
                } else {
                    DomainError::new_validation("agentId is required")
                }
            });
    drop_value(body);
    let request = result?;
    if request
        .executor_id
        .as_deref()
        .is_some_and(|id| !is_executor_id_text(id))
    {
        return Err(DomainError::new_validation("Invalid executor ID"));
    }
    Ok(request)
}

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
                    let update = start_request(body)?;
                    let executor = update.executor_id.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
                    Ok(json_response(
                        StatusCode::OK,
                        &updates.start(executor, update.agent_id.as_str()).await?,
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
        Err(error) => RouteError::reported(error).into_response()?,
    };
    no_store(&mut response);
    Ok(response)
}

#[cfg(test)]
mod tests;
