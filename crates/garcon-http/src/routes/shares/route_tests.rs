use std::cell::Cell;

use futures::future::LocalBoxFuture;
use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_chats::{
    metadata_store::ledger_transcript_source::LedgerMetadataSource, store::NewChatRegistryEntry,
    transcript_rendering::TranscriptRenderingWorker,
};
use garcon_contract::{
    chat_types::parse_chat_message, error_codes::ErrorCode, preambles::ChatPreambleSelection,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptView, transcript_view_id},
    errors::LedgerError,
    store::{InitializeViewInput, TranscriptLedgerStore},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::shares::ShareStoreOptions;
use http::Request;
use http_body_util::BodyExt;
use serde_json::json;
use tokio::{fs, sync::Notify, task::LocalSet};

use super::*;
use crate::{
    http_route::{HttpRouteOptions, HttpRouter, invoke_raw_route},
    http_route_types::{
        AuthenticateHttpRequest, HttpRouteContext, RouteBody, RouteFuture, ServerPrincipal,
    },
    listener::{HttpRequest, RequestBody, panic_child},
};

const CHAT: &str = "1795856400000000";
const AT: &str = "2026-11-28T09:00:00.000Z";
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const SENTINEL: &str = "/synthetic-private/share/ledger.sqlite";

#[derive(Default)]
enum AdoptionMode {
    #[default]
    Current,
    Changed,
    Fenced,
}

struct Adoption {
    view: TranscriptView,
    calls: Cell<usize>,
    mode: AdoptionMode,
}

impl TranscriptViewAdoption for Adoption {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        let chat_id = key.chat_id();
        Box::pin(async move {
            assert_eq!(chat_id, CHAT);
            self.calls.set(self.calls.get() + 1);
            match self.mode {
                AdoptionMode::Current => Ok(self.view.clone()),
                AdoptionMode::Changed => Ok(TranscriptView {
                    view_id: transcript_view_id("replaced-view").unwrap(),
                    ..self.view.clone()
                }),
                AdoptionMode::Fenced => Err(LedgerError::Fenced {
                    chat_id: CHAT.into(),
                    cause: SENTINEL.into(),
                }
                .into()),
            }
        })
    }
}

struct Fixture {
    root: tempfile::TempDir,
    deps: Rc<ShareApiRoutes>,
    store: Rc<TranscriptLedgerStore>,
    adoption: Rc<Adoption>,
    clock: Rc<ManualClock>,
    routes: RouteMap<Route>,
    pin: std::cell::RefCell<Option<garcon_ledger::store::LedgerPin>>,
}

impl Fixture {
    async fn start(mode: AdoptionMode) -> Self {
        Self::with_rows(
            mode,
            &[provider_row("user-message", "durable prompt".into())],
        )
        .await
    }

