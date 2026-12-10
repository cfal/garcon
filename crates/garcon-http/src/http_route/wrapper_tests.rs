use std::{cell::Cell, net::SocketAddr, rc::Rc, time::Duration};

use bytes::Bytes;
use garcon_base::http_body::{MalformedJsonError, get_token_from_request};
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    http_route_types::{HttpRouteContext, RouteFuture, RouteResult},
    json_route::{json_response, read_json_body},
    listener::RequestBody,
};

use super::{
    AuthenticateHttpRequest, HttpRequest, HttpRouteOptions, HttpRouter, Route, RouteMetadata,
    RouteResponse, ServerPrincipal, route_error,
};

struct FixtureAuth;

impl AuthenticateHttpRequest for FixtureAuth {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async move {
            if get_token_from_request(request).as_deref() == Some("fixture") {
                Ok(ServerPrincipal::Local)
            } else {
                Err(Box::new(route_error(
                    "Invalid token",
                    StatusCode::UNAUTHORIZED,
                    Some("AUTH_SESSION_INVALID"),
                    None,
                )))
            }
        })
    }
}

fn options(shutting_down: Rc<Cell<bool>>) -> HttpRouteOptions {
    HttpRouteOptions {
        base_path: "/tools".into(),
        auth_disabled: false,
        compression_enabled: true,
        server_instance_id: Some("fixture-instance".into()),
        shutting_down,
    }
}

const PEER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 1);

fn buffered_post(uri: &str, body: &'static [u8]) -> HttpRequest {
    Request::post(uri)
        .header("host", "localhost")
        .header("authorization", "Bearer fixture")
        .header("content-type", "application/json")
        .body(RequestBody::buffered(
            Bytes::from_static(body),
            CancellationToken::new(),
        ))
        .unwrap()
}

fn post_router(route: Route) -> HttpRouter {
    HttpRouter::new(
        [("/post".into(), [(Method::POST, route)].into())].into(),
        options(Rc::default()),
        Rc::new(FixtureAuth),
    )
}

async fn json_reply(router: &HttpRouter, request: HttpRequest) -> (StatusCode, Value) {
    let response = router.handle(request, PEER).await;
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, garcon_js::json::from_slice(&body).unwrap())
}

#[derive(Default)]
struct DeferredAuth {
    entered: Notify,
    release: Notify,
}

impl AuthenticateHttpRequest for DeferredAuth {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ServerPrincipal::Local)
        })
    }
}

#[tokio::test]
async fn rechecks_shutdown_after_deferred_authentication_before_invoking_a_route() {
    let shutting_down = Rc::new(Cell::new(false));
    let auth = Rc::new(DeferredAuth::default());
    let route = Route::new(RouteMetadata::default(), |_, _, _| async {
        panic!("shutdown must fence the handler after authentication");
    });
    let router = HttpRouter::new(
        [("/post".into(), [(Method::POST, route)].into())].into(),
        options(shutting_down.clone()),
        auth.clone(),
    );
    let ((status, body), ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(
            json_reply(&router, buffered_post("/tools/post", b"{}")),
            async {
                auth.entered.notified().await;
                shutting_down.set(true);
                auth.release.notify_one();
            }
        )
    })
    .await
    .unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["errorCode"], "SERVER_SHUTTING_DOWN");
    assert_eq!(body["retryable"], true);
}

