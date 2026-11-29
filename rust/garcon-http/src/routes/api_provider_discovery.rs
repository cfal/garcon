//! Serves the non-persisting test and model-discovery operations.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_execution::api_provider_discovery::ApiProviderDiscoveryService;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::executor_target::requested_executor;

#[derive(Clone, Copy)]
enum DiscoveryAction {
    Test,
    Models,
}

pub fn create_api_provider_discovery_routes(
    discovery: Rc<ApiProviderDiscoveryService>,
) -> RouteMap<Route> {
    [
        ("/api/v1/api-providers/test", DiscoveryAction::Test),
        ("/api/v1/api-providers/models", DiscoveryAction::Models),
    ]
    .into_iter()
    .map(|(path, action)| {
        let discovery = discovery.clone();
        let route = Route::new(Default::default(), move |request, url, _| {
            let discovery = discovery.clone();
            async move {
                let body = match parse_json_body(request).await {
                    Ok(body) => body,
                    Err(JsonBodyError::Malformed(_)) => {
                        return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                    }
                    Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
                };
                let result: RouteResult = async {
                    let requested = requested_executor(&url)?;
                    let executor = requested.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
                    let answer = match action {
                        DiscoveryAction::Test => discovery.test(&body, executor).await?,
                        DiscoveryAction::Models => {
                            discovery.discover_models(&body, executor).await?
                        }
                    };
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
