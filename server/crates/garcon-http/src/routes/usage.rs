//! Ports `server/legacy/server/controller/routes/usage.ts`.

use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    usage::{is_usage_window_in_range, parse_usage_read_request},
};
use garcon_execution::usage_service::UsageService;
use garcon_interface::abort_signal::AbortSignal;
use http::{HeaderValue, Method, Response, StatusCode, header::CACHE_CONTROL};
use serde_json::{Map, Value};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::{json_response, unknown_error_response},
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
                        Some(&AbortSignal::from_token(signal.clone())),
                        read_timeout_ms,
                    )
                    .await?;
                Ok(json_response(StatusCode::OK, &result)?)
            }
            .await;
            let mut response = match result {
                Ok(response) => response,
                Err(_) if signal.is_cancelled() => Response::builder().status(499).body(None)?,
                Err(error) => unknown_error_response(error.as_ref())?,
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
    use std::{cell::RefCell, time::Duration};

    use garcon_contract::{
        error_codes::ErrorCode,
        usage::{AgentUsageReport, UsageReadRequest, UsageSourceStatus, UsageSummary},
    };
    use garcon_execution::{
        types::ExecutionOperationResult,
        usage_service::{UsageExecutors, UsageSource},
    };
    use garcon_interface::{
        resources::ExecutorResult,
        usage_history::{AgentUsageHistory, AgentUsageReadRequest},
    };
    use garcon_js::ManualClock;
    use http::Request;
    use tokio::task::LocalSet;

    use crate::{
        http_route::invoke_raw_route,
        http_route_types::{HttpRouteContext, RouteBody},
        listener::RequestBody,
    };

    use super::*;

    const PATH: &str = "/api/v1/usage";
    const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
    const WINDOW: &str = "sinceDay=2026-09-28&untilDay=2026-10-27&timeZone=Europe%2FBerlin";

    #[derive(Default)]
    struct History(RefCell<Vec<UsageReadRequest>>);

    #[async_trait::async_trait(?Send)]
    impl AgentUsageHistory for History {
        async fn read(&self, request: AgentUsageReadRequest) -> ExecutorResult<AgentUsageReport> {
            self.0.borrow_mut().push(request.request);
            request.signal.unwrap().token().cancelled().await;
            Err("usage read cancelled".into())
        }
    }

    #[derive(Default)]
    struct Executors {
        requested: RefCell<Vec<String>>,
        history: Option<Rc<History>>,
        offline: bool,
    }

    impl UsageExecutors for Executors {
        fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<UsageSource>> {
            self.requested.borrow_mut().push(executor_id.into());
            if self.offline {
                return Err(DomainError::new(
                    ErrorCode::EXECUTOR_UNAVAILABLE,
                    "Executor is unavailable",
                    503,
                    true,
                )
                .into());
            }
            Ok(self
                .history
                .iter()
                .map(|history| UsageSource {
                    agent_id: "claude".into(),
                    history: history.clone(),
                })
                .collect())
        }
    }

    fn route(executors: Rc<Executors>) -> Route {
        create_usage_routes(
            Rc::new(UsageService {
                executors,
                clock: Rc::new(ManualClock::new(1_793_102_400_000)),
            }),
            1_000,
        )[PATH][&Method::GET]
            .clone()
    }

    async fn get(route: &Route, query: &str) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{PATH}?{query}")).unwrap();
        let request = Request::get(url.as_str())
            .body(RequestBody::buffered(
                Default::default(),
                Default::default(),
            ))
            .unwrap();
        let response = invoke_raw_route(
            route,
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let RouteBody::Buffered(Some(body)) = response.body() else {
            panic!("expected a JSON response");
        };
        (
            response.status(),
            garcon_js::json::from_slice(body).unwrap(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_summary_for_the_requested_executor_and_window() {
        LocalSet::new()
            .run_until(async {
                let history = Rc::new(History::default());
                let executors = Rc::new(Executors {
                    history: Some(history.clone()),
                    ..Default::default()
                });
                let route = route(executors.clone());
                let expected_window = UsageReadRequest {
                    since_day: "2026-09-28".into(),
                    until_day: "2026-10-27".into(),
                    time_zone: "Europe/Berlin".into(),
                };
                for (query, executor) in [
                    (format!("{WINDOW}&executorId={REMOTE}"), REMOTE),
                    (WINDOW.to_owned(), LOCAL_EXECUTOR_ID),
                ] {
                    let start = tokio::time::Instant::now();
                    let (status, body) = get(&route, &query).await;
                    assert_eq!(status, StatusCode::OK);
                    let summary: UsageSummary =
                        garcon_js::json::from_str(&body.to_string()).unwrap();
                    assert_eq!(summary.request, expected_window);
                    assert_eq!(summary.executor_id, executor);
                    assert_eq!(summary.agents[0].status, UsageSourceStatus::Failed);
                    assert_eq!(
                        summary.agents[0].message.as_deref(),
                        Some("Reading usage took too long")
                    );
                    assert_eq!(start.elapsed(), Duration::from_secs(1));
                }
                assert_eq!(
                    executors.requested.borrow().as_slice(),
                    [REMOTE, LOCAL_EXECUTOR_ID]
                );
                assert_eq!(
                    *history.0.borrow(),
                    [expected_window.clone(), expected_window]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_malformed_duplicated_or_oversized_windows_before_reading() {
        let executors = Rc::new(Executors::default());
        let route = route(executors.clone());
        for query in [
            "sinceDay=2026-09-28&untilDay=2026-10-27".into(),
            WINDOW.replace("2026-09-28", "2026-13-01"),
            WINDOW.replace("2026-09-28", "2026-01-01"),
            WINDOW.replace("2026-10-27", "2026-09-01"),
            WINDOW.replace("Europe%2FBerlin", "Mars%2FOlympus"),
            format!("{WINDOW}&executorId=not-an-executor"),
            "sinceDay=2026-07-01&untilDay=2026-07-20&timeZone=UTC".into(),
            format!("{WINDOW}&sinceDay=2026-10-01"),
        ] {
            assert_eq!(
                get(&route, &query).await.0,
                StatusCode::BAD_REQUEST,
                "{query}"
            );
        }
        assert!(executors.requested.borrow().is_empty());
    }

    #[tokio::test]
    async fn maps_executor_unavailability_to_its_http_status() {
        let executors = Rc::new(Executors {
            offline: true,
            ..Default::default()
        });
        let (status, body) = get(
            &route(executors.clone()),
            &format!("{WINDOW}&executorId={REMOTE}"),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["errorCode"], "EXECUTOR_UNAVAILABLE");
        assert_eq!(body["retryable"], true);
        assert_eq!(executors.requested.borrow().as_slice(), [REMOTE]);
    }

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
