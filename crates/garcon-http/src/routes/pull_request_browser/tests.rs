use std::cell::RefCell;

use garcon_contract::{
    pull_request_reviews::PullRequestReviewPost,
    pull_request_trigger::{
        EnablePullRequestTriggerRequest, PausePullRequestTriggerRequest, PullRequestTriggerConfig,
        PullRequestTriggerPreviewResponse, PullRequestTriggerView,
    },
};
use garcon_stores::pull_request_reviews::errors::review_not_found;
use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
    routes::pull_request_triggers::{PullRequestTriggerRoutes, create_pull_request_trigger_routes},
};

use super::*;

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Detail(String, u64),
    Scan(String),
    Trigger(String),
    PostStatus(String),
}

#[derive(Default)]
struct Recorder(RefCell<Vec<Call>>);

impl Recorder {
    fn record(&self, access: &ReviewRequest, call: Call) -> ExecutorResult<()> {
        assert_eq!(access.browser_principal(), Some(&ServerPrincipal::Local));
        access.assert_current()?;
        self.0.borrow_mut().push(call);
        Ok(())
    }
}

#[async_trait(?Send)]
impl PullRequestBrowserRoutes for Recorder {
    async fn connections(&self, _: &ReviewRequest) -> ExecutorResult<Vec<PullRequestConnection>> {
        panic!("unexpected connections dispatch");
    }

    async fn connect_repository(
        &self,
        _: &ReviewRequest,
        _: ConnectPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection> {
        panic!("unexpected connect dispatch");
    }

    async fn handover_repository(
        &self,
        _: &ReviewRequest,
        _: HandoverPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection> {
        panic!("unexpected handover dispatch");
    }

    async fn pulls(&self, _: &ReviewRequest, _: String) -> ExecutorResult<PullRequestBrowserList> {
        panic!("unexpected PR list dispatch");
    }

    async fn pull(
        &self,
        access: &ReviewRequest,
        id: String,
        number: u64,
    ) -> ExecutorResult<Box<PullRequestDetail>> {
        self.record(access, Call::Detail(id, number))?;
        Err(review_not_found("Synthetic PR").into())
    }

    async fn scan_connection(&self, access: &ReviewRequest, id: String) -> ExecutorResult<()> {
        self.record(access, Call::Scan(id))
    }
}

#[async_trait(?Send)]
impl PullRequestTriggerRoutes for Recorder {
    async fn trigger(
        &self,
        access: &ReviewRequest,
        id: String,
    ) -> ExecutorResult<Option<PullRequestTriggerView>> {
        self.record(access, Call::Trigger(id))?;
        Ok(None)
    }

    async fn preview(
        &self,
        _: &ReviewRequest,
        _: PullRequestTriggerConfig,
    ) -> ExecutorResult<PullRequestTriggerPreviewResponse> {
        panic!("unexpected trigger preview dispatch");
    }

    async fn enable(
        &self,
        _: &ReviewRequest,
        _: EnablePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView> {
        panic!("unexpected trigger enable dispatch");
    }

    async fn pause(
        &self,
        _: &ReviewRequest,
        _: PausePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView> {
        panic!("unexpected trigger pause dispatch");
    }

    async fn workflow_post(
        &self,
        access: &ReviewRequest,
        id: String,
    ) -> ExecutorResult<Option<PullRequestReviewPost>> {
        self.record(access, Call::PostStatus(id))?;
        Ok(None)
    }

    async fn abandon_workflow_post(
        &self,
        _: &ReviewRequest,
        _: String,
    ) -> ExecutorResult<PullRequestReviewPost> {
        panic!("unexpected post abandonment dispatch");
    }
}

fn fixture() -> (Rc<Recorder>, RouteMap<Route>) {
    let service = Rc::new(Recorder::default());
    let mut routes = create_pull_request_browser_routes(service.clone());
    routes.extend(create_pull_request_trigger_routes(service.clone()));
    (service, routes)
}

fn browser() -> HttpRouteContext {
    HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 0).into())
}

async fn call(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    query: &[(&str, &str)],
    body: &str,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
    let mut url = Url::parse(&format!("http://localhost/api/v1/pull-requests{path}")).unwrap();
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query.iter().copied());
    }
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.to_owned().into()),
            CancellationToken::new(),
        ))
        .unwrap();
    let route = &routes[url.path()][&method];
    let response = invoke_raw_route(route, request, url, context)
        .await
        .unwrap();
    let status = response.status();
    let RouteBody::Buffered(Some(body)) = response.into_body() else {
        panic!("expected buffered JSON for {method} {path}");
    };
    (status, garcon_js::json::from_slice(&body).unwrap())
}

