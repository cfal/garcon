//! Ports `server/controller/routes/prompt-refinement.ts`.

use std::rc::Rc;

use garcon_base::{abort_signal::AbortSignal, http_error::json_error};
use garcon_execution::{
    generation_services::GenerationServices,
    refine_prompt::{PromptRefinementError, refine_prompt},
};
use garcon_js::Clock;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body, unknown_error_response},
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
            let signal = AbortSignal::from_token(request.body().cancellation().clone());
            let body = read_json_body(request).await?;
            match refine_prompt(&body, &services, Some(&signal)).await {
                Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                Err(error) => {
                    let error: &dyn std::error::Error =
                        if let Some(error) = error.downcast_ref::<PromptRefinementError>() {
                            &error.0
                        } else {
                            error.as_ref()
                        };
                    unknown_error_response(error)
                }
            }
        }
    });
    Ok(RouteMap::from([(
        "/api/v1/prompts/refine".into(),
        [(Method::POST, route)].into(),
    )]))
}

#[cfg(test)]
mod tests;
