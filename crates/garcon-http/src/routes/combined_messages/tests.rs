use std::error::Error;
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use garcon_base::errors::abort_error;
use garcon_chats::{
    chat_message_reader::TranscriptPageReader,
    chat_processing_activity::{RunningChatSource, TurnReservationSource},
    native_activity_page_reader::{NativeActivityCheck, NativeActivityReaders},
    store::ChatRemovalReason,
};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, ToolUseChatMessage},
    chat_view::{
        TranscriptMessage, TranscriptPage, TranscriptReadPurpose, parse_transcript_messages,
    },
    error_codes::ErrorCode,
    transcript_anchor_page::{TranscriptAnchorPageStatus, TranscriptAnchorRequest},
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_js::Number;
use garcon_ledger::{
    contracts::transcript_view_id, view_reader::TranscriptHistoryUnavailableError,
};
use http::Request;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, WorkspaceWriteFence},
    json_route::deserialize_request,
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/combined-messages";
const CHAT: &str = "1000000000000001";
const VIEW: &str = "synthetic-view";
const AT: &str = "2026-01-01T00:00:00.000Z";

struct Reader<F>(F);

#[async_trait::async_trait(?Send)]
impl<F> TranscriptAnchorPageReader for Reader<F>
where
    F: AsyncFn(
        &TranscriptAnchorRequest,
        &CancellationToken,
    ) -> ExecutorResult<TranscriptAnchorRead>,
{
    async fn anchor_page(
        &self,
        input: &TranscriptAnchorRequest,
        token: &CancellationToken,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptAnchorRead> {
        self.0(input, token)
            .await
            .map_err(garcon_ledger::view_reader::TranscriptHistoryReadError::from_adoption)
    }
}

#[derive(Default)]
struct Running(Cell<bool>);

impl RunningChatSource for Running {
    fn is_chat_running(&self, chat: &str) -> bool {
        assert_eq!(chat, CHAT);
        self.0.get()
    }
    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        unreachable!()
    }
}

impl TurnReservationSource for Running {
    fn is_chat_turn_reserved(&self, _: &str) -> bool {
        false
    }
    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        unreachable!()
    }
    fn is_chat_stop_in_flight(&self, _: &str) -> bool {
        false
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    running: Rc<Running>,
    resends: Rc<Cell<usize>>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(root.path().join("chats.json"), json!({"version":6,"sessions":{(CHAT):{
            "agentId":"shell", "agentOwnershipEpoch":"fixture-epoch", "agentSettingsById": {}, "projectPath":"/synthetic",
                "carryOverSegments": [], "parentChatId": null, "lineage": null,
                "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
        }}}).to_string()).await.unwrap();
        Self {
            registry: ChatRegistry::open(root.path()).await.unwrap(),
            _root: root,
            running: Rc::default(),
            resends: Rc::default(),
        }
    }

    fn routes(
        &self,
        read: impl AsyncFn(
            &TranscriptAnchorRequest,
            &CancellationToken,
        ) -> ExecutorResult<TranscriptAnchorRead>
        + 'static,
    ) -> RouteMap<Route> {
        let resends = self.resends.clone();
        create_combined_message_routes(&Rc::new(CombinedMessageRoutes {
            registry: self.registry.clone(),
            reader: Rc::new(Reader(read)),
            processing: Rc::new(ChatProcessingActivity {
                running: self.running.clone(),
                reservations: self.running.clone(),
                is_chat_executor_reconnecting: Rc::new(|_| false),
            }),
            resend_candidates: Rc::new(move |chat| {
                assert_eq!(chat, CHAT);
                let resends = resends.clone();
                Ok(Box::new(move |_, _| {
                    Box::pin(async move {
                        resends.set(resends.get() + 1);
                        Ok(vec![ResendCandidate {
                            ordinal: Number(1.0),
                            content: "Synthetic input".into(),
                            attachment_names: vec![],
                        }])
                    })
                }))
            }),
        }))
    }
}

fn input() -> Value {
    json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":1})
}

fn typed_input() -> TranscriptAnchorRequest {
    deserialize_request(&input(), ErrorCode::VALIDATION_FAILED.as_str()).unwrap()
}