    async fn with_rows(mode: AdoptionMode, rows: &[LedgerRowDraft]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        assert!(
            registry
                .add_chat(NewChatRegistryEntry::new(
                    ChatId::parse_str(CHAT).unwrap(),
                    "codex".into(),
                    "fixture-model".into(),
                    "/synthetic".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![]
                    },
                ))
                .unwrap()
        );
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().join("ledgers").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        let pin = store.pin_chat_for_test(CHAT).await.unwrap();
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("view-1").unwrap()),
                    content_start_ordinal: 1,
                    rows,
                },
            )
            .unwrap();
        let adoption = Rc::new(Adoption {
            view: store.existing_current_view(CHAT).unwrap().unwrap(),
            calls: Cell::new(0),
            mode,
        });
        let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let metadata = MetadataIndex::open(
            registry.clone(),
            Rc::new(LedgerMetadataSource::new(store.clone())),
            Default::default(),
        )
        .await;
        let shares = Rc::new(ShareStore::new(
            root.path(),
            ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
        ));
        shares.init().await.unwrap();
        let clock = Rc::new(ManualClock::new(1_790_000_000_000));
        let deps = Rc::new(ShareApiRoutes {
            shares,
            registry,
            settings,
            metadata,
            transcripts: Rc::new(TranscriptViewReader::new(store.clone(), adoption.clone())),
            base_path: String::new(),
            clock: clock.clone(),
            limiter: shared_chat_limiter(false, clock.clone()),
            writes: TaskTracker::new(),
        });
        let mut routes = create_share_api_routes(&deps);
        routes.extend(create_shared_page_routes(
            &deps,
            SharedPageOptions {
                web_build: crate::WebBuild::directory(root.path().into()),
                public_url: None,
            },
        ));
        Self {
            root,
            deps,
            store,
            adoption,
            clock,
            routes,
            pin: std::cell::RefCell::new(Some(pin)),
        }
    }

    fn build_request(path: &str, method: Method) -> (crate::listener::HttpRequest, Url) {
        let body = if method == Method::POST {
            json!({"chatId": CHAT}).to_string()
        } else {
            String::new()
        };
        Self::build_request_with_body(path, method, body)
    }

    fn build_request_with_body(
        path: &str,
        method: Method,
        body: String,
    ) -> (crate::listener::HttpRequest, Url) {
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let request = Request::builder()
            .uri(url.as_str())
            .method(method)
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "text/html")
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                Default::default(),
            ))
            .unwrap();
        (request, url)
    }

    async fn call(&self, route: &str, path: &str, method: Method) -> http::Response<RouteBody> {
        let (request, url) = Self::build_request(path, method.clone());
        self.invoke(route, method, request, url).await
    }

    async fn call_with_body(
        &self,
        route: &str,
        path: &str,
        method: Method,
        body: String,
    ) -> http::Response<RouteBody> {
        let (request, url) = Self::build_request_with_body(path, method.clone(), body);
        self.invoke(route, method, request, url).await
    }

    async fn invoke(
        &self,
        route: &str,
        method: Method,
        request: crate::listener::HttpRequest,
        url: Url,
    ) -> http::Response<RouteBody> {
        invoke_raw_route(
            &self.routes[route][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap()
    }

    async fn publish(&self) -> String {
        let response = self.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
        let body = json_body(&response);
        assert_eq!(response.status(), StatusCode::OK, "{body}");
        let token = body["shareToken"].as_str().unwrap();
        assert_eq!(
            body,
            json!({"success": true, "shareToken": token, "shareUrl": format!("/shared/{token}")})
        );
        token.into()
    }

    async fn close(&self) {
        self.deps.writes.close();
        self.deps.writes.wait().await;
        self.deps.registry.drain().await;
        self.pin.take();
        self.store.close_for_test().await.unwrap();
    }
}

fn provider_row(kind: &str, text: String) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(&json!({"type": kind, "timestamp": AT, "content": text}))
                .unwrap()
                .unwrap(),
        },
    }
}

struct NoAuth;

impl AuthenticateHttpRequest for NoAuth {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        panic!("auth is disabled for the share route fixture")
    }
}

fn json_body(response: &http::Response<RouteBody>) -> Value {
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON body");
    };
    garcon_js::json::from_slice(body).unwrap()
}

