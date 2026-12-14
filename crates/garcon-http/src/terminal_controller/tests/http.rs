use ::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, Route, RouteBody},
    listener::RequestBody,
    routes::terminals::create_terminal_routes,
};

use super::*;

const PATH: &str = "/api/v1/terminals";

struct Fixture {
    _root: tempfile::TempDir,
    service: Rc<Terminals>,
    routes: RouteMap<Route>,
}

impl Fixture {
    async fn new() -> Self {
        let service = terminals();
        let runtime = Rc::new(Runtime {
            service: service.clone(),
            held: RefCell::default(),
        });
        let (root, controller) = controller(runtime).await;
        Self {
            _root: root,
            service,
            routes: create_terminal_routes(controller),
        }
    }

    fn absent_id(&self) -> String {
        format!(
            "local/{}/11111111-1111-4111-8111-111111111111",
            self.service.runtime_id
        )
    }

    async fn call(
        &self,
        method: Method,
        body: Value,
        principal: Option<ServerPrincipal>,
    ) -> (StatusCode, Value) {
        let reply = self.exchange(method, "", body, principal).await;
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
    }

    async fn exchange(
        &self,
        method: Method,
        query: &str,
        body: Value,
        principal: Option<ServerPrincipal>,
    ) -> ::http::Response<RouteBody> {
        let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
        let route = &self.routes[PATH][&method];
        let request = Request::builder()
            .method(method)
            .uri(url.as_str())
            .header(::http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
                Default::default(),
            ))
            .unwrap();
        invoke_raw_route(
            route,
            request,
            url,
            HttpRouteContext::new(principal, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap()
    }

    async fn refusal(
        &self,
        method: Method,
        query: &str,
        body: Value,
        principal: Option<ServerPrincipal>,
    ) -> TerminalRefusal {
        let reply = self.exchange(method, query, body, principal).await;
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        TerminalRefusal {
            status: reply.status(),
            headers: reply.headers().clone(),
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }
}

struct TerminalRefusal {
    status: StatusCode,
    headers: ::http::HeaderMap,
    body: String,
}

fn browser_principal() -> Option<ServerPrincipal> {
    Some(ServerPrincipal::Authenticated {
        owner_key: "fixture-owner".into(),
        username: "alice".into(),
        expires_at_ms: 60_000,
        credential_revision: 1,
        session_id: "fixture-session".into(),
    })
}

#[tokio::test]
async fn requires_a_trusted_request_principal() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let get = fixture.call(Method::GET, Value::Null, None).await;
            let rename = fixture
                .call(
                    Method::PATCH,
                    json!({"terminalId":fixture.absent_id(),"title":"Build logs"}),
                    None,
                )
                .await;
            assert_eq!(get.0, StatusCode::UNAUTHORIZED);
            assert_eq!(rename.0, StatusCode::UNAUTHORIZED);
            assert!(fixture.service.control_calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn passes_the_server_derived_principal_through_every_control_operation() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let (status, created) = fixture.call(Method::POST,
            json!({"requestId":"create-1","requestedInitialWorkingDirectory":"/workspace"}), browser_principal()).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = created["terminal"]["terminalId"].as_str().unwrap();
        let (status, listed) = fixture.call(Method::GET, Value::Null, browser_principal()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["terminals"], json!([created["terminal"]]));
        assert_eq!(listed["terminalRuntimeId"], fixture.service.runtime_id);
        assert_eq!(listed["attachmentEpoch"], "epoch");
        let (status, renamed) = fixture.call(Method::PATCH, json!({"terminalId":id,"title":"  Build logs  "}), browser_principal()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(renamed["title"], "Build logs");
        let (status, terminated) = fixture.call(Method::DELETE, json!({"terminalId":id,"requestId":"terminate-1"}), browser_principal()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(terminated["terminalId"], id);
        let authority = json!({"key":"[\"authenticated\",\"fixture-owner\"]","expiresAtMs":60000});
        assert_eq!(fixture.service.control_calls.borrow().as_slice(), [
            json!(["create",authority,{"requestId":"create-1","requestedInitialWorkingDirectory":"/workspace"}]),
            json!(["list",authority]),
            json!(["rename",authority,id,"Build logs"]),
            json!(["terminate",authority,id,"terminate-1"]),
        ]);
    }).await;
}

#[tokio::test]
async fn returns_stable_typed_validation_and_manager_errors() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.service.create_limit.set(true);
            let id = fixture.absent_id();
            for (method, body, status, code) in [
                (
                    Method::POST,
                    json!({"requestId":""}),
                    StatusCode::BAD_REQUEST,
                    "terminal-validation",
                ),
                (
                    Method::POST,
                    json!({"requestId":"create-1","requestedInitialWorkingDirectory":null}),
                    StatusCode::CONFLICT,
                    "terminal-limit",
                ),
                (
                    Method::PATCH,
                    json!({"terminalId":id,"title":"bad\nname"}),
                    StatusCode::BAD_REQUEST,
                    "terminal-validation",
                ),
                (
                    Method::PATCH,
                    json!({"terminalId":id,"title":null}),
                    StatusCode::NOT_FOUND,
                    "terminal-not-found",
                ),
            ] {
                let (actual, response) = fixture.call(method, body, browser_principal()).await;
                assert_eq!(actual, status, "{response}");
                assert_eq!(response["errorCode"], code);
            }
            assert_eq!(fixture.service.control_calls.borrow().len(), 2);
        })
        .await;
}