fn response_page(direction: TranscriptAnchorDirection) -> TranscriptAnchorRead {
    TranscriptAnchorRead {
        start_ordinal: 2,
        end_ordinal: 5,
        anchors_remaining: 0,
        page_status: TranscriptAnchorPageStatus::Complete,
        direction,
        transcript_view_id: transcript_view_id(VIEW).unwrap(),
        watermark_ordinal: 4,
        last_ordinal: 4,
        messages: vec![TranscriptMessage {
            ordinal: Number(4.0),
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: "Synthetic response".into(),
                questions: None,
            }),
        }],
    }
}

async fn post(routes: &RouteMap<Route>, input: Value, signal: CancellationToken) -> (u16, Vec<u8>) {
    invoke(routes, serde_json::to_vec(&input).unwrap(), signal, None).await
}

async fn invoke(
    routes: &RouteMap<Route>,
    body: Vec<u8>,
    signal: CancellationToken,
    writes: Option<WorkspaceWriteFence>,
) -> (u16, Vec<u8>) {
    let reply = exchange(routes, body, signal, writes).await;
    let RouteBody::Buffered(body) = reply.body() else {
        panic!("expected buffered response");
    };
    (
        reply.status().as_u16(),
        body.as_deref().unwrap_or_default().to_vec(),
    )
}

async fn exchange(
    routes: &RouteMap<Route>,
    body: Vec<u8>,
    signal: CancellationToken,
    writes: Option<WorkspaceWriteFence>,
) -> http::Response<RouteBody> {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.into()),
            signal,
        ))
        .unwrap();
    invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()).with_workspace_writes(writes),
    )
    .await
    .unwrap()
}

async fn call(routes: &RouteMap<Route>, input: Value) -> (u16, Value) {
    let (status, body) = post(routes, input, CancellationToken::new()).await;
    (status, garcon_js::json::from_slice(&body).unwrap())
}

#[test]
fn combined_read_failures_keep_their_original_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let io = std::fs::read(root.path().join("missing")).unwrap_err();
    let cases: [(Box<dyn Error>, StatusCode, &str); 2] = [
        (
            Box::new(LedgerError::BulkOperationAbandoned {
                chat_id: CHAT.into(),
            }),
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"success":false,"error":"Transcript read interrupted; retry.","errorCode":"TRANSCRIPT_READ_INTERRUPTED","retryable":true}"#,
        ),
        (
            Box::new(io),
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        ),
    ];
    for (error, status, expected) in cases {
        let reply = route_failure(
            TranscriptHistoryReadError::from_adoption(error).into(),
            CHAT,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
    }
}

