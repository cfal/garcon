use std::rc::Rc;

use garcon_contract::generation_test_contracts::{
    GenerationModelTestRequest, GenerationTestTarget,
};
use garcon_contract::strict_json;
use garcon_execution::{
    generation_model_test::test_generation_model, generation_services::GenerationServices,
};
use garcon_js::utf16;
use http::{Method, StatusCode};
use serde::{Deserialize, Deserializer};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body},
    route_error::RouteError,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelTestInput {
    target: GenerationTestTarget,
    #[serde(default, deserialize_with = "configuration_key")]
    configuration_key: Option<String>,
}

fn configuration_key<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(String::deserialize(deserializer)
        .ok()
        .filter(|key| utf16::len(key) <= 2048))
}

pub fn create_generation_model_test_routes(services: Rc<GenerationServices>) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, _, _| {
        let services = services.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = read_json_body(request).await?;
            let Ok(request) = strict_json::decode::<ModelTestInput>(&body) else {
                return RouteError::envelope(
                    StatusCode::BAD_REQUEST,
                    "GENERATION_TEST_INVALID_TARGET",
                    "Invalid generation test target.",
                    false,
                )
                .into_response();
            };
            let Some(configuration_key) = request.configuration_key else {
                return RouteError::envelope(
                    StatusCode::BAD_REQUEST,
                    "GENERATION_TEST_INVALID_CONFIGURATION",
                    "Invalid generation test configuration.",
                    false,
                )
                .into_response();
            };
            let input = GenerationModelTestRequest {
                target: request.target,
                configuration_key,
            };
            match test_generation_model(&input, &services, Some(&signal)).await {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => RouteError::reported(error.0.into()).into_response(),
            }
        }
    });
    RouteMap::from([(
        "/api/v1/app/generation/test".into(),
        [(Method::POST, route)].into(),
    )])
}

#[cfg(test)]
mod tests;
