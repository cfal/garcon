//! Ports `server/controller/routes/agent-cli-updates.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::executors::{LOCAL_EXECUTOR_ID, parse_executor_id};
use garcon_execution::cli_update_service::AgentCliUpdateService;
use garcon_js::trim;
use http::{Method, Response, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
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
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => {
                    return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                }
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
            };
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
        [(Method::GET, get), (Method::POST, post)].into(),
    )])
}

fn uncached(result: RouteResult) -> RouteResult {
    let mut response = match result {
        Ok(response) => response,
        Err(error) => {
            json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?.map(Some)
        }
    };
    no_store(&mut response);
    Ok(response)
}