#[tokio::test]
async fn serializes_a_complete_interval_wider_than_the_former_row_and_payload_limits() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |input, _| {
        let mut page = response_page(input.direction);
        page.messages[0].ordinal = Number(652.0);
        page.messages.splice(
            0..0,
            (2..652).map(|ordinal| TranscriptMessage {
                ordinal: Number(f64::from(ordinal)),
                message: ChatMessage::ToolUse(ToolUseChatMessage::Bash {
                    timestamp: AT.into(),
                    tool_id: format!("tool-{ordinal}"),
                    command: "x".repeat(2000),
                    description: None,
                }),
            }),
        );
        page.watermark_ordinal = 652;
        page.last_ordinal = 652;
        page.end_ordinal = 653;
        Ok(page)
    });
    let (status, body) = post(&routes, input(), CancellationToken::new()).await;
    assert_eq!(status, 200);
    assert!(body.len() > 1024 * 1024);
    let page: Value = garcon_js::json::from_slice(&body).unwrap();
    assert_eq!(page["historyState"], json!({"kind": "complete"}));
    assert_eq!(page["watermarkOrdinal"], 652);
    assert_eq!(page["lastOrdinal"], 652);
    assert_eq!(page["endOrdinal"], 653);
    let messages = parse_transcript_messages(&page["messages"])
        .unwrap()
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.ordinal)
            .collect::<Vec<_>>(),
        (2..=652)
            .map(|ordinal| Number(f64::from(ordinal)))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn translates_s_during_a_held_read_without_returning_a_prefix() {
    LocalSet::new()
        .run_until(async {
            for (action, status, code) in [
                ("delete", 404, "SESSION_NOT_FOUND"),
                ("abort", 499, ""),
                ("interrupt", 503, "TRANSCRIPT_READ_INTERRUPTED"),
                ("shutdown", 503, "SERVER_SHUTTING_DOWN"),
            ] {
                let fixture = Fixture::new().await;
                let entered = Rc::new(Notify::new());
                let release = Rc::new(Notify::new());
                let reader_entered = entered.clone();
                let reader_release = release.clone();
                let routes = fixture.routes(async move |input, _| {
                    reader_entered.notify_one();
                    reader_release.notified().await;
                    if action == "shutdown" {
                        return Err(DomainError::new(
                            ErrorCode::SERVER_SHUTTING_DOWN,
                            "Server is shutting down",
                            503,
                            true,
                        )
                        .into());
                    }
                    Err(LedgerError::BulkOperationAbandoned {
                        chat_id: input.chat_id.clone(),
                    }
                    .into())
                });
                let signal = CancellationToken::new();
                let interrupt = async {
                    entered.notified().await;
                    if matches!(action, "delete" | "abort") {
                        assert!(
                            fixture
                                .registry
                                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                                .unwrap()
                        );
                    }
                    if action == "abort" {
                        signal.cancel();
                    }
                    release.notify_one();
                };
                let ((actual, payload), ()) = timeout(Duration::from_secs(5), async {
                    tokio::join!(post(&routes, input(), signal.clone()), interrupt)
                })
                .await
                .unwrap();
                assert_eq!(
                    actual,
                    status,
                    "{action}: {:?}",
                    String::from_utf8_lossy(&payload)
                );
                if code.is_empty() {
                    assert!(payload.is_empty());
                } else {
                    let body: Value = garcon_js::json::from_slice(&payload).unwrap();
                    assert_eq!(body["errorCode"], code);
                    assert!(body.get("messages").is_none());
                }
                assert_eq!(fixture.resends.get(), 0);
                fixture.registry.flush().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn discards_a_successful_read_after_cancellation() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |input, signal| {
        signal.cancel();
        Ok(response_page(input.direction))
    });
    assert_eq!(
        post(&routes, input(), CancellationToken::new()).await,
        (499, Vec::new())
    );
    assert_eq!(fixture.resends.get(), 0);
}

#[tokio::test]
async fn returns_a_typed_anchor_page_without_changing_raw_page_semantics() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |request, signal| {
        assert_eq!(*request, typed_input());
        assert!(!signal.is_cancelled());
        Ok(response_page(request.direction))
    });
    let (status, body) = call(&routes, input()).await;
    assert_eq!(status, 200);
    let mut expected =
        serde_json::to_value(response_page(TranscriptAnchorDirection::Backward)).unwrap();
    expected["chatId"] = json!(CHAT);
    expected["historyState"] = json!({"kind":"complete"});
    expected["resendCandidates"] =
        json!([{"ordinal":1,"content":"Synthetic input","attachmentNames":[]}]);
    assert_eq!(body, expected);
}