fn invalid((status, body): (StatusCode, Value), message: &str) {
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["errorCode"],
        ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED.as_str()
    );
    assert_eq!(body["error"], message);
}

#[tokio::test]
async fn pr_browser_and_trigger_routes_require_browser_ingress_before_validation() {
    let (service, routes) = fixture();
    assert_eq!(
        routes.values().map(|methods| methods.len()).sum::<usize>(),
        12
    );
    for (path, methods) in &routes {
        let path = path.strip_prefix("/api/v1/pull-requests").unwrap();
        for method in methods.keys() {
            for context in [
                HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
                HttpRouteContext::private_cli(None),
                HttpRouteContext::delegated(
                    "11111111-1111-4111-8111-111111111111".into(),
                    ([127, 0, 0, 1], 0).into(),
                    || Ok(()),
                ),
            ] {
                let (status, body) = call(&routes, method.clone(), path, &[], "{", context).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
                assert_eq!(body["error"], "A browser session is required");
                assert_eq!(body["errorCode"], "VALIDATION_FAILED");
                assert_eq!(body["retryable"], false);
            }
        }
    }
    assert!(service.0.borrow().is_empty());
}

#[tokio::test]
async fn pr_browser_and_trigger_routes_reject_duplicate_query_selectors() {
    let (service, routes) = fixture();
    let cases = [
        (
            "/list",
            "connectionId",
            &[("connectionId", "one"), ("connectionId", "one")][..],
        ),
        (
            "/detail",
            "connectionId",
            &[
                ("connectionId", "one"),
                ("connectionId", "two"),
                ("number", "1"),
            ],
        ),
        (
            "/detail",
            "number",
            &[("connectionId", "one"), ("number", "1"), ("number", "1")],
        ),
        (
            "/triggers",
            "connectionId",
            &[("connectionId", "one"), ("connectionId", "two")],
        ),
        (
            "/triggers/post-status",
            "runId",
            &[("runId", "one"), ("runId", "two")],
        ),
    ];
    for (path, key, query) in cases {
        invalid(
            call(&routes, Method::GET, path, query, "", browser()).await,
            &format!("Exactly one {key} is required"),
        );
    }
    assert!(service.0.borrow().is_empty());
}

