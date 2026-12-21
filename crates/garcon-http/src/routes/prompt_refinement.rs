use std::{error::Error, rc::Rc};

use garcon_execution::{
    generation_services::GenerationServices,
    refine_prompt::{decode_refinement_request, prompt_refinement_refusal, refine_prompt},
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_js::Clock;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body},
    rate_limit::{InvalidRateLimits, RateLimiter, RateLimits},
    route_error::RouteError,
};

pub fn create_prompt_refinement_routes(
    services: Rc<GenerationServices>,
    trust_proxy: bool,
    clock: Rc<dyn Clock>,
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
            if let Err(limited) = limiter.check(request.headers(), context.peer_ip()) {
                return limited.refusal().into_response();
            }
            let signal = AbortSignal::from_token(request.body().cancellation().clone());
            let body = read_json_body(request).await?;
            let input = match decode_refinement_request(&body) {
                Ok(input) => input,
                Err(error) => return route_failure(error).into_response(),
            };
            match refine_prompt(&input, &services, Some(&signal)).await {
                Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                Err(error) => route_failure(error).into_response(),
            }
        }
    });
    Ok(RouteMap::from([(
        "/api/v1/prompts/refine".into(),
        [(Method::POST, route)].into(),
    )]))
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    if let Some(refusal) = prompt_refinement_refusal(error.as_ref()) {
        return RouteError::refusal(refusal);
    }
    RouteError::reported(error)
}

#[cfg(test)]
mod tests;