#[tokio::test]
async fn rejects_malformed_requests_before_reading() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |_, _| panic!("invalid input reached history reader"));
    let extend = |mut request: Value, fields: Value| {
        request
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        request
    };
    let with = |fields| extend(input(), fields);
    let view = |fields| extend(with(json!({"transcriptViewId":VIEW})), fields);
    let shapes = [
        (Value::Null, ""),
        (json!([CHAT, "backward", 1]), ""),
        (json!({}), ""),
        (with(json!({"chatId":"\u{feff} "})), "chatId: "),
        (with(json!({"chatId":1000000000000001_u64})), "chatId: "),
        (with(json!({"direction":"later"})), "direction: "),
        (with(json!({"direction":{"backward":null}})), "direction: "),
        (with(json!({"anchorsRemaining":"1"})), "anchorsRemaining: "),
        (with(json!({"anchorsRemaining":null})), "anchorsRemaining: "),
        (with(json!({"anchorsRemaining":-1})), "anchorsRemaining: "),
        (with(json!({"anchorsRemaining":0.5})), "anchorsRemaining: "),
        (
            with(json!({"anchorsRemaining":9_007_199_254_740_992_u64})),
            "anchorsRemaining: ",
        ),
        (with(json!({"transcriptViewId":null})), "transcriptViewId: "),
        (with(json!({"transcriptViewId":" "})), "transcriptViewId: "),
        (view(json!({"cursorOrdinal":null})), "cursorOrdinal: "),
        (view(json!({"cursorOrdinal":"3"})), "cursorOrdinal: "),
        (view(json!({"watermarkOrdinal":null})), "watermarkOrdinal: "),
        (with(json!({"purpose":null})), "purpose: "),
        (with(json!({"purpose":"background"})), "purpose: "),
        (with(json!({"purpose":{"activation":null}})), "purpose: "),
    ];
    for (malformed, field) in shapes {
        let (status, body) = call(&routes, malformed.clone()).await;
        assert_eq!(
            (status, &body["errorCode"], &body["retryable"]),
            (400, &json!("VALIDATION_FAILED"), &json!(false)),
            "{malformed}"
        );
        let error = body["error"].as_str().unwrap();
        assert!(
            error.starts_with(&format!("Invalid request body: {field}"))
                && !error.contains("combined history request"),
            "{malformed}: {error}"
        );
    }
    let rules = [
        (
            with(json!({"anchorsRemaining":0})),
            "zero budget requires a continuation",
        ),
        (
            with(json!({"anchorsRemaining":201})),
            "anchor budget exceeds maximum",
        ),
        (with(json!({"cursorOrdinal":3})), "cursor requires a view"),
        (
            view(json!({"cursorOrdinal":0})),
            "backward cursor must be positive",
        ),
        (
            view(json!({"watermarkOrdinal":4})),
            "watermark requires a view and cursor",
        ),
        (
            view(json!({"cursorOrdinal":5,"watermarkOrdinal":9_007_199_254_740_991_u64})),
            "watermark exceeds maximum",
        ),
        (
            view(json!({"cursorOrdinal":6,"watermarkOrdinal":4})),
            "cursor exceeds watermark",
        ),
        (
            view(json!({"direction":"forward","cursorOrdinal":5,"watermarkOrdinal":4})),
            "cursor exceeds watermark",
        ),
        (
            with(json!({"direction":"forward","purpose":"activation"})),
            "activation requires initial backward history",
        ),
        (
            view(json!({"cursorOrdinal":3,"purpose":"activation"})),
            "activation requires initial backward history",
        ),
    ];
    for (refused, reason) in rules {
        let (status, body) = call(&routes, refused.clone()).await;
        assert_eq!(
            body,
            json!({
                "success": false,
                "error": format!("Invalid request body: Invalid combined history request: {reason}"),
                "errorCode": "VALIDATION_FAILED",
                "retryable": false,
            }),
            "{refused}"
        );
        assert_eq!(status, 400, "{refused}");
    }
    assert_eq!(fixture.resends.get(), 0);
}

#[tokio::test]
async fn refuses_closed_writes_then_unreadable_bodies_then_invalid_requests_then_missing_chats() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |_, _| panic!("refused input reached history reader"));
    let open = WorkspaceWriteFence::default();
    let closed = WorkspaceWriteFence::default();
    closed.close();
    let unreadable = br#"{"chatId":"\ud800"}"#.as_slice();
    let invalid =
        br#"{"chatId":"absent","direction":"forward","anchorsRemaining":1,"cursorOrdinal":0}"#
            .as_slice();
    let absent = br#"{"chatId":"absent","direction":"forward","anchorsRemaining":1}"#.as_slice();
    for (body, writes, status, code) in [
        (unreadable, &closed, 503, "SERVER_SHUTTING_DOWN"),
        (invalid, &closed, 503, "SERVER_SHUTTING_DOWN"),
        (unreadable, &open, 400, "VALIDATION_FAILED"),
        (invalid, &open, 400, "VALIDATION_FAILED"),
        (absent, &open, 404, "SESSION_NOT_FOUND"),
    ] {
        let (actual, reply) = invoke(
            &routes,
            body.to_vec(),
            CancellationToken::new(),
            Some(writes.clone()),
        )
        .await;
        let reply: Value = garcon_js::json::from_slice(&reply).unwrap();
        assert_eq!((actual, reply["errorCode"].as_str()), (status, Some(code)));
        if body == unreadable && status == 400 {
            assert_eq!(reply["error"], "Request body is not well-formed Unicode.");
        }
        if body == invalid && status == 400 {
            assert_eq!(
                reply["error"],
                "Invalid request body: Invalid combined history request: cursor requires a view"
            );
        }
    }
    assert_eq!(fixture.resends.get(), 0);
}

