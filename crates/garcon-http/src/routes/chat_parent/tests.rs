use std::{cell::Cell, path::Path};

use garcon_base::{
    json_file_store::{JsonFileStore, testing::fail_directory_sync},
    keyed_lock::KeyedLock,
};
use garcon_chats::{
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatRegistry, ChatRegistryOptions, RegistryWriteFailure, RegistryWriter},
};
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/parent";
const CHILD: &str = "1783725900000200";
const PARENT: &str = "1783725900000201";
const OTHER: &str = "1783725900000202";

struct Writer {
    writes: Cell<usize>,
    refuse: bool,
}

#[async_trait::async_trait(?Send)]
impl RegistryWriter for Writer {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.writes.set(self.writes.get() + 1);
        if self.refuse {
            return Err(RegistryWriteFailure {
                renamed: false,
                cause: std::io::Error::other("synthetic private destination").into(),
            });
        }
        RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await
    }
}

async fn fixture(root: &Path, writer: Rc<Writer>) -> Rc<ChatParentMutationService> {
    let chat = |parent: Option<&str>| {
        json!({"agentId":"shell", "projectPath":"/synthetic",
        "agentOwnershipEpoch":"fixture-epoch", "agentSettingsById":{}, "carryOverSegments":[],
        "parentChatId":parent, "lineage":null, "nativeSeedReceipt": null,
        "carryOverMigrationQuarantine": null})
    };
    tokio::fs::write(
        root.join("chats.json"),
        json!({"version":6,"sessions":{
            (CHILD):chat(Some(PARENT)), (PARENT):chat(None),
        }})
        .to_string(),
    )
    .await
    .unwrap();
    let registry = ChatRegistry::open_with_options(
        root,
        ChatRegistryOptions {
            writer,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    Rc::new(ChatParentMutationService::new(
        registry,
        Rc::new(KeyedLock::new()),
    ))
}

async fn put(routes: &RouteMap<Route>, body: Value) -> (u16, Value) {
    put_as(
        routes,
        body,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
}

async fn exchange(
    routes: &RouteMap<Route>,
    body: Value,
    context: HttpRouteContext,
) -> http::Response<RouteBody> {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::put(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            Default::default(),
        ))
        .unwrap();
    invoke_raw_route(&routes[PATH][&Method::PUT], request, url, context)
        .await
        .unwrap()
}

async fn put_as(routes: &RouteMap<Route>, body: Value, context: HttpRouteContext) -> (u16, Value) {
    let reply = exchange(routes, body, context).await;
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (
        reply.status().as_u16(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

async fn saved_parent(root: &Path) -> Value {
    let disk: Value =
        garcon_js::json::from_slice(&tokio::fs::read(root.join("chats.json")).await.unwrap())
            .unwrap();
    disk["sessions"][CHILD]["parentChatId"].clone()
}

#[tokio::test]
async fn passes_only_validated_desired_state_to_the_service() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(Writer {
                writes: Cell::new(0),
                refuse: false,
            });
            let service = fixture(root.path(), writer.clone()).await;
            let routes = create_chat_parent_routes(service.clone());
            for body in [
                json!({"chatId":CHILD}),
                json!({"chatId":CHILD,"parentChatId":"title"}),
                json!({"chatId":CHILD,"parentChatId":1783725900000201_u64}),
                json!({"chatId":1783725900000200_u64,"parentChatId":PARENT}),
                json!({"chatId":format!(" {CHILD} "),"parentChatId":null}),
                Value::Null,
                json!({"chatId":CHILD,"parentChatId":PARENT,"relation":"fork"}),
            ] {
                let (status, error) = put(&routes, body).await;
                assert_eq!(status, 400, "{error}");
                assert_eq!(error, json!({
                    "success":false,"error":"Valid chatId and parentChatId (or null) are required",
                    "errorCode":"VALIDATION_FAILED","retryable":false
                }));
            }
            assert_eq!(writer.writes.get(), 0);
            assert_eq!(saved_parent(root.path()).await, PARENT);
            assert_eq!(
                put(&routes, json!({"chatId":CHILD,"parentChatId":null})).await,
                (
                    200,
                    json!({"success":true,"chatId":CHILD,"parentChatId":null,"changed":true})
                )
            );
            assert_eq!(writer.writes.get(), 1);
            assert!(saved_parent(root.path()).await.is_null());
            service.drain().await;
        })
        .await;
}

#[tokio::test]
async fn delegated_authority_is_rechecked_at_the_parent_write() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(Writer {
                writes: Cell::new(0),
                refuse: false,
            });
            let service = fixture(root.path(), writer.clone()).await;
            let routes = create_chat_parent_routes(service.clone());
            let checked = Rc::new(Cell::new(false));
            let context = HttpRouteContext::delegated(
                "11111111-1111-4111-8111-111111111111".into(),
                ([127, 0, 0, 1], 0).into(),
                move || {
                    if checked.replace(true) {
                        Err(garcon_interface::domain_error::DomainError::new(
                            garcon_contract::error_codes::ErrorCode::CLI_ACCESS_DENIED,
                            "The parent is no longer on the authenticated executor",
                            403,
                            false,
                        ))
                    } else {
                        Ok(())
                    }
                },
            );
            let (status, body) = put_as(
                &routes,
                json!({"chatId":CHILD,"parentChatId":null}),
                context,
            )
            .await;
            assert_eq!(status, 403);
            assert_eq!(body["errorCode"], "CLI_ACCESS_DENIED");
            assert_eq!(writer.writes.get(), 0);
            assert_eq!(saved_parent(root.path()).await, PARENT);
            service.drain().await;
        })
        .await;
}

