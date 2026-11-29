//! Serves the workspace generation-model validation action.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::generation_test_contracts::{
    GenerationModelTestRequest, is_generation_test_target,
};
use garcon_execution::{
    generation_model_test::test_generation_model, generation_services::GenerationServices,
};
use garcon_js::utf16;
use http::{Method, StatusCode};

use crate::{compose_routes::RouteMap, http_route_types::Route, json_route::json_response};

pub fn create_generation_model_test_routes(services: Rc<GenerationServices>) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, _, _| {
        let services = services.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => {
                    return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                }
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
            };
            let Some(target) = is_generation_test_target(&body["target"]) else {
                return Ok(json_error(
                    "Invalid generation test target.",
                    400.0,
                    Some("GENERATION_TEST_INVALID_TARGET"),
                    Some(false),
                    None,
                )?
                .map(Some));
            };
            let Some(key) = body["configurationKey"]
                .as_str()
                .filter(|key| utf16::len(key) <= 2048)
            else {
                return Ok(json_error(
                    "Invalid generation test configuration.",
                    400.0,
                    Some("GENERATION_TEST_INVALID_CONFIGURATION"),
                    Some(false),
                    None,
                )?
                .map(Some));
            };
            let input = GenerationModelTestRequest {
                target,
                configuration_key: key.into(),
            };
            match test_generation_model(&input, &services, Some(&signal)).await {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => {
                    Ok(
                        json_error_from_unknown(ErrorInput::Error(&error.0), None, None, None)?
                            .map(Some),
                    )
                }
            }
        }
    });
    RouteMap::from([(
        "/api/v1/app/generation/test".into(),
        [(Method::POST, route)].into(),
    )])
}