#[tokio::test]
async fn hands_the_reader_exactly_the_requested_window() {
    use TranscriptAnchorDirection::{Backward, Forward};
    let fixture = Fixture::new().await;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let reader_seen = seen.clone();
    let routes = fixture.routes(async move |request, _| {
        reader_seen.borrow_mut().push(request.clone());
        Ok(response_page(request.direction))
    });
    let window =
        |direction, anchors_remaining, cursor_ordinal, watermark_ordinal| TranscriptAnchorRequest {
            chat_id: CHAT.into(),
            direction,
            anchors_remaining,
            transcript_view_id: Some(VIEW.into()),
            cursor_ordinal,
            watermark_ordinal,
            purpose: None,
        };
    let continued = |direction, cursor, watermark| {
        json!({"chatId":CHAT,"direction":direction,"anchorsRemaining":0,
            "transcriptViewId":VIEW,"cursorOrdinal":cursor,"watermarkOrdinal":watermark})
    };
    let mut activation = input();
    activation["purpose"] = json!("activation");
    for (body, expected) in [
        (input(), typed_input()),
        (
            activation,
            TranscriptAnchorRequest {
                purpose: Some(TranscriptReadPurpose::Activation),
                ..typed_input()
            },
        ),
        (
            continued("backward", json!(5), json!(4)),
            window(Backward, 0, Some(5), Some(4)),
        ),
        (
            continued("forward", json!(0), json!(1)),
            window(Forward, 0, Some(0), Some(1)),
        ),
        (
            continued(
                "backward",
                json!(9_007_199_254_740_991_u64),
                json!(9_007_199_254_740_990_u64),
            ),
            window(
                Backward,
                0,
                Some(9_007_199_254_740_991),
                Some(9_007_199_254_740_990),
            ),
        ),
        (
            json!({"chatId":CHAT,"direction":"forward","anchorsRemaining":200.0,
                "transcriptViewId":VIEW,"cursorOrdinal":-0.0,"unused":[null,{}]}),
            window(Forward, 200, Some(0), None),
        ),
    ] {
        let (status, reply) = call(&routes, body.clone()).await;
        assert_eq!(status, 200, "{body}: {reply}");
        assert_eq!(seen.borrow_mut().pop(), Some(expected), "{body}");
    }
    assert!(seen.borrow().is_empty());
}

#[tokio::test]
async fn checks_chat_existence_both_before_admission_and_after_the_await() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let registry = fixture.registry.clone();
            let routes = fixture.routes(async move |request, _| {
                assert!(
                    registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                Ok(response_page(request.direction))
            });
            let (status, body) = call(&routes, input()).await;
            assert_eq!(status, 404);
            assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
            let retired =
                fixture.routes(async |_, _| panic!("deleted chat reached history reader"));
            assert_eq!(call(&retired, input()).await, (status, body));
            assert_eq!(fixture.resends.get(), 0);
            fixture.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reads_resend_candidates_only_for_idle_initial_backward_requests() {
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |input, _| Ok(response_page(input.direction)));
    for body in [
        json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":1,"cursorOrdinal":5,"transcriptViewId":VIEW}),
        json!({"chatId":CHAT,"direction":"forward","anchorsRemaining":1}),
    ] {
        let (status, body) = call(&routes, body).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["resendCandidates"], json!([]));
    }
    fixture.running.0.set(true);
    assert_eq!(
        call(&routes, input()).await.1["resendCandidates"],
        json!([])
    );
    assert_eq!(fixture.resends.get(), 0);
    fixture.running.0.set(false);
    assert_eq!(
        call(&routes, input()).await.1["resendCandidates"][0]["ordinal"],
        1
    );
    assert_eq!(fixture.resends.get(), 1);
}

