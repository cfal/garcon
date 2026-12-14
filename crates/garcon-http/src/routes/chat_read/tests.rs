use std::cell::Cell;

use garcon_base::reference_retention::ReferenceLease;
use garcon_chats::store::ChatRegistryOptions;
use http::{HeaderMap, Request, Response, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, WorkspaceWriteFence},
    listener::{RequestBody, panic_child},
    test_bodies::LateBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/read";
const A: &str = "1000000000000001";
const B: &str = "1000000000000002";
const NOW: &str = "2001-09-09T01:46:40.000Z";
const FUTURE: &str = "2999-02-25T00:00:00.000Z";

#[derive(Default)]
struct ClockReads(Cell<i64>);

impl Clock for ClockReads {
    fn now_ms(&self) -> i64 {
        let count = self.0.get();
        self.0.set(count + 1);
        1_000_000_000_000 + count
    }
}

struct Fixture {
    root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    clock: Rc<ClockReads>,
    update_checks: Rc<Cell<usize>>,
}

impl Fixture {
    async fn new(last_read_at: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let chat = |last_read_at: Option<&str>| {
            json!({
                "agentId":"shell","agentOwnershipEpoch":"synthetic-epoch",
                "agentSettingsById":{},"projectPath":"/synthetic","lastReadAt":last_read_at,
                "carryOverSegments":[],"carryOverMigrationQuarantine":null,"nativeSeedReceipt":null,
                "parentChatId":null,"lineage":null,
            })
        };
        tokio::fs::write(
            root.path().join("chats.json"),
            json!({"version":6,"sessions":{(A):chat(last_read_at),(B):chat(None)}}).to_string(),
        )
        .await
        .unwrap();
        let update_checks = Rc::new(Cell::new(0));
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                retain_provider_references: Some(Rc::new({
                    let update_checks = update_checks.clone();
                    move |_, _| {
                        update_checks.set(update_checks.get() + 1);
                        Ok(ReferenceLease::new(|| {}))
                    }
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        Self {
            root,
            registry,
            clock: Rc::default(),
            update_checks,
        }
    }

    async fn post(&self, entries: Value) -> Value {
        let (status, result) = self.post_body(json!({"entries":entries})).await;
        assert_eq!(status, StatusCode::OK);
        result
    }

    async fn post_body(&self, body: Value) -> (StatusCode, Value) {
        self.invoke(
            RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
                Default::default(),
            ),
            WorkspaceWriteFence::default(),
        )
        .await
    }

    async fn invoke(&self, body: RequestBody, writes: WorkspaceWriteFence) -> (StatusCode, Value) {
        decode(self.reply(self.clock.clone(), body, writes).await)
    }

    async fn reply(
        &self,
        clock: Rc<dyn Clock>,
        body: RequestBody,
        writes: WorkspaceWriteFence,
    ) -> Response<RouteBody> {
        let routes = create_chat_read_routes(&self.registry, clock);
        let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
        let req = Request::post(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        invoke_raw_route(
            &routes[PATH][&Method::POST],
            req,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
                .with_workspace_writes(Some(writes)),
        )
        .await
        .unwrap()
    }

    async fn assert_unchanged(&self) {
        assert_eq!(self.clock.0.get(), 0);
        assert_eq!(self.update_checks.get(), 0);
        for id in [A, B] {
            let entry = self.registry.get_chat(id).unwrap();
            assert!(entry.last_read_at.as_deref().is_none());
            assert_eq!(self.persisted(id).await, None);
        }
    }

    async fn persisted(&self, chat: &str) -> Option<String> {
        self.registry.flush().await.unwrap();
        let disk = tokio::fs::read(self.root.path().join("chats.json"))
            .await
            .unwrap();
        let value: Value = garcon_js::json::from_slice(&disk).unwrap();
        value["sessions"][chat]["lastReadAt"]
            .as_str()
            .map(str::to_owned)
    }
}

fn decode(response: Response<RouteBody>) -> (StatusCode, Value) {
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON");
    };
    (
        response.status(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

#[tokio::test]
async fn rejects_a_null_body_as_nonretryable_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let (status, body) = f.post_body(Value::Null).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["retryable"], false);
            assert_eq!(body["error"], "Request body must not be null");
        })
        .await;
}

#[tokio::test]
async fn processes_multiple_entries() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f
                .post(json!([
                    {"chatId":A,"lastReadAt":"2026-02-25T12:00:00.000Z"},
                    {"chatId":B,"lastReadAt":"2026-02-25T13:00:00.000Z"},
                ]))
                .await;
            assert_eq!(
                result,
                json!({"success":true,"results":[
                    {"chatId":A,"lastReadAt":NOW},{"chatId":B,"lastReadAt":NOW},
                ]})
            );
            assert_eq!(f.persisted(A).await.as_deref(), Some(NOW));
            assert_eq!(f.persisted(B).await.as_deref(), Some(NOW));
        })
        .await;
}

