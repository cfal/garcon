use std::{cell::RefCell, error::Error};

use garcon_interface::errors::{
    AgentCallError, AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError,
};
use http::{HeaderMap, Request, header::CONTENT_TYPE};

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{RouteBody, ServerPrincipal},
    listener::{RequestBody, panic_child},
};

const REMOTE: &str = "11111111-1111-4111-8111-111111111111";
const ROOT: &str = "/api/v1/pull-request-reviews";
const SCAN: &str = "/api/v1/pull-request-reviews/scan";
const UNEXPECTED: &str = "synthetic review store failure";

type Failure = fn() -> Box<dyn Error>;

struct FailingReviews {
    failure: Option<Failure>,
    origins: RefCell<Vec<String>>,
}

impl FailingReviews {
    fn fail<T>(&self, request: &ReviewRequest) -> ExecutorResult<T> {
        let origin = match &request.context.principal {
            Some(ServerPrincipal::Executor { executor_id, .. }) => executor_id.clone(),
            Some(ServerPrincipal::Local) => "local".into(),
            _ => "other".into(),
        };
        self.origins.borrow_mut().push(origin);
        Err(self.failure.expect("the case reaches the review service")())
    }
}

#[async_trait(?Send)]
impl PullRequestReviewRoutes for FailingReviews {
    async fn snapshot(
        &self,
        request: &ReviewRequest,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        self.fail(request)
    }

    async fn connect(
        &self,
        _: &ReviewRequest,
        _: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>> {
        panic!("connect is not exercised")
    }

    async fn update(
        &self,
        _: &ReviewRequest,
        _: &str,
        _: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>> {
        panic!("update is not exercised")
    }

    async fn remove(
        &self,
        _: &ReviewRequest,
        _: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        panic!("remove is not exercised")
    }

    async fn scan(&self, request: &ReviewRequest, _: Option<&str>) -> ExecutorResult<()> {
        self.fail(request)
    }

    async fn runs(
        &self,
        _: &ReviewRequest,
        _: &str,
        _: Number,
        _: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRunsResponse> {
        panic!("runs is not exercised")
    }

    async fn run_detail(
        &self,
        _: &ReviewRequest,
        _: &str,
    ) -> ExecutorResult<PullRequestReviewRunDetail> {
        panic!("run detail is not exercised")
    }

    async fn recovery_runs(
        &self,
        _: &ReviewRequest,
        _: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRecoveryResponse> {
        panic!("recovery runs is not exercised")
    }

    async fn review(
        &self,
        _: &ReviewRequest,
        _: &str,
        _: Number,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        panic!("review is not exercised")
    }

    async fn stop_run(
        &self,
        _: &ReviewRequest,
        _: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        panic!("stop is not exercised")
    }

    async fn post_run(
        &self,
        _: &ReviewRequest,
        _: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        panic!("post is not exercised")
    }

    async fn abandon_post(
        &self,
        _: &ReviewRequest,
        _: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        panic!("abandon is not exercised")
    }
}

struct ReviewFailure {
    method: Method,
    path: &'static str,
    body: &'static str,
    failure: Option<Failure>,
    status: StatusCode,
    reply: &'static str,
    origins: &'static [&'static str],
}

fn review_failures() -> [ReviewFailure; 4] {
    [
        ReviewFailure {
            method: Method::POST,
            path: SCAN,
            body: r#"{"repositoryId":""}"#,
            failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"repositoryId is required","errorCode":"PULL_REQUEST_REVIEW_VALIDATION_FAILED","retryable":false}"#,
            origins: &[],
        },
        ReviewFailure {
            method: Method::POST,
            path: SCAN,
            body: "{}",
            failure: Some(|| {
                ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "synthetic session lost during review scan",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic session lost during review scan","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
            origins: &[REMOTE],
        },
        ReviewFailure {
            method: Method::GET,
            path: ROOT,
            body: "",
            failure: Some(|| {
                AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "synthetic executor offline",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic executor offline","errorCode":"UNAVAILABLE","retryable":false}"#,
            origins: &[REMOTE],
        },
        ReviewFailure {
            method: Method::GET,
            path: ROOT,
            body: "",
            failure: Some(|| std::io::Error::other(UNEXPECTED).into()),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            reply: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            origins: &[REMOTE],
        },
    ]
}

struct ReviewReply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
    origins: Vec<String>,
}

async fn review_failure(case: &ReviewFailure) -> ReviewReply {
    let reviews = Rc::new(FailingReviews {
        failure: case.failure,
        origins: RefCell::new(Vec::new()),
    });
    let routes = create_pull_request_review_routes(reviews.clone());
    let url = Url::parse(&format!("http://localhost{}", case.path)).unwrap();
    let request = Request::builder()
        .method(case.method.clone())
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(case.body.as_bytes().to_vec().into()),
            CancellationToken::new(),
        ))
        .unwrap();
    let context = HttpRouteContext::delegated(REMOTE.into(), ([127, 0, 0, 1], 0).into(), || Ok(()));
    let response = invoke_raw_route(&routes[case.path][&case.method], request, url, context)
        .await
        .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON");
    };
    ReviewReply {
        status: response.status(),
        headers: response.headers().clone(),
        body: String::from_utf8(body.to_vec()).unwrap(),
        origins: reviews.origins.take(),
    }
}

#[tokio::test]
async fn review_failures_keep_their_reply_bytes_status_headers_and_origin() {
    for case in review_failures() {
        let reply = review_failure(&case).await;
        let body = &reply.body;
        assert_eq!(reply.status, case.status, "{body}");
        assert_eq!(reply.headers.len(), 1, "{:?}", reply.headers);
        assert_eq!(
            reply.headers[CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        assert_eq!(*body, case.reply);
        assert_eq!(reply.origins, case.origins);
    }
}

#[test]
fn review_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::pull_request_reviews_worker::tests::review_failures_report_only_the_unexpected_one",
    ) {
        let unexpected = format!("[http:error] Unhandled route error: {UNEXPECTED}");
        assert_eq!(stderr.matches(&unexpected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        for case in review_failures() {
            review_failure(&case).await;
        }
    });
}