#[tokio::test]
async fn route_failure_preserves_reported_share_errors() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let validation = post_share(&f.deps, &Value::Null, &CancellationToken::new())
                .await
                .unwrap_err();
            let fault = fail_directory_sync(f.root.path());
            let failed = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
            assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
            drop(fault);
            let unavailable = f.deps.shares.get_entry_by_chat_id(CHAT).unwrap_err();
            let missing =
                std::fs::read(f.root.path().join("missing-share-artifact")).unwrap_err();
            for (error, status, expected) in [
                (
                    validation,
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"Request body must not be null","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                ),
                (
                    unavailable,
                    StatusCode::SERVICE_UNAVAILABLE,
                    r#"{"success":false,"error":"Share index durability is unknown. Restart the controller before accessing shares.","errorCode":"SHARE_STORAGE_UNAVAILABLE","retryable":false}"#,
                ),
                (
                    missing.into(),
                    StatusCode::INTERNAL_SERVER_ERROR,
                    r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
                ),
            ] {
                let reply = route_failure(error).into_response().unwrap();
                assert_eq!(reply.status(), status);
                assert!(!reply.headers().contains_key(CACHE_CONTROL));
                assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
            }
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn rejects_a_null_body_as_nonretryable_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let (request, url) = Fixture::build_request(SHARE_PATH, Method::POST);
            let request = request.map(|_| {
                RequestBody::new(http_body_util::Full::new("null".into()), Default::default())
            });
            let response = invoke_raw_route(
                &f.routes[SHARE_PATH][&Method::POST],
                request,
                url,
                HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body = json_body(&response);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["retryable"], false);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn shared_html_uses_the_request_origin_without_a_public_url() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let token = f.publish().await;
            let path = format!("/shared/{token}");
            let absolute = format!("https://target.example:8443{path}");
            let host_based = format!("http://header.example{path}");
            let router = HttpRouter::new(
                f.routes.clone(),
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: true,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: Rc::default(),
                },
                Rc::new(NoAuth),
            );
            for (target, canonical) in [(&path, &host_based), (&absolute, &absolute)] {
                let request = Request::get(target.as_str())
                    .header(http::header::HOST, "header.example")
                    .header(http::header::ACCEPT, "text/html")
                    .body(RequestBody::new(
                        http_body_util::Full::new(Default::default()),
                        Default::default(),
                    ))
                    .unwrap();
                let response = router.handle(request, ([127, 0, 0, 1], 0).into()).await;
                assert_eq!(response.status(), StatusCode::OK);
                let body = response.into_body().collect().await.unwrap().to_bytes();
                let html = std::str::from_utf8(&body).unwrap();
                assert!(html.contains(canonical.as_str()), "{html}");
            }
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn codes_unexpected_s_failures_without_exposing_internal_details() {
    LocalSet::new().run_until(async {
        for method in [Method::POST, Method::DELETE] {
            let f = Fixture::start(AdoptionMode::Current).await;
            if method == Method::DELETE { f.publish().await; }
            let index = f.root.path().join("shared-chats.json");
            if index.exists() { fs::remove_file(&index).await.unwrap(); }
            fs::create_dir(index).await.unwrap();
            let response = f.call(SHARE_PATH, &format!("{SHARE_PATH}?chatId={CHAT}"), method).await;
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(json_body(&response), json!({
                "success": false, "error": "Internal server error", "errorCode": "INTERNAL_ERROR", "retryable": true,
            }));
            f.close().await;
        }
    }).await;
}

#[test]
fn unexpected_share_write_failures_keep_the_reported_log() {
    let stderr = crate::listener::panic_child::stderr_of(
        "routes::shares::route_tests::codes_unexpected_s_failures_without_exposing_internal_details",
    )
    .unwrap();
    let errors: Vec<_> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("[http:error] Unhandled route error: "))
        .collect();
    assert_eq!(errors.len(), 2, "{stderr}");
    for error in errors {
        assert!(
            error.starts_with("Atomic write of shared-chats.json failed before rename: "),
            "{stderr}"
        );
    }
}

