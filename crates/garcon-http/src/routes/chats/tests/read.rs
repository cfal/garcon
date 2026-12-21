use garcon_chats::metadata_store::AgentPreviewMetadata;
use garcon_interface::{resources::ExecutorResult, transcript::AgentTranscriptSourceLocation};
use http::header::CONTENT_TYPE;
use tokio::task::LocalSet;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
    routes::chat_details::{
        ChatDetailsRoutes, DescribeTranscriptSource, TranscriptViewPresence,
        create_chat_details_routes,
    },
};

use super::*;

const ACTIVITY: &str = "2026-02-25T12:00:00.000Z";

struct TranscriptPreview {
    first_message: &'static str,
    created_at: Option<&'static str>,
}

impl MetadataTranscriptSource for TranscriptPreview {
    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
        Ok(None)
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        _: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
        Ok(Some(ExistingTranscriptPreview {
            preview: Some(AgentPreviewMetadata {
                first_message: self.first_message.into(),
                last_message: None,
                created_at: self.created_at.map(str::to_owned),
                last_activity: Some(ACTIVITY.into()),
            }),
        }))
    }
}

fn seed(dir: &std::path::Path, id: &str, fields: Value) {
    let mut chat = json!({
        "agentId":"shell", "agentOwnershipEpoch":"synthetic-epoch",
        "agentSettingsById":{}, "projectPath":"/synthetic",
        "carryOverSegments":[], "nativeSeedReceipt":null,
        "carryOverMigrationQuarantine":null, "parentChatId":null, "lineage":null,
    });
    chat.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    std::fs::write(
        dir.join("chats.json"),
        json!({"version":6,"sessions":{(id):chat}}).to_string(),
    )
    .unwrap();
}

async fn list(fields: Value, preview: bool) -> Value {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            seed(dir.path(), A, fields);
            let registry = ChatRegistry::open(dir.path()).await.unwrap();
            let source: Rc<dyn MetadataTranscriptSource> = if preview {
                Rc::new(TranscriptPreview {
                    first_message: "Hello",
                    created_at: None,
                })
            } else {
                Rc::new(NoTranscript)
            };
            let metadata = MetadataIndex::open(registry.clone(), source, Default::default()).await;
            metadata.repair().await;
            let reply = request(routes_for_registry(registry, Rc::new(Settings), metadata)).await;
            assert_eq!(reply["total"], 1);
            assert_eq!(reply["sessions"].as_array().unwrap().len(), 1);
            for_chat(&reply, A).clone()
        })
        .await
}

#[tokio::test]
async fn returns_last_read_at_and_is_unread_in_session_response() {
    let read = "2026-02-25T10:00:00.000Z";
    let chat = list(json!({"lastReadAt":read}), true).await;
    assert_eq!(
        chat["activity"],
        json!({
            "createdAt":"2001-09-09T01:46:40.000Z", "lastActivityAt":ACTIVITY, "lastReadAt":read,
        })
    );
    assert_eq!(chat["isUnread"], true);
}

#[tokio::test]
async fn returns_is_unread_false_when_fully_read() {
    let chat = list(json!({"lastReadAt":"2026-02-25T13:00:00.000Z"}), true).await;
    assert_eq!(chat["activity"]["lastActivityAt"], ACTIVITY);
    assert_eq!(chat["isUnread"], false);
}

#[tokio::test]
async fn returns_is_unread_false_when_no_activity() {
    let chat = list(json!({}), false).await;
    assert!(chat["activity"]["lastReadAt"].is_null());
    assert!(chat["activity"]["lastActivityAt"].is_null());
    assert_eq!(chat["isUnread"], false);
}

#[tokio::test]
async fn returns_canonical_modes_and_the_active_integration_settings_envelope() {
    let expected = json!({"ownerId":"shell","schemaVersion":2,"values":{"providerMode":"focused"}});
    let chat = list(
        json!({
            "permissionMode":"acceptEdits", "thinkingMode":"medium",
            "agentSettingsById":{
                "claude":{"ownerId":"claude","schemaVersion":1,"values":{}},
                "shell":expected,
            },
        }),
        false,
    )
    .await;
    assert_eq!(chat["permissionMode"], "acceptEdits");
    assert_eq!(chat["thinkingMode"], "medium");
    assert_eq!(chat["agentSettings"], expected);
    assert!(chat.get("agentSettingsById").is_none());
}

#[tokio::test]
async fn defaults_canonical_modes_and_settings_for_partial_persisted_sessions() {
    let chat = list(json!({}), false).await;
    assert_eq!(chat["permissionMode"], "default");
    assert_eq!(chat["thinkingMode"], "none");
    assert_eq!(
        chat["agentSettings"],
        json!({"ownerId":"shell","schemaVersion":1,"values":{}})
    );
}

