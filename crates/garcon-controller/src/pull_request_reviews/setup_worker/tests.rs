use std::{cell::Cell, time::Duration};

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_http::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteBody, ServerPrincipal},
    listener::{HttpRequest, RequestBody},
    routes::pull_request_reviews_worker::create_pull_request_review_routes,
};
use garcon_js::clock::ManualClock;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::*;
use crate::pull_request_reviews::test_support::{
    Archive, Commands, Executors, GitHub, Host, NOW, REMOTE, ledger, on_local_set, pull, scan,
    stored_repository,
};

const WAIT: Duration = Duration::from_secs(10);
const ROOT: &str = "/api/v1/pull-request-reviews";
const ABANDON: &str = "/api/v1/pull-request-reviews/runs/abandon";
const BODY: &str = r#"{"runId":"review","confirm":true}"#;

async fn runtime(
    workspace: &Path,
    github: Rc<GitHub>,
    invalidate: impl Fn(u64) -> ExecutorResult<()> + 'static,
) -> Rc<PullRequestReviewsRuntime> {
    let clock = Rc::new(ManualClock::new(NOW));
    let turns = ledger(clock.clone());
    Rc::new(PullRequestReviewsRuntime::bind(
        prepare_reviews(workspace, NOW).await,
        PullRequestReviewsDeps {
            executors: Rc::new(Executors(Rc::new(github.service()))),
            host: Host::new(),
            commands: Commands::new(turns.clone()),
            turns,
            archive: Archive::new(),
            retain_executor_references: None,
            on_invalidated: Rc::new(invalidate),
            clock,
        },
    ))
}

async fn request(
    routes: &RouteMap<Route>,
    method: &str,
    path: &str,
    body: &'static str,
    context: HttpRouteContext,
    signal: CancellationToken,
) -> (u16, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let mut request = HttpRequest::new(RequestBody::buffered_for_test(
        body.as_bytes().to_vec().into(),
        signal,
    ));
    *request.method_mut() = method.parse().unwrap();
    *request.uri_mut() = url.as_str().parse().unwrap();
    request
        .headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let route = &routes[path][request.method()];
    let response = (route.handler)(request, url, context).await.unwrap();
    let status = response.status().as_u16();
    let body = match response.into_body() {
        RouteBody::Buffered(Some(body)) => garcon_js::json::from_slice(&body).unwrap(),
        _ => Value::Null,
    };
    (status, body)
}

#[tokio::test]
async fn review_routes_recheck_revoked_authority_and_wake_queued_reads_and_writes_on_stop() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(root.path(), GitHub::new(Vec::new()), |_| Ok(())).await;
        let routes = create_pull_request_review_routes(runtime.clone());
        let db = runtime.service().unwrap().store.db();
        let mut held = Vec::new();
        for _ in 0..28 {
            held.push(db.reserve_settlement(NormalPayload::Small).await.unwrap());
        }
        let granted = Rc::new(Cell::new(true));
        let delegated = || {
            HttpRouteContext::delegated(REMOTE.into(), ([127, 0, 0, 1], 0).into(), {
                let granted = granted.clone();
                move || {
                    if granted.get() {
                        Ok(())
                    } else {
                        Err(DomainError::new(
                            ErrorCode::EXECUTOR_UNAVAILABLE,
                            "Revoked",
                            403,
                            false,
                        ))
                    }
                }
            })
        };
        let mut get = std::pin::pin!(request(
            &routes,
            "GET",
            ROOT,
            "",
            delegated(),
            CancellationToken::new()
        ));
        let mut write = std::pin::pin!(request(
            &routes,
            "POST",
            ABANDON,
            BODY,
            delegated(),
            CancellationToken::new()
        ));
        assert!(futures::poll!(&mut get).is_pending());
        assert!(futures::poll!(&mut write).is_pending());
        granted.set(false);
        drop(held.pop());
        assert_eq!(timeout(WAIT, get).await.unwrap().0, 403);
        assert_eq!(timeout(WAIT, write).await.unwrap().0, 403);
        held.push(db.reserve_settlement(NormalPayload::Small).await.unwrap());

        let local =
            || HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 0).into());
        let signal = CancellationToken::new();
        let mut cancelled =
            std::pin::pin!(request(&routes, "GET", ROOT, "", local(), signal.clone()));
        assert!(futures::poll!(&mut cancelled).is_pending());
        signal.cancel();
        assert_eq!(timeout(WAIT, cancelled).await.unwrap().0, 499);
        let cancelled_body = CancellationToken::new();
        cancelled_body.cancel();
        assert_eq!(
            request(&routes, "POST", ABANDON, "{", local(), cancelled_body)
                .await
                .0,
            499,
        );

        let mut get = std::pin::pin!(request(
            &routes,
            "GET",
            ROOT,
            "",
            local(),
            CancellationToken::new()
        ));
        let mut write = std::pin::pin!(request(
            &routes,
            "POST",
            ABANDON,
            BODY,
            local(),
            CancellationToken::new()
        ));
        assert!(futures::poll!(&mut get).is_pending());
        assert!(futures::poll!(&mut write).is_pending());
        runtime.stop();
        for (status, body) in [
            timeout(WAIT, get).await.unwrap(),
            timeout(WAIT, write).await.unwrap(),
        ] {
            assert_eq!(status, 503);
            assert_eq!(body["errorCode"], "PULL_REQUEST_REVIEW_STORAGE_UNAVAILABLE");
        }
        assert!(!db.is_sealed());
        drop(held);
        runtime.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_independent_get_between_scan_apply_and_evaluation_cannot_consume_the_refresh() {
    on_local_set(async {
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let initial = pull(json!({"title": "Before scan"}));
        {
            let store = PullRequestReviewStore::open(root.path()).unwrap();
            store
                .insert_repository(
                    &stored_repository(
                        "review-repository",
                        "acme/app",
                        "https://github.com/acme/app",
                        "/work/app",
                        &json!({"autoReview": true}),
                    ),
                    &scan(None),
                    &[initial],
                )
                .unwrap();
        }
        let (published, mut notices) = tokio::sync::mpsc::unbounded_channel();
        let runtime = runtime(
            root.path(),
            GitHub::new(vec![pull(json!({
                "title": "After scan", "isDraft": true,
            }))]),
            move |revision| {
                published.send(revision).unwrap();
                Ok(())
            },
        )
        .await;
        let (entered, release) = runtime.service().unwrap().scanner.hold_before_evaluation();
        runtime.start().unwrap();
        timeout(WAIT, entered).await.unwrap().unwrap();
        assert!(
            notices.try_recv().is_err(),
            "scan invalidation preceded the installed status"
        );
        let routes = create_pull_request_review_routes(runtime.clone());
        let get = || {
            request(
                &routes,
                "GET",
                ROOT,
                "",
                HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 0).into()),
                CancellationToken::new(),
            )
        };
        let (status, before) = timeout(WAIT, get()).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(before["inbox"][0]["pull"]["title"], "After scan");
        assert_eq!(before["inbox"][0]["autoReview"]["kind"], "eligible");

        release.send(()).unwrap();
        let revision = timeout(WAIT, notices.recv()).await.unwrap().unwrap();
        assert!(revision > before["revision"].as_u64().unwrap());
        let (status, after) = timeout(WAIT, get()).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(after["revision"], revision);
        assert_eq!(after["inbox"][0]["autoReview"]["kind"], "skipped");
        runtime.close().await;
    })
    .await;
}