#[tokio::test]
async fn pr_browser_and_trigger_routes_bound_query_and_body_ids_before_dispatch() {
    let (service, routes) = fixture();
    let oversized = "x".repeat(129);
    for id in ["", "synthetic\0suffix", oversized.as_str()] {
        for (path, key) in [
            ("/list", "connectionId"),
            ("/triggers", "connectionId"),
            ("/triggers/post-status", "runId"),
        ] {
            invalid(
                call(&routes, Method::GET, path, &[(key, id)], "", browser()).await,
                &format!("{key} is invalid"),
            );
        }
        for (path, key, body) in [
            ("/scan", "connectionId", json!({"connectionId":id})),
            (
                "/connections/handover",
                "connectionId",
                json!({
                    "connectionId": id, "expectedUpdatedAt": "2026-01-01T00:00:00Z", "expectedViewerLogin": "reader", "confirm": true,
                }),
            ),
            (
                "/triggers/pause",
                "triggerId",
                json!({"triggerId":id,"expectedGeneration":1}),
            ),
            (
                "/triggers/post-abandon",
                "runId",
                json!({"runId":id,"confirm":true}),
            ),
        ] {
            invalid(
                call(
                    &routes,
                    Method::POST,
                    path,
                    &[],
                    &body.to_string(),
                    browser(),
                )
                .await,
                &format!("{key} is invalid"),
            );
        }
    }
    assert!(service.0.borrow().is_empty());
    let valid = "x".repeat(128);
    for (path, key) in [
        ("/triggers", "connectionId"),
        ("/triggers/post-status", "runId"),
    ] {
        let (status, _) = call(&routes, Method::GET, path, &[(key, &valid)], "", browser()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    let (status, body) = call(
        &routes,
        Method::POST,
        "/scan",
        &[],
        &json!({"connectionId":valid}).to_string(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["accepted"], true);
    assert_eq!(
        *service.0.borrow(),
        [
            Call::Trigger(valid.clone()),
            Call::PostStatus(valid.clone()),
            Call::Scan(valid)
        ],
    );
}

#[tokio::test]
async fn handover_requires_a_nonblank_viewer_before_dispatch() {
    let (service, routes) = fixture();
    let request = json!({
        "connectionId": "legacy",
        "expectedUpdatedAt": "2026-01-01T00:00:00Z",
        "expectedViewerLogin": "reader",
        "confirm": true
    });
    let typed: HandoverPullRequestRepository = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(typed.expected_viewer_login, "reader");
    assert_eq!(serde_json::to_value(typed).unwrap(), request);
    for viewer in [
        None,
        Some(Value::Null),
        Some(json!(42)),
        Some(json!("")),
        Some(json!(" \t")),
        Some(json!("a\0b")),
        Some(json!("x".repeat(129))),
    ] {
        let mut body = request.clone();
        if let Some(viewer) = viewer {
            body["expectedViewerLogin"] = viewer;
        } else {
            body.as_object_mut().unwrap().remove("expectedViewerLogin");
        }
        let (status, response) = call(
            &routes,
            Method::POST,
            "/connections/handover",
            &[],
            &body.to_string(),
            browser(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        assert_eq!(
            response["errorCode"],
            ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED.as_str()
        );
    }
    assert!(service.0.borrow().is_empty());
}

#[tokio::test]
async fn trigger_pause_requires_a_typed_generation_before_dispatch() {
    let (service, routes) = fixture();
    for body in [
        json!({"triggerId": "fixture"}),
        json!({"triggerId": "fixture", "expectedGeneration": "invalid"}),
    ] {
        let (status, response) = call(
            &routes,
            Method::POST,
            "/triggers/pause",
            &[],
            &body.to_string(),
            browser(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        assert_eq!(
            response["errorCode"],
            ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED.as_str()
        );
        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains("expectedGeneration")
        );
    }
    assert!(service.0.borrow().is_empty());
}

#[tokio::test]
async fn pr_detail_accepts_only_positive_safe_integer_numbers() {
    let (service, routes) = fixture();
    let detail = async |number: &str| {
        let query = [("connectionId", "fixture"), ("number", number)];
        call(&routes, Method::GET, "/detail", &query, "", browser()).await
    };
    for number in ["0", "-1", "1.5", "9007199254740992"] {
        invalid(
            detail(number).await,
            "number must be a positive safe integer",
        );
    }
    assert!(service.0.borrow().is_empty());
    for number in ["1", "9007199254740991"] {
        let (status, body) = detail(number).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            body["errorCode"],
            ErrorCode::PULL_REQUEST_REVIEW_NOT_FOUND.as_str()
        );
    }
    assert_eq!(
        *service.0.borrow(),
        [
            Call::Detail("fixture".into(), 1),
            Call::Detail("fixture".into(), 9_007_199_254_740_991)
        ],
    );
}
