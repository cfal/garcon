//! Ports `server/controller/routes/prompt-refinement.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_execution::{
    generation_services::GenerationServices,
    refine_prompt::{PromptRefinementError, refine_prompt},
};
use garcon_js::Clock;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::json_response,
    rate_limit::{InvalidRateLimits, RateLimiter, RateLimits},
};

pub fn create_prompt_refinement_routes<C: Clock + 'static>(
    services: Rc<GenerationServices>,
    trust_proxy: bool,
    clock: C,
) -> Result<RouteMap<Route>, InvalidRateLimits> {
    let limiter = RateLimiter::new(
        RateLimits::new(60_000.0, 20.0, 10_000.0)?,
        trust_proxy,
        clock,
    );
    let route = Route::new(Default::default(), move |request, _, context| {
        let services = services.clone();
        let limiter = limiter.clone();
        async move {
            if let Err(error) = limiter.check(request.headers(), Some(context.peer.ip())) {
                return Ok(json_error(
                    error.to_string(),
                    429.0,
                    Some("RATE_LIMITED"),
                    Some(true),
                    None,
                )?
                .map(Some));
            }
            let signal = request.body().cancellation().clone();
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => {
                    return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                }
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
            };
            match refine_prompt(&body, &services, Some(&signal)).await {
                Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                Err(error) => {
                    let error = if let Some(error) = error.downcast_ref::<PromptRefinementError>() {
                        ErrorInput::Error(&error.0)
                    } else {
                        ErrorInput::Error(error.as_ref())
                    };
                    Ok(json_error_from_unknown(error, None, None, None)?.map(Some))
                }
            }
        }
    });
    Ok(RouteMap::from([(
        "/api/v1/prompts/refine".into(),
        [(Method::POST, route)].into(),
    )]))
}