#[tokio::test]
async fn rate_limit_replies_keep_retry_after_on_public_share_routes() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            for _ in 0..60 {
                f.deps
                    .limiter
                    .check(&HeaderMap::new(), Some([127, 0, 0, 1].into()))
                    .unwrap();
            }
            for (route, path) in [
                (
                    SHARED_SNAPSHOT_PATH,
                    format!("{SHARED_SNAPSHOT_PATH}?token={TOKEN}"),
                ),
                (page::SHARED_PAGE_PATH, format!("/shared/{TOKEN}")),
                (page::SHARED_TEXT_PATH, format!("/shared/llm/{TOKEN}")),
            ] {
                let reply = f.call(route, &path, Method::GET).await;
                assert_eq!(reply.status(), StatusCode::TOO_MANY_REQUESTS);
                assert_eq!(reply.headers()[CACHE_CONTROL], NO_STORE);
                assert_eq!(reply.headers()[RETRY_AFTER], "60");
                assert_eq!(
                    json_body(&reply),
                    json!({
                        "success": false, "error": "Too many requests. Please try again later.",
                        "errorCode": "RATE_LIMITED", "retryable": true,
                    })
                );
            }
            f.close().await;
        })
        .await;
}

const SHARE_UNKNOWN_CHAT: &str = "1795856400009999";
const JSON: &str = "application/json;charset=utf-8";
const NO_STORE_HEADER: &str = "no-cache, no-store, must-revalidate";

struct ShareRefusal {
    route: &'static str,
    path: String,
    method: Method,
    body: String,
    status: StatusCode,
    headers: &'static [(&'static str, &'static str)],
    reply: &'static str,
}

fn share_refusal_cases() -> Vec<ShareRefusal> {
    let refusal =
        |route, path: String, method, body: String, status, headers, reply| ShareRefusal {
            route,
            path,
            method,
            body,
            status,
            headers,
            reply,
        };
    let plain: &'static [(&'static str, &'static str)] = &[("content-type", JSON)];
    let unstored: &'static [(&'static str, &'static str)] =
        &[("content-type", JSON), ("cache-control", NO_STORE_HEADER)];
    let required = r#"{"success":false,"error":"chatId query parameter is required","errorCode":"VALIDATION_FAILED","retryable":false}"#;
    let missing_share = r#"{"success":false,"error":"Share not found","errorCode":"SHARE_NOT_FOUND","retryable":false}"#;
    let missing_id = |id: Value| {
        refusal(
            SHARE_PATH,
            SHARE_PATH.into(),
            Method::POST,
            json!({"chatId":id}).to_string(),
            StatusCode::BAD_REQUEST,
            plain,
            r#"{"success":false,"error":"chatId is required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        )
    };
    let unknown_id = |id: Value| {
        refusal(
            SHARE_PATH,
            SHARE_PATH.into(),
            Method::POST,
            json!({"chatId":id}).to_string(),
            StatusCode::NOT_FOUND,
            plain,
            r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
        )
    };
    vec![
        missing_id(json!(" ")),
        missing_id(json!(0)),
        missing_id(json!(false)),
        unknown_id(json!(SHARE_UNKNOWN_CHAT)),
        unknown_id(json!(42)),
        unknown_id(json!([SHARE_UNKNOWN_CHAT])),
        refusal(
            SHARE_PATH,
            SHARE_PATH.into(),
            Method::DELETE,
            String::new(),
            StatusCode::BAD_REQUEST,
            plain,
            required,
        ),
        refusal(
            SHARE_STATUS_PATH,
            SHARE_STATUS_PATH.into(),
            Method::GET,
            String::new(),
            StatusCode::BAD_REQUEST,
            plain,
            required,
        ),
        refusal(
            SHARE_PATH,
            format!("{SHARE_PATH}?chatId={CHAT}"),
            Method::DELETE,
            String::new(),
            StatusCode::NOT_FOUND,
            plain,
            missing_share,
        ),
        refusal(
            SHARED_SNAPSHOT_PATH,
            format!("{SHARED_SNAPSHOT_PATH}?token={TOKEN}"),
            Method::GET,
            String::new(),
            StatusCode::NOT_FOUND,
            unstored,
            missing_share,
        ),
        refusal(
            page::SHARED_TEXT_PATH,
            format!("/shared/llm/{TOKEN}"),
            Method::GET,
            String::new(),
            StatusCode::NOT_FOUND,
            unstored,
            missing_share,
        ),
    ]
}

fn rate_limited_paths() -> [(&'static str, String); 3] {
    [
        (
            SHARED_SNAPSHOT_PATH,
            format!("{SHARED_SNAPSHOT_PATH}?token={TOKEN}"),
        ),
        (page::SHARED_PAGE_PATH, format!("/shared/{TOKEN}")),
        (page::SHARED_TEXT_PATH, format!("/shared/llm/{TOKEN}")),
    ]
}

type ShareReply = (StatusCode, Vec<(String, String)>, String);

fn share_reply(response: http::Response<RouteBody>) -> ShareReply {
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected a buffered refusal");
    };
    (
        response.status(),
        headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

async fn share_refusals() -> (Vec<ShareReply>, Vec<ShareReply>) {
    let f = Fixture::start(AdoptionMode::Current).await;
    let mut refusals = Vec::new();
    for case in share_refusal_cases() {
        let response = f
            .call_with_body(case.route, &case.path, case.method, case.body)
            .await;
        refusals.push(share_reply(response));
    }
    while f
        .deps
        .limiter
        .check(&HeaderMap::new(), Some([127, 0, 0, 1].into()))
        .is_ok()
    {}
    let mut limited = Vec::new();
    for (route, path) in rate_limited_paths() {
        limited.push(share_reply(f.call(route, &path, Method::GET).await));
    }
    f.close().await;
    (refusals, limited)
}

#[tokio::test]
async fn share_refusals_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let (refusals, limited) = share_refusals().await;
            let cases = share_refusal_cases();
            assert_eq!(refusals.len(), cases.len());
            for ((status, headers, body), case) in refusals.into_iter().zip(cases) {
                let path = &case.path;
                assert_eq!(status, case.status, "{path}: {body}");
                let expected: Vec<(String, String)> = case
                    .headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect();
                assert_eq!(headers, expected, "{path}");
                assert_eq!(body, case.reply, "{path}");
            }
            assert_eq!(limited.len(), rate_limited_paths().len());
            for (status, headers, body) in limited {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
                assert_eq!(
                    headers,
                    [
                        ("content-type", JSON),
                        ("cache-control", NO_STORE_HEADER),
                        ("retry-after", "60"),
                    ]
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                );
                assert_eq!(
                    body,
                    r#"{"success":false,"error":"Too many requests. Please try again later.","errorCode":"RATE_LIMITED","retryable":true}"#
                );
            }
        })
        .await;
}

