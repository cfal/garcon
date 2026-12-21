use std::cell::RefCell;

use garcon_contract::{
    gh::{self, GhRequests, GhStatusResponse, PullRequestDetail, PullRequestListResult},
    git_execution::{GH_DETAIL_TIMEOUT_MS, GIT_OPERATION_TIMEOUT_MS, GitExecutorScope},
};
use http::Request;
use serde_json::Value;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const EXECUTOR: &str = "11111111-1111-4111-8111-111111111111";
const INSTANCE: &str = "test-instance";

struct Gh {
    scope: GitExecutorScope,
    fails_status: bool,
    calls: RefCell<Vec<(GhRequests, ExecutorCallOptions)>>,
}

impl Gh {
    fn status() -> GhStatusResponse {
        GhStatusResponse {
            available: true,
            authenticated: true,
            reason: gh::GhAvailabilityReason::Authenticated,
            host: Some("github.com".into()),
            login: Some("synthetic-user".into()),
        }
    }

    fn new(executor: &str, instance: &str, fails_status: bool) -> Rc<Self> {
        Rc::new(Self {
            scope: GitExecutorScope {
                executor_id: executor.into(),
                instance_id: instance.into(),
            },
            fails_status,
            calls: RefCell::default(),
        })
    }

    fn wrap<T>(&self, result: T) -> ExecutionGhResult<T> {
        ExecutionGhResult {
            result,
            scope: self.scope.clone(),
        }
    }

    fn record(&self, input: GhRequests, options: Option<ExecutorCallOptions>) {
        self.calls.borrow_mut().push((input, options.unwrap()));
    }
}

