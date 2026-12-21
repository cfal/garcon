use std::{cell::RefCell, error::Error, future::ready, path::Path, pin::pin, task::Poll};

use garcon_base::json_file_store::JsonFileStore;
use garcon_contract::auth::AuthSessionResponse;
use garcon_js::{ManualClock, json::from_slice};
use garcon_stores::auth::{
    passwords::Passwords,
    store::{AuthAccountStore, AuthWriteFailure, AuthWriter},
    token::AuthTokens,
};
use http::{
    Request,
    header::{AUTHORIZATION, CONTENT_TYPE},
};
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};
use url::Url;

use crate::{
    http_request::HttpAuthentication,
    http_route::invoke_raw_route,
    http_route_types::{AuthenticateHttpRequest, RouteBody, RouteResponse},
    listener::{RequestBody, panic_child},
    rate_limit::RateLimited,
};

use super::*;

const PEER: ([u8; 4], u16) = ([127, 0, 0, 1], 12345);

#[derive(Default)]
struct FixturePasswords(std::cell::Cell<usize>);

#[async_trait::async_trait(?Send)]
impl Passwords for FixturePasswords {
    async fn verify(&self, password: &str, hash: &str) -> Result<bool, Box<dyn Error>> {
        self.0.set(self.0.get() + 1);
        Ok(hash.strip_prefix("fixture:") == Some(password))
    }

    async fn hash(&self, password: &str) -> Result<String, Box<dyn Error>> {
        self.0.set(self.0.get() + 1);
        Ok(format!("fixture:{password}"))
    }
}

struct WriteGate {
    persisted: oneshot::Sender<()>,
    settle: oneshot::Receiver<()>,
}

#[derive(Default)]
struct Writer(RefCell<Option<WriteGate>>);

#[async_trait::async_trait(?Send)]
impl AuthWriter for Writer {
    async fn write(&self, path: &Path, data: &Value) -> Result<(), AuthWriteFailure> {
        let gate = self.0.borrow_mut().take();
        AuthWriter::write(&JsonFileStore::default(), path, data).await?;
        if let Some(gate) = gate {
            gate.persisted.send(()).unwrap();
            gate.settle.await.unwrap();
            return Err(AuthWriteFailure { renamed: true });
        }
        Ok(())
    }
}

struct Fixture {
    passwords: Rc<FixturePasswords>,
    root: tempfile::TempDir,
    writer: Rc<Writer>,
    service: Rc<AuthService>,
    auth_routes: Rc<AuthRoutes>,
    routes: RouteMap<Route>,
    auth: HttpAuthentication,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(1_700_000_000_000));
        let writer = Rc::new(Writer::default());
        let store = AuthAccountStore::open_with_writer(
            root.path().join("auth.json").to_str().unwrap().to_owned(),
            clock.clone(),
            writer.clone(),
        )
        .await
        .unwrap();
        let passwords = Rc::new(FixturePasswords::default());
        let service = Rc::new(AuthService::new(
            store,
            AuthTokens::new("30d".into(), clock.clone()),
            passwords.clone(),
            clock,
        ));
        let auth_routes = AuthRoutes::new(service.clone(), false, false).unwrap();
        let routes = create_auth_routes(&auth_routes);
        let auth = HttpAuthentication::new(service.clone());
        Self {
            passwords,
            root,
            writer,
            service,
            auth_routes,
            routes,
            auth,
        }
    }

    async fn register(&self) -> AuthSessionResponse {
        let (_, response) = self
            .call(
                Method::POST,
                "register",
                None,
                None,
                br#"{"username":"owner-before","password":"password-before"}"#,
            )
            .await;
        serde_json::from_value(response).unwrap()
    }

    async fn call(
        &self,
        method: Method,
        suffix: &str,
        principal: Option<ServerPrincipal>,
        token: Option<&str>,
        body: &[u8],
    ) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost/api/v1/auth/{suffix}")).unwrap();
        let reply = invoke_raw_route(
            &self.routes[url.path()][&method],
            request(method, url.as_str(), token, body),
            url,
            HttpRouteContext::new(principal, PEER.into()),
        )
        .await
        .unwrap();
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        if reply.status() == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(reply.headers()[RETRY_AFTER], "5");
        } else {
            assert!(!reply.headers().contains_key(RETRY_AFTER));
        }
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected buffered JSON");
        };
        (reply.status(), from_slice(body).unwrap())
    }
}