#[tokio::test]
async fn preserves_stale_view_and_cursor_ahead_recovery_errors() {
    let fixture = Fixture::new().await;
    let stale = fixture.routes(async |_, _| {
        Err(LedgerError::StaleView {
            chat_id: CHAT.into(),
            requested_view_id: "old".into(),
            current_view_id: VIEW.into(),
        }
        .into())
    });
    let cursor = fixture.routes(async |_, _| {
        Err(DomainError::new(
            ErrorCode::TRANSCRIPT_CURSOR_AHEAD,
            "Cursor ahead",
            409,
            false,
        )
        .into())
    });
    for (routes, code) in [
        (&stale, "STALE_TRANSCRIPT_VIEW"),
        (&cursor, "TRANSCRIPT_CURSOR_AHEAD"),
    ] {
        let (status, body) = call(routes, input()).await;
        assert_eq!(status, 409);
        assert_eq!(body["errorCode"], code);
    }
    let replaced = fixture.routes(async |request, _| Ok(response_page(request.direction)));
    let mut requested = input();
    requested["transcriptViewId"] = json!("different");
    let (status, body) = call(&replaced, requested).await;
    assert_eq!(status, 409);
    assert_eq!(body["errorCode"], "STALE_TRANSCRIPT_VIEW");
}

#[tokio::test]
async fn preserves_cancellation_and_degraded_history_instead_of_reporting_exhaustion() {
    let fixture = Fixture::new().await;
    let degraded = fixture.routes(async |_, _| {
        Err(TranscriptHistoryUnavailableError::new("HISTORY_LOAD_FAILED", true, None).into())
    });
    let (status, body) = call(&degraded, input()).await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({"chatId":CHAT,"messages":[],"historyState":{"kind":"degraded","errorCode":"HISTORY_LOAD_FAILED","retryable":true}})
    );
    let cancelled = fixture.routes(async |_, signal| {
        signal.cancel();
        Err(abort_error())
    });
    assert_eq!(
        post(&cancelled, input(), CancellationToken::new()).await,
        (499, Vec::new())
    );
    assert_eq!(fixture.resends.get(), 0);
}

struct ActivityProbe(Cell<usize>);

impl NativeActivityCheck for ActivityProbe {
    fn request_activation_check(&self, chat: &str) {
        assert_eq!(chat, CHAT);
        self.0.set(self.0.get() + 1);
    }
}

#[async_trait::async_trait(?Send)]
impl TranscriptPageReader for ActivityProbe {
    async fn page(
        &self,
        _: &str,
        _: u64,
        _: Option<u64>,
        _: Option<&str>,
        _: &CancellationToken,
        _: Option<TranscriptReadPurpose>,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        panic!("anchor activation must not use the raw reader");
    }
}

