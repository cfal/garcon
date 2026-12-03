//! Ports `server/legacy/server/controller/routes/prompt-refinement.ts`.

use std::rc::Rc;

use garcon_base::{http_body::MalformedJsonError, http_error::json_error};
use garcon_execution::{
    generation_services::GenerationServices,
    refine_prompt::{PromptRefinementError, refine_prompt},
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_js::{Clock, json::parse_with_unpaired_surrogate_fields};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body_with, unknown_error_response},
    rate_limit::{InvalidRateLimits, RateLimiter, RateLimits},
};

fn parse_refinement_body(text: &str) -> Result<(Value, bool), MalformedJsonError> {
    if text.is_empty() {
        return Ok((Value::Object(Default::default()), false));
    }
    let (body, [draft_had_unpaired_surrogate]) =
        parse_with_unpaired_surrogate_fields(text, ["draft"]).map_err(|_| MalformedJsonError)?;
    Ok((body, draft_had_unpaired_surrogate))
}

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
            let (body, draft_had_unpaired_surrogate) =
                read_json_body_with(request, parse_refinement_body).await?;
            match refine_prompt(
                &body,
                draft_had_unpaired_surrogate,
                &services,
                Some(&signal),
            )
            .await
            {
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