#[test]
fn share_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::shares::route_tests::share_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        share_refusals().await;
    });
}

#[tokio::test]
async fn preserves_unavailable_status_for_s_s() {
    LocalSet::new().run_until(async {
        let f = Fixture::start(AdoptionMode::Current).await;
        let token = f.publish().await;
        let fault = fail_directory_sync(f.root.path());
        let failure = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
        assert_eq!(failure.status(), StatusCode::INTERNAL_SERVER_ERROR);
        drop(fault);
        for (route, path, method, public) in [
            (SHARE_PATH, SHARE_PATH.into(), Method::POST, false),
            (SHARE_PATH, format!("{SHARE_PATH}?chatId={CHAT}"), Method::DELETE, false),
            (SHARE_STATUS_PATH, format!("{SHARE_STATUS_PATH}?chatId={CHAT}"), Method::GET, false),
            (SHARED_SNAPSHOT_PATH, format!("{SHARED_SNAPSHOT_PATH}?token={token}&limit=10"), Method::GET, true),
            (page::SHARED_PAGE_PATH, format!("/shared/{token}"), Method::GET, true),
            (page::SHARED_TEXT_PATH, format!("/shared/llm/{token}"), Method::GET, true),
        ] {
            assert_eq!(f.routes[route][&method].metadata.no_auth, public);
            let response = f.call(route, &path, method.clone()).await;
            let body = json_body(&response);
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}: {body}");
            assert_eq!(body, json!({
                "success":false, "error":"Share index durability is unknown. Restart the controller before accessing shares.",
                "errorCode":"SHARE_STORAGE_UNAVAILABLE", "retryable":false,
            }));
            if method == Method::GET { assert_eq!(response.headers()[CACHE_CONTROL], NO_STORE); }
        }
        f.close().await;
    }).await;
}