fn request(method: Method, url: &str, token: Option<&str>, body: &[u8]) -> HttpRequest {
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    builder
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::copy_from_slice(body)),
            Default::default(),
        ))
        .unwrap()
}

fn reply_json(reply: &RouteResponse) -> (StatusCode, Value) {
    (
        reply.status(),
        from_slice(reply.body().as_ref().unwrap()).unwrap(),
    )
}

async fn assert_pending<F: Future>(mut future: std::pin::Pin<&mut F>) {
    let poll = std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await;
    assert!(poll.is_pending());
}

#[test]
fn route_failure_preserves_auth_error_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let missing = std::fs::read(root.path().join("missing-auth-file")).unwrap_err();
    let invalid = garcon_contract::auth::LoginRequest::decode(&Value::Null).unwrap_err();
    let cases: [(Box<dyn Error>, StatusCode, &str); 4] = [
        (
            invalid.into(),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"Unexpected authentication fields.","errorCode":"AUTH_VALIDATION_FAILED","retryable":false}"#,
        ),
        (
            RateLimited.into(),
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"success":false,"error":"Too many requests. Please try again later.","errorCode":"RATE_LIMITED","retryable":true}"#,
        ),
        (
            invalid_principal().into(),
            StatusCode::UNAUTHORIZED,
            r#"{"success":false,"error":"Sign in again.","errorCode":"AUTH_SESSION_INVALID","retryable":false}"#,
        ),
        (
            missing.into(),
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        ),
    ];
    for (error, status, body) in cases {
        let reply = route_failure(error).into_response().unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(
            reply.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        assert!(!reply.headers().contains_key(CACHE_CONTROL));
        assert!(!reply.headers().contains_key(RETRY_AFTER));
        assert_eq!(reply.body().as_deref(), Some(body.as_bytes()));
    }
}

#[test]
fn auth_errors_report_unexpected_failures_once_without_echoing_request_values() {
    const USER: &str = "synthetic-auth-username";
    const PASSWORD: &str = "synthetic-auth-password";
    const TOKEN: &str = "synthetic-auth-bearer";
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-auth-file");
    let failure = std::fs::read(&missing).unwrap_err();
    if let Some(stderr) = panic_child::stderr_of(
        "routes::auth::tests::auth_errors_report_unexpected_failures_once_without_echoing_request_values",
    ) {
        let expected = format!("[http:error] Unhandled route error: {failure}");
        assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        for value in [USER, PASSWORD, TOKEN] {
            assert!(!stderr.contains(value), "{stderr}");
        }
        return;
    }

    panic_child::run_local(async {
        let fixture = Fixture::new().await;
        let invalid = json!({
            "username": USER,
            "password": PASSWORD,
            "unexpected": true,
        })
        .to_string();
        let reply = fixture
            .call(Method::POST, "login", None, Some(TOKEN), invalid.as_bytes())
            .await;
        assert_eq!(
            reply,
            (
                StatusCode::BAD_REQUEST,
                json!({
                    "success": false,
                    "error": "Unexpected authentication fields.",
                    "errorCode": "AUTH_VALIDATION_FAILED",
                    "retryable": false,
                }),
            )
        );

        let route = auth_route(&fixture.auth_routes, Method::GET, true, move |_, _, _| {
            let missing = missing.clone();
            async move { Err(std::fs::read(missing).unwrap_err().into()) }
        });
        let url = Url::parse("http://localhost/api/v1/auth/status").unwrap();
        let reply = invoke_raw_route(
            &route,
            request(Method::GET, url.as_str(), Some(TOKEN), b""),
            url,
            HttpRouteContext::new(None, PEER.into()),
        )
        .await
        .unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        assert!(!reply.headers().contains_key(RETRY_AFTER));
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected buffered JSON");
        };
        assert_eq!(
            body.as_ref(),
            br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#
        );
    });
}

