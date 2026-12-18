use garcon_chats::{
    chat_list_projector::{ChatListProjectorDeps, ChatListSettings},
    metadata_store::{ExistingTranscriptPreview, MetadataIndex, MetadataTranscriptSource},
    registry_contracts::ChatRegistryEntry,
    store::ChatRegistry,
};
use garcon_contract::chat_snapshot::ChatSnapshotResponse;
use garcon_execution::{
    control_state::{
        StoredAppliedQueueCommand, StoredChatExecutionControlState, StoredQueueCommandOperation,
        StoredQueueSubmissionIdentity,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::{TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE, TRANSCRIPT_UNAVAILABLE_MESSAGE},
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationError},
};
use http::Request;
use serde_json::{Value, json};

use crate::{
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

use super::*;

const PATH: &str = "/api/v1/chats/snapshot";
const CHAT: &str = "1785337200123456";
const AT: &str = "2026-08-04T12:00:00.000Z";
const VIEW: &str = "generation-1";

struct NoMetadata;

impl ChatListSettings for NoMetadata {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn chat_name(&self, _: &ChatId) -> Option<String> {
        None
    }
}

impl MetadataTranscriptSource for NoMetadata {
    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
        Ok(None)
    }
    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        _: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
        Ok(None)
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_785_844_800_000
    }
}

#[derive(Default)]
struct Calls(RefCell<Vec<Call>>);

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Summary,
    Control,
    Messages(u64),
}

#[async_trait(?Send)]
impl ChatExecutionQueries for Calls {
    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        assert_eq!(chat, CHAT);
        self.0.borrow_mut().push(Call::Control);
        let mut control = empty_stored_chat_execution_control("instance-1");
        control.entries.push(StoredQueueEntry {
            owner: None,
            id: "queued-1".into(),
            content: "Queued work".into(),
            kind: QueueEntryKind::Turn,
            images: vec![],
            revision: 1,
            status: StoredQueueEntryStatus::Queued,
            created_at: AT.into(),
            updated_at: AT.into(),
            submission: Some(StoredQueueSubmissionIdentity {
                expected_queue_destination: None,
                handoff: None,
                client_message_id: "private-message".into(),
                transcript_view_id: VIEW.into(),
                excluded_resend_ordinals: None,
                script_profile: Default::default(),
            }),
        });
        control.applied_commands.push(StoredAppliedQueueCommand {
            key: "private-command".into(),
            operation: StoredQueueCommandOperation::Create,
            entry_id: "queued-1".into(),
            applied_at: AT.into(),
        });
        Ok(control)
    }

    fn owns_execution(&self, _: &str) -> bool {
        unreachable!()
    }
    fn is_chat_turn_reserved(&self, _: &str) -> bool {
        unreachable!()
    }
    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        unreachable!()
    }
    fn is_chat_stop_in_flight(&self, _: &str) -> bool {
        unreachable!()
    }
}

struct Pages(Rc<Calls>, PageReply);

#[async_trait(?Send)]
impl TranscriptPageReader for Pages {
    async fn page(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view: Option<&str>,
        signal: &CancellationToken,
        purpose: Option<TranscriptReadPurpose>,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        assert_eq!(chat_id, CHAT);
        self.0.0.borrow_mut().push(Call::Messages(limit));
        self.1
            .page(
                chat_id,
                limit,
                before_ordinal,
                expected_view,
                signal,
                purpose,
            )
            .await
    }
}

struct ScriptPages {
    calls: Rc<Calls>,
    rows: Vec<garcon_ledger::contracts::LedgerRow>,
}

#[async_trait(?Send)]
impl TranscriptPageReader for ScriptPages {
    async fn page(
        &self,
        _: &str,
        _: u64,
        _: Option<u64>,
        _: Option<&str>,
        _: &CancellationToken,
        _: Option<TranscriptReadPurpose>,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        unreachable!("script snapshot reads carry an audience")
    }

