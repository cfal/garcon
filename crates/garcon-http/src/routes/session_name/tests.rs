use std::time::Duration;

use bytes::Bytes;
use garcon_base::{json_file_store::testing::hold_rename, panic_containment::test_fault};
use garcon_cases::{CaseError, replay, unknown};
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    chat_title_contracts::CHAT_TITLE_MAX_BYTES, preambles::ChatPreambleSelection,
};
use http::Request;
use serde_json::{Value, json};
use tokio::{task::LocalSet, time::timeout};
use url::Url;

use crate::{
    http_route::{invoke_raw_route, unhandled_route_error},
    http_route_types::{HttpRouteContext, RouteBody, WorkspaceWriteFence},
    json_route::{InvalidRequestBody, deserialize_request},
    listener::{RequestBody, panic_child},
    test_bodies::LateBody,
};

use super::*;

const CHAT: &str = "1785337200123456";
const PATH: &str = "/api/v1/app/session-name";
const WAIT: Duration = Duration::from_secs(5);

fn decode(value: &Value) -> Result<UpdateChatTitleRequest, InvalidRequestBody> {
    deserialize_request(value, ErrorCode::VALIDATION_FAILED.as_str())
}

#[test]
fn typed_title_reader_matches_all_recorded_request_arguments() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/session-name-request"
        ),
        |function, args| {
            if function != "parseUpdateChatTitleRequest" {
                return Err(CaseError::unhandled(function));
            }
            match decode(unknown(function, args.first())?.as_ref()) {
                Ok(request) => Ok(json!(request)),
                Err(error) => {
                    assert!(!error.is_unsupported_shape());
                    assert_validation_refusal(error.response());
                    Ok(Value::Null)
                }
            }
        },
    );
    assert_eq!(stats.total, 68);
}

fn assert_validation_refusal(response: crate::http_route_types::RouteResponse) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["retryable"], false);
}

#[test]
fn typed_title_reader_checks_object_fields_and_never_quotes_refused_values() {
    for (body, field) in [
        (Value::Null, None),
        (json!(true), None),
        (json!(17), None),
        (json!("synthetic-value"), None),
        (json!([CHAT, "Title"]), None),
        (json!({"title":"Title"}), Some("chatId")),
        (json!({"chatId":CHAT}), Some("title")),
        (json!({"chatId":null,"title":"Title"}), Some("chatId")),
        (json!({"chatId":17,"title":"Title"}), Some("chatId")),
        (
            json!({"chatId":{"synthetic-value":null},"title":"Title"}),
            Some("chatId"),
        ),
        (json!({"chatId":CHAT,"title":null}), Some("title")),
        (json!({"chatId":CHAT,"title":false}), Some("title")),
        (json!({"chatId":CHAT,"title":["Title"]}), Some("title")),
        (
            json!({"chatId":CHAT,"title":{"synthetic-value":null}}),
            Some("title"),
        ),
        (
            json!({"chatId":CHAT,"title":"Title","synthetic-value":null}),
            None,
        ),
    ] {
        let error = decode(&body).unwrap_err();
        assert!(!error.is_unsupported_shape());
        assert!(!error.message().contains("synthetic-value"));
        if let Some(field) = field {
            assert!(error.message().contains(field));
        }
        assert_validation_refusal(error.response());
    }
}

#[test]
fn trimmed_title_byte_limit_is_enforced_by_the_reader() {
    for title in [
        "a".repeat(CHAT_TITLE_MAX_BYTES),
        "\u{1f600}".repeat(CHAT_TITLE_MAX_BYTES / 4),
    ] {
        let request = decode(&json!({"chatId":" chat-a ","title":format!(" {title} ")})).unwrap();
        assert_eq!(request.chat_id, "chat-a");
        assert_eq!(request.title, title);
        let error = decode(&json!({"chatId":"chat-a","title":format!("{title}x")})).unwrap_err();
        assert!(error.message().contains("title within the 4096-byte limit"));
        assert_validation_refusal(error.response());
    }
}