#[tokio::test]
async fn auth_reads_that_straddle_an_uncertain_write_preserve_the_storage_fence() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let registered = fixture.register().await;
            let protected = request(Method::GET, "/api/private", Some(&registered.token), b"");
            let principal = fixture.auth.authenticate(&protected).await.ok().unwrap();
            let claims = browser_claims(Some(principal.clone())).unwrap();
            let (persisted, persisted_rx) = oneshot::channel();
            let (settle, settle_rx) = oneshot::channel();
            fixture.writer.0.replace(Some(WriteGate {
                persisted,
                settle: settle_rx,
            }));
            let (fenced, fence) = oneshot::channel();
            let change =
                async {
                    let outcome = fixture.service.change_credentials(
            CredentialOperation::Username,
            &claims,
            ready(Ok(json!({"currentPassword":"password-before", "username":"owner-next"}))),
            protected.body().cancellation(),
            ).await;
                    fenced.send(()).unwrap();
                    outcome
                };
            let reads = async {
                persisted_rx.await.unwrap();
                let raw = tokio::fs::read(fixture.root.path().join("auth.json"))
                    .await
                    .unwrap();
                assert_eq!(from_slice::<Value>(&raw).unwrap()["credentialRevision"], 2);
                let mut verify = pin!(
                    fixture
                        .service
                        .tokens
                        .verify_auth_token_claims(&fixture.service.store, Some(&registered.token),)
                );
                let mut authenticated = pin!(fixture.auth.authenticate(&protected));
                let mut status = pin!(fixture.call(Method::GET, "status", None, None, b""));
                let mut user = pin!(fixture.call(Method::GET, "user", Some(principal), None, b""));
                assert_pending(verify.as_mut()).await;
                assert_pending(authenticated.as_mut()).await;
                assert_pending(status.as_mut()).await;
                assert_pending(user.as_mut()).await;
                settle.send(()).unwrap();
                fence.await.unwrap();
                let (verified, authenticated, status, user) =
                    tokio::join!(verify, authenticated, status, user);
                assert_eq!(
                    verified.unwrap_err().code,
                    ErrorCode::AUTH_STORAGE_UNAVAILABLE
                );
                for (status, body) in [reply_json(&authenticated.err().unwrap()), status, user] {
                    assert_eq!(status, 503);
                    assert_eq!(body["errorCode"], "AUTH_STORAGE_UNAVAILABLE");
                    assert_eq!(body["retryable"], false);
                }
            };
            let (changed, ()) = tokio::join!(change, reads);
            let error: Box<dyn std::error::Error> = changed.unwrap_err().into();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::AUTH_STORAGE_UNAVAILABLE
            );
        })
        .await;
}

#[tokio::test]
async fn a_user_probe_cannot_validate_a_captured_snapshot_after_successful_rotation() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let registered = fixture.register().await;
            let protected = request(
                Method::GET,
                "/api/v1/auth/user",
                Some(&registered.token),
                b"",
            );
            let principal = fixture.auth.authenticate(&protected).await.ok().unwrap();
            let renamed = fixture
                .call(
                    Method::PATCH,
                    "username",
                    Some(principal.clone()),
                    None,
                    br#"{"currentPassword":"password-before","username":"owner-next"}"#,
                )
                .await;
            assert_eq!(renamed.0, 200);
            let (status, body) = fixture
                .call(Method::GET, "user", Some(principal), None, b"")
                .await;
            assert_eq!(status, 401);
            assert_eq!(body["errorCode"], "AUTH_SESSION_INVALID");
        })
        .await;
}

#[tokio::test]
async fn logout_takes_the_guard_inline_but_awaits_before_starting_the_write() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let registered = fixture.register().await;
            let (persisted, written) = oneshot::channel();
            let (settle, outcome) = oneshot::channel();
            fixture.writer.0.replace(Some(WriteGate {
                persisted,
                settle: outcome,
            }));
            let logout =
                || fixture.call(Method::POST, "logout", None, Some(&registered.token), b"");
            let mut first = pin!(logout());
            assert_pending(first.as_mut()).await;
            assert!(
                fixture.auth_routes.logout_active.get(),
                "logout must take the guard before a later request can enter"
            );
            assert!(
                fixture.writer.0.borrow().is_some(),
                "logout must suspend at token verification before entering the writer"
            );
            let (status, body) = logout().await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(body["errorCode"], "AUTH_BUSY");
            written.await.unwrap();
            settle.send(()).unwrap();
            let (status, body) = first.await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "AUTH_STORAGE_UNAVAILABLE");
        })
        .await;
}