#[tokio::test]
async fn schedules_only_a_successful_initial_newest_activation_not_continuations_or_failed_reads() {
    LocalSet::new()
        .run_until(async {
            let probe = Rc::new(ActivityProbe(Cell::new(0)));
            let begins = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            let stage = Rc::new(Cell::new(0));
            let reader = Rc::new(Reader({
                let begins = begins.clone();
                let release = release.clone();
                let reading = stage.clone();
                async move |input: &TranscriptAnchorRequest, _: &CancellationToken| {
                    match reading.get() {
                        0 => {
                            begins.notify_one();
                            release.notified().await;
                        }
                        2 => return Err("Synthetic unavailable read".into()),
                        _ => {}
                    }
                    Ok(response_page(input.direction))
                }
            }));
            let readers = NativeActivityReaders {
                pages: probe.clone(),
                anchors: reader,
                native_activity: probe.clone(),
            };
            let signal = CancellationToken::new();
            let mut request = typed_input();
            request.purpose = Some(TranscriptReadPurpose::Activation);
            let held = readers.anchor_page(&request, &signal);
            let unblock = async {
                begins.notified().await;
                tokio::task::yield_now().await;
                assert_eq!(probe.0.get(), 0);
                release.notify_one();
            };
            let (reply, ()) = timeout(Duration::from_secs(5), async {
                tokio::join!(held, unblock)
            })
            .await
            .unwrap();
            reply.unwrap();
            tokio::task::yield_now().await;
            assert_eq!(probe.0.get(), 1);
            stage.set(1);
            for next in [
                TranscriptAnchorRequest {
                    purpose: None,
                    ..request.clone()
                },
                TranscriptAnchorRequest {
                    direction: TranscriptAnchorDirection::Forward,
                    ..request.clone()
                },
                TranscriptAnchorRequest {
                    cursor_ordinal: Some(3),
                    transcript_view_id: Some(VIEW.into()),
                    ..request.clone()
                },
                TranscriptAnchorRequest {
                    watermark_ordinal: Some(4),
                    transcript_view_id: Some(VIEW.into()),
                    ..request.clone()
                },
            ] {
                readers.anchor_page(&next, &signal).await.unwrap();
            }
            stage.set(2);
            assert!(readers.anchor_page(&request, &signal).await.is_err());
            tokio::task::yield_now().await;
            assert_eq!(probe.0.get(), 1);
        })
        .await;
}

const MISSING_CHAT: &str = r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#;

async fn missing_chat(routes: &RouteMap<Route>, input: Value) -> http::Response<RouteBody> {
    exchange(
        routes,
        serde_json::to_vec(&input).unwrap(),
        CancellationToken::new(),
        None,
    )
    .await
}

#[tokio::test]
async fn missing_chats_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let absent = Fixture::new().await;
            let refused =
                absent.routes(async |_, _| panic!("an absent chat reached the history reader"));
            let mut unknown = input();
            unknown["chatId"] = json!("absent");
            let mut replies = vec![missing_chat(&refused, unknown).await];
            for read_fails in [false, true] {
                let fixture = Fixture::new().await;
                let registry = fixture.registry.clone();
                let routes = fixture.routes(async move |request, _| {
                    assert!(
                        registry
                            .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                            .unwrap()
                    );
                    if read_fails {
                        Err("synthetic read failure after deletion".into())
                    } else {
                        Ok(response_page(request.direction))
                    }
                });
                replies.push(missing_chat(&routes, input()).await);
                fixture.registry.flush().await.unwrap();
            }
            for reply in &replies {
                assert_eq!(reply.status(), StatusCode::NOT_FOUND);
                assert_eq!(reply.headers().len(), 1, "{:?}", reply.headers());
                assert_eq!(
                    reply.headers()[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                let RouteBody::Buffered(Some(body)) = reply.body() else {
                    panic!("expected JSON");
                };
                assert_eq!(std::str::from_utf8(body).unwrap(), MISSING_CHAT);
            }
        })
        .await;
}

#[tokio::test]
async fn cancellation_precedes_deletion_and_interruption() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let registry = fixture.registry.clone();
            let routes = fixture.routes(async move |_, signal| {
                assert!(
                    registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                signal.cancel();
                Err(LedgerError::BulkOperationAbandoned {
                    chat_id: CHAT.into(),
                }
                .into())
            });
            let (status, body) = post(&routes, input(), CancellationToken::new()).await;
            assert_eq!(status, 499);
            assert!(body.is_empty());
            fixture.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn wrapped_interruption_is_not_retryable_as_a_history_interruption() {
    #[derive(Debug, thiserror::Error)]
    #[error("{0}")]
    struct Wrapped(#[source] LedgerError);
    let fixture = Fixture::new().await;
    let routes = fixture.routes(async |_, _| {
        Err(Wrapped(LedgerError::BulkOperationAbandoned {
            chat_id: CHAT.into(),
        })
        .into())
    });
    let (status, body) = call(&routes, input()).await;
    assert_eq!(status, 500);
    assert_eq!(body["errorCode"], "INTERNAL_ERROR");
}
