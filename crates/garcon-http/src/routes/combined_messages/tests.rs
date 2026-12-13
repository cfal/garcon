use std::{cell::Cell, time::Duration};

use garcon_base::{domain_error::DomainError, errors::abort_error};
use garcon_chats::{
    chat_message_reader::TranscriptPageReader,
    chat_processing_activity::{RunningChatSource, TurnReservationSource},
    native_activity_page_reader::{NativeActivityCheck, NativeActivityReaders},
    store::ChatRemovalReason,
};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, ToolUseChatMessage},
    chat_view::{TranscriptMessage, TranscriptPage, TranscriptReadPurpose},
    error_codes::ErrorCode,
    transcript_anchor_page::{
        TranscriptAnchorPageStatus, TranscriptAnchorRequest, TranscriptAnchorResponse,
        parse_transcript_anchor_response,
    },
};
use garcon_interface::resources::ExecutorResult;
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
    http_route_types::{HttpRouteContext, RouteBody},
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
    ) -> ExecutorResult<TranscriptAnchorRead> {
        self.0(input, token).await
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
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            serde_json::to_vec(&input).unwrap().into(),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(body) = reply.body() else {
        panic!("expected buffered response");
    };
    (
        reply.status().as_u16(),
        body.as_deref().unwrap_or_default().to_vec(),
    )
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
        let reply = route_failure(error, CHAT, &CancellationToken::new()).unwrap();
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
    let parsed = parse_transcript_anchor_response(
        &parse_transcript_anchor_request(&input()).unwrap(),
        &garcon_js::json::from_slice(&body).unwrap(),
    )
    .unwrap();
    let TranscriptAnchorResponse::Complete(page) = parsed else {
        panic!("expected complete interval");
    };
    assert_eq!(page.messages.len(), 651);
    assert_eq!(page.messages.last().unwrap().ordinal, Number(652.0));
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
        assert_eq!(*request, parse_transcript_anchor_request(&input()).unwrap());
        assert!(!signal.is_cancelled());
        Ok(response_page(request.direction))
    });
    let (status, body) = call(&routes, input()).await;
    assert_eq!(status, 200);
    assert!(matches!(
        parse_transcript_anchor_response(
            &parse_transcript_anchor_request(&input()).unwrap(),
            &body
        )
        .unwrap(),
        TranscriptAnchorResponse::Complete(_)
    ));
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
    for malformed in [
        Value::Null,
        json!({}),
        json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":201}),
        json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":1,"cursorOrdinal":3}),
        json!({"chatId":CHAT,"direction":"forward","anchorsRemaining":1,"purpose":"activation"}),
    ] {
        let (status, body) = call(&routes, malformed).await;
        assert_eq!(status, 400);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    }
    assert_eq!(fixture.resends.get(), 0);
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
    assert!(matches!(
        parse_transcript_anchor_response(
            &parse_transcript_anchor_request(&input()).unwrap(),
            &body
        )
        .unwrap(),
        TranscriptAnchorResponse::Unavailable(_)
    ));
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
    ) -> ExecutorResult<TranscriptPage> {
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
            let mut request = parse_transcript_anchor_request(&input()).unwrap();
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