#[tokio::test]
async fn credential_change_keeps_admission_when_the_body_rejects_inline() {
    let original: Value = from_slice(include_bytes!(
        "../../../tests/fixtures/auth-credential-order.json"
    ))
    .unwrap();
    assert_eq!(original[0][0], 400);
    assert_eq!(original[0][1]["errorCode"], "AUTH_VALIDATION_FAILED");
    assert_eq!(original[1][0], 429);
    assert_eq!(original[1][1]["errorCode"], "AUTH_BUSY");

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let session = fixture.register().await;
            let protected = request(Method::GET, "/api/private", Some(&session.token), b"");
            let principal = fixture.auth.authenticate(&protected).await.ok().unwrap();
            let mut first = pin!(fixture.call(
                Method::PATCH,
                "username",
                Some(principal.clone()),
                None,
                b"",
            ));
            assert_pending(first.as_mut()).await;
            let second = fixture
                .call(
                    Method::PATCH,
                    "password",
                    Some(principal),
                    None,
                    br#"{"currentPassword":"password-before","newPassword":"password-after"}"#,
                )
                .await;
            let first = first.await;
            assert_eq!(
                json!([[first.0.as_u16(), first.1], [second.0.as_u16(), second.1]]),
                original
            );
            assert!(fixture.service.store.is_current(&session.user.id, 1));
        })
        .await;
}

#[tokio::test]
async fn rate_limits_registration_attempts_before_expensive_setup_work() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            for _ in 0..10 {
                assert_eq!(
                    fixture
                        .call(Method::POST, "register", None, None, b"{}")
                        .await
                        .0,
                    400
                );
            }
            let (status, body) = fixture
                .call(Method::POST, "register", None, None, &[b'x'; 4097])
                .await;
            assert_eq!(status, 429);
            assert_eq!(body["errorCode"], "RATE_LIMITED");
            assert!(
                fixture
                    .service
                    .store
                    .snapshot()
                    .await
                    .unwrap()
                    .account
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn returns_one_token_and_one_conflict_for_concurrent_initial_registrations() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let (a, b) = tokio::join!(
            fixture.call(Method::POST, "register", None, None, br#"{"username":"alice","password":"password-a"}"#),
            fixture.call(Method::POST, "register", None, None, br#"{"username":"bob","password":"password-b"}"#),
        );
        let (winner, conflict) = if a.0 == 200 { (a, b) } else { (b, a) };
        assert_eq!(winner.0, 200);
        let token = winner.1["token"].as_str().unwrap();
        assert!(fixture.service.tokens.verify_auth_token_claims(&fixture.service.store, Some(token))
            .await.unwrap().is_some());
        assert_eq!(conflict, (StatusCode::CONFLICT, json!({
            "success":false, "error":"Account already configured", "errorCode":"VALIDATION_FAILED", "retryable":false,
        })));
    }).await;
}

#[tokio::test]
async fn changes_username_and_password_independently_rejects_old_jwts_and_keeps_the_replacement_signed_in()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let initial = fixture.register().await;
            let mut token = initial.token.clone();
            for (operation, body) in [
                (
                    "username",
                    br#"{"currentPassword":"password-before","username":"owner-next"}"#.as_slice(),
                ),
                (
                    "password",
                    br#"{"currentPassword":"password-before","newPassword":"password-after"}"#
                        .as_slice(),
                ),
            ] {
                let authenticated = request(Method::GET, "/api/private", Some(&token), b"");
                let principal = fixture
                    .auth
                    .authenticate(&authenticated)
                    .await
                    .ok()
                    .unwrap();
                let (status, response) = fixture
                    .call(Method::PATCH, operation, Some(principal), None, body)
                    .await;
                assert_eq!(status, 200);
                assert_eq!(
                    response["user"],
                    json!({"id":"owner-before", "username":"owner-next"})
                );
                token = response["token"].as_str().unwrap().to_owned();
            }
            let original = request(Method::GET, "/api/private", Some(&initial.token), b"");
            let replacement = request(Method::GET, "/api/private", Some(&token), b"");
            let rejected = fixture.auth.authenticate(&original).await.err().unwrap();
            assert_eq!(reply_json(&rejected).1["errorCode"], "AUTH_SESSION_INVALID");
            let refreshed = fixture.auth.authenticate(&replacement).await.ok().unwrap();
            let claims = browser_claims(Some(refreshed)).unwrap();
            assert_eq!(claims.identity.credential_revision, 3);
            assert_eq!(claims.identity.owner_key, "owner-before");
            assert_eq!(claims.username, "owner-next");
        })
        .await;
}