#[async_trait::async_trait(?Send)]
impl ExecutionGhService for Gh {
    async fn get_status(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<GhStatusResponse>> {
        self.record(GhRequests::GetStatus(gh::GhStatusRequest {}), options);
        if self.fails_status {
            return Err("unexpected synthetic service failure".into());
        }
        Ok(self.wrap(Self::status()))
    }

    async fn list_pull_requests(
        &self,
        request: ListPullRequestsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestListResult>> {
        self.record(GhRequests::ListPullRequests(request), options);
        Ok(self.wrap(PullRequestListResult {
            pulls: vec![],
            repo: None,
            viewer_login: None,
        }))
    }

    async fn get_pull_request(
        &self,
        request: GetPullRequestRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestDetail>> {
        let number = request.number;
        self.record(GhRequests::GetPullRequest(request), options);
        let detail = serde_json::from_value(json!({
            "number":number,"title":"Fixture","body":"Synthetic","state":"open","isDraft":false,
            "author":"synthetic-user","headRefName":"feature","baseRefName":"main","additions":0,
            "deletions":0,"changedFiles":0,"createdAt":"2026-01-01T00:00:00.000Z",
            "updatedAt":"2026-01-01T00:00:00.000Z","url":"https://github.example.com/acme/app/pull/42",
            "headRefOid":"synthetic-oid","mergeable":"unknown","reviewDecision":null,
            "checks":[],"files":[],"fileBodies":{},"threads":[]
        })).unwrap();
        Ok(self.wrap(detail))
    }

    async fn get_pull_request_review_target(
        &self,
        _: gh::GetPullRequestReviewTargetRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<gh::PullRequestReviewTarget>> {
        panic!("a browser read must not query the review target");
    }

    async fn create_pull_request_comment(
        &self,
        _: gh::CreatePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<gh::PullRequestCommentRef>> {
        panic!("a browser read must not write a comment");
    }

    async fn minimize_pull_request_comment(
        &self,
        _: gh::MinimizePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<gh::PullRequestCommentMinimized>> {
        panic!("a browser read must not minimize a comment");
    }
}

fn routes(service: &Rc<Gh>, required_executor: &'static str, budget: f64) -> RouteMap<Route> {
    let service = service.clone();
    create_gh_routes_with(budget, async move |executor: &str| {
        assert_eq!(executor, required_executor);
        Ok(service.clone() as Rc<dyn ExecutionGhService>)
    })
}

async fn get(
    routes: &RouteMap<Route>,
    path: &str,
    query: &str,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost/api/v1/gh/{path}?{query}")).unwrap();
    let request = Request::builder()
        .uri(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[url.path()][&Method::GET],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
}

fn operations() -> [(&'static str, &'static str, GhRequests, f64); 3] {
    [
        (
            "status",
            "",
            GhRequests::GetStatus(gh::GhStatusRequest {}),
            GIT_OPERATION_TIMEOUT_MS as f64,
        ),
        (
            "pull-requests",
            "project=%2Fproject",
            GhRequests::ListPullRequests(ListPullRequestsRequest {
                project_path: "/project".into(),
                repository: None,
            }),
            GH_DETAIL_TIMEOUT_MS as f64,
        ),
        (
            "pull-request",
            "project=%2Fproject&number=42&repositoryHost=github.example.com&repositoryName=acme%2Fapp",
            GhRequests::GetPullRequest(GetPullRequestRequest {
                project_path: "/project".into(),
                number: 42,
                repository: GhRepositoryIdentity {
                    host: "github.example.com".into(),
                    name_with_owner: "acme/app".into(),
                },
            }),
            GH_DETAIL_TIMEOUT_MS as f64,
        ),
    ]
}

#[tokio::test]
async fn returns_the_service_status_payload_without_requiring_project() {
    let gh = Gh::new("local", INSTANCE, false);
    let (status, body) = get(
        &routes(&gh, "local", 1.0),
        "status",
        "",
        CancellationToken::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"executorId":"local","instanceId":INSTANCE,"available":true,
        "authenticated":true,"reason":"authenticated","host":"github.com","login":"synthetic-user"})
    );
    assert_eq!(gh.calls.borrow().len(), 1);
}

#[tokio::test]
async fn rejects_missing_or_mismatched_scope_instead_of_relabeling_a_service_response() {
    for (executor, instance) in [("local", ""), ("wrong-executor", INSTANCE)] {
        let gh = Gh::new(executor, instance, false);
        let (status, body) = get(
            &routes(&gh, "local", 1.0),
            "status",
            "",
            CancellationToken::new(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["errorCode"], "GIT_INVALID_RESULT");
    }
}

#[tokio::test]
async fn maps_unexpected_service_failures_without_leaking_untyped_details() {
    let gh = Gh::new("local", INSTANCE, true);
    let (status, body) = get(
        &routes(&gh, "local", 1.0),
        "status",
        "",
        CancellationToken::new(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"], "Internal server error");
    assert_eq!(body["errorCode"], "INTERNAL_ERROR");
}

#[tokio::test]
async fn dispatches_s_with_the_selected_executor_signal_and_bounded_timeout() {
    for (path, query, expected, maximum) in operations() {
        let gh = Gh::new(EXECUTOR, INSTANCE, false);
        let routes = routes(&gh, EXECUTOR, maximum + 1.0);
        let signal = CancellationToken::new();
        let (status, body) = get(
            &routes,
            path,
            &format!("executorId={EXECUTOR}&{query}"),
            signal.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["executorId"], EXECUTOR);
        assert_eq!(body["instanceId"], INSTANCE);
        let calls = gh.calls.borrow();
        let [(input, options)] = calls.as_slice() else {
            panic!("expected one service call");
        };
        assert_eq!(input, &expected);
        assert_eq!(options.timeout_ms, Some(maximum));
        let forwarded = options.signal.as_ref().unwrap();
        assert!(!forwarded.is_cancelled());
        signal.cancel();
        assert!(forwarded.is_cancelled());
    }
}

#[tokio::test]
async fn honors_a_shorter_caller_timeout_for_s() {
    for (path, query, expected, _) in operations() {
        let gh = Gh::new("local", INSTANCE, false);
        let (status, body) = get(
            &routes(&gh, "local", 123.0),
            path,
            query,
            CancellationToken::new(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let calls = gh.calls.borrow();
        let [(input, options)] = calls.as_slice() else {
            panic!("expected one service call");
        };
        assert_eq!(input, &expected);
        assert_eq!(options.timeout_ms, Some(123.0));
    }
}

#[tokio::test]
async fn rejects_invalid_s_fields_before_resolving_an_executor() {
    let routes = create_gh_routes_with(123.0, async |_| {
        panic!("validation must precede executor resolution")
    });
    for (path, query) in [
        ("status", "project=/project"),
        ("status", "executorId=local&executorId=local"),
        ("pull-requests", ""),
        ("pull-requests", "project=/project&number=42"),
        ("pull-request", "project=/project&number=0"),
        ("pull-request", "project=/project&number=1&number=2"),
        ("pull-request", "project=/project&number=1"),
        (
            "pull-request",
            "project=/project&number=1&repositoryHost=github.com&repositoryName=acme/app&repositoryHost=other.example",
        ),
    ] {
        let (status, body) = get(&routes, path, query, CancellationToken::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query}: {body}");
        assert_eq!(body["errorCode"], "GIT_INVALID_INPUT");
    }
}