    async fn page_for_audience(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view: Option<&str>,
        _: &CancellationToken,
        _: Option<TranscriptReadPurpose>,
        audience: garcon_ledger::presentation::PresentationAudience,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        assert_eq!(chat_id, CHAT);
        assert!(before_ordinal.is_none());
        assert!(expected_view.is_none());
        self.calls.0.borrow_mut().push(Call::Messages(limit));
        let messages = garcon_ledger::presentation::ledger_rows_to_transcript_messages_for(
            CHAT, &self.rows, audience,
        );
        Ok(TranscriptPage {
            transcript_view_id: VIEW.into(),
            last_ordinal: self.rows.len() as u64,
            page_oldest_ordinal: 1,
            page_newest_ordinal: self.rows.len() as u64,
            next_before_ordinal: None,
            has_more: false,
            messages,
        })
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    routes: RouteMap<Route>,
    calls: Rc<Calls>,
    errors: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    async fn new(page: Option<Result<TranscriptPage, Box<dyn Error>>>) -> Self {
        let calls = Rc::new(Calls::default());
        let pages = Rc::new(Pages(calls.clone(), PageReply(RefCell::new(page))));
        Self::build(calls, pages).await
    }

    async fn with_script_rows(rows: Vec<garcon_ledger::contracts::LedgerRow>) -> Self {
        let calls = Rc::new(Calls::default());
        let pages = Rc::new(ScriptPages {
            calls: calls.clone(),
            rows,
        });
        Self::build(calls, pages).await
    }

    async fn build(calls: Rc<Calls>, pages: Rc<dyn TranscriptPageReader>) -> Self {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(root.path().join("chats.json"), json!({"version":6,"sessions":{
            (CHAT):{"agentId":"codex","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
                "projectPath":"/missing/project","carryOverSegments":[],"parentChatId":null,
                "lineage":null,"nativeSeedReceipt":null,"carryOverMigrationQuarantine":null}
        }}).to_string()).await.unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let summary_calls = calls.clone();
        let no_metadata = Rc::new(NoMetadata);
        let metadata =
            MetadataIndex::open(registry.clone(), no_metadata.clone(), Default::default()).await;
        let deps = Rc::new(ChatSnapshotRoutes {
            summaries: Rc::new(ChatListProjector::new(ChatListProjectorDeps {
                registry,
                settings: no_metadata,
                metadata,
                processing_phase: Rc::new(move |chat| {
                    assert_eq!(chat.as_str(), CHAT);
                    summary_calls.0.borrow_mut().push(Call::Summary);
                    Some(ChatProcessingPhase::Running)
                }),
                has_pending_user_action: Rc::new(|_| false),
                can_reload_from_native_history: Rc::new(|_, _| false),
            })),
            execution: calls.clone(),
            pages,
            feeds: Rc::new(ChatTransientFeedStore::new("instance-1".into()).unwrap()),
            clock: Rc::new(FixedClock),
        });
        let errors = Rc::new(RefCell::new(vec![]));
        let logged = errors.clone();
        let routes = snapshot_routes(&deps, move |message| {
            logged.borrow_mut().push(message.into())
        });
        Self {
            _root: root,
            routes,
            calls,
            errors,
        }
    }

    async fn get(&self, query: &str) -> (StatusCode, Value) {
        self.get_with_context(
            query,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
    }

    async fn get_with_context(
        &self,
        query: &str,
        context: HttpRouteContext,
    ) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{PATH}?{query}")).unwrap();
        let request = Request::get(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                CancellationToken::new(),
            ))
            .unwrap();
        let reply = invoke_raw_route(&self.routes[PATH][&Method::GET], request, url, context)
            .await
            .unwrap();
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected a JSON response");
        };
        (reply.status(), garcon_js::json::from_slice(body).unwrap())
    }

    async fn get_forwarded(&self, query: &str) -> (StatusCode, Value) {
        self.get_forwarded_with_context(
            query,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
    }

    async fn get_forwarded_with_context(
        &self,
        query: &str,
        context: HttpRouteContext,
    ) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{PATH}?{query}")).unwrap();
        let call = ForwardedCall {
            path: PATH.into(),
            query: url
                .query_pairs()
                .map(|(key, value)| [key.into_owned(), value.into_owned()])
                .collect(),
            body: garcon_js::json::Opaque::from_value(Value::Null),
            signal: CancellationToken::new(),
        };
        let Some(reply) = self.routes[PATH][&Method::GET].handle_forwarded(call, context) else {
            panic!("the snapshot route must be a shared route");
        };
        let reply = invoke_shared_route(reply).await.unwrap();
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        let body = reply.body().as_deref().expect("expected a JSON response");
        (reply.status(), garcon_js::json::from_slice(body).unwrap())
    }
}

fn page() -> TranscriptPage {
    TranscriptPage {
        transcript_view_id: VIEW.into(),
        messages: vec![TranscriptMessage {
            ordinal: Number(1.0),
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: "Working".into(),
                questions: None,
            }),
        }],
        last_ordinal: 1,
        page_oldest_ordinal: 1,
        page_newest_ordinal: 1,
        next_before_ordinal: None,
        has_more: false,
    }
}