#[tokio::test]
async fn defaults_last_read_at_to_a_shared_timestamp_when_absent() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f.post(json!([{"chatId":B},{"chatId":A}])).await;
            assert_eq!(
                result["results"],
                json!([{"chatId":B,"lastReadAt":NOW},{"chatId":A,"lastReadAt":NOW}])
            );
            assert_eq!(f.clock.0.get(), 1);
            f.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn uses_the_server_timestamp_instead_of_trusting_a_client_timestamp() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f.post(json!([{"chatId":A,"lastReadAt":FUTURE}])).await;
            assert_eq!(result["results"], json!([{"chatId":A,"lastReadAt":NOW}]));
            assert_eq!(f.persisted(A).await.as_deref(), Some(NOW));
        })
        .await;
}

#[tokio::test]
async fn keeps_an_existing_future_timestamp_for_monotonicity() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(Some(FUTURE)).await;
            let result = f
                .post(json!([
                    {"chatId":"1999999999999999"},
                    {"chatId":format!(" {A} "),"lastReadAt":"ignored"},
                    {"chatId":1000000000000001_u64},
                    {},
                    {"chatId":null},
                    {"chatId":" "},
                    {"chatId":0},
                    {"chatId":"synthetic-unknown"},
                ]))
                .await;
            assert_eq!(
                result["results"],
                json!([{"chatId":A,"lastReadAt":FUTURE},{"chatId":A,"lastReadAt":FUTURE}])
            );
            assert_eq!(f.clock.0.get(), 1);
            assert_eq!(f.update_checks.get(), 0);
            assert_eq!(f.persisted(A).await.as_deref(), Some(FUTURE));
        })
        .await;
}

#[tokio::test]
async fn omitted_null_and_empty_entries_are_noops_without_reading_the_clock() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            for body in [
                json!({"chatId":"missing"}),
                json!({"entries":null}),
                json!({"entries":[]}),
            ] {
                assert_eq!(
                    f.post_body(body).await,
                    (StatusCode::OK, json!({"success":true,"results":[]}))
                );
            }
            f.assert_unchanged().await;
        })
        .await;
}

#[tokio::test]
async fn a_null_entry_keeps_the_internal_error_without_writing_the_prefix() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            for entries in [json!([null]), json!([{"chatId":A}, null, {"chatId":B}])] {
                assert_eq!(
                    f.post_body(json!({"entries":entries})).await,
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({
                            "success":false,
                            "errorCode":"INTERNAL_ERROR",
                            "error":"Internal server error",
                            "retryable":true,
                        })
                    )
                );
            }
            f.assert_unchanged().await;
        })
        .await;
}

#[tokio::test]
async fn unsupported_shapes_refuse_the_batch_without_exposing_values_or_writing() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            for (body, path) in [
                (json!(true), None),
                (json!(17), None),
                (json!("synthetic-input"), None),
                (json!([{"chatId":A}]), None),
                (json!({"entries":true}), Some("entries")),
                (json!({"entries":17}), Some("entries")),
                (json!({"entries":"synthetic-input"}), Some("entries")),
                (json!({"entries":{}}), Some("entries")),
                (json!({"entries":[{"chatId":A}, true]}), Some("entries[1]")),
                (json!({"entries":[{"chatId":A}, 17]}), Some("entries[1]")),
                (
                    json!({"entries":[{"chatId":A}, "synthetic-input"]}),
                    Some("entries[1]"),
                ),
                (json!({"entries":[{"chatId":A}, []]}), Some("entries[1]")),
                (
                    json!({"entries":[{"chatId":A}, {"chatId":false}]}),
                    Some("entries[1].chatId"),
                ),
                (
                    json!({"entries":[{"chatId":A}, {"chatId":[A]}]}),
                    Some("entries[1].chatId"),
                ),
                (
                    json!({"entries":[{"chatId":A}, {"chatId":{"synthetic-input":A}}]}),
                    Some("entries[1].chatId"),
                ),
                (
                    json!({"entries":[{"chatId":A}, null, {"chatId":true}]}),
                    Some("entries[2].chatId"),
                ),
            ] {
                let (status, error) = f.post_body(body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(error["errorCode"], "VALIDATION_FAILED");
                assert_eq!(error["retryable"], false);
                let message = error["error"].as_str().unwrap();
                assert!(!message.contains("synthetic-input"));
                assert!(!message.contains(A));
                if let Some(path) = path {
                    assert!(message.contains(path));
                }
            }
            f.assert_unchanged().await;
        })
        .await;
}