struct Fixture {
    root: tempfile::TempDir,
    settings: Rc<SettingsStore>,
    routes: RouteMap<Route>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let path = root.path().to_str().unwrap();
        registry
            .add_chat(NewChatRegistryEntry::new(
                CHAT.parse().unwrap(),
                "shell".into(),
                "synthetic".into(),
                path.into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
        registry.flush().await.unwrap();
        let settings = SettingsStore::open(path, Default::default()).await.unwrap();
        let routes = create_session_name_routes(&settings, registry);
        Self {
            root,
            settings,
            routes,
        }
    }

    async fn exchange(
        &self,
        body: RequestBody,
        writes: WorkspaceWriteFence,
    ) -> (StatusCode, http::HeaderMap, Bytes) {
        let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
        let request = Request::put(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        let context = HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
            .with_workspace_writes(Some(writes));
        let (parts, body) =
            match invoke_raw_route(&self.routes[PATH][&Method::PUT], request, url, context).await {
                Ok(reply) => {
                    let (parts, RouteBody::Buffered(body)) = reply.into_parts() else {
                        panic!("expected a buffered response");
                    };
                    (parts, body)
                }
                Err(error) => {
                    assert!(error.is::<crate::http_route_types::LoggedRouteFailure>());
                    unhandled_route_error(
                        &garcon_base::log::create_logger("lib:http-route"),
                        error.as_ref(),
                    )
                    .into_parts()
                }
            };
        (parts.status, parts.headers, body.unwrap())
    }

    async fn put(&self, body: RequestBody, writes: WorkspaceWriteFence) -> (StatusCode, Value) {
        let (status, _, body) = self.exchange(body, writes).await;
        (status, garcon_js::json::from_slice(&body).unwrap())
    }

    fn settings_path(&self) -> std::path::PathBuf {
        self.root.path().join("project-settings.json")
    }
}

#[tokio::test]
async fn validation_precedes_lookup_and_refusals_do_not_create_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            for (body, status, code, error_field) in [
                (
                    json!({"chatId":"not-a-registry-id","title":" "}),
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                    Some("title"),
                ),
                (
                    json!({"chatId":"not-a-registry-id","title":"Valid"}),
                    StatusCode::NOT_FOUND,
                    "SESSION_NOT_FOUND",
                    None,
                ),
                (
                    json!({"chatId":CHAT,"title":"Valid","extra":true}),
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                    None,
                ),
            ] {
                let (actual, reply) = f
                    .put(
                        RequestBody::new(
                            http_body_util::Full::new(Bytes::from(body.to_string())),
                            Default::default(),
                        ),
                        WorkspaceWriteFence::default(),
                    )
                    .await;
                assert_eq!(actual, status);
                assert_eq!(reply["errorCode"], code);
                assert_eq!(reply["retryable"], false);
                if let Some(field) = error_field {
                    assert!(reply["error"].as_str().unwrap().contains(field));
                }
                assert_eq!(f.settings.chat_name(CHAT), None);
                assert!(!f.settings_path().exists());
            }
        })
        .await;
}

#[tokio::test]
async fn workspace_fence_preserves_title_refusal_precedence() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let closed = WorkspaceWriteFence::default();
            closed.close();
            let (status, body) = f
                .put(
                    RequestBody::new(
                        http_body_util::Full::new(Bytes::from_static(b"{")),
                        Default::default(),
                    ),
                    closed,
                )
                .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "SERVER_SHUTTING_DOWN");
            for (raw, status, code, message) in [
                (
                    r#"{"title":null}"#,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SERVER_SHUTTING_DOWN",
                    "The server is shutting down",
                ),
                (
                    "{",
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                    "Malformed JSON",
                ),
                (
                    r#"{"title":"\ud800"}"#,
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                    "Request body is not well-formed Unicode.",
                ),
            ] {
                let writes = WorkspaceWriteFence::default();
                let mut reply = std::pin::pin!(f.put(
                    RequestBody::new(
                        LateBody::new(Bytes::from_static(raw.as_bytes())),
                        Default::default(),
                    ),
                    writes.clone(),
                ));
                assert!(futures::poll!(&mut reply).is_pending());
                writes.close();
                let (actual, body) = reply.await;
                assert_eq!(actual, status);
                assert_eq!(body["errorCode"], code);
                assert_eq!(body["error"], message);
                assert_eq!(body["retryable"], actual == StatusCode::SERVICE_UNAVAILABLE);
                assert!(!f.settings_path().exists());
            }
        })
        .await;
}

#[tokio::test]
async fn only_well_formed_json_enters_the_existing_write_owner() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let _fault = test_fault::arm_once("http.workspace_write");
            let writes = WorkspaceWriteFence::default();
            for (raw, status, code) in [
                ("{", StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
                (
                    r#"{"title":null}"#,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                ),
                (
                    r#"{"title":null}"#,
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                ),
            ] {
                let (actual, reply) = f
                    .put(
                        RequestBody::new(
                            http_body_util::Full::new(Bytes::from_static(raw.as_bytes())),
                            Default::default(),
                        ),
                        writes.clone(),
                    )
                    .await;
                assert_eq!(actual, status);
                assert_eq!(reply["errorCode"], code);
            }
            assert!(!f.settings_path().exists());
        })
        .await;
}