#[tokio::test]
async fn returns_400_for_typed_malformed_json_errors() {
    let router = post_router(Route::new(RouteMetadata::default(), |_, _, _| async {
        Err(MalformedJsonError::Syntax.into())
    }));
    let (status, body) = json_reply(&router, buffered_post("/tools/post", b"{}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Malformed JSON");
    assert_eq!(body["success"], false);
}

#[tokio::test]
async fn does_not_classify_same_message_errors_as_malformed_json() {
    let router = post_router(Route::new(RouteMetadata::default(), |_, _, _| async {
        Err("Malformed JSON".into())
    }));
    let (status, body) = json_reply(&router, buffered_post("/tools/post", b"{}")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"], "Internal server error");
}

fn body_route(runs: Rc<Cell<u32>>) -> Route {
    Route::new(RouteMetadata::default(), move |req, url, context| {
        let runs = runs.clone();
        async move {
            assert_eq!(req.uri().path(), "/tools/post");
            assert_eq!(url.path(), "/post");
            assert_eq!(context.principal, Some(ServerPrincipal::Local));
            let body: Value = read_json_body(req).await?;
            runs.set(runs.get() + 1);
            Ok(json_response(StatusCode::OK, &body)?)
        }
    })
}

#[tokio::test]
async fn parses_json_once_for_body_handlers() {
    let runs = Rc::new(Cell::new(0));
    let router = post_router(body_route(runs.clone()));
    let (status, body) =
        json_reply(&router, buffered_post("/tools/post", br#"{"name":"Ada"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"name":"Ada"}));
    assert_eq!(runs.get(), 1);
}

#[tokio::test]
async fn returns_400_for_typed_malformed_json_in_body_handlers() {
    let runs = Rc::new(Cell::new(0));
    let router = post_router(body_route(runs.clone()));
    let (status, body) = json_reply(&router, buffered_post("/tools/post", b"{")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Malformed JSON");
    assert_eq!(runs.get(), 0);
}

#[tokio::test]
async fn refuses_a_lone_surrogate_in_any_body_field_before_the_handler_runs() {
    let runs = Rc::new(Cell::new(0));
    let router = post_router(body_route(runs.clone()));
    for raw in [
        br#"{"name":"Ada \ud800"}"#.as_slice(),
        br#"{"name":"Ada","ignored":"\udc00"}"#,
        br#"{"name":"\ud800","name":"Ada"}"#,
    ] {
        let (status, body) = json_reply(&router, buffered_post("/tools/post", raw)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({"success":false,"error":"Request body is not well-formed Unicode.",
                "errorCode":"VALIDATION_FAILED","retryable":false})
        );
    }
    assert_eq!(runs.get(), 0);
    let (status, body) = json_reply(
        &router,
        buffered_post("/tools/post", br#"{"name":"Ada \ufffd \ud83d\ude03"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"name":"Ada \u{fffd} \u{1f603}"}));
    assert_eq!(runs.get(), 1);
}

async fn noauth_by_name(_: HttpRequest, _: url::Url, context: HttpRouteContext) -> RouteResult {
    Ok(json_response(
        StatusCode::OK,
        &json!({"anonymous": context.principal.is_none()}),
    )?)
}

#[tokio::test]
async fn does_not_bypass_auth_based_on_function_name() {
    let router = post_router(Route::new(RouteMetadata::default(), noauth_by_name));
    let mut request = buffered_post("/tools/post", b"{}");
    request.headers_mut().remove("authorization");
    let (status, _) = json_reply(&router, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrap_routes_applies_wrapping_to_each_route_method() {
    let route = |no_auth| {
        Route::new(
            RouteMetadata {
                no_auth,
                ..Default::default()
            },
            noauth_by_name,
        )
    };
    let router = HttpRouter::new(
        [(
            "/post".into(),
            [(Method::PUT, route(true)), (Method::POST, route(false))].into(),
        )]
        .into(),
        options(Rc::default()),
        Rc::new(FixtureAuth),
    );
    let mut request = buffered_post("/tools/post", b"{}");
    request.headers_mut().remove("authorization");
    *request.method_mut() = Method::PUT;
    let (status, body) = json_reply(&router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["anonymous"], true);
    let (status, body) = json_reply(&router, buffered_post("/tools/post", b"{}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["anonymous"], false);
}

#[test]
fn marks_handlers_with_explicit_no_auth_metadata() {
    let metadata = RouteMetadata {
        no_auth: true,
        ..Default::default()
    };
    assert!(Route::new(metadata, noauth_by_name).metadata.no_auth);
    assert!(!RouteMetadata::default().no_auth);
}

#[tokio::test]
async fn mounts_routes_while_preserving_request_identity_bodies_auth_and_internal_url_semantics() {
    let route = Route::new(
        RouteMetadata::default(),
        |request, url, context| async move {
            assert_eq!(request.uri(), "/tools/post?file=a%2Fb");
            assert_eq!(request.headers()["x-marker"], "retained");
            assert_eq!(context.principal, Some(ServerPrincipal::Local));
            assert_eq!(url.path(), "/post");
            let (key, value) = url.query_pairs().next().unwrap();
            assert_eq!((key.as_ref(), value.as_ref()), ("file", "a/b"));
            let body = read_json_body(request).await?;
            Ok(json_response(StatusCode::OK, &body)?)
        },
    );
    let router = post_router(route);
    let mut request = buffered_post("/tools/post?file=a%2Fb", br#"{"marker":"kept"}"#);
    request
        .headers_mut()
        .insert("x-marker", HeaderValue::from_static("retained"));
    let (status, body) = json_reply(&router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"marker":"kept"}));
    assert_eq!(
        router
            .handle(buffered_post("/post?file=a%2Fb", b"{}"), PEER)
            .await
            .status(),
        StatusCode::NOT_FOUND,
    );
}

#[tokio::test]
async fn preserves_route_and_method_registration_order_at_mount() {
    struct CountingAuth {
        calls: Cell<usize>,
        fixture: FixtureAuth,
    }

    impl AuthenticateHttpRequest for CountingAuth {
        fn authenticate<'a>(
            &'a self,
            request: &'a HttpRequest,
        ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
            self.calls.set(self.calls.get() + 1);
            self.fixture.authenticate(request)
        }
    }

    fn handler(label: &'static str, no_auth: bool) -> Route {
        Route::new(
            RouteMetadata {
                no_auth,
                ..Default::default()
            },
            move |_, _, _| async move { Ok(json_response(StatusCode::OK, &label)?) },
        )
    }

    for mount in ["", "/tools/garcon"] {
        let auth = Rc::new(CountingAuth {
            calls: Cell::new(0),
            fixture: FixtureAuth,
        });
        let mut options = options(Rc::default());
        options.base_path = mount.into();
        let router = HttpRouter::new(
            [
                (
                    "/api/public".into(),
                    [
                        (Method::POST, handler("public POST", true)),
                        (Method::GET, handler("public GET", true)),
                    ]
                    .into(),
                ),
                (
                    "/api/private".into(),
                    [(Method::DELETE, handler("private DELETE", false))].into(),
                ),
            ]
            .into(),
            options,
            auth.clone(),
        );
        let public = format!("{mount}/api/public");
        let private = format!("{mount}/api/private");
        let routes = router.table.registrations();
        assert_eq!(
            routes.keys().map(String::as_str).collect::<Vec<_>>(),
            [public.as_str(), private.as_str()]
        );
        assert_eq!(
            routes[&public].keys().collect::<Vec<_>>(),
            [&Method::POST, &Method::GET]
        );
        assert_eq!(
            routes[&private].keys().collect::<Vec<_>>(),
            [&Method::DELETE]
        );

        for (path, method, label) in [
            (&public, Method::POST, "public POST"),
            (&public, Method::GET, "public GET"),
            (&private, Method::DELETE, "private DELETE"),
        ] {
            let mut request = buffered_post(path, b"{}");
            *request.method_mut() = method;
            assert_eq!(
                json_reply(&router, request).await,
                (StatusCode::OK, json!(label))
            );
        }
        if !mount.is_empty() {
            let mut request = buffered_post(mount, b"{}");
            *request.method_mut() = Method::GET;
            let response = router.handle(request, PEER).await;
            assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
            assert_eq!(response.headers()["location"], format!("{mount}/"));
        }
        assert_eq!(auth.calls.get(), 1);
    }
}
