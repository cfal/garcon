use std::cell::{Cell, RefCell};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use garcon_base::event_loop_stalls::{ActivityTracker, EventLoopStallOptions};
use garcon_base::http_body::{MalformedJsonError, get_token_from_request};
use garcon_contract::http_error::HttpErrorResponse;
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use garcon_execution::execution_errors::server_shutting_down_error;
use garcon_http::compose_routes;
use garcon_http::compression::Encoding;
use garcon_http::http_route::{HttpRouteOptions, HttpRouter, cli_instance_mismatch};
use garcon_http::http_route_types::{
    AuthenticateHttpRequest, Route, RouteFuture, RouteMetadata, RouteResponse, RouteResult,
    ServerPrincipal,
};
use garcon_http::json_route::json_response;
use garcon_http::listener::{HttpRequest, Listener};
use garcon_http::{app_title, routes};
use http::{HeaderValue, Method, Request, Response, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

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
                Err(Box::new(
                    json_response(
                        StatusCode::UNAUTHORIZED,
                        &HttpErrorResponse::for_status(
                            "Invalid token",
                            StatusCode::UNAUTHORIZED.as_u16(),
                            Some("AUTH_SESSION_INVALID"),
                            None,
                            None,
                        ),
                    )
                    .unwrap(),
                ))
            }
        })
    }
}

struct CountingAuth(Rc<Cell<u32>>);

impl AuthenticateHttpRequest for CountingAuth {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        self.0.set(self.0.get() + 1);
        FixtureAuth.authenticate(request)
    }
}

async fn exchange(addr: SocketAddr, method: &str, path: &str, headers: &str) -> String {
    String::from_utf8(exchange_bytes(addr, method, path, headers).await).unwrap()
}

async fn exchange_bytes(addr: SocketAddr, method: &str, path: &str, headers: &str) -> Vec<u8> {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n{headers}\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> serde_json::Value {
        json(&self.body)
    }
}

fn json(bytes: &[u8]) -> serde_json::Value {
    garcon_js::json::from_slice(bytes).unwrap()
}

async fn request(addr: SocketAddr, method: &str, path: &str, headers: &str) -> Reply {
    let raw = exchange_bytes(addr, method, path, headers).await;
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let (head, body) = (&raw[..end], &raw[end + 4..]);
    let mut lines = std::str::from_utf8(head).unwrap().split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    let body = if headers.iter().any(|(name, _)| name == "transfer-encoding") {
        dechunk(body)
    } else {
        body.to_vec()
    };
    Reply {
        status,
        headers,
        body,
    }
}

fn dechunk(mut body: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    while let Some(end) = body.iter().position(|&byte| byte == b'\n') {
        let size =
            usize::from_str_radix(std::str::from_utf8(&body[..end]).unwrap().trim(), 16).unwrap();
        plain.extend_from_slice(&body[end + 1..end + 1 + size]);
        body = &body[end + size + 3..];
    }
    plain
}

fn one_route(path: &str, method: Method, route: Route) -> compose_routes::RouteMap<Route> {
    [(path.into(), [(method, route)].into())].into()
}

fn ok_route(metadata: RouteMetadata, runs: Rc<Cell<u32>>) -> Route {
    Route::new(metadata, move |_, _, _| {
        runs.set(runs.get() + 1);
        async { Ok(json_response(StatusCode::OK, &json!({"ok": true}))?) }
    })
}

fn options(shutting_down: Rc<Cell<bool>>, auth_disabled: bool) -> HttpRouteOptions {
    HttpRouteOptions {
        base_path: "/tools".into(),
        auth_disabled,
        compression_enabled: true,
        server_instance_id: Some("fixture-instance".into()),
        shutting_down,
    }
}

async fn start(router: HttpRouter) -> (SocketAddr, CancellationToken) {
    let listener = Listener::bind("127.0.0.1", 0, 1024, Duration::ZERO)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Rc::new(router);
    let shutdown = CancellationToken::new();
    tokio::task::spawn_local(listener.serve(
        move |request, peer| {
            let router = Rc::clone(&router);
            async move { router.handle(request, peer).await }
        },
        shutdown.clone(),
    ));
    (addr, shutdown)
}

const HOST: &str = "Host: localhost\r\n";
const AUTHORIZED: &str = "Host: localhost\r\nAuthorization: Bearer fixture\r\n";

#[tokio::test]
async fn preserves_missing_file_errors_despite_a_range_header() {
    LocalSet::new()
        .run_until(async {
            let missing = Route::new(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                |_, _, _| async {
                    Ok(Response::builder()
                        .status(404)
                        .header("content-length", "9")
                        .body(Some(bytes::Bytes::from_static(b"Not found")))
                        .unwrap())
                },
            );
            let router = HttpRouter::new(
                [("/missing.txt".into(), [(Method::GET, missing)].into())].into(),
                options(Rc::new(Cell::new(false)), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            let reply = exchange(
                addr,
                "GET",
                "/tools/missing.txt",
                "Host: localhost\r\nRange: bytes=0-2\r\n",
            )
            .await;
            shutdown.cancel();
            let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("HTTP/1.1 404 "), "{headers}");
            assert!(!headers.contains("\r\ncontent-range:"), "{headers}");
            assert!(!headers.contains("\r\ncontent-encoding:"), "{headers}");
            assert_eq!(body, "Not found");
        })
        .await;
}

#[tokio::test]
async fn streamed_file_ranges_and_atomic_replacement_match_bun_on_the_wire() {
    use garcon_http::{file_response::FileResponseBody, http_route_types::RouteBody};
    use http::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_owned();
            let route = Route::with_file_body(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                move |_, url, _| {
                    let file = dir.join(if url.path().starts_with("/short") {
                        "short.txt"
                    } else if url.path().starts_with("/empty") {
                        "empty.txt"
                    } else {
                        "data.txt"
                    });
                    async move {
                        let file = FileResponseBody::open(&file).await?;
                        let mut response = Response::builder()
                            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
                            .header(ETAG, "\"current\"");
                        if !url.path().ends_with("implicit") {
                            response = response.header(CONTENT_LENGTH, file.len());
                        }
                        Ok(response.body(RouteBody::File(file))?)
                    }
                },
            );
            let router = HttpRouter::new(
                [
                    "/explicit",
                    "/implicit",
                    "/short-implicit",
                    "/short-explicit",
                    "/empty-implicit",
                ]
                .into_iter()
                .map(|path| (path.into(), [(Method::GET, route.clone())].into()))
                .collect(),
                HttpRouteOptions {
                    base_path: String::new(),
                    ..options(Rc::new(Cell::new(false)), false)
                },
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            let root = root.path().to_owned();
            let output = tokio::process::Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/file-response.ts"
                ))
                .arg(&root)
                .arg(addr.port().to_string())
                .kill_on_drop(true)
                .output()
                .await
                .unwrap();
            shutdown.cancel();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let native: Value = garcon_js::json::from_slice(&output.stdout).unwrap();
            let expected: Value =
                garcon_js::json::from_str(include_str!("../fixtures/file-response.json")).unwrap();
            assert_eq!(native, expected);
        })
        .await;
}