#[tokio::test]
async fn rejects_non_browser_principals_wrong_passwords_and_combined_bodies_without_rotating() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let session = fixture.register().await;
        let protected = request(Method::GET, "/api/private", Some(&session.token), b"");
        let browser = fixture.auth.authenticate(&protected).await.ok().unwrap();
        let executor = ServerPrincipal::Executor {
            key: "synthetic-executor".to_owned(),
            executor_id: "11111111-1111-4111-8111-111111111111".to_owned(),
        };
        let body = br#"{"currentPassword":"password-before","username":"next"}"#;
        for (caller, body, expected) in [
            (ServerPrincipal::Local, body.as_slice(), "AUTH_CHANGE_FORBIDDEN"),
            (executor, body.as_slice(), "AUTH_CHANGE_FORBIDDEN"),
            (browser.clone(), br#"{"currentPassword":"wrong","username":"next"}"#.as_slice(), "AUTH_CURRENT_PASSWORD_INVALID"),
            (browser, br#"{"currentPassword":"password-before","username":"next","newPassword":"not-accepted"}"#.as_slice(), "AUTH_VALIDATION_FAILED"),
        ] {
            let (_, reply) = fixture.call(Method::PATCH, "username", Some(caller), None, body).await;
            assert_eq!(reply["errorCode"], expected);
        }
        assert!(fixture.service.store.is_current(&session.user.id, 1));
    }).await;
}

