//! Ports `server/controller/routes/usage.ts`.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError, errors::ErrorInput, http_error::json_error_from_unknown,
};
use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    usage::{is_usage_window_in_range, parse_usage_read_request},
};
use garcon_execution::usage_service::UsageService;
use http::{HeaderValue, Method, Response, StatusCode, header::CACHE_CONTROL};
use serde_json::{Map, Value};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::json_response,
};

use super::executor_target::requested_executor;

pub fn create_usage_routes(usage: Rc<UsageService>, read_timeout_ms: u64) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, url, _| {
        let usage = usage.clone();
        async move {
            let signal = request.body().cancellation();
            let result: RouteResult = async {
                let executor = requested_executor(&url)?;
                let window = parse_window(&url).ok_or_else(invalid_window)?;
                if !is_usage_window_in_range(&window, usage.clock.now_ms() as f64)? {
                    return Err(invalid_window().into());
                }
                let result = usage
                    .read_summary(
                        executor.as_deref().unwrap_or(LOCAL_EXECUTOR_ID),
                        window,
                        Some(signal),
                        read_timeout_ms,
                    )
                    .await?;
                Ok(json_response(StatusCode::OK, &result)?)
            }
            .await;
            let mut response = match result {
                Ok(response) => response,
                Err(_) if signal.is_cancelled() => Response::builder().status(499).body(None)?,
                Err(error) => {
                    json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
                        .map(Some)
                }
            };
            no_store(&mut response);
            Ok(response)
        }
    });
    RouteMap::from([("/api/v1/usage".into(), [(Method::GET, route)].into())])
}

fn parse_window(url: &Url) -> Option<garcon_contract::usage::UsageReadRequest> {
    let mut window = Map::new();
    for (key, value) in url.query_pairs() {
        if ["sinceDay", "untilDay", "timeZone"].contains(&key.as_ref())
            && window
                .insert(key.into_owned(), Value::String(value.into_owned()))
                .is_some()
        {
            return None;
        }
    }
    parse_usage_read_request(&Value::Object(window))
}

fn invalid_window() -> DomainError {
    DomainError::new_validation("Invalid usage window")
}

pub(super) fn no_store(response: &mut RouteResponse) {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_duplicate_usage_fields_even_when_equal() {
        let mut url = Url::parse(
            "http://localhost/api/v1/usage?sinceDay=2026-11-01&untilDay=2026-11-02&timeZone=UTC",
        )
        .unwrap();
        assert_eq!(parse_window(&url).unwrap().time_zone, "UTC");
        url.query_pairs_mut().append_pair("timeZone", "UTC");
        assert!(parse_window(&url).is_none());
    }
}