#[tokio::test]
async fn admitted_title_write_outlives_its_requester_and_the_closed_fence() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let writes = WorkspaceWriteFence::default();
            let mut rename = hold_rename(&f.settings_path(), 0);
            let body = RequestBody::new(
                http_body_util::Full::new(Bytes::from(
                    json!({"chatId":CHAT,"title":" Held title "}).to_string(),
                )),
                Default::default(),
            );
            let mut request = Box::pin(f.put(body, writes.clone()));
            tokio::select! {
                reached = timeout(WAIT, &mut rename.entered) => reached.unwrap().unwrap(),
                reply = &mut request => panic!("response before held rename: {reply:?}"),
            }
            drop(request);
            writes.close();
            let mut drained = std::pin::pin!(writes.wait());
            assert!(futures::poll!(&mut drained).is_pending());
            assert!(!f.settings_path().exists());
            rename.release.send(Ok(())).unwrap();
            timeout(WAIT, drained).await.unwrap();
            let disk = tokio::fs::read(f.settings_path()).await.unwrap();
            let settings: Value = garcon_js::json::from_slice(&disk).unwrap();
            assert_eq!(settings["chatNames"][CHAT], "Held title");
            assert_eq!(f.settings.chat_name(CHAT).as_deref(), Some("Held title"));
        })
        .await;
}

const RENAME_FAILURE: &str = "synthetic session name rename failure";

async fn failed_title_write(f: &Fixture) -> (StatusCode, http::HeaderMap, Bytes) {
    let mut rename = hold_rename(&f.settings_path(), 0);
    let body = RequestBody::new(
        http_body_util::Full::new(Bytes::from(
            json!({"chatId":CHAT,"title":"Refused title"}).to_string(),
        )),
        Default::default(),
    );
    let mut request = Box::pin(f.exchange(body, WorkspaceWriteFence::default()));
    tokio::select! {
        reached = timeout(WAIT, &mut rename.entered) => reached.unwrap().unwrap(),
        reply = &mut request => panic!("response before held rename: {reply:?}"),
    }
    rename
        .release
        .send(Err(std::io::Error::other(RENAME_FAILURE)))
        .unwrap();
    timeout(WAIT, request).await.unwrap()
}

#[tokio::test]
async fn failed_title_write_keeps_its_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let (status, headers, body) = failed_title_write(&f).await;
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            assert_eq!(headers.len(), 1, "{headers:?}");
            assert_eq!(
                headers[http::header::CONTENT_TYPE],
                "application/json;charset=utf-8"
            );
            assert_eq!(
                body,
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#
            );
        })
        .await;
}

#[test]
fn failed_title_write_is_reported_once() {
    if let Some(stderr) =
        panic_child::stderr_of("routes::session_name::tests::failed_title_write_is_reported_once")
    {
        let reported = stderr
            .lines()
            .filter(|line| {
                line.contains("[http:error] Unhandled route error: ")
                    && line.contains(RENAME_FAILURE)
            })
            .count();
        assert_eq!(reported, 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let f = Fixture::new().await;
        assert_eq!(
            failed_title_write(&f).await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    });
}

const MISSING_SESSION: &str = r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#;

async fn missing_session_rename(f: &Fixture) -> (StatusCode, http::HeaderMap, Bytes) {
    f.exchange(
        RequestBody::new(
            http_body_util::Full::new(Bytes::from(
                json!({"chatId":"not-a-registry-id","title":"Valid"}).to_string(),
            )),
            Default::default(),
        ),
        WorkspaceWriteFence::default(),
    )
    .await
}

#[tokio::test]
async fn a_missing_session_keeps_its_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let (status, headers, body) = missing_session_rename(&f).await;
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(headers.len(), 1, "{headers:?}");
            assert_eq!(
                headers[http::header::CONTENT_TYPE],
                "application/json;charset=utf-8"
            );
            assert_eq!(body, MISSING_SESSION);
            assert!(!f.settings_path().exists());
        })
        .await;
}

#[test]
fn a_missing_session_is_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::session_name::tests::a_missing_session_is_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let f = Fixture::new().await;
        missing_session_rename(&f).await;
    });
}