#[tokio::test]
async fn logout_accepts_only_signed_session_proofs_is_idempotent_and_revokes_delayed_replacements()
{
    use garcon_stores::auth::sessions::AuthBrowserSession;

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let first = fixture.register().await;
            let witness = request(Method::GET, "/api/private", Some(&first.token), b"");
            let caller = fixture.auth.authenticate(&witness).await.ok().unwrap();
            let (status, response) = fixture
                .call(
                    Method::PATCH,
                    "username",
                    Some(caller),
                    None,
                    br#"{"currentPassword":"password-before","username":"owner-next"}"#,
                )
                .await;
            assert_eq!(status, 200);
            let replacement = response["token"].as_str().unwrap();
            let (_, independent) = fixture
                .call(
                    Method::POST,
                    "login",
                    None,
                    None,
                    br#"{"username":"owner-next","password":"password-before"}"#,
                )
                .await;
            let independent = independent["token"].as_str().unwrap();
            let store = &fixture.service.store;
            let tokens = &fixture.service.tokens;
            let independent_claims = tokens
                .verify_auth_token_claims(store, Some(independent))
                .await
                .unwrap()
                .unwrap();
            let expired_proof = tokens
                .sign_auth_snapshot(
                    &store.snapshot().await.unwrap(),
                    &AuthBrowserSession {
                        owner_key: independent_claims.identity.owner_key.clone(),
                        session_id: independent_claims.identity.session_id.clone(),
                        expires_at_ms: 1_000,
                    },
                )
                .unwrap();
            let logout = |token| fixture.call(Method::POST, "logout", None, Some(token), b"");
            assert_eq!(logout("not-a-token").await.0, 401);
            assert_eq!(
                logout(&first.token).await,
                (StatusCode::OK, json!({"success": true}))
            );
            assert!(
                tokens
                    .verify_auth_token_claims(store, Some(replacement))
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                tokens
                    .verify_auth_token_claims(store, Some(independent))
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(logout(&first.token).await.0, 200);
            assert_eq!(logout(&expired_proof).await.0, 200);
            assert!(
                tokens
                    .verify_auth_token_claims(store, Some(independent))
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn bounds_chunked_json_before_authentication_work() {
    use std::cell::Cell;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    use crate::{
        http_route::{HttpRouteOptions, HttpRouter},
        listener::Listener,
    };

    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let shutdown = tokio_util::sync::CancellationToken::new();
        let listener = Listener::bind("0.0.0.0", 0, 16 * 1024, Duration::ZERO).await.unwrap();
        let address = ([127, 0, 0, 1], listener.local_addr().unwrap().port());
        let routes = Rc::new(HttpRouter::new(
            fixture.routes,
            HttpRouteOptions {
                base_path: String::new(),
                auth_disabled: false,
                compression_enabled: false,
                server_instance_id: None,
                shutting_down: Rc::new(Cell::new(false)),
            },
            Rc::new(fixture.auth),
        ));
        let serving = tokio::task::spawn_local(listener.serve(
            move |request, peer| {
                let routes = routes.clone();
                async move { routes.handle(request, peer).await }
            },
            shutdown.clone(),
        ));
        let mut socket = TcpStream::connect(std::net::SocketAddr::from(address)).await.unwrap();
        socket.write_all(b"POST /api/v1/auth/login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n1000\r\n").await.unwrap();
        socket.write_all(&[b'x'; 4096]).await.unwrap();
        socket.write_all(b"\r\n1\r\nx\r\n0\r\n\r\n").await.unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
            .await.unwrap().unwrap();
        shutdown.cancel();
        serving.await.unwrap();
        assert!(response.starts_with("HTTP/1.1 413 "), "{response}");
        assert!(response.contains("AUTH_REQUEST_TOO_LARGE"), "{response}");
        assert!(fixture.service.store.snapshot().await.unwrap().account.is_none());
    }).await;
}

#[tokio::test]
async fn recorded_auth_refusals_never_dispatch_password_work() {
    use garcon_contract::auth::{ChangePasswordRequest, ChangeUsernameRequest, LoginRequest};
    LocalSet::new()
        .run_until(async {
            for (function, input) in crate::routes::recorded_refusals::inputs(
                "auth",
                &[
                    ("parseChangePasswordRequest", 58),
                    ("parseChangeUsernameRequest", 40),
                    ("parseLoginRequest", 2),
                    ("parseRegisterRequest", 2),
                ],
            ) {
                let fixture = Fixture::new().await;
                let (method, suffix, refusal) = match function {
                    "parseChangePasswordRequest" => (
                        Method::PATCH,
                        "password",
                        ChangePasswordRequest::decode(&input).unwrap_err(),
                    ),
                    "parseChangeUsernameRequest" => (
                        Method::PATCH,
                        "username",
                        ChangeUsernameRequest::decode(&input).unwrap_err(),
                    ),
                    "parseLoginRequest" => (
                        Method::POST,
                        "login",
                        LoginRequest::decode(&input).unwrap_err(),
                    ),
                    "parseRegisterRequest" => (
                        Method::POST,
                        "register",
                        LoginRequest::decode_registration(&input).unwrap_err(),
                    ),
                    _ => unreachable!(),
                };
                let reply = route_failure(refusal.into()).into_response().unwrap();
                assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
                let decoded: Value = from_slice(reply.body().as_deref().unwrap()).unwrap();
                assert_eq!(decoded["errorCode"], "AUTH_VALIDATION_FAILED");
                let session = if suffix == "register" {
                    None
                } else {
                    Some(fixture.register().await)
                };
                let principal = if method == Method::PATCH {
                    let protected = request(
                        Method::GET,
                        "/api/private",
                        Some(&session.as_ref().unwrap().token),
                        b"",
                    );
                    Some(fixture.auth.authenticate(&protected).await.ok().unwrap())
                } else {
                    None
                };
                let before = fixture.passwords.0.get();
                let bytes = serde_json::to_vec(&input).unwrap();
                let (status, body) = fixture.call(method, suffix, principal, None, &bytes).await;
                if bytes.len() > 4096 {
                    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
                    assert_eq!(body["errorCode"], "AUTH_REQUEST_TOO_LARGE");
                } else {
                    assert_eq!(status, StatusCode::BAD_REQUEST);
                    assert_eq!(body["errorCode"], "AUTH_VALIDATION_FAILED");
                }
                assert_eq!(fixture.passwords.0.get(), before);
                if let Some(session) = session {
                    assert!(fixture.service.store.is_current(&session.user.id, 1));
                } else {
                    assert!(
                        fixture
                            .service
                            .store
                            .snapshot()
                            .await
                            .unwrap()
                            .account
                            .is_none()
                    );
                }
            }
        })
        .await;
}
