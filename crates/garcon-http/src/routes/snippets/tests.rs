use std::{cell::RefCell, io, path::Path};

use garcon_base::json_file_store::testing::{fail_directory_sync, hold_rename};
use garcon_contract::snippets::SnippetsInvalidationReason;
use garcon_js::ManualClock;
use garcon_stores::snippets::{
    errors::SnippetDomainError, setup::initialize_snippet_and_preamble_stores,
    short_name_coordinator::SnippetShortNameCoordinator,
};
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, RouteResponse},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/snippets";
const EXPAND: &str = "/api/v1/snippets/expand";
const ID: &str = "11111111-1111-4111-8111-111111111111";

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn snippet_errors_answer_with_their_status_code_and_own_retryability() {
    for (code, status, retryable) in [
        (
            SnippetErrorCode::VALIDATION_FAILED,
            StatusCode::BAD_REQUEST,
            false,
        ),
        (
            SnippetErrorCode::REVISION_CONFLICT,
            StatusCode::CONFLICT,
            true,
        ),
        (
            SnippetErrorCode::CATALOG_SAVE_UNKNOWN,
            StatusCode::SERVICE_UNAVAILABLE,
            false,
        ),
    ] {
        let mut domain = SnippetDomainError::new(code, "Synthetic refusal", status.as_u16());
        domain.retryable = retryable;
        let response = route_failure(Box::new(domain)).into_response().unwrap();
        assert_eq!(response.status(), status, "{code:?}");
        assert_eq!(response.headers().len(), 1, "{code:?}");
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{code:?}"
        );
        assert_eq!(
            std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic refusal","errorCode":"{}","retryable":{retryable}}}"#,
                code.as_str()
            ),
            "{code:?}"
        );
    }
}

#[test]
fn other_snippet_failures_stay_reported_and_answer_the_unhandled_error() {
    let error = std::fs::read("/nonexistent-garcon-snippet-route-fixture").unwrap_err();
    let response = route_failure(Box::new(error)).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
}

struct Fixture {
    service: Rc<SnippetService>,
    invalidations: Rc<RefCell<Vec<SnippetsInvalidationReason>>>,
}

impl Fixture {
    async fn open(root: &Path) -> Self {
        let clock = Rc::new(ManualClock::new(0));
        let stores =
            initialize_snippet_and_preamble_stores(root.to_str().unwrap(), clock.as_ref(), None)
                .await
                .unwrap();
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let short_names = Rc::new(SnippetShortNameCoordinator::new(
            stores.snippets.clone(),
            stores.preambles.clone(),
        ));
        let service = Rc::new(SnippetService {
            store: stores.snippets,
            preambles: stores.preambles,
            short_names,
            get_chat: Rc::new(|_| panic!("unexpected chat lookup")),
            inspect_project: Rc::new(|_, _| panic!("unexpected project inspection")),
            clock,
            new_id: Rc::new(|| ID.into()),
            on_invalidated: Rc::new({
                let invalidations = invalidations.clone();
                move |reason| invalidations.borrow_mut().push(reason)
            }),
        });
        Self {
            service,
            invalidations,
        }
    }

    async fn request(&self, method: Method, path: &str, payload: Value) -> (StatusCode, Value) {
        self.send(method, path, serde_json::to_vec(&payload).unwrap())
            .await
    }

    async fn send(&self, method: Method, path: &str, payload: Vec<u8>) -> (StatusCode, Value) {
        let routes = create_snippet_mutation_routes(&self.service);
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let body = RequestBody::new(
            http_body_util::Full::new(payload.into()),
            Default::default(),
        );
        let request = Request::builder()
            .method(&method)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        let response = invoke_raw_route(
            &routes[path][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 12345).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = response.body() else {
            panic!("expected a JSON response");
        };
        (
            response.status(),
            garcon_js::json::from_slice(body).unwrap(),
        )
    }

    async fn create(&self) {
        let (status, body) = self.request(Method::POST, PATH, json!({
            "expectedRevision": 0,
            "snippet": {"shortName": "review", "template": "Original", "defaultArguments": ""},
        })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["snapshot"]["revision"], 1);
        assert_eq!(body["snapshot"]["snippets"][0]["id"], ID);
    }

    async fn drain(&self) {
        self.service.short_names.drain().await;
        self.service.store.drain().await;
        self.service.preambles.drain().await;
    }
}

fn update(revision: u64, template: &str) -> Value {
    json!({
        "id": ID,
        "expectedRevision": revision,
        "snippet": {"shortName": "review", "template": template, "defaultArguments": ""},
    })
}

#[tokio::test]
async fn preserves_validation_envelopes_for_pre_default_and_malformed_argument_variants() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            fixture.create().await;
            for arguments in [json!(""), json!({"type": "unknown"})] {
                let (status, body) = fixture
                    .request(
                        Method::POST,
                        EXPAND,
                        json!({
                            "shortName": "review",
                            "arguments": arguments,
                            "context": {"type": "chat", "chatId": "1787471053739199"},
                        }),
                    )
                    .await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(body["errorCode"], "SNIPPET_VALIDATION_FAILED");
                assert_eq!(body["success"], false);
            }
            fixture.drain().await;
        })
        .await;
}