const ABSENT_EXECUTOR: &str = "33333333-3333-4333-8333-333333333333";

const TERMINAL_REFUSALS: [(StatusCode, &str); 5] = [
    (
        StatusCode::UNAUTHORIZED,
        r#"{"success":false,"error":"Authentication required.","errorCode":"terminal-validation","retryable":false}"#,
    ),
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"Invalid terminal executor.","errorCode":"terminal-validation","retryable":false}"#,
    ),
    (
        StatusCode::SERVICE_UNAVAILABLE,
        r#"{"success":false,"error":"Terminal executor is unavailable.","errorCode":"terminal-unavailable","retryable":true}"#,
    ),
    (
        StatusCode::CONFLICT,
        r#"{"success":false,"error":"Limit reached.","errorCode":"terminal-limit","retryable":false}"#,
    ),
    (
        StatusCode::SERVICE_UNAVAILABLE,
        r#"{"success":false,"error":"Terminal operation may have completed. Reconcile the terminal list before retrying.","errorCode":"terminal-outcome-unknown","retryable":true}"#,
    ),
];

#[tokio::test]
async fn terminal_refusals_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let create = json!({"requestId":"create-1","requestedInitialWorkingDirectory":null});
            let absent = format!("?executorId={ABSENT_EXECUTOR}");
            let mut refusals = vec![
                fixture.refusal(Method::GET, "", Value::Null, None).await,
                fixture
                    .refusal(
                        Method::GET,
                        "?executorId=invalid",
                        Value::Null,
                        browser_principal(),
                    )
                    .await,
                fixture
                    .refusal(Method::GET, &absent, Value::Null, browser_principal())
                    .await,
            ];
            assert!(fixture.service.control_calls.borrow().is_empty());
            fixture.service.create_limit.set(true);
            refusals.push(
                fixture
                    .refusal(Method::POST, "", create.clone(), browser_principal())
                    .await,
            );
            fixture.service.create_limit.set(false);
            fixture.service.lose_create.set(true);
            refusals.push(
                fixture
                    .refusal(Method::POST, "", create, browser_principal())
                    .await,
            );
            assert_eq!(fixture.service.control_calls.borrow().len(), 2);
            assert_eq!(refusals.len(), TERMINAL_REFUSALS.len());
            for (actual, (status, reply)) in refusals.iter().zip(TERMINAL_REFUSALS) {
                let body = &actual.body;
                assert_eq!(actual.status, status, "{body}");
                assert_eq!(actual.headers.len(), 1, "{:?}", actual.headers);
                assert_eq!(
                    actual.headers[::http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, reply);
            }
        })
        .await;
}