#[tokio::test]
async fn returns_a_bounded_background_snapshot_without_activation() {
    let f = Fixture::new(Some(Ok(page()))).await;
    let (status, body) = f.get(&format!("chatId={CHAT}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["observedAt"], AT);
    assert_eq!(body["messageLimit"], 10);
    assert_eq!(body["chat"]["id"], CHAT);
    assert_eq!(body["chat"]["projectPath"], "/missing/project");
    assert_eq!(body["processingPhase"], "running");
    assert_eq!(body["control"]["serverInstanceId"], "instance-1");
    assert_eq!(body["control"]["queue"]["entries"][0]["id"], "queued-1");
    assert_eq!(
        body["control"]["queue"]["entries"][0]["content"],
        "Queued work"
    );
    assert_eq!(body["transientFeed"]["transcriptViewId"], VIEW);
    assert_eq!(body["transientFeed"]["rows"], json!([]));
    assert_eq!(body["transcript"]["availability"], "available");
    assert_eq!(body["transcript"]["transcriptViewId"], VIEW);
    assert_eq!(
        ChatSnapshotResponse::decode(&body)
            .unwrap()
            .chat
            .id
            .as_str(),
        CHAT,
    );
    assert!(!body.to_string().contains("private-"));
    assert_eq!(
        *f.calls.0.borrow(),
        [Call::Summary, Call::Control, Call::Messages(10)]
    );
}

#[tokio::test]
async fn skips_transcript_loading_at_zero() {
    let f = Fixture::new(None).await;
    let (status, body) = f.get(&format!("chatId={CHAT}&limit=0")).await;
    assert_eq!(status, 200, "{body}");
    let snapshot = ChatSnapshotResponse::decode(&body).unwrap();
    assert!(matches!(
        snapshot.transcript,
        ChatSnapshotTranscript::NotRequested
    ));
    assert_eq!(body["messageLimit"], 0);
    assert_eq!(body["transcript"], json!({"availability":"not-requested"}));
    assert_eq!(*f.calls.0.borrow(), [Call::Summary, Call::Control]);
}

#[tokio::test]
async fn accepts_the_maximum_transcript_limit() {
    let f = Fixture::new(Some(Ok(page()))).await;
    assert_eq!(f.get(&format!("chatId={CHAT}&limit=200")).await.0, 200);
    assert_eq!(
        *f.calls.0.borrow(),
        [Call::Summary, Call::Control, Call::Messages(200)]
    );
}

#[tokio::test]
async fn rejects_invalid_limit_s() {
    let f = Fixture::new(None).await;
    for limit in ["-1", "201", "1.5", "1e2", "", "abc"] {
        let (status, body) = f.get(&format!("chatId={CHAT}&limit={limit}")).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    }
    assert!(f.calls.0.borrow().is_empty());
}

#[tokio::test]
async fn rejects_malformed_and_missing_chats_without_reading_execution_state() {
    let f = Fixture::new(None).await;
    let (status, body) = f.get("chatId=123").await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    let (status, body) = f.get("chatId=1785337200123457").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
    assert!(f.calls.0.borrow().is_empty());
}

#[tokio::test]
async fn returns_partial_status_when_the_transcript_is_unavailable() {
    let f = Fixture::new(Some(Err(AgentIntegrationError::new(
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
        "private provider path",
        true,
        None,
    )
    .into())))
    .await;
    let (status, body) = f.get(&format!("chatId={CHAT}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["processingPhase"], "running");
    assert_eq!(
        body["transcript"],
        json!({"availability":"unavailable","errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":true,
        "message":TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE})
    );
    assert!(f.errors.borrow().is_empty());
}

#[tokio::test]
async fn returns_partial_status_when_the_executor_call_reports_the_transcript_unavailable() {
    let f = Fixture::new(Some(Err(AgentCallError::with_code(
        AgentDeliveryOutcome::NotDispatched,
        "private executor path",
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
    )
    .into())))
    .await;
    let (status, body) = f.get(&format!("chatId={CHAT}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["transcript"],
        json!({"availability":"unavailable","errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":false,
        "message":TRANSCRIPT_UNAVAILABLE_MESSAGE})
    );
    assert!(f.errors.borrow().is_empty());
}

#[tokio::test]
async fn names_a_typed_ledger_failure_in_the_transcript_section() {
    let f = Fixture::new(Some(Err(TranscriptHistoryUnavailableError::new(
        "LEDGER_FENCED",
        true,
        None,
    )
    .into())))
    .await;
    let (status, body) = f.get(&format!("chatId={CHAT}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["transcript"],
        json!({"availability":"unavailable","errorCode":"LEDGER_FENCED","retryable":true,
        "message":"The transcript ledger is unavailable"})
    );
    ChatSnapshotResponse::decode(&body).unwrap();
    assert!(f.errors.borrow().is_empty());
}

#[tokio::test]
async fn uses_the_standard_error_envelope_for_unexpected_transcript_failures() {
    let f = Fixture::new(Some(Err(std::io::Error::other("private path").into()))).await;
    let (status, body) = f.get(&format!("chatId={CHAT}")).await;
    assert_eq!(status, 500, "{body}");
    assert_eq!(
        body,
        json!({"success":false,"error":"Internal server error",
        "errorCode":"INTERNAL_ERROR","retryable":true})
    );
    assert_eq!(
        *f.errors.borrow(),
        [format!("snapshot failed for chat {CHAT}: private path")]
    );
}

#[tokio::test]
async fn forwarded_snapshots_answer_like_http_snapshots() {
    for (query, status) in [
        (format!("chatId={CHAT}"), StatusCode::OK),
        (format!("chatId={CHAT}&limit=0"), StatusCode::OK),
        (format!("chatId={CHAT}&limit=3&limit=bad"), StatusCode::OK),
        (format!("chatId={CHAT}&chatId=bad"), StatusCode::OK),
        ("chatId=bad".to_owned(), StatusCode::BAD_REQUEST),
        (format!("chatId={CHAT}&limit=-1"), StatusCode::BAD_REQUEST),
    ] {
        let http = Fixture::new(Some(Ok(page()))).await.get(&query).await;
        assert_eq!(http.0, status, "{query} {}", http.1);
        let forwarded = Fixture::new(Some(Ok(page())))
            .await
            .get_forwarded(&query)
            .await;
        assert_eq!(forwarded, http, "{query}");
    }
}

#[tokio::test]
async fn transcript_presentation_redacts_cli_and_missing_principal_origins() {
    let row_view =
        garcon_ledger::contracts::transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae")
            .unwrap();
    let invocation = "11111111-1111-4111-8111-111111111111";
    let row = |ordinal: u64, detail: Value| garcon_ledger::contracts::LedgerRow {
        view_id: row_view.clone(),
        ordinal,
        at: AT.into(),
        provider_meta: None,
        data: garcon_ledger::contracts::LedgerRowData::Notice {
            message: "Script".into(),
            detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(detail.into()),
        },
    };
    let rows = vec![
        row(
            1,
            json!({
                "type": "script-request",
                "invocationId": invocation,
                "source": {"code": "return synthetic_secret"},
                "kind": "ordinary",
            }),
        ),
        row(
            2,
            json!({
                "type": "script-outcome",
                "invocationId": invocation,
                "requestViewId": row_view.as_str(),
                "requestOrdinal": 1,
                "status": "ok",
                "returnKind": "value",
                "effectCount": 0,
                "executorId": "remote-1",
            }),
        ),
    ];
    let f = Fixture::with_script_rows(rows).await;
    let peer = ([127, 0, 0, 1], 0).into();
    let (status, body) = f
        .get_with_context(
            &format!("chatId={CHAT}"),
            HttpRouteContext::new(Some(crate::http_route_types::ServerPrincipal::Local), peer),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let messages = body["transcript"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0]["message"]["source"],
        json!({"code": "return synthetic_secret"})
    );
    assert_eq!(messages[1]["message"]["content"]["executorId"], "remote-1");
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("executor-fixture".into(), || Ok(())),
        HttpRouteContext::new(None, peer),
    ] {
        let (status, body) = f.get_with_context(&format!("chatId={CHAT}"), context).await;
        assert_eq!(status, 200, "{body}");
        let messages = body["transcript"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0]["message"]["source"],
            json!({"unavailable": "redacted"})
        );
        assert!(
            messages[1]["message"]["content"]
                .get("executorId")
                .is_none()
        );
        assert!(!body.to_string().contains("synthetic_secret"));
        assert!(!body.to_string().contains("remote-1"));
    }
    let (status, body) = f
        .get_forwarded_with_context(
            &format!("chatId={CHAT}"),
            HttpRouteContext::delegated("executor-fixture".into(), || Ok(())),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let messages = body["transcript"]["messages"].as_array().unwrap();
    assert_eq!(
        messages[0]["message"]["source"],
        json!({"unavailable": "redacted"})
    );
    assert!(
        messages[1]["message"]["content"]
            .get("executorId")
            .is_none()
    );
    assert!(!body.to_string().contains("synthetic_secret"));
    assert!(!body.to_string().contains("remote-1"));
}