#[tokio::test]
async fn preserves_domain_error_status_code_and_retryability() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            fixture.create().await;
            let before = fixture.service.snapshot();
            let (status, body) = fixture
                .request(Method::PUT, PATH, update(0, "Rejected"))
                .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body["errorCode"], "SNIPPET_REVISION_CONFLICT");
            assert_eq!(body["retryable"], true);
            assert_eq!(fixture.service.snapshot(), before);
            assert_eq!(
                *fixture.invalidations.borrow(),
                [SnippetsInvalidationReason::Created]
            );
            fixture.drain().await;
        })
        .await;
}

#[tokio::test]
async fn uncertain_catalog_save_returns_the_refusal_and_fences_later_mutations() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            fixture.create().await;
            let fault = fail_directory_sync(root.path());
            let (status, body) = fixture
                .request(Method::PUT, PATH, update(1, "Committed"))
                .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "SNIPPET_CATALOG_SAVE_UNKNOWN");
            assert_eq!(body["retryable"], false);
            drop(fault);

            let (status, body) = fixture
                .request(Method::PUT, PATH, update(2, "Rejected"))
                .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "SNIPPET_CATALOG_SAVE_UNKNOWN");
            assert_eq!(body["retryable"], false);
            let snapshot = fixture.service.snapshot();
            assert_eq!(snapshot.revision, 2);
            assert_eq!(snapshot.snippets[0].definition.template, "Committed");
            assert_eq!(
                *fixture.invalidations.borrow(),
                [
                    SnippetsInvalidationReason::Created,
                    SnippetsInvalidationReason::Updated
                ]
            );
            fixture.drain().await;

            let reopened = Fixture::open(root.path()).await;
            assert_eq!(reopened.service.snapshot(), snapshot);
            reopened.drain().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_requests_that_are_not_snippet_writes_with_the_snippet_code() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            let snippet = update(0, "Review {{arguments}}")["snippet"].clone();
            for (method, payload) in [
                (Method::POST, json!({"snippet": snippet})),
                (
                    Method::POST,
                    json!({"expectedRevision": -1, "snippet": snippet}),
                ),
                (
                    Method::POST,
                    json!({"expectedRevision": "0", "snippet": snippet}),
                ),
                (
                    Method::POST,
                    json!({"expectedRevision": 0, "snippet": null}),
                ),
                (Method::POST, json!([0, snippet])),
                (
                    Method::PUT,
                    json!({"expectedRevision": 0, "snippet": snippet}),
                ),
                (
                    Method::PUT,
                    json!({"expectedRevision": 0, "id": 7, "snippet": snippet}),
                ),
                (Method::DELETE, json!({"expectedRevision": 0})),
                (Method::DELETE, json!({"expectedRevision": 1.5, "id": ID})),
                (
                    Method::PUT,
                    json!({"expectedRevision": 0, "id": " \u{feff} ", "snippet": snippet}),
                ),
                (Method::DELETE, json!({"expectedRevision": 0, "id": ""})),
            ] {
                let (status, body) = fixture.request(method, PATH, payload.clone()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
                assert_eq!(
                    body["errorCode"],
                    SnippetErrorCode::VALIDATION_FAILED.as_str(),
                    "{payload}"
                );
                assert_eq!(body["retryable"], false, "{payload}");
            }
            for payload in [
                Value::Null,
                json!(["review"]),
                json!("review"),
                json!({"arguments": {"type": "default"}, "context": {"type": "chat"}}),
            ] {
                let (status, body) = fixture.request(Method::POST, EXPAND, payload.clone()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
                assert_eq!(
                    body["errorCode"],
                    SnippetErrorCode::VALIDATION_FAILED.as_str(),
                    "{payload}"
                );
            }
            let (status, body) = fixture
                .send(Method::POST, EXPAND, b"{\"shortName\":".to_vec())
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            fixture.drain().await;
        })
        .await;
}

#[test]
fn an_unexpected_failure_logs_its_route_line_once_then_answers_the_unhandled_error() {
    use crate::listener::panic_child;

    const TEST: &str = "routes::snippets::tests::an_unexpected_failure_logs_its_route_line_once_then_answers_the_unhandled_error";

    if let Some(stderr) = panic_child::stderr_of(TEST) {
        let route_line = "[routes:snippets] Unexpected snippets request failure: ";
        let unhandled_line = "[http:error] Unhandled route error: ";
        let route_at = stderr
            .find(route_line)
            .unwrap_or_else(|| panic!("{stderr}"));
        let unhandled_at = stderr
            .find(unhandled_line)
            .unwrap_or_else(|| panic!("{stderr}"));
        assert!(route_at < unhandled_at, "{stderr}");
        assert_eq!(stderr.matches(route_line).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = Fixture::open(root.path()).await;
        fixture.create().await;
        let gate = hold_rename(&root.path().join("snippets.json"), 0);
        gate.release
            .send(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
            .unwrap();
        let (status, body) = fixture
            .request(Method::PUT, PATH, update(1, "Changed"))
            .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            json!({
                "success": false,
                "error": "Internal server error",
                "errorCode": "INTERNAL_ERROR",
                "retryable": true,
            })
        );
        fixture.drain().await;
    });
}
