use std::rc::Rc;

use garcon_contract::{
    agent_cli_update::AgentCliUpdateRequest,
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, is_executor_id_text},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::cli_update_service::AgentCliUpdateService;
use garcon_interface::domain_error::DomainError;
use garcon_js::json::drop_value;
use http::{Method, Response, StatusCode};
use serde::{Deserialize, Deserializer};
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInput {
    executor_id: Option<String>,
    #[serde(default, deserialize_with = "agent_id")]
    agent_id: Option<NonEmptyTrimmedString>,
}

fn agent_id<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<NonEmptyTrimmedString>, D::Error> {
    Ok(NonEmptyTrimmedString::deserialize(input).ok())
}

fn start_request(body: Value) -> Result<AgentCliUpdateRequest, DomainError> {
    let missing_agent = || DomainError::new_validation("agentId is required");
    let invalid_executor = || DomainError::new_validation("Invalid executor ID");
    let input = deserialize_request::<UpdateInput>(&body, ErrorCode::VALIDATION_FAILED.as_str())
        .map_err(|_| {
            if body.is_object() {
                invalid_executor()
            } else {
                missing_agent()
            }
        });
    drop_value(body);
    let input = input?;
    if input
        .executor_id
        .as_deref()
        .is_some_and(|id| !is_executor_id_text(id))
    {
        return Err(invalid_executor());
    }
    Ok(AgentCliUpdateRequest {
        executor_id: input.executor_id,
        agent_id: input.agent_id.ok_or_else(missing_agent)?,
    })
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
