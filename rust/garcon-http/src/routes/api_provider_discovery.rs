//! Serves the non-persisting test and model-discovery operations.

use std::rc::Rc;

use garcon_base::{errors::ErrorInput, http_error::json_error_from_unknown};
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse, executors::LOCAL_EXECUTOR_ID,
};
use garcon_execution::{
    api_provider_discovery::ApiProviderDiscoveryService, types::ExecutionOperationResult,
};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body},
};

use super::executor_target::requested_executor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoveryAction {
    Test,
    Models,
}

pub fn create_api_provider_discovery_routes(
    discovery: Rc<ApiProviderDiscoveryService>,
) -> RouteMap<Route> {
    discovery_routes(async move |action, body, executor| match action {
        DiscoveryAction::Test => discovery.test(body, executor).await,
        DiscoveryAction::Models => discovery.discover_models(body, executor).await,
    })
}

fn discovery_routes(
    dispatch: impl AsyncFn(
        DiscoveryAction,
        &Value,
        &str,
    ) -> ExecutionOperationResult<ApiProviderModelDiscoveryResponse>
    + 'static,
) -> RouteMap<Route> {
    let dispatch = Rc::new(dispatch);
    [
        ("/api/v1/api-providers/test", DiscoveryAction::Test),
        ("/api/v1/api-providers/models", DiscoveryAction::Models),
    ]
    .into_iter()
    .map(|(path, action)| {
        let dispatch = dispatch.clone();
        let route = Route::new(Default::default(), move |request, url, _| {
            let dispatch = dispatch.clone();
            async move {
                let body = read_json_body(request).await?;
                let result: RouteResult = async {
                    let requested = requested_executor(&url)?;
                    let executor = requested.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
                    let answer = dispatch(action, &body, executor).await?;
                    Ok(json_response(StatusCode::OK, &answer)?)
                }
                .await;
                match result {
                    Ok(response) => Ok(response),
                    Err(error) => Ok(json_error_from_unknown(
                        ErrorInput::Error(error.as_ref()),
                        Some(400.0),
                        None,
                        None,
                    )?
                    .map(Some)),
                }
            }
        });
        (path.into(), [(Method::POST, route)].into())
    })
    .collect()
}

#[cfg(test)]
mod tests;