#[tokio::test]
async fn normalizes_invalid_canonical_mode_values() {
    let chat = list(
        json!({"permissionMode":"bogus","thinkingMode":"very-hard"}),
        false,
    )
    .await;
    assert_eq!(chat["permissionMode"], "default");
    assert_eq!(chat["thinkingMode"], "none");
}

#[tokio::test]
async fn rejects_an_invalid_persisted_id_before_the_list_route_can_be_mounted() {
    use garcon_chats::{registry_entry_codec::RegistryCodecError, store::RegistryError};

    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), "178372590000007231252", json!({}));
    assert!(matches!(
        ChatRegistry::open(dir.path()).await,
        Err(RegistryError::Codec(RegistryCodecError::ChatId(_))),
    ));
}

struct NativeSource;

#[async_trait::async_trait(?Send)]
impl DescribeTranscriptSource for NativeSource {
    async fn describe_transcript_source(
        &self,
        session: &ChatRegistryEntry,
        chat_id: &str,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        assert_eq!(chat_id, A);
        assert_eq!(session.executor_id.as_deref(), Some(REMOTE));
        assert_eq!(session.agent_session_id.as_deref(), Some("native-session"));
        Ok(Some(AgentTranscriptSourceLocation::FilesystemPath {
            value: "/synthetic/transcript.jsonl".into(),
        }))
    }
}

#[derive(Default)]
struct Views {
    present: std::cell::Cell<bool>,
    calls: std::cell::Cell<u32>,
}

#[async_trait::async_trait(?Send)]
impl TranscriptViewPresence for Views {
    async fn has_current_view(&self, chat_id: &str) -> ExecutorResult<bool> {
        assert_eq!(chat_id, A);
        self.calls.set(self.calls.get() + 1);
        Ok(self.present.get())
    }
}

struct NoSource;

#[async_trait::async_trait(?Send)]
impl DescribeTranscriptSource for NoSource {
    async fn describe_transcript_source(
        &self,
        _: &ChatRegistryEntry,
        _: &str,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Ok(None)
    }
}

const SOURCE_FAILURE: &str = "synthetic transcript source failure";

struct FailingSource;

#[async_trait::async_trait(?Send)]
impl DescribeTranscriptSource for FailingSource {
    async fn describe_transcript_source(
        &self,
        _: &ChatRegistryEntry,
        _: &str,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Err(SOURCE_FAILURE.into())
    }
}

async fn details_reply(
    fields: Value,
    query: &str,
    sources: Rc<dyn DescribeTranscriptSource>,
    views: Rc<Views>,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), A, fields);
    let registry = ChatRegistry::open(dir.path()).await.unwrap();
    let metadata =
        MetadataIndex::open(registry.clone(), Rc::new(NoTranscript), Default::default()).await;
    let routes = create_chat_details_routes(&Rc::new(ChatDetailsRoutes {
        registry,
        metadata,
        sources,
        views,
    }));
    let path = "/api/v1/chats/details";
    let url = url::Url::parse(&format!("http://localhost{path}{query}")).unwrap();
    let request = http::Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&Method::GET],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), reply.headers().clone(), body.to_vec())
}

async fn chat_details(fields: Value, views: Rc<Views>) -> Value {
    let (status, _, body) =
        details_reply(fields, &format!("?chatId={A}"), Rc::new(NoSource), views).await;
    assert_eq!(status, StatusCode::OK);
    garcon_js::json::from_slice::<Value>(&body).unwrap()
}

#[tokio::test]
async fn chat_details_failures_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let cases: [(&str, Rc<dyn DescribeTranscriptSource>, StatusCode, &str); 3] = [
                (
                    "",
                    Rc::new(NoSource),
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"chatId query parameter is required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                ),
                (
                    "?chatId=1000000000000009",
                    Rc::new(NoSource),
                    StatusCode::NOT_FOUND,
                    r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
                ),
                (
                    "?chatId=1000000000000001",
                    Rc::new(FailingSource),
                    StatusCode::INTERNAL_SERVER_ERROR,
                    r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
                ),
            ];
            for (query, sources, status, body) in cases {
                let views = Rc::new(Views::default());
                let (actual, headers, bytes) =
                    details_reply(json!({}), query, sources, views.clone()).await;
                assert_eq!(actual, status, "{query}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(String::from_utf8(bytes).unwrap(), body);
                assert_eq!(views.calls.get(), 0);
            }
        })
        .await;
}