#[tokio::test]
async fn preserves_s_errors() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(Writer {
                writes: Cell::new(0),
                refuse: false,
            });
            let service = fixture(root.path(), writer.clone()).await;
            let routes = create_chat_parent_routes(service.clone());
            for (child, parent, status, code) in [
                (OTHER, PARENT, 404, "SESSION_NOT_FOUND"),
                (CHILD, OTHER, 404, "PARENT_CHAT_NOT_FOUND"),
                (PARENT, CHILD, 409, "CHAT_PARENT_CYCLE"),
            ] {
                let (actual, body) =
                    put(&routes, json!({"chatId":child,"parentChatId":parent})).await;
                assert_eq!(actual, status, "{body}");
                assert_eq!(body["success"], false);
                assert_eq!(body["errorCode"], code);
            }
            assert_eq!(writer.writes.get(), 0);
            service.drain().await;
            for (fail_before, status, code, retryable) in [
                (true, 503, "CHAT_PARENT_SAVE_FAILED", true),
                (false, 503, "CHAT_PARENT_SAVE_UNKNOWN", false),
            ] {
                let service = fixture(
                    root.path(),
                    Rc::new(Writer {
                        writes: Cell::new(0),
                        refuse: fail_before,
                    }),
                )
                .await;
                let routes = create_chat_parent_routes(service.clone());
                let failure = (!fail_before).then(|| fail_directory_sync(root.path()));
                let (actual, body) =
                    put(&routes, json!({"chatId":CHILD,"parentChatId":null})).await;
                drop(failure);
                assert_eq!(actual, status, "{body}");
                assert_eq!(body["success"], false);
                assert_eq!(body["errorCode"], code);
                assert_eq!(body["retryable"], retryable);
                assert!(
                    !body["error"]
                        .as_str()
                        .unwrap()
                        .contains("private destination")
                );
                assert_eq!(
                    saved_parent(root.path()).await,
                    if fail_before {
                        json!(PARENT)
                    } else {
                        Value::Null
                    }
                );
                service.drain().await;
            }
        })
        .await;
}

const PARENT_REFUSALS: [(StatusCode, &str); 6] = [
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"Valid chatId and parentChatId (or null) are required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
    ),
    (
        StatusCode::NOT_FOUND,
        r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
    ),
    (
        StatusCode::NOT_FOUND,
        r#"{"success":false,"error":"Parent chat not found","errorCode":"PARENT_CHAT_NOT_FOUND","retryable":false}"#,
    ),
    (
        StatusCode::CONFLICT,
        r#"{"success":false,"error":"The parent relationship would contain a cycle","errorCode":"CHAT_PARENT_CYCLE","retryable":false}"#,
    ),
    (
        StatusCode::SERVICE_UNAVAILABLE,
        r#"{"success":false,"error":"Chat parent could not be saved","errorCode":"CHAT_PARENT_SAVE_FAILED","retryable":true}"#,
    ),
    (
        StatusCode::SERVICE_UNAVAILABLE,
        r#"{"success":false,"error":"The parent save may have completed. Inspect the chat before explicitly trying again.","errorCode":"CHAT_PARENT_SAVE_UNKNOWN","retryable":false}"#,
    ),
];

struct ParentRefusal {
    status: StatusCode,
    headers: http::HeaderMap,
    body: String,
}

async fn parent_refusal(
    routes: &RouteMap<Route>,
    child: &str,
    parent: Option<&str>,
) -> ParentRefusal {
    refusal(routes, json!({"chatId":child,"parentChatId":parent})).await
}

async fn refusal(routes: &RouteMap<Route>, body: Value) -> ParentRefusal {
    let reply = exchange(
        routes,
        body,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await;
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    ParentRefusal {
        status: reply.status(),
        headers: reply.headers().clone(),
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

async fn parent_refusals(root: &Path) -> Vec<ParentRefusal> {
    let writer = |refuse| {
        Rc::new(Writer {
            writes: Cell::new(0),
            refuse,
        })
    };
    let service = fixture(root, writer(false)).await;
    let routes = create_chat_parent_routes(service.clone());
    let mut refusals = vec![
        refusal(&routes, json!({"chatId":CHILD})).await,
        parent_refusal(&routes, OTHER, Some(PARENT)).await,
        parent_refusal(&routes, CHILD, Some(OTHER)).await,
        parent_refusal(&routes, PARENT, Some(CHILD)).await,
    ];
    service.drain().await;
    for refuse in [true, false] {
        let service = fixture(root, writer(refuse)).await;
        let routes = create_chat_parent_routes(service.clone());
        let failure = (!refuse).then(|| fail_directory_sync(root));
        refusals.push(parent_refusal(&routes, CHILD, None).await);
        drop(failure);
        service.drain().await;
    }
    refusals
}

#[tokio::test]
async fn parent_refusals_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let refusals = parent_refusals(root.path()).await;
            assert_eq!(refusals.len(), PARENT_REFUSALS.len());
            for (actual, (status, reply)) in refusals.iter().zip(PARENT_REFUSALS) {
                let body = &actual.body;
                assert_eq!(actual.status, status, "{body}");
                assert_eq!(actual.headers.len(), 1, "{:?}", actual.headers);
                assert_eq!(
                    actual.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, reply);
            }
        })
        .await;
}

#[test]
fn parent_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = crate::listener::panic_child::stderr_of(
        "routes::chat_parent::tests::parent_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    crate::listener::panic_child::run_local(async {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            parent_refusals(root.path()).await.len(),
            PARENT_REFUSALS.len()
        );
    });
}
