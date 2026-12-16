use std::{cell::Cell, time::Duration};

use garcon_base::panic_containment::test_fault;
use garcon_contract::error_codes::ErrorCode;
use garcon_http::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteBody, ServerPrincipal},
    listener::{HttpRequest, RequestBody},
    routes::pull_request_reviews_worker::{
        PullRequestReviewRoutes, create_pull_request_review_routes,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{Number, clock::ManualClock};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::*;
use crate::scanner_worker::BEFORE_EVALUATION;
use crate::test_support::{
    Archive, Commands, Executors, Gh, GitHub, Host, NOW, REMOTE, deferred, ledger, list_result,
    on_local_set, pull, scan, scoped, stored_repository,
};

impl PullRequestReviewsRuntime {
    pub(crate) fn permission_timer_armed_for_test(&self, run: &str) -> bool {
        self.service().unwrap().runner.timer_armed_for_test(run)
    }
}

const WAIT: Duration = Duration::from_secs(10);
const ROOT: &str = "/api/v1/pull-request-reviews";
const ABANDON: &str = "/api/v1/pull-request-reviews/runs/abandon";
const BODY: &str = r#"{"runId":"review","confirm":true}"#;

async fn runtime(
    workspace: &Path,
    gh: Rc<Gh>,
    invalidate: impl Fn(u64) -> ExecutorResult<()> + 'static,
) -> Rc<PullRequestReviewsRuntime> {
    let clock = Rc::new(ManualClock::new(NOW));
    let turns = ledger(clock.clone());
    Rc::new(PullRequestReviewsRuntime::bind(
        prepare_reviews(workspace, NOW).await,
        PullRequestReviewsDeps {
            executors: Rc::new(Executors(gh)),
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
    let mut request = HttpRequest::new(RequestBody::new(body.to_owned(), signal));
    *request.method_mut() = method.parse().unwrap();
    *request.uri_mut() = url.as_str().parse().unwrap();
    request
        .headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let route = &routes[path][request.method()];
    let response = route.handle(request, url, context).await.unwrap();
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
        let runtime = runtime(
            root.path(),
            Rc::new(GitHub::new(Vec::new()).service()),
            |_| Ok(()),
        )
        .await;
        let routes = create_pull_request_review_routes(runtime.clone());
        let db = runtime.service().unwrap().store.db();
        let mut held = Vec::new();
        for _ in 0..28 {
            held.push(db.reserve_settlement(NormalPayload::Small).await.unwrap());
        }
        let granted = Rc::new(Cell::new(true));
        let delegated = || {
            HttpRouteContext::delegated(REMOTE.into(), {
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

        const REPO: &str = "snapshot-before-evaluation";
        let root = tempfile::tempdir().unwrap();
        let initial = pull(json!({"title": "Before scan"}));
        {
            let store = PullRequestReviewStore::open(root.path()).unwrap();
            store
                .insert_repository(
                    &stored_repository(
                        REPO,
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
            Rc::new(
                GitHub::new(vec![pull(json!({
                    "title": "After scan", "isDraft": true,
                }))])
                .service(),
            ),
            move |revision| {
                published.send(revision).unwrap();
                Ok(())
            },
        )
        .await;
        let mut evaluation = test_fault::hold(BEFORE_EVALUATION, REPO);
        runtime.start().unwrap();
        timeout(WAIT, evaluation.entered())
            .await
            .expect("scan did not reach evaluation");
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

        evaluation.release();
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

#[tokio::test]
async fn a_run_write_between_scan_apply_and_first_evaluation_read_retries_without_waiting_for_the_tick()
 {
    use serde_json::json;

    on_local_set(async {
        const REPO: &str = "run-write-before-evaluation";
        let root = tempfile::tempdir().unwrap();
        let github = GitHub::new(vec![pull(json!({"title": "Committed before run write"}))]);
        let gh = Rc::new(github.service());
        let (publish, mut notices) = tokio::sync::mpsc::unbounded_channel();
        let runtime = runtime(root.path(), gh.clone(), move |revision| {
            publish.send(revision).unwrap();
            Ok(())
        })
        .await;
        let service = runtime.service().unwrap();
        let db = service.store.db();
        let run_id = db
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .write(|store| {
                store.insert_repository(
                    &stored_repository(
                        REPO,
                        "acme/app",
                        "https://github.com/acme/app",
                        "/work/app",
                        &json!({}),
                    ),
                    &scan(None),
                    &[pull(json!({}))],
                )?;
                let run = store.queue_review(REPO, Number(7.0), NOW)?;
                assert!(store.claim_review(&run.id, "chat-1", NOW)?.is_some());
                Ok(run.id)
            })
            .unwrap()
            .await
            .unwrap();
        notices.try_recv().unwrap();
        let mut evaluation = test_fault::hold(BEFORE_EVALUATION, REPO);
        runtime.start().unwrap();
        timeout(WAIT, evaluation.entered())
            .await
            .expect("ApplyScan must commit before the test changes the run");
        assert_eq!(gh.list.calls.get(), 1);
        assert!(
            notices.try_recv().is_err(),
            "the held scan must not emit a final invalidation"
        );
        let request = ReviewRequest::testing();
        let before = runtime.snapshot(&request).await.unwrap();
        assert_eq!(before.inbox[0].pull.title, "Committed before run write");
        db.reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .write(move |store| store.record_turn_id(&run_id, "chat-1", "intervening-turn".into()))
            .unwrap()
            .await
            .unwrap();
        let run_write = notices.try_recv().unwrap();
        let (next, retry) = deferred();
        gh.list.once(next);
        evaluation.release();

        timeout(WAIT, retry.started())
            .await
            .expect("the stale first evaluation read did not immediately rescan");
        assert_eq!(gh.list.calls.get(), 2);
        assert!(
            notices.try_recv().is_err(),
            "the stale checkpoint must not publish a final status"
        );
        retry.release(scoped(list_result(
            vec![pull(json!({"title": "Evaluated after the retry"}))],
            "acme/app",
            "https://github.com/acme/app",
        )));
        let scan_revision = timeout(WAIT, notices.recv()).await.unwrap().unwrap();
        let after = runtime.snapshot(&request).await.unwrap();
        assert!(scan_revision > run_write);
        assert_eq!(after.revision, scan_revision);
        assert_eq!(after.inbox[0].pull.title, "Evaluated after the retry");
        assert_eq!(
            service.scanner.auto_review_status(REPO, Number(7.0)),
            Some(garcon_contract::pull_request_reviews::PullRequestAutoReviewStatus::Off),
            "the retry must install a real status, not just the new list",
        );
        runtime.close().await;
    })
    .await;
}