#[test]
fn chat_details_reports_an_unexpected_failure_once() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chats::tests::read::chat_details_reports_an_unexpected_failure_once",
    ) {
        let expected = format!("[http:error] Unhandled route error: {SOURCE_FAILURE}");
        assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let (status, _, _) = details_reply(
            json!({}),
            &format!("?chatId={A}"),
            Rc::new(FailingSource),
            Rc::new(Views::default()),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    });
}

#[tokio::test]
async fn reports_carry_over_only_while_references_await_import() {
    LocalSet::new()
        .run_until(async {
            let views = Rc::new(Views::default());
            let plain = chat_details(json!({}), views.clone()).await;
            assert_eq!(plain["carryOver"], Value::Null, "{plain}");
            assert_eq!(views.calls.get(), 0);

            let quarantined = json!({"carryOverMigrationQuarantine":{
                "artifactId":"synthetic-artifact","errorCode":"CARRYOVER_PARSE_FAILED",
            }});
            let refused = chat_details(quarantined.clone(), views.clone()).await;
            assert_eq!(views.calls.get(), 1);
            assert_eq!(refused["carryOver"]["archivedMessageCount"], 0, "{refused}");
            assert_eq!(refused["carryOver"]["segments"], json!([]));
            assert!(
                refused["carryOver"]["revision"]
                    .as_str()
                    .is_some_and(|revision| revision.starts_with("carry-v5:")),
                "{refused}"
            );

            views.present.set(true);
            let imported = chat_details(quarantined, views.clone()).await;
            assert_eq!(imported["carryOver"], Value::Null, "{imported}");
            assert_eq!(views.calls.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn returns_provider_neutral_chat_metadata_as_a_flat_response() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let created_at = "2026-02-20T10:00:00.000Z";
            let captured_at = "2026-02-20T09:00:00.000Z";
            let segment = "11111111-1111-4111-8111-111111111111";
            seed(dir.path(), A, json!({
                "executorId":REMOTE,
                "agentSessionId":"native-session",
                "carryOverSegments":[{
                    "id":segment, "agentId":"claude", "model":"opus", "capturedAt":captured_at,
                    "storedMessageCount":12, "visibleMessageCount":7,
                    "trailingHandoff":{"agentId":"codex","model":"gpt"},
                }],
            }));
            let registry = ChatRegistry::open(dir.path()).await.unwrap();
            let metadata = MetadataIndex::open(
                registry.clone(),
                Rc::new(TranscriptPreview {
                    first_message: "Synthetic first line\nSynthetic second line",
                    created_at: Some(created_at),
                }),
                Default::default(),
            ).await;
            metadata.repair().await;
            let views = Rc::new(Views::default());
            let routes = create_chat_details_routes(&Rc::new(ChatDetailsRoutes {
                registry,
                metadata,
                sources: Rc::new(NativeSource),
                views: views.clone(),
            }));
            let path = "/api/v1/chats/details";
            let details = async || {
                let url = url::Url::parse(&format!("http://localhost{path}?chatId={A}&executorId=local")).unwrap();
                let request = http::Request::get(url.as_str())
                    .body(RequestBody::new(http_body_util::Full::new(Default::default()), Default::default()))
                    .unwrap();
                let reply = invoke_raw_route(&routes[path][&Method::GET], request, url,
                    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())).await.unwrap();
                assert_eq!(reply.status(), StatusCode::OK);
                let RouteBody::Buffered(Some(body)) = reply.body() else { panic!("expected JSON"); };
                garcon_js::json::from_slice::<Value>(body).unwrap()
            };
            let actual = details().await;
            let revision = actual["carryOver"]["revision"].as_str().unwrap();
            assert!(revision.starts_with("carry-v5:"));
            assert_eq!(actual, json!({
                "chatId":A, "firstMessage":"Synthetic first line\nSynthetic second line",
                "createdAt":created_at, "lastActivityAt":ACTIVITY, "agentSessionId":"native-session",
                "transcriptSource":{"kind":"filesystem-path","value":"/synthetic/transcript.jsonl"},
                "carryOver":{
                    "revision":revision, "archivedMessageCount":8,
                    "segments":[{
                        "id":segment, "agentId":"claude", "model":"opus", "capturedAt":captured_at,
                        "storedMessageCount":12, "visibleMessageCount":7, "truncated":true,
                        "trailingHandoff":{"agentId":"codex","model":"gpt"},
                    }],
                },
            }));

            views.present.set(true);
            let imported = details().await;
            assert_eq!(imported["carryOver"], Value::Null, "{imported}");
            assert_eq!(imported["agentSessionId"], "native-session");
        }).await;
}