#[tokio::test]
async fn consults_the_store_for_a_missing_token_as_for_an_unknown_one() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let fault = fail_directory_sync(f.root.path());
            let failure = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
            assert_eq!(failure.status(), StatusCode::INTERNAL_SERVER_ERROR);
            drop(fault);
            for path in [
                SHARED_SNAPSHOT_PATH.into(),
                format!("{SHARED_SNAPSHOT_PATH}?token={TOKEN}"),
            ] {
                let response = f.call(SHARED_SNAPSHOT_PATH, &path, Method::GET).await;
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(
                    json_body(&response)["errorCode"],
                    "SHARE_STORAGE_UNAVAILABLE"
                );
            }
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn reports_snapshot_overload_without_starting_publication() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let release = Rc::new(Notify::new());
            let mut captures = Vec::new();
            for _ in 0..4 {
                let reader = f.deps.transcripts.clone();
                let held = release.clone();
                let (sent, entered) = tokio::sync::oneshot::channel();
                captures.push(tokio::task::spawn_local(async move {
                    reader
                        .with_stored_snapshot(
                            CHAT,
                            |_| async {
                                sent.send(()).unwrap();
                                held.notified().await;
                                Ok(())
                            },
                            None,
                        )
                        .await
                        .unwrap();
                }));
                entered.await.unwrap();
            }
            let response = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let body = json_body(&response);
            assert_eq!(body["errorCode"], "TRANSCRIPT_WORK_BUSY");
            assert_eq!(body["retryable"], true);
            assert!(f.deps.shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert_eq!(f.adoption.calls.get(), 4);
            release.notify_waiters();
            for task in captures {
                task.await.unwrap();
            }
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_l01_03_core_unit_01_creates_the_share_from_one_pinned_durable_snapshot_and_records_its_origin()
 {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let token = f.publish().await;
            let snapshot = f
                .deps
                .shares
                .get_messages(&token, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                snapshot.header.origin,
                Some(SharedChatOrigin {
                    transcript_view_id: "view-1".into(),
                    last_ordinal: 1
                })
            );
            assert_eq!(snapshot.messages.len(), 1);
            let message: Value = garcon_js::json::from_str(&snapshot.messages[0]).unwrap();
            assert_eq!(message["content"], "durable prompt");
            assert_eq!(f.adoption.calls.get(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn automatic_titles_use_the_same_public_agent_labels_as_the_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    LocalSet::new()
        .run_until(async {
            const THREAD: &str = "11111111-1111-4111-8111-111111111111";
            let tool = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: parse_chat_message(&json!({
                        "type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1",
                        "action":"send_input","details":{"target":THREAD}
                    }))
                    .map_err(|error| format!("{error:?}"))?
                    .ok_or("missing tool")?,
                },
            };
            let f = Fixture::with_rows(
                AdoptionMode::Current,
                &[provider_row("user-message", THREAD.into()), tool],
            )
            .await;
            f.deps.metadata.repair().await;
            let token = f.publish().await;
            let snapshot = f
                .deps
                .shares
                .get_messages(&token, None)
                .await?
                .ok_or("missing snapshot")?;
            assert_eq!(snapshot.header.entry.title, "Agent 1");
            let tool: Value = garcon_js::json::from_str(&snapshot.messages[1])?;
            assert_eq!(tool["details"]["target"], "Agent 1");
            let text = fs::read_to_string(
                f.deps
                    .shares
                    .get_text_path(&token)
                    .await?
                    .ok_or("missing share text")?,
            )
            .await?;
            assert!(text.starts_with("Title: Agent 1\n"));
            let (_, _, html) = share_reply(
                f.call(
                    page::SHARED_PAGE_PATH,
                    &format!("/shared/{token}"),
                    Method::GET,
                )
                .await,
            );
            assert!(html.contains("content=\"Agent 1\""));
            for public in [text, html] {
                assert!(!public.contains(THREAD));
            }
            f.close().await;
            Ok(())
        })
        .await
}

#[tokio::test]
async fn maps_a_still_racing_capture_to_its_domain_status_instead_of_500() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Changed).await;
            let response = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(
                json_body(&response)["errorCode"],
                ErrorCode::SOURCE_REVISION_CHANGED.as_str()
            );
            assert!(f.deps.shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_l11_01_share_route_unit_01_returns_a_fixed_error_when_snapshot_capture_is_fenced() {
    LocalSet::new().run_until(async {
        let f = Fixture::start(AdoptionMode::Fenced).await;
        let response = f.call(SHARE_PATH, SHARE_PATH, Method::POST).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = json_body(&response);
        assert_eq!(body, json!({
            "success":false, "error":"The transcript ledger is unavailable", "errorCode":"TRANSCRIPT_UNAVAILABLE", "retryable":false,
        }));
        assert!(!body.to_string().contains(SENTINEL));
        f.close().await;
    }).await;
}

#[tokio::test]
async fn adds_the_public_headers_to_unexpected_failures_and_shutdown_responses() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start(AdoptionMode::Current).await;
            let token = f.publish().await;
            for extension in ["ndjson", "txt"] {
                let artifact = f
                    .root
                    .path()
                    .join("shares")
                    .join(format!("{token}.{extension}"));
                fs::remove_file(&artifact).await.unwrap();
                fs::create_dir(artifact).await.unwrap();
            }
            let stopping = Rc::new(Cell::new(false));
            let router = HttpRouter::new(
                f.routes.clone(),
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: true,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: stopping.clone(),
                },
                Rc::new(NoAuth),
            );
            for (stop, status) in [
                (false, StatusCode::INTERNAL_SERVER_ERROR),
                (true, StatusCode::SERVICE_UNAVAILABLE),
            ] {
                stopping.set(stop);
                for path in [
                    format!("{SHARED_SNAPSHOT_PATH}?token={token}"),
                    format!("/shared/{token}"),
                    format!("/shared/llm/{token}"),
                ] {
                    let (request, _) = Fixture::build_request(&path, Method::GET);
                    let response = router.handle(request, ([127, 0, 0, 1], 0).into()).await;
                    assert_eq!(response.status(), status, "{path}");
                    assert_eq!(
                        response.headers()["x-robots-tag"],
                        "noindex, nofollow, noarchive"
                    );
                    assert_eq!(response.headers()["referrer-policy"], "no-referrer");
                }
            }
            let (request, _) =
                Fixture::build_request(&format!("{SHARE_STATUS_PATH}?chatId={CHAT}"), Method::GET);
            assert!(
                !router
                    .handle(request, ([127, 0, 0, 1], 0).into())
                    .await
                    .headers()
                    .contains_key("x-robots-tag")
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn codes_a_missing_share_on_revocation() {
    LocalSet::new().run_until(async {
        let f = Fixture::start(AdoptionMode::Current).await;
        let response = f.call(SHARE_PATH, &format!("{SHARE_PATH}?chatId={CHAT}"), Method::DELETE).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(&response), json!({
            "success":false, "error":"Share not found", "errorCode":"SHARE_NOT_FOUND", "retryable":false,
        }));
        f.close().await;
    }).await;
}