#[tokio::test]
async fn absolute_targets_use_normal_route_selection_and_authentication() {
    LocalSet::new()
        .run_until(async {
            let runs = Rc::new(Cell::new(0));
            let router = HttpRouter::new(
                one_route("/probe", Method::GET, ok_route(RouteMetadata::default(), runs.clone())),
                options(Rc::default(), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            let bad = "ftp://target.example/tools/probe";
            assert_eq!(request(addr, "GET", bad, HOST).await.status, 401);
            for target in [bad, "https://user@target.example/tools", "ftp://target.example/tools/missing"] {
                let reply = request(addr, "GET", target, AUTHORIZED).await;
                assert_eq!(reply.status, 400, "{target}");
                assert_eq!(reply.json()["errorCode"], "VALIDATION_FAILED");
                assert_eq!(reply.json()["retryable"], false);
            }
            assert_eq!(runs.get(), 0);

            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket.write_all(b"GET http://target.example/tools/probe HTTP/1.0\r\nAuthorization: Bearer fixture\r\n\r\n").await.unwrap();
            let mut result = String::new();
            tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut result))
                .await
                .unwrap()
                .unwrap();
            assert!(result.starts_with("HTTP/1.0 200 "), "{result}");
            assert_eq!(runs.get(), 1);
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_host_before_authentication_or_dispatch() {
    LocalSet::new()
        .run_until(async {
            let auth = Rc::new(CountingAuth(Rc::default()));
            let dispatched = Rc::new(Cell::new(0));
            let closing = Rc::new(Cell::new(false));
            let live = Route::new(RouteMetadata::default(), {
                let dispatched = Rc::clone(&dispatched);
                move |_, url, _| {
                    dispatched.set(dispatched.get() + 1);
                    async move {
                        Ok(json_response(
                            StatusCode::OK,
                            &json!({"host": url.host_str()}),
                        )?)
                    }
                }
            });
            let router = HttpRouter::new(
                [("/api/v1/app/settings".into(), [(Method::GET, live)].into())].into(),
                options(closing.clone(), false),
                auth.clone(),
            );
            let (addr, shutdown) = start(router).await;
            let live = "/tools/api/v1/app/settings";
            let missing = "/tools/api/v1/runtime";
            for host in ["bad host", "host:99999", "user:pass@host"] {
                for path in [live, missing, "/tools"] {
                    for auth_header in [
                        "",
                        "Authorization: Bearer forged\r\n",
                        "Authorization: Bearer fixture\r\n",
                    ] {
                        let headers = format!("Host: {host}\r\n{auth_header}");
                        for method in ["GET", "HEAD"] {
                            let reply = request(addr, method, path, &headers).await;
                            assert_eq!(reply.status, 400, "{method} {path}, Host: {host}");
                            assert!(reply.body.is_empty());
                        }
                    }
                }
                let oversized = format!("Host: {host}\r\nX-Large: {}\r\n", "a".repeat(16_384));
                for method in ["GET", "HEAD"] {
                    let reply = request(addr, method, live, &oversized).await;
                    assert_eq!(reply.status, 431);
                    assert!(reply.body.is_empty());
                }
            }
            assert_eq!(
                request(addr, "PUT", live, "Host: a b\r\n").await.status,
                400
            );
            assert_eq!(auth.0.get(), 0);
            assert_eq!(dispatched.get(), 0);

            let uppercase = "Host: UPPERCASE.example\r\nAuthorization: Bearer fixture\r\n";
            assert_eq!(request(addr, "GET", missing, uppercase).await.status, 404);
            let reply = request(addr, "GET", live, uppercase).await;
            assert_eq!(reply.status, 200);
            assert_eq!(reply.json(), json!({"host": "uppercase.example"}));
            let reply = request(addr, "HEAD", live, uppercase).await;
            assert_eq!(reply.status, 200);
            assert!(reply.body.is_empty());
            assert_eq!(auth.0.get(), 2);
            assert_eq!(dispatched.get(), 2);

            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(b"GET /tools/unknown HTTP/1.0\r\n\r\n")
                .await
                .unwrap();
            let mut result = String::new();
            tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut result))
                .await
                .unwrap()
                .unwrap();
            assert!(result.starts_with("HTTP/1.0 500 "), "{result}");
            assert!(result.contains("INTERNAL_ERROR"), "{result}");

            closing.set(true);
            assert_eq!(
                request(addr, "GET", missing, "Host: a b\r\n").await.status,
                400
            );
            let result = exchange(addr, "GET", missing, HOST).await;
            assert!(result.starts_with("HTTP/1.1 503 "), "{result}");
            assert!(result.contains("SERVER_SHUTTING_DOWN"), "{result}");
            shutdown.cancel();
        })
        .await;
}

async fn inline_route_panic() -> RouteResult {
    panic!("inline route panic")
}

#[tokio::test]
async fn an_inline_route_panic_keeps_the_route_headers_on_its_500() {
    LocalSet::new()
        .run_until(async {
            let mut metadata = RouteMetadata {
                no_auth: true,
                ..Default::default()
            };
            for (name, value) in [("x-robots-tag", "noindex"), ("referrer-policy", "no-referrer")] {
                metadata
                    .response_headers
                    .insert(name, HeaderValue::from_static(value));
            }
            let route = Route::new(metadata, |_, _, _| inline_route_panic());
            let router = HttpRouter::new(
                one_route("/shared-fixture", Method::GET, route),
                options(Rc::new(Cell::new(false)), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            for _ in 0..2 {
                let result = exchange(addr, "GET", "/tools/shared-fixture", HOST).await;
                assert!(result.starts_with("HTTP/1.1 500 "), "{result}");
                assert!(result.contains("x-robots-tag: noindex"), "{result}");
                assert!(result.contains("referrer-policy: no-referrer"), "{result}");
                assert!(
                    result.ends_with(r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#),
                    "{result}"
                );
            }
            shutdown.cancel();
        })
        .await;
}

const MALFORMED_JSON_REPLY: &str = r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const LONE_SURROGATE_REPLY: &str = r#"{"success":false,"error":"Request body is not well-formed Unicode.","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const SHUTTING_DOWN_REPLY: &str = r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#;
const INTERNAL_ERROR_REPLY: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;
const CONTROLLER_CHANGED_REPLY: &str = r#"{"success":false,"error":"Garcon restarted; start a new CLI invocation","errorCode":"CLI_CONTROLLER_CHANGED","retryable":false}"#;
const ABSOLUTE_TARGET_REPLY: &str = r#"{"success":false,"error":"Invalid absolute request target","errorCode":"VALIDATION_FAILED","retryable":false}"#;

struct FixedReply {
    method: &'static str,
    target: &'static str,
    headers: String,
    status: u16,
    body: &'static str,
    varies_by_encoding: bool,
}

impl FixedReply {
    fn new(method: &'static str, target: &'static str, headers: &str) -> Self {
        Self {
            method,
            target,
            headers: headers.to_owned(),
            status: 0,
            body: "",
            varies_by_encoding: false,
        }
    }

    fn answers(self, status: u16, body: &'static str) -> Self {
        Self {
            status,
            body,
            ..self
        }
    }

    fn varying_by_encoding(self) -> Self {
        Self {
            varies_by_encoding: true,
            ..self
        }
    }

    async fn check(&self, addr: SocketAddr) {
        let reply = request(addr, self.method, self.target, &self.headers).await;
        let label = format!("{} {}", self.method, self.target);
        assert_eq!(reply.status, self.status, "{label}");
        assert_eq!(
            std::str::from_utf8(&reply.body).unwrap(),
            self.body,
            "{label}"
        );
        assert!(reply.header("date").is_some(), "{label}");
        let length = self.body.len().to_string();
        let mut expected = vec![("content-type", "application/json;charset=utf-8")];
        if self.varies_by_encoding {
            expected.push(("vary", "Accept-Encoding"));
        }
        expected.extend([("connection", "close"), ("content-length", length.as_str())]);
        let actual: Vec<_> = reply
            .headers
            .iter()
            .filter(|(name, _)| name != "date")
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        assert_eq!(actual, expected, "{label}");
    }
}

fn failing_route(error: fn() -> Box<dyn std::error::Error>) -> Route {
    Route::new(RouteMetadata::default(), move |_, _, _| async move {
        Err(error())
    })
}

#[tokio::test]
async fn fixed_replies_keep_their_wire_bytes_on_the_direct_listener() {
    LocalSet::new()
        .run_until(async {
            let closing = Rc::new(Cell::new(false));
            let routes: compose_routes::RouteMap<Route> = [
                (
                    "/malformed",
                    failing_route(|| Box::new(MalformedJsonError::Syntax)),
                ),
                (
                    "/lone-surrogate",
                    failing_route(|| Box::new(MalformedJsonError::LoneSurrogate)),
                ),
                (
                    "/closing",
                    failing_route(|| Box::new(server_shutting_down_error())),
                ),
                (
                    "/unhandled",
                    failing_route(|| "synthetic route failure".into()),
                ),
                (
                    "/panic",
                    Route::new(RouteMetadata::default(), |_, _, _| inline_route_panic()),
                ),
            ]
            .into_iter()
            .map(|(path, route)| (path.to_owned(), [(Method::POST, route)].into()))
            .collect();
            let router = HttpRouter::new(
                routes,
                options(closing.clone(), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            let stale = format!("{AUTHORIZED}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n");
            let open = [
                FixedReply::new("POST", "/tools/malformed", AUTHORIZED)
                    .answers(400, MALFORMED_JSON_REPLY)
                    .varying_by_encoding(),
                FixedReply::new("POST", "/tools/lone-surrogate", AUTHORIZED)
                    .answers(400, LONE_SURROGATE_REPLY)
                    .varying_by_encoding(),
                FixedReply::new("POST", "/tools/closing", AUTHORIZED)
                    .answers(503, SHUTTING_DOWN_REPLY)
                    .varying_by_encoding(),
                FixedReply::new("POST", "/tools/unhandled", AUTHORIZED)
                    .answers(500, INTERNAL_ERROR_REPLY),
                FixedReply::new("POST", "/tools/panic", AUTHORIZED)
                    .answers(500, INTERNAL_ERROR_REPLY),
                FixedReply::new("POST", "/tools/malformed", &stale)
                    .answers(409, CONTROLLER_CHANGED_REPLY),
                FixedReply::new("POST", "ftp://target.example/tools/malformed", AUTHORIZED)
                    .answers(400, ABSOLUTE_TARGET_REPLY),
            ];
            for reply in &open {
                reply.check(addr).await;
            }
            closing.set(true);
            let closed = [
                FixedReply::new("POST", "/tools/malformed", AUTHORIZED)
                    .answers(503, SHUTTING_DOWN_REPLY),
                FixedReply::new("GET", "/tools/unknown", HOST).answers(503, SHUTTING_DOWN_REPLY),
                FixedReply::new("GET", "/tools", HOST).answers(503, SHUTTING_DOWN_REPLY),
            ];
            for reply in &closed {
                reply.check(addr).await;
            }
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn wraps_the_handler_after_auth_and_preserves_route_headers_on_failure() {
    LocalSet::new()
        .run_until(async {
            let closing = Rc::new(Cell::new(false));
            let mut metadata = RouteMetadata {
                no_auth: true,
                ..Default::default()
            };
            metadata
                .response_headers
                .insert("x-fixture", HeaderValue::from_static("always"));
            let public = Route::new(metadata, |_request, url, context| async move {
                assert_eq!(url.path(), "/fixture");
                assert!(context.principal.is_none());
                if url.query() == Some("fail=1") {
                    return Err("synthetic handler failure".into());
                }
                Ok(Response::new(Some(Bytes::from_static(b"public"))))
            });
            let private = Route::new(
                RouteMetadata {
                    no_store: true,
                    ..Default::default()
                },
                |_, _, _| async { Err("refused request reached the private handler".into()) },
            );
            let routes = compose_routes::RouteMap::from([
                ("/fixture".into(), [(Method::GET, public)].into()),
                ("/private-fixture".into(), [(Method::POST, private)].into()),
            ]);
            let router = HttpRouter::new(
                routes,
                options(closing.clone(), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            for (method, path) in [
                ("POST", "/wrong/private-fixture"),
                ("PUT", "/tools/private-fixture"),
                ("GET", "/tools/unknown"),
            ] {
                let result = exchange(addr, method, path, HOST).await;
                assert!(result.starts_with("HTTP/1.1 404 "), "{result}");
                assert!(result.ends_with("\r\n\r\nNot found"), "{result}");
            }
            let duplicate = format!("{AUTHORIZED}Authorization: Bearer surplus\r\n");
            let result = exchange(addr, "POST", "/tools/private-fixture", &duplicate).await;
            assert!(result.starts_with("HTTP/1.1 401 "), "{result}");
            assert!(result.contains("AUTH_SESSION_INVALID"), "{result}");
            assert!(result.contains("cache-control: no-store"), "{result}");
            let result = exchange(addr, "GET", "/tools?next=%2Fchat", HOST).await;
            assert!(result.starts_with("HTTP/1.1 308 "), "{result}");
            assert!(
                result.contains("location: /tools/?next=%2Fchat"),
                "{result}"
            );
            let mismatched = format!("{HOST}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n");
            let result = exchange(addr, "GET", "/tools/fixture", &mismatched).await;
            assert!(result.starts_with("HTTP/1.1 200 "), "{result}");
            let result = exchange(addr, "GET", "/tools/fixture?fail=1", HOST).await;
            assert!(result.starts_with("HTTP/1.1 500 "), "{result}");
            assert!(result.contains("x-fixture: always"), "{result}");
            assert!(result.contains("INTERNAL_ERROR"), "{result}");
            let result = exchange(addr, "POST", "/tools/private-fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 401 "), "{result}");
            let result = exchange(
                addr,
                "POST",
                "/tools/private-fixture",
                &format!("{AUTHORIZED}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n"),
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 409 "), "{result}");
            assert!(result.contains("CLI_CONTROLLER_CHANGED"), "{result}");
            closing.set(true);
            let result = exchange(addr, "GET", "/tools/fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 503 "), "{result}");
            assert!(result.contains("x-fixture: always"), "{result}");
            assert!(result.contains("SERVER_SHUTTING_DOWN"), "{result}");
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn disabled_auth_uses_the_local_principal_and_still_checks_cli_identity() {
    LocalSet::new()
        .run_until(async {
            let public = Route::new(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                |_, _, context| async move {
                    assert_eq!(context.principal, Some(ServerPrincipal::Local));
                    Ok(Response::new(Some(Bytes::from_static(b"local"))))
                },
            );
            let routes = compose_routes::RouteMap::from([(
                "/fixture".into(),
                [(Method::GET, public)].into(),
            )]);
            let router = HttpRouter::new(
                routes,
                options(Rc::new(Cell::new(false)), true),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            let result = exchange(addr, "GET", "/tools/fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 200 "), "{result}");
            let result = exchange(
                addr,
                "GET",
                "/tools/fixture",
                &format!("{HOST}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n"),
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 409 "), "{result}");
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn fences_cli_requests_before_handler_dispatch_with_auth_disabled() {
    LocalSet::new()
        .run_until(async {
            for disabled in [false, true] {
                let runs = Rc::new(Cell::new(0));
                let config = HttpRouteOptions {
                    server_instance_id: Some("current".into()),
                    ..options(Rc::default(), disabled)
                };
                let router = HttpRouter::new(
                    one_route(
                        "/api/private",
                        Method::POST,
                        ok_route(RouteMetadata::default(), runs.clone()),
                    ),
                    config,
                    Rc::new(FixtureAuth),
                );
                let (addr, shutdown) = start(router).await;
                let fenced = request(
                    addr,
                    "POST",
                    "/tools/api/private",
                    &format!("{AUTHORIZED}{CLI_SERVER_INSTANCE_HEADER}: old\r\n"),
                )
                .await;
                assert_eq!(fenced.status, 409, "auth disabled={disabled}");
                assert_eq!(fenced.json()["errorCode"], "CLI_CONTROLLER_CHANGED");
                assert_eq!(fenced.json()["retryable"], false);
                assert_eq!(runs.get(), 0, "a stale instance reaches no handler");
                let accepted = request(
                    addr,
                    "POST",
                    "/tools/api/private",
                    &format!("{AUTHORIZED}{CLI_SERVER_INSTANCE_HEADER}: current\r\n"),
                )
                .await;
                shutdown.cancel();
                assert_eq!(accepted.status, 200, "auth disabled={disabled}");
                assert_eq!(runs.get(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_routes_once_shutdown_begins() {
    LocalSet::new()
        .run_until(async {
            for (mode, disabled, headers) in [
                ("authenticated", false, AUTHORIZED),
                ("disabled", true, HOST),
                ("public", false, HOST),
            ] {
                let runs = Rc::new(Cell::new(0));
                let auth = Rc::new(CountingAuth(Rc::default()));
                let metadata = RouteMetadata {
                    no_auth: mode == "public",
                    ..Default::default()
                };
                let router = HttpRouter::new(
                    one_route(
                        "/api/private",
                        Method::POST,
                        ok_route(metadata, runs.clone()),
                    ),
                    options(Rc::new(Cell::new(true)), disabled),
                    auth.clone(),
                );
                let (addr, shutdown) = start(router).await;
                let reply = request(addr, "POST", "/tools/api/private", headers).await;
                shutdown.cancel();
                assert_eq!(reply.status, 503, "{mode}");
                assert_eq!(reply.json()["errorCode"], "SERVER_SHUTTING_DOWN", "{mode}");
                assert_eq!(reply.json()["retryable"], true, "{mode}");
                assert_eq!(runs.get(), 0, "{mode}");
                assert_eq!(auth.0.get(), 0, "{mode}");
            }
        })
        .await;
}

#[tokio::test]
async fn preserves_the_no_store_route_policy_on_authentication_rejection_before_handler_admission()
{
    LocalSet::new()
        .run_until(async {
            let runs = Rc::new(Cell::new(0));
            let metadata = RouteMetadata {
                no_store: true,
                ..Default::default()
            };
            let router = HttpRouter::new(
                one_route(
                    "/api/v1/tickets",
                    Method::GET,
                    ok_route(metadata, runs.clone()),
                ),
                options(Rc::default(), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            for authorization in [HOST, "Host: localhost\r\nAuthorization: Bearer invalid\r\n"] {
                let reply = request(addr, "GET", "/tools/api/v1/tickets", authorization).await;
                assert_eq!(reply.status, 401, "{authorization}");
                assert_eq!(
                    reply.header("cache-control"),
                    Some("no-store"),
                    "{authorization}"
                );
            }
            shutdown.cancel();
            assert_eq!(runs.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn adds_marked_response_headers_to_success_unhandled_error_and_shutdown_responses() {
    LocalSet::new()
        .run_until(async {
            for (mode, disabled, headers) in [
                ("authenticated", false, AUTHORIZED),
                ("disabled", true, AUTHORIZED),
                ("public", false, HOST),
            ] {
                let failing = Rc::new(Cell::new(false));
                let closing = Rc::new(Cell::new(false));
                let mut metadata = RouteMetadata {
                    no_auth: mode == "public",
                    ..Default::default()
                };
                metadata
                    .response_headers
                    .insert("x-robots-tag", HeaderValue::from_static("noindex"));
                let route = Route::new(metadata, {
                    let failing = Rc::clone(&failing);
                    move |_, _, _| {
                        let failing = failing.get();
                        async move {
                            if failing {
                                Err("synthetic route failure".into())
                            } else {
                                Ok(json_response(StatusCode::OK, &json!({"ok": true}))?)
                            }
                        }
                    }
                });
                let router = HttpRouter::new(
                    one_route("/shared/:token", Method::GET, route),
                    options(closing.clone(), disabled),
                    Rc::new(FixtureAuth),
                );
                let (addr, shutdown) = start(router).await;
                let mut replies = vec![request(addr, "GET", "/tools/shared/token", headers).await];
                failing.set(true);
                replies.push(request(addr, "GET", "/tools/shared/token", headers).await);
                closing.set(true);
                replies.push(request(addr, "GET", "/tools/shared/token", headers).await);
                shutdown.cancel();

                let statuses: Vec<_> = replies.iter().map(|reply| reply.status).collect();
                assert_eq!(statuses, [200, 500, 503], "{mode}");
                for reply in &replies {
                    assert_eq!(reply.header("x-robots-tag"), Some("noindex"), "{mode}");
                }
            }
        })
        .await;
}

#[tokio::test]
async fn names_the_route_pattern_not_the_url_when_its_handler_holds_the_event_loop() {
    LocalSet::new()
        .run_until(async {
            let tracker = Rc::new(ActivityTracker::default());
            let stalls = Rc::new(RefCell::new(Vec::new()));
            let stop = tracker.monitor_event_loop_stalls(
                {
                    let stalls = Rc::clone(&stalls);
                    move |stall| stalls.borrow_mut().push(stall)
                },
                EventLoopStallOptions {
                    interval: Some(Duration::from_millis(20)),
                    threshold_ms: Some(150.0),
                },
            );
            tokio::time::sleep(Duration::from_millis(60)).await;
            let route = Route::new(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                |_, _, _| async {
                    let until = std::time::Instant::now() + Duration::from_millis(300);
                    while std::time::Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    Ok(Response::new(Some(Bytes::from_static(b"ok"))))
                },
            );
            let router = HttpRouter::new(
                one_route("/shared/:token", Method::GET, route),
                HttpRouteOptions {
                    base_path: String::new(),
                    ..options(Rc::default(), false)
                },
                Rc::new(FixtureAuth),
            )
            .with_activity_tracker(Rc::clone(&tracker));
            let (addr, shutdown) = start(router).await;
            let reply = exchange(addr, "GET", "/shared/synthetic-token", HOST).await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            stop();
            shutdown.cancel();

            assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
            let stalls = stalls.borrow();
            assert_eq!(stalls.len(), 1, "{stalls:?}");
            assert!(
                stalls[0]
                    .activities
                    .contains(&"GET /shared/:token".to_owned()),
                "{stalls:?}"
            );
            assert!(
                !stalls[0].activities.join(" ").contains("synthetic-token"),
                "{stalls:?}"
            );
        })
        .await;
}

#[tokio::test]
async fn requires_auth_for_unmarked_handlers() {
    LocalSet::new()
        .run_until(async {
            let auth = Rc::new(CountingAuth(Rc::default()));
            let router = HttpRouter::new(
                one_route(
                    "/api/private",
                    Method::GET,
                    ok_route(RouteMetadata::default(), Rc::default()),
                ),
                options(Rc::default(), false),
                auth.clone(),
            );
            let (addr, shutdown) = start(router).await;
            let reply = request(addr, "GET", "/tools/api/private", AUTHORIZED).await;
            shutdown.cancel();
            assert_eq!(auth.0.get(), 1);
            assert_eq!(reply.json()["ok"], true);
        })
        .await;
}

#[tokio::test]
async fn bypasses_auth_for_marked_handlers() {
    LocalSet::new()
        .run_until(async {
            let auth = Rc::new(CountingAuth(Rc::default()));
            let metadata = RouteMetadata {
                no_auth: true,
                ..Default::default()
            };
            let route = Route::new(metadata, |_, _, context| async move {
                Ok(json_response(
                    StatusCode::OK,
                    &json!({"ok": true, "anonymous": context.principal.is_none()}),
                )?)
            });
            let router = HttpRouter::new(
                one_route("/api/public", Method::GET, route),
                options(Rc::default(), false),
                auth.clone(),
            );
            let (addr, shutdown) = start(router).await;
            let reply = request(addr, "GET", "/tools/api/public", HOST).await;
            shutdown.cancel();
            assert_eq!(auth.0.get(), 0);
            assert_eq!(reply.json(), json!({"ok": true, "anonymous": true}));
        })
        .await;
}

#[tokio::test]
async fn redirects_the_bare_mount_without_auth_and_honors_subsequent_shutdown() {
    LocalSet::new()
        .run_until(async {
            let closing = Rc::new(Cell::new(false));
            let auth = Rc::new(CountingAuth(Rc::default()));
            let config = HttpRouteOptions {
                base_path: "/tools/garcon".into(),
                ..options(closing.clone(), false)
            };
            let router = HttpRouter::new(compose_routes::RouteMap::new(), config, auth.clone());
            let (addr, shutdown) = start(router).await;
            assert_eq!(
                request(addr, "POST", "/tools/garcon", HOST).await.status,
                404
            );
            let redirect = request(addr, "GET", "/tools/garcon", HOST).await;
            assert_eq!(redirect.status, 308);
            assert_eq!(redirect.header("location"), Some("/tools/garcon/"));
            closing.set(true);
            let rejected = request(addr, "GET", "/tools/garcon", HOST).await;
            shutdown.cancel();
            assert_eq!(rejected.status, 503);
            assert_eq!(rejected.json()["errorCode"], "SERVER_SHUTTING_DOWN");
            assert_eq!(auth.0.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn bypasses_auth_for_all_handlers_when_auth_is_globally_disabled() {
    LocalSet::new()
        .run_until(async {
            let auth = Rc::new(CountingAuth(Rc::default()));
            let local = Rc::new(Cell::new(false));
            let route = Route::new(RouteMetadata::default(), {
                let local = Rc::clone(&local);
                move |_, _, context| {
                    local.set(context.principal == Some(ServerPrincipal::Local));
                    async { Ok(json_response(StatusCode::OK, &json!({"ok": true}))?) }
                }
            });
            let router = HttpRouter::new(
                one_route("/api/private", Method::GET, route),
                options(Rc::default(), true),
                auth.clone(),
            );
            let (addr, shutdown) = start(router).await;
            let reply = request(addr, "GET", "/tools/api/private", HOST).await;
            shutdown.cancel();
            assert_eq!(auth.0.get(), 0);
            assert_eq!(reply.json(), json!({"ok": true}));
            assert!(local.get(), "the handler receives the local principal");
        })
        .await;
}

async fn wrapped_route_reply(config: HttpRouteOptions, accept_encoding: &str) -> Reply {
    let router = HttpRouter::new(
        one_route(
            "/api/public",
            Method::GET,
            ok_route(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                Rc::default(),
            ),
        ),
        config,
        Rc::new(FixtureAuth),
    );
    let (addr, shutdown) = start(router).await;
    let reply = request(
        addr,
        "GET",
        "/tools/api/public",
        &format!("{HOST}Accept-Encoding: {accept_encoding}\r\n"),
    )
    .await;
    shutdown.cancel();
    reply
}

#[tokio::test]
async fn compresses_wrapped_route_responses_with_accept_encoding_gzip() {
    LocalSet::new()
        .run_until(async {
            let reply = wrapped_route_reply(options(Rc::default(), false), "gzip").await;
            assert_eq!(reply.header("content-encoding"), Some("gzip"));
            assert_eq!(reply.header("vary"), Some("Accept-Encoding"));
            let decoded = Encoding::Gzip.decode(&reply.body).unwrap();
            assert_eq!(json(&decoded)["ok"], true);
        })
        .await;
}

#[tokio::test]
async fn compresses_wrapped_route_responses_with_accept_encoding_zstd() {
    LocalSet::new()
        .run_until(async {
            let reply = wrapped_route_reply(options(Rc::default(), false), "zstd").await;
            assert_eq!(reply.header("content-encoding"), Some("zstd"));
            let decoded = Encoding::Zstd.decode(&reply.body).unwrap();
            assert_eq!(json(&decoded)["ok"], true);
        })
        .await;
}

#[tokio::test]
async fn compresses_wrapped_route_responses_with_accept_encoding_deflate() {
    LocalSet::new()
        .run_until(async {
            let reply = wrapped_route_reply(options(Rc::default(), false), "deflate").await;
            assert_eq!(reply.header("content-encoding"), Some("deflate"));
            let decoded = Encoding::Deflate.decode(&reply.body).unwrap();
            assert_eq!(json(&decoded)["ok"], true);
        })
        .await;
}

#[tokio::test]
async fn does_not_compress_wrapped_route_responses_with_accept_encoding_br() {
    LocalSet::new()
        .run_until(async {
            let reply = wrapped_route_reply(options(Rc::default(), false), "br").await;
            assert_eq!(reply.header("content-encoding"), None);
            assert_eq!(reply.header("vary"), Some("Accept-Encoding"));
            assert_eq!(reply.json()["ok"], true);
        })
        .await;
}

#[tokio::test]
async fn does_not_compress_when_http_compression_is_disabled_by_config() {
    LocalSet::new()
        .run_until(async {
            let config = HttpRouteOptions {
                compression_enabled: false,
                ..options(Rc::default(), false)
            };
            let reply = wrapped_route_reply(config, "gzip").await;
            assert_eq!(reply.header("content-encoding"), None);
            assert_eq!(reply.header("vary"), None);
        })
        .await;
}

#[test]
fn cli_instance_compares_the_complete_fetch_header() {
    let single = Request::builder()
        .header(CLI_SERVER_INSTANCE_HEADER, "current")
        .body(())
        .unwrap();
    assert!(cli_instance_mismatch(&single, Some("current")).is_none());
    let mut duplicate = single;
    duplicate.headers_mut().append(
        CLI_SERVER_INSTANCE_HEADER,
        HeaderValue::from_static("other"),
    );
    let reply = cli_instance_mismatch(&duplicate, Some("current")).unwrap();
    assert_eq!(reply.status(), 409);
}

#[test]
fn json_response_preserves_status_content_type_and_json_bytes() {
    let response = garcon_http::json_route::json_response(
        http::StatusCode::BAD_REQUEST,
        &serde_json::json!({"error": "fixture"}),
    )
    .unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(
        response.headers()["content-type"],
        "application/json;charset=utf-8"
    );
    assert_eq!(response.into_body().unwrap(), r#"{"error":"fixture"}"#);
}

async fn edge_routes(web_build_dir: PathBuf, config: &Path) -> compose_routes::RouteMap<Route> {
    use garcon_js::{Clock, SystemClock};
    use garcon_stores::auth::passwords::DefaultPasswords;
    use garcon_stores::auth::service::AuthService;
    use garcon_stores::auth::store::AuthAccountStore;
    use garcon_stores::auth::token::AuthTokens;

    let clock: Rc<dyn Clock> = Rc::new(SystemClock);
    let store = AuthAccountStore::open(config.to_str().unwrap(), clock.clone())
        .await
        .unwrap();
    let service = Rc::new(AuthService::new(
        store,
        AuthTokens::new("30d".into(), clock.clone()),
        Rc::new(DefaultPasswords),
        clock,
    ));
    let auth = routes::auth::AuthRoutes::new(service, false, false).unwrap();
    routes::create_edge_routes(
        routes::r#static::StaticRoutes {
            web_build: garcon_http::WebBuild::directory(web_build_dir),
            base_path: "/tools".into(),
            app_title: Rc::new(app_title::PublicAppTitle::default),
        },
        &auth,
    )
    .unwrap()
}

#[tokio::test]
async fn native_routes_cover_the_original_inventory() {
    use garcon_stores::api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
        service::ApiProviderService, store::ApiProviderStore,
    };
    use garcon_stores::executors::config_store::ExecutorConfigStore;
    use garcon_stores::snippets::setup::initialize_snippet_and_preamble_stores;
    use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
    use garcon_stores::{
        chat_boards::setup::initialize_chat_board_service, chat_canvas::store::CanvasStore,
    };

    let config = tempfile::tempdir().unwrap();
    let edge_routes = LocalSet::new()
        .run_until(edge_routes("/fixture/build".into(), config.path()))
        .await;
    let executors = ExecutorConfigStore::open(config.path()).await.unwrap();
    let directory = config.path().to_str().unwrap();
    let registry = garcon_chats::store::ChatRegistry::open(config.path())
        .await
        .unwrap();
    let metadata = LocalSet::new()
        .run_until(garcon_chats::metadata_store::MetadataIndex::open(
            registry.clone(),
            Rc::new(
                garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(
                    Rc::new(
                        garcon_ledger::store::TranscriptLedgerStore::new_managed(
                            directory,
                            Default::default(),
                        )
                        .unwrap(),
                    ),
                ),
            ),
            Default::default(),
        ))
        .await;
    let settings = garcon_stores::settings::SettingsStore::open(directory, Default::default())
        .await
        .unwrap();
    let boards = initialize_chat_board_service(directory, None)
        .await
        .unwrap();
    let canvases = CanvasStore::new(directory, Rc::new(garcon_js::SystemClock));
    ApiProviderAssignmentStore::initialize_fresh_workspace(config.path())
        .await
        .unwrap();
    let profiles = ApiProviderStore::open(directory, Rc::new(garcon_js::SystemClock))
        .await
        .unwrap();
    let assignments = ApiProviderAssignmentStore::open(directory).await.unwrap();
    let providers = ApiProviderService::new(ApiProviderAccess::new(
        profiles,
        assignments,
        Rc::new(|id| id == "local"),
    ));
    let catalogs = LocalSet::new()
        .run_until(initialize_snippet_and_preamble_stores(
            directory,
            &garcon_js::SystemClock,
            None,
        ))
        .await
        .unwrap();
    let ticket_local = LocalSet::new();
    let tickets = Rc::new(
        ticket_local
            .run_until(initialize_tickets(
                config.path(),
                TicketServiceOptions {
                    chat_exists: Rc::new(|_| false),
                    commands_enabled: Rc::new(|| false),
                    on_invalidated: None,
                    clock: Rc::new(garcon_js::SystemClock),
                },
            ))
            .await,
    );
    let routes = compose_routes::compose_routes([
        &edge_routes,
        &routes::agent_proxies::create_agent_proxy_routes(executors.clone(), Rc::new(|| Ok(()))),
        &routes::api_providers::create_api_provider_routes(
            providers,
            Rc::new(|_| true),
            Rc::new(|| {}),
        ),
        &Rc::new(routes::chat_order::ChatOrderRoutes {
            registry: registry.clone(),
            settings: settings.clone(),
            metadata,
            chat_mutation_lock: Rc::new(garcon_base::KeyedLock::new()),
            pending: tokio_util::task::TaskTracker::new(),
            cancel_lock_waits: Default::default(),
        })
        .routes(),
        &routes::chat_read::create_chat_read_routes(&registry, Rc::new(garcon_js::SystemClock)),
        &routes::chat_boards::create_chat_board_routes(&boards),
        &routes::chat_canvases::create_canvas_routes(&canvases),
        &routes::executors::create_executor_connection_routes(&executors, None, "/tools".into()),
        &routes::folders::create_folder_routes(&settings, Rc::new(garcon_js::SystemClock)),
        &routes::preambles::create_preamble_routes(&catalogs.preambles),
        &routes::saved_searches::create_saved_search_routes(
            &settings,
            Rc::new(garcon_js::SystemClock),
        ),
        &routes::snippets::create_snippet_routes(&catalogs.snippets),
        &routes::tickets::create_ticket_routes(&tickets),
    ])
    .unwrap();
    let actual: std::collections::BTreeSet<_> = routes
        .iter()
        .flat_map(|(path, methods)| methods.keys().map(move |method| format!("{method} {path}")))
        .chain(
            [
                "GET /api/v1/agents",
                "GET /api/v1/agents/auth",
                "GET /api/v1/agents/auth/login",
                "GET /api/v1/agents/cli-updates",
                "GET /api/v1/agents/readiness",
                "GET /api/v1/models",
                "GET /api/v1/usage",
                "POST /api/v1/agents/auth/login",
                "POST /api/v1/agents/auth/login/complete",
                "POST /api/v1/agents/cli-updates",
                "POST /api/v1/api-providers/models",
                "POST /api/v1/api-providers/test",
                "GET /api/v1/app/generation/effective",
                "POST /api/v1/app/generation/test",
                "POST /api/v1/chats/title/generate",
                "POST /api/v1/prompts/refine",
                "DELETE /api/v1/chats/share",
                "GET /api/v1/chats",
                "GET /api/v1/chats/details",
                "GET /api/v1/chats/export",
                "GET /api/v1/chats/handoff-artifact",
                "GET /api/v1/chats/messages",
                "GET /api/v1/chats/preambles",
                "GET /api/v1/chats/queue",
                "GET /api/v1/chats/rows",
                "GET /api/v1/chats/search/status",
                "GET /api/v1/chats/share/status",
                "GET /api/v1/chats/snapshot",
                "GET /api/v1/chats/tags",
                "GET /api/v1/chats/ticket-source",
                "PATCH /api/v1/chats/tags",
                "PATCH /api/v1/chats/tags/delta",
                "POST /api/v1/chats/tag-transition",
                "PUT /api/v1/chats/parent",
                "PUT /api/v1/chats/tags",
                "GET /api/v1/chats/turn-receipt",
                "GET /api/v1/chats/validate-start",
                "POST /api/v1/chats/lookup-native-session",
                "POST /api/v1/chats/permissions/decision",
                "POST /api/v1/chats/stop",
                "POST /api/v1/chats/interrupt-and-send",
                "POST /api/v1/chats/compact",
                "POST /api/v1/chats/clear",
                "DELETE /api/v1/chats",
                "PATCH /api/v1/chats/execution-settings",
                "PATCH /api/v1/chats/model",
                "PATCH /api/v1/chats/project-path",
                "POST /api/v1/chats/start",
                "POST /api/v1/chats/run",
                "POST /api/v1/chats/steer",
                "POST /api/v1/chats/queue/entries",
                "PUT /api/v1/chats/queue/entries",
                "DELETE /api/v1/chats/queue/entries",
                "PUT /api/v1/chats/queue/entries/move",
                "POST /api/v1/chats/queue/entries/steer",
                "POST /api/v1/chats/queue/clear",
                "POST /api/v1/chats/queue/pause",
                "POST /api/v1/chats/queue/resume",
                "GET /api/v1/commands",
                "GET /api/v1/executors",
                "GET /api/v1/files/browse",
                "GET /api/v1/files/content",
                "GET /api/v1/files/identity",
                "GET /api/v1/files/list",
                "GET /api/v1/files/revision",
                "GET /api/v1/files/text",
                "GET /api/v1/files/tree",
                "GET /api/v1/gh/pull-request",
                "GET /api/v1/gh/pull-requests",
                "GET /api/v1/gh/status",
                "GET /api/v1/git/status",
                "POST /api/v1/git/initial-commit",
                "POST /api/v1/git/commit",
                "POST /api/v1/git/generate-commit-message",
                "POST /api/v1/git/generate-name",
                "GET /api/v1/git/branches",
                "GET /api/v1/git/refs",
                "POST /api/v1/git/checkout",
                "POST /api/v1/git/create-branch",
                "POST /api/v1/git/history/commits",
                "POST /api/v1/git/history/commit/snapshot",
                "POST /api/v1/git/comparisons/snapshot",
                "POST /api/v1/git/comparisons/freshness",
                "GET /api/v1/git/remote-status",
                "POST /api/v1/git/fetch",
                "POST /api/v1/git/pull",
                "POST /api/v1/git/push",
                "GET /api/v1/git/remotes",
                "POST /api/v1/git/discard",
                "POST /api/v1/git/delete-untracked",
                "POST /api/v1/git/workbench/snapshot",
                "POST /api/v1/git/working-tree/fingerprint",
                "POST /api/v1/git/quick-summary",
                "POST /api/v1/git/review-documents/files",
                "POST /api/v1/git/stage-selection",
                "POST /api/v1/git/stage-hunk",
                "GET /api/v1/git/worktrees",
                "GET /api/v1/git/targets",
                "POST /api/v1/git/worktrees/create",
                "POST /api/v1/git/worktrees/remove",
                "POST /api/v1/git/revert-commit",
                "POST /api/v1/git/commit-index",
                "POST /api/v1/git/stage-paths",
                "GET /api/v1/git/conflicts",
                "GET /api/v1/git/conflict-details",
                "POST /api/v1/git/conflict/accept",
                "POST /api/v1/git/conflict/resolve",
                "GET /api/v1/git/stashes",
                "POST /api/v1/git/stash/create",
                "POST /api/v1/git/stash/apply",
                "POST /api/v1/git/stash/pop",
                "POST /api/v1/git/stash/drop",
                "GET /api/v1/git/file-history",
                "GET /api/v1/git/blame",
                "GET /api/v1/git/graph",
                "GET /api/v1/projects/resolve",
                "GET /api/v1/shared",
                "GET /shared/:token",
                "GET /shared/llm/:token",
                "GET /api/v1/terminals",
                "POST /api/v1/tickets/project-default",
                "POST /api/v1/terminals",
                "PATCH /api/v1/terminals",
                "DELETE /api/v1/terminals",
                "DELETE /api/v1/browser/tabs",
                "GET /api/v1/browser/policy",
                "GET /api/v1/browser/tabs",
                "POST /api/v1/browser/tabs",
                "POST /api/v1/browser/tabs/automate",
                "POST /api/v1/browser/tabs/control",
                "POST /api/v1/browser/tabs/dialog",
                "POST /api/v1/browser/tabs/navigate",
                "PUT /api/v1/browser/policy",
                "GET /api/v1/scheduled-prompts",
                "GET /api/v1/scheduled-prompts/details",
                "GET /api/v1/scheduled-prompts/summary",
                "POST /api/v1/scheduled-prompts",
                "PUT /api/v1/scheduled-prompts",
                "DELETE /api/v1/scheduled-prompts",
                "PUT /api/v1/scheduled-prompts/enabled",
                "PUT /api/v1/scheduled-prompts/reorder",
                "POST /api/v1/scheduled-prompts/in",
                "POST /api/v1/scheduled-prompts/workflows",
                "POST /api/v1/scheduled-prompts/workflows/preview",
                "POST /api/v1/scheduled-prompts/workflows/update-preview",
                "PUT /api/v1/scheduled-prompts/workflows",
                "POST /api/v1/chats/combined-messages",
                "POST /api/v1/chats/fork",
                "POST /api/v1/chats/fork-run",
                "POST /api/v1/chats/handoff-run",
                "POST /api/v1/chats/agent-handoff",
                "POST /api/v1/chats/catalog",
                "POST /api/v1/chats/read-window",
                "POST /api/v1/chats/rows",
                "POST /api/v1/chats/search",
                "POST /api/v1/chats/search-page",
                "POST /api/v1/chats/search/navigate",
                "POST /api/v1/chats/search/rebuild",
                "POST /api/v1/chats/share",
                "DELETE /api/v1/preambles",
                "POST /api/v1/preambles",
                "PUT /api/v1/preambles",
                "PUT /api/v1/preambles/reorder",
                "PUT /api/v1/chats/preambles",
                "POST /api/v1/preambles/selection-preview",
                "DELETE /api/v1/snippets",
                "POST /api/v1/snippets",
                "POST /api/v1/snippets/expand",
                "PUT /api/v1/snippets",
                "DELETE /api/v1/executors/:executorId",
                "PATCH /api/v1/executors/:executorId",
                "POST /api/v1/executors",
                "POST /api/v1/files/directories",
                "PUT /api/v1/app/session-name",
                "PUT /api/v1/chats/last-selected",
                "PUT /api/v1/files/text",
                "POST /api/v1/pull-request-reviews/runs/abandon",
                "GET /api/v1/pull-request-reviews",
                "POST /api/v1/pull-request-reviews/repositories",
                "PUT /api/v1/pull-request-reviews/repositories",
                "DELETE /api/v1/pull-request-reviews/repositories",
                "POST /api/v1/pull-request-reviews/scan",
                "GET /api/v1/pull-request-reviews/runs",
                "POST /api/v1/pull-request-reviews/runs",
                "GET /api/v1/pull-request-reviews/runs/detail",
                "GET /api/v1/pull-request-reviews/runs/recovery",
                "POST /api/v1/pull-request-reviews/runs/stop",
                "POST /api/v1/pull-request-reviews/runs/post",
                "GET /api/v1/pull-requests",
                "GET /api/v1/pull-requests/detail",
                "GET /api/v1/pull-requests/list",
                "GET /api/v1/pull-requests/triggers",
                "GET /api/v1/pull-requests/triggers/post-status",
                "POST /api/v1/pull-requests/connections",
                "POST /api/v1/pull-requests/connections/handover",
                "POST /api/v1/pull-requests/scan",
                "POST /api/v1/pull-requests/triggers/enable",
                "POST /api/v1/pull-requests/triggers/pause",
                "POST /api/v1/pull-requests/triggers/post-abandon",
                "POST /api/v1/pull-requests/triggers/preview",
                "GET /api/v1/app/settings",
                "PUT /api/v1/app/settings",
                "POST /api/v1/app/telegram/test",
                "POST /api/v1/app/telegram/token/test",
                "PUT /api/v1/app/telegram/token",
                "DELETE /api/v1/app/telegram/token",
                "POST /api/v1/app/telegram/recipient/link",
                "POST /api/v1/app/telegram/recipient/resolve",
                "DELETE /api/v1/app/telegram/recipient",
                "GET /api/v1/chats/script-permissions",
                "PUT /api/v1/chats/script-permissions",
                "POST /api/v1/chats/script-permissions/decision",
                "POST /api/v1/chats/script-permissions/revoke",
                "GET /api/v1/script-permissions/executors/:executorId",
                "PUT /api/v1/script-permissions/executors/:executorId",
                "GET /api/v1/script-permissions/workspace",
                "PUT /api/v1/script-permissions/workspace",
                "PUT /api/v1/script-permissions/workspace/profile",
                "POST /api/v1/workflows/capture",
                "POST /api/v1/workflows/simulate",
                "POST /api/v1/workflows/validate",
                "GET /api/v1/workflows/definitions",
                "GET /api/v1/workflows/definitions/detail",
                "POST /api/v1/workflows/definitions/publish",
                "GET /api/v1/workflows/bundles",
                "POST /api/v1/workflows/preview",
                "POST /api/v1/workflows/runs",
                "GET /api/v1/workflows/runs",
                "GET /api/v1/workflows/runs/detail",
                "GET /api/v1/workflows/runs/sidebar",
                "POST /api/v1/workflows/runs/decide",
                "POST /api/v1/workflows/runs/items",
                "POST /api/v1/workflows/runs/operations",
                "POST /api/v1/workflows/runs/stop",
                "POST /api/v1/workflows/runs/retry",
                "POST /api/v1/workflows/runs/abandon",
                "POST /api/v1/workflows/runs/archive",
                "POST /api/v1/workflows/runs/budget-preview",
                "POST /api/v1/workflows/runs/extend-budget",
            ]
            .map(str::to_owned),
        )
        .collect();
    let expected = include_str!("../fixtures/http-route-inventory.txt")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn native_routes_serve_the_browser_shell_but_not_cli_discovery() {
    LocalSet::new().run_until(async {
        let build = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            build.path().join("index.html"),
            r#"<head><title>Before</title><link href="__GARCON_RUNTIME_BASE_PATH__/site.webmanifest" /></head>"#,
        ).unwrap();
        let router = HttpRouter::new(
            edge_routes(build.path().to_path_buf(), config.path()).await,
            options(Rc::new(Cell::new(false)), false),
            Rc::new(FixtureAuth),
        );
        let (addr, shutdown) = start(router).await;
        let shell = exchange(addr, "GET", "/tools/chat/fixture", HOST).await;
        assert!(shell.starts_with("HTTP/1.1 200 "), "{shell}");
        assert!(shell.contains(r#"href="/tools/site.webmanifest""#), "{shell}");
        assert!(shell.contains("<title>Garcon</title>"), "{shell}");
        let challenge = "A".repeat(43);
        for path in [
            "/tools/api/v1/runtime?challenge=invalid".into(),
            format!("/tools/api/v1/runtime?challenge={challenge}"),
            "/tools/api/v1/cli/context".into(),
        ] {
            for headers in [HOST, AUTHORIZED] {
                let get = exchange(addr, "GET", &path, headers).await;
                assert!(get.starts_with("HTTP/1.1 404 "), "{get}");
                let head = exchange(addr, "HEAD", &path, headers).await;
                assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
                assert!(head.ends_with("\r\n\r\n"), "{head}");
            }
        }
        shutdown.cancel();
    }).await;
}

#[tokio::test]
async fn native_head_preserves_buns_fallback_redirect_and_file_headers() {
    LocalSet::new()
        .run_until(async {
            let build = tempfile::tempdir().unwrap();
            let config = tempfile::tempdir().unwrap();
            std::fs::create_dir(build.path().join("_app")).unwrap();
            std::fs::write(build.path().join("_app/no-extension"), "payload").unwrap();
            let router = HttpRouter::new(
                edge_routes(build.path().to_path_buf(), config.path()).await,
                options(Rc::new(Cell::new(false)), false),
                Rc::new(FixtureAuth),
            );
            let (addr, shutdown) = start(router).await;
            for (path, status, length, omitted) in [
                ("/outside", "404", "9", "content-type:"),
                ("/tools", "308", "0", "content-type:"),
                (
                    "/tools/_app/no-extension",
                    "200",
                    "7",
                    "content-disposition:",
                ),
            ] {
                let response = exchange(addr, "HEAD", path, HOST).await;
                let (head, body) = response.split_once("\r\n\r\n").unwrap();
                assert!(
                    head.starts_with(&format!("HTTP/1.1 {status} ")),
                    "{response}"
                );
                assert!(
                    head.contains(&format!("\r\ncontent-length: {length}")),
                    "{head}"
                );
                assert!(!head.contains(omitted), "{head}");
                assert!(body.is_empty(), "{response}");
            }
            shutdown.cancel();
        })
        .await;
}