#[tokio::test]
async fn shutdown_after_body_read_begins_precedes_shape_validation_but_not_json_syntax() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            for (bytes, expected_status, expected_code, retryable) in [
                (
                    br#"{"entries":false}"#.as_slice(),
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SERVER_SHUTTING_DOWN",
                    true,
                ),
                (
                    br#"{"entries":[null]}"#.as_slice(),
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SERVER_SHUTTING_DOWN",
                    true,
                ),
                (
                    b"{".as_slice(),
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_FAILED",
                    false,
                ),
            ] {
                let writes = WorkspaceWriteFence::default();
                let mut response = std::pin::pin!(f.invoke(
                    RequestBody::new(LateBody::new(bytes.into()), Default::default()),
                    writes.clone(),
                ));
                assert!(futures::poll!(&mut response).is_pending());
                writes.close();
                let (status, body) = response.await;
                assert_eq!(status, expected_status);
                assert_eq!(body["errorCode"], expected_code);
                assert_eq!(body["retryable"], retryable);
                if status == StatusCode::BAD_REQUEST {
                    assert_eq!(body["error"], "Malformed JSON");
                }
            }
            f.assert_unchanged().await;
        })
        .await;
}

struct OutOfRangeClock;

impl Clock for OutOfRangeClock {
    fn now_ms(&self) -> i64 {
        i64::MAX
    }
}

const INTERNAL: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;

async fn failure_reply(
    f: &Fixture,
    clock: Rc<dyn Clock>,
    body: Value,
    writes: WorkspaceWriteFence,
) -> (StatusCode, HeaderMap, String) {
    let body = RequestBody::new(
        http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
        Default::default(),
    );
    let response = f.reply(clock, body, writes).await;
    let RouteBody::Buffered(Some(bytes)) = response.body() else {
        panic!("expected JSON");
    };
    (
        response.status(),
        response.headers().clone(),
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

async fn read_failures(f: &Fixture) -> Vec<(StatusCode, HeaderMap, String)> {
    let closed = WorkspaceWriteFence::default();
    closed.close();
    vec![
        failure_reply(
            f,
            f.clock.clone(),
            Value::Null,
            WorkspaceWriteFence::default(),
        )
        .await,
        failure_reply(
            f,
            f.clock.clone(),
            json!({"entries":[null]}),
            WorkspaceWriteFence::default(),
        )
        .await,
        failure_reply(
            f,
            Rc::new(OutOfRangeClock),
            json!({"entries":[{"chatId":A}]}),
            WorkspaceWriteFence::default(),
        )
        .await,
        failure_reply(
            f,
            f.clock.clone(),
            json!({"entries":[{"chatId":A}]}),
            closed,
        )
        .await,
    ]
}

#[tokio::test]
async fn read_failures_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let expected = [
                (
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"Request body must not be null","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                ),
                (StatusCode::INTERNAL_SERVER_ERROR, INTERNAL),
                (StatusCode::INTERNAL_SERVER_ERROR, INTERNAL),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#,
                ),
            ];
            let replies = read_failures(&f).await;
            assert_eq!(replies.len(), expected.len());
            for ((status, headers, body), (expected_status, expected_body)) in
                replies.into_iter().zip(expected)
            {
                assert_eq!(status, expected_status, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(body, expected_body);
            }
            f.assert_unchanged().await;
        })
        .await;
}

#[test]
fn read_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chat_read::tests::read_failures_report_only_the_unexpected_one",
    ) {
        assert_eq!(
            stderr
                .matches("[http:error] Unhandled route error: Invalid Date")
                .count(),
            1,
            "{stderr}"
        );
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let f = Fixture::new(None).await;
        read_failures(&f).await;
    });
}