async fn paging_fixture() -> (Fixture, String) {
    let rows: Vec<_> = (0..250)
        .map(|i| provider_row("assistant-message", format!("message-{i}")))
        .collect();
    let f = Fixture::with_rows(AdoptionMode::Current, &rows).await;
    let token = f.publish().await;
    (f, token)
}

async fn fetch_snapshot(f: &Fixture, token: &str, query: &[(&str, &str)]) -> Value {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("token", token)
        .extend_pairs(query.iter().copied())
        .finish();
    let response = f
        .call(
            SHARED_SNAPSHOT_PATH,
            &format!("{SHARED_SNAPSHOT_PATH}?{query}"),
            Method::GET,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], NO_STORE);
    json_body(&response)
}

fn assert_page(snapshot: &Value, expected: Value, start: u64, end: u64) {
    assert_eq!(snapshot["page"], expected);
    let messages = snapshot["snapshot"]["messages"].as_array().unwrap();
    assert_eq!(messages.len() as u64, end - start);
    for (index, message) in (start..end).zip(messages) {
        assert_eq!(message["content"], format!("message-{index}"));
    }
}

#[tokio::test]
async fn returns_the_newest_bounded_page_with_an_older_page_cursor() {
    LocalSet::new()
        .run_until(async {
            let (f, token) = paging_fixture().await;
            let snapshot = fetch_snapshot(&f, &token, &[("limit", "200")]).await;
            assert_page(
                &snapshot,
                json!({
                    "snapshotVersion": to_iso_string(f.clock.now_ms()).unwrap(),
                    "totalMessages": 250, "start": 50, "end": 250, "nextBefore": 50,
                }),
                50,
                250,
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn returns_an_exact_older_page_without_overlap() {
    LocalSet::new().run_until(async {
        let (f, token) = paging_fixture().await;
        let first = fetch_snapshot(&f, &token, &[("limit", "200")]).await;
        let version = first["page"]["snapshotVersion"].as_str().unwrap();
        let before = first["page"]["nextBefore"].as_u64().unwrap().to_string();
        let older = fetch_snapshot(&f, &token, &[("limit", "200"), ("before", &before), ("version", version)]).await;
        assert_page(&older, json!({
            "snapshotVersion": version, "totalMessages": 250, "start": 0, "end": 50, "nextBefore": null,
        }), 0, 50);
        assert_eq!(first["snapshot"]["messages"][0]["content"], "message-50");
        f.close().await;
    }).await;
}

#[tokio::test]
async fn resets_to_the_newest_page_when_a_cursor_targets_an_older_snapshot_version() {
    LocalSet::new().run_until(async {
        let (f, token) = paging_fixture().await;
        let first = fetch_snapshot(&f, &token, &[("limit", "200")]).await;
        let version = first["page"]["snapshotVersion"].as_str().unwrap();
        assert_eq!(first["page"]["nextBefore"], 50);
        let added: Vec<_> = (250..270).map(|i| provider_row("assistant-message", format!("message-{i}"))).collect();
        f.store.append(CHAT, &f.adoption.view.view_id, &added).unwrap();
        f.clock.advance(3_600_000);
        assert_eq!(f.publish().await, token);
        let stale = fetch_snapshot(&f, &token, &[("limit", "200"), ("before", "50"), ("version", version)]).await;
        assert_page(&stale, json!({
            "snapshotVersion": to_iso_string(f.clock.now_ms()).unwrap(), "totalMessages": 270,
            "start": 70, "end": 270, "nextBefore": 70, "reset": true,
        }), 70, 270);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn preserves_the_complete_snapshot_when_pagination_is_not_requested() {
    LocalSet::new()
        .run_until(async {
            let (f, token) = paging_fixture().await;
            let snapshot = fetch_snapshot(&f, &token, &[]).await;
            assert_page(
                &snapshot,
                json!({
                    "snapshotVersion": to_iso_string(f.clock.now_ms()).unwrap(),
                    "totalMessages": 250, "start": 0, "end": 250, "nextBefore": null,
                }),
                0,
                250,
            );
            f.close().await;
        })
        .await;
}
