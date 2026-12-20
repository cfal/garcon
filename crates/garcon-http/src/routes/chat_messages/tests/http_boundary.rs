use std::{error::Error, time::Duration};

use garcon_base::errors::abort_error;
use garcon_chats::chat_processing_activity::{RunningChatSource, TurnReservationSource};
use garcon_interface::{
    domain_error::TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
};
use garcon_js::Number;
use garcon_ledger::{
    errors::LedgerError,
    view_reader::{TranscriptHistoryReadError, TranscriptHistoryUnavailableError},
};
use http::{HeaderMap, Request, Response, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::{sync::Notify, time::timeout};

use crate::{
    controller_cli_routes::tests::cli_route_failure,
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

use super::*;

const PATH: &str = "/api/v1/chats/messages";
pub(super) const CHAT: &str = "1000000000000001";
const VIEW: &str = "fixture-view";

struct Processing(bool);

impl RunningChatSource for Processing {
    fn is_chat_running(&self, chat: &str) -> bool {
        assert_eq!(chat, CHAT);
        self.0
    }

    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        unreachable!()
    }
}

impl TurnReservationSource for Processing {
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

type PageResult = Result<TranscriptPage, Box<dyn Error>>;

struct Reader<F>(F);

#[async_trait::async_trait(?Send)]
impl<F> TranscriptPageReader for Reader<F>
where
    F: AsyncFn(RawMessagesQuery, &CancellationToken) -> PageResult,
{
    async fn page(
        &self,
        chat: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view_id: Option<&str>,
        signal: &CancellationToken,
        purpose: Option<TranscriptReadPurpose>,
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        assert_eq!(chat, CHAT);
        self.0(
            RawMessagesQuery {
                limit,
                before_ordinal,
                expected_view_id: expected_view_id.map(str::to_owned),
                purpose,
            },
            signal,
        )
        .await
        .map_err(garcon_ledger::view_reader::TranscriptHistoryReadError::from_adoption)
    }
}

pub(super) struct Fixture {
    _root: tempfile::TempDir,
    routes: RouteMap<Route>,
}

impl Fixture {
    async fn new(
        running: bool,
        read: impl AsyncFn(RawMessagesQuery, &CancellationToken) -> PageResult + 'static,
    ) -> Self {
        Self::with_logger(running, read, Rc::new(create_logger("routes:chats"))).await
    }

    pub(super) async fn with_logger(
        running: bool,
        read: impl AsyncFn(RawMessagesQuery, &CancellationToken) -> PageResult + 'static,
        logger: Rc<dyn Logger>,
    ) -> Self {
        Self::with_resends(
            running,
            read,
            logger,
            Rc::new(move |chat| {
                assert_eq!(chat, CHAT);
                Ok(Box::new(move |_, _| {
                    Box::pin(async move {
                        assert!(
                            !running,
                            "a processing chat must not read resend candidates"
                        );
                        Ok(vec![ResendCandidate {
                            ordinal: Number(11.0),
                            content: "Try again".into(),
                            attachment_names: vec![],
                        }])
                    })
                }))
            }),
        )
        .await
    }

    async fn with_resends(
        running: bool,
        read: impl AsyncFn(RawMessagesQuery, &CancellationToken) -> PageResult + 'static,
        logger: Rc<dyn Logger>,
        resend_candidates: Rc<CaptureResendRead>,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(
            root.path().join("chats.json"),
            json!({"version":6,"sessions":{(CHAT):{
                "agentId":"shell","agentOwnershipEpoch":"epoch","agentSettingsById":{},
                "projectPath":"/synthetic","carryOverSegments":[],"parentChatId":null,
                "lineage":null,"nativeSeedReceipt":null,"carryOverMigrationQuarantine":null,
            }}})
            .to_string(),
        )
        .await
        .unwrap();
        let processing = Rc::new(Processing(running));
        let routes = chat_messages_routes(
            &Rc::new(ChatMessagesRoutes {
                registry: ChatRegistry::open(root.path()).await.unwrap(),
                pages: Rc::new(Reader(read)),
                processing: Rc::new(ChatProcessingActivity {
                    running: processing.clone(),
                    reservations: processing,
                    is_chat_executor_reconnecting: Rc::new(|_| false),
                }),
                resend_candidates,
            }),
            logger,
        );
        Self {
            _root: root,
            routes,
        }
    }

    pub(super) async fn get(&self, suffix: &str) -> (StatusCode, Value) {
        self.get_with_signal(suffix, CancellationToken::new()).await
    }

    async fn reply(&self, suffix: &str, signal: CancellationToken) -> Response<RouteBody> {
        let url = Url::parse(&format!("http://localhost{PATH}?chatId={CHAT}{suffix}")).unwrap();
        let request = Request::get(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                signal,
            ))
            .unwrap();
        invoke_raw_route(
            &self.routes[PATH][&Method::GET],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap()
    }

    async fn get_with_signal(
        &self,
        suffix: &str,
        signal: CancellationToken,
    ) -> (StatusCode, Value) {
        let reply = self.reply(suffix, signal).await;
        let body = match reply.body() {
            RouteBody::Buffered(Some(bytes)) => garcon_js::json::from_slice(bytes).unwrap(),
            RouteBody::Buffered(None) => Value::Null,
            _ => panic!("expected a buffered route response"),
        };
        (reply.status(), body)
    }

    async fn get_forwarded(&self, suffix: &str, signal: CancellationToken) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{PATH}?chatId={CHAT}{suffix}")).unwrap();
        let call = ForwardedCall {
            path: PATH.into(),
            query: url
                .query_pairs()
                .map(|(key, value)| [key.into_owned(), value.into_owned()])
                .collect(),
            body: garcon_js::json::Opaque::from_value(Value::Null),
            signal,
        };
        let Some(reply) = self.routes[PATH][&Method::GET].handle_forwarded(
            call,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        ) else {
            panic!("the messages route must be a shared route");
        };
        let reply = invoke_shared_route(reply).await.unwrap();
        let body = reply.body().as_deref().map_or(Value::Null, |bytes| {
            garcon_js::json::from_slice(bytes).unwrap()
        });
        (reply.status(), body)
    }

    async fn read_window(&self, body: &Value, signal: CancellationToken) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{READ_CHAT_PATH}")).unwrap();
        let request = Request::post(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(garcon_js::json::to_vec(body).unwrap().into()),
                signal,
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &self.routes[READ_CHAT_PATH][&Method::POST],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .map(|reply| {
            reply.map(|body| {
                let RouteBody::Buffered(body) = body else {
                    panic!("expected a buffered route response");
                };
                body
            })
        })
        .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
        let body = reply.body().as_deref().map_or(Value::Null, |bytes| {
            garcon_js::json::from_slice(bytes).unwrap()
        });
        (reply.status(), body)
    }

    async fn read_window_forwarded(
        &self,
        body: &Value,
        signal: CancellationToken,
        context: HttpRouteContext,
    ) -> (StatusCode, Value) {
        let call = ForwardedCall {
            path: READ_CHAT_PATH.into(),
            query: Vec::new(),
            body: garcon_js::json::Opaque::from_value(body.clone()),
            signal,
        };
        let Some(reply) =
            self.routes[READ_CHAT_PATH][&Method::POST].handle_forwarded(call, context)
        else {
            panic!("the read-window route must be a shared route");
        };
        let reply = invoke_shared_route(reply)
            .await
            .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
        let body = reply.body().as_deref().map_or(Value::Null, |bytes| {
            garcon_js::json::from_slice(bytes).unwrap()
        });
        (reply.status(), body)
    }
}

fn page() -> TranscriptPage {
    TranscriptPage {
        transcript_view_id: VIEW.into(),
        messages: vec![],
        last_ordinal: 12,
        page_oldest_ordinal: 10,
        page_newest_ordinal: 12,
        next_before_ordinal: None,
        has_more: false,
    }
}

#[tokio::test]
async fn forwards_activation_only_for_a_newest_history_read() {
    let calls = Rc::new(std::cell::RefCell::new(vec![]));
    let received = calls.clone();
    let fixture = Fixture::new(false, async move |query, _| {
        received.borrow_mut().push(query);
        Ok(page())
    })
    .await;
    assert_eq!(fixture.get("&purpose=activation").await.0, 200);
    assert_eq!(fixture.get("").await.0, 200);
    assert_eq!(
        fixture
            .get("&beforeOrdinal=10&transcriptViewId=fixture-view&purpose=activation")
            .await
            .0,
        400
    );
    assert_eq!(
        *calls.borrow(),
        [Some(TranscriptReadPurpose::Activation), None].map(|purpose| RawMessagesQuery {
            limit: 20,
            before_ordinal: None,
            expected_view_id: None,
            purpose,
        })
    );
}

#[tokio::test]
async fn clamps_view_qualified_pagination_before_reading_the_ledger() {
    let fixture = Fixture::new(false, async |query, _| {
        assert_eq!(
            query,
            RawMessagesQuery {
                limit: 200,
                before_ordinal: Some(10),
                expected_view_id: Some(VIEW.into()),
                purpose: None,
            },
        );
        Ok(page())
    })
    .await;
    let (status, body) = fixture
        .get("&limit=999999&beforeOrdinal=10&transcriptViewId=fixture-view")
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({
            "historyState":{"kind":"complete"},"chatId":CHAT,"transcriptViewId":VIEW,"messages":[],
            "lastOrdinal":12,"pageOldestOrdinal":10,"pageNewestOrdinal":12,
            "nextBeforeOrdinal":null,"hasMore":false,
            "resendCandidates":[{"ordinal":11,"content":"Try again","attachmentNames":[]}],"limit":200
        })
    );
}

#[tokio::test]
async fn propagates_request_cancellation_without_reporting_a_server_failure() {
    let entered = Rc::new(Notify::new());
    let observed = entered.clone();
    let fixture = Fixture::new(false, async move |_, signal| {
        observed.notify_one();
        signal.cancelled().await;
        Err(abort_error())
    })
    .await;
    let signal = CancellationToken::new();
    let cancel = async {
        entered.notified().await;
        signal.cancel();
    };
    let ((status, body), ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(fixture.get_with_signal("", signal.clone()), cancel)
    })
    .await
    .unwrap();
    assert_eq!(status, 499);
    assert_eq!(body, Value::Null);
}

#[tokio::test]
async fn suppresses_resend_candidates_while_the_chat_is_processing() {
    let fixture = Fixture::new(true, async |_, _| Ok(page())).await;
    let (status, body) = fixture.get("").await;
    assert_eq!(status, 200);
    assert_eq!(body["resendCandidates"], json!([]));
}

async fn rejects_before_dispatch(query: &str, message: &str) {
    let fixture = Fixture::new(false, async |_, _| {
        panic!("invalid query reached the reader")
    })
    .await;
    let (status, body) = fixture.get(query).await;
    assert_eq!(status, 400);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["error"], message);
}

#[tokio::test]
async fn requires_a_transcript_view_for_every_earlier_page_cursor() {
    rejects_before_dispatch(
        "&beforeOrdinal=10",
        "transcriptViewId query parameter is required for earlier pages",
    )
    .await;
}

#[tokio::test]
async fn rejects_invalid_before_ordinal_values() {
    rejects_before_dispatch(
        "&beforeOrdinal=abc",
        "beforeOrdinal must be a positive integer",
    )
    .await;
}

#[tokio::test]
async fn rejects_invalid_limit_values_instead_of_silently_defaulting_them() {
    rejects_before_dispatch("&limit=not-a-number", "limit must be a positive integer").await;
}

async fn rejects_replaced_view(before: Option<u64>) {
    let fixture = Fixture::new(false, async move |query, _| {
        assert_eq!(query.expected_view_id.as_deref(), Some("requested-view"));
        assert_eq!(query.before_ordinal, before);
        Ok(page())
    })
    .await;
    let suffix = match before {
        Some(ordinal) => format!("&beforeOrdinal={ordinal}"),
        None => String::new(),
    };
    let (status, body) = fixture
        .get(&format!("&transcriptViewId=requested-view{suffix}"))
        .await;
    assert_eq!(status, 409);
    assert_eq!(body["errorCode"], "STALE_TRANSCRIPT_VIEW");
    assert!(body.get("messages").is_none());
}

async fn stale_view_reply(
    read: impl AsyncFn(RawMessagesQuery, &CancellationToken) -> PageResult + 'static,
) -> (StatusCode, HeaderMap, String) {
    let fixture = Fixture::new(false, read).await;
    let reply = fixture
        .reply("&transcriptViewId=requested-view", CancellationToken::new())
        .await;
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (
        reply.status(),
        reply.headers().clone(),
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn stale_view_refusals_keep_their_reply_bytes_status_and_headers() {
    let replaced = stale_view_reply(async |_, _| Ok(page())).await;
    let reported = stale_view_reply(async |query, _| {
        Err(LedgerError::StaleView {
            chat_id: CHAT.into(),
            requested_view_id: query.expected_view_id.unwrap(),
            current_view_id: VIEW.into(),
        }
        .into())
    })
    .await;
    for (status, headers, body) in [replaced, reported] {
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(headers.len(), 1, "{headers:?}");
        assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
        assert_eq!(
            body,
            r#"{"success":false,"error":"Transcript view changed while paging","errorCode":"STALE_TRANSCRIPT_VIEW","retryable":false}"#
        );
    }
}

#[tokio::test]
async fn rejects_a_page_from_a_transcript_view_other_than_the_requested_view() {
    rejects_replaced_view(Some(10)).await;
}

#[tokio::test]
async fn rejects_a_newest_page_refresh_from_a_replaced_transcript_view() {
    rejects_replaced_view(None).await;
}

#[tokio::test]
async fn a_fenced_resend_after_a_successful_page_returns_a_sanitized_retryable_error() {
    let fixture = Fixture::with_resends(
        false,
        async |query, _| {
            assert_eq!(query.limit, 1);
            Ok(page())
        },
        Rc::new(create_logger("routes:chats")),
        Rc::new(|chat| {
            assert_eq!(chat, CHAT);
            Ok(Box::new(|view, _| {
                Box::pin(async move {
                    assert_eq!(view, VIEW);
                    let fence = LedgerError::Fenced {
                        chat_id: CHAT.into(),
                        cause: std::io::Error::other("private resend failure").into(),
                    };
                    Err(TranscriptHistoryReadError::from_resend(fence.into()))
                })
            }))
        }),
    )
    .await;
    let reply = fixture.reply("&limit=1", CancellationToken::new()).await;
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.headers().len(), 1);
    assert_eq!(
        reply.headers()[CONTENT_TYPE],
        "application/json;charset=utf-8"
    );
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    assert_eq!(bytes.as_ref(), br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#);
}

#[tokio::test]
async fn returns_a_typed_fenced_ledger_state_instead_of_an_empty_complete_page() {
    let fixture = Fixture::new(false, async |_, _| {
        Err(TranscriptHistoryUnavailableError::new("LEDGER_FENCED", false, None).into())
    })
    .await;
    let (status, body) = fixture.get("").await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({"historyState":{"kind":"degraded","errorCode":"LEDGER_FENCED","retryable":false},
            "chatId":CHAT,"messages":[]}),
    );
}

#[tokio::test]
async fn sanitizes_a_retryable_adoption_failure() {
    let fixture = Fixture::new(false, async |_, _| {
        Err(AgentIntegrationError::new(
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
            "Cannot open /synthetic/private/chat.jsonl",
            true,
            None,
        )
        .into())
    })
    .await;
    let (status, body) = fixture.get("").await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        json!({"success":false,"errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":true,
            "error":TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE}),
    );
}

#[tokio::test]
async fn forwarded_reads_answer_like_http_reads() {
    let fixture = Fixture::new(false, async |_, signal| {
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        Ok(page())
    })
    .await;
    let client_closed = StatusCode::from_u16(499).unwrap();
    for (suffix, cancelled, status) in [
        ("", false, StatusCode::OK),
        ("&limit=2&limit=5", false, StatusCode::OK),
        ("&chatId=1000000000000009&limit=3", false, StatusCode::OK),
        ("&limit=not-a-number", false, StatusCode::BAD_REQUEST),
        ("&beforeOrdinal=10", false, StatusCode::BAD_REQUEST),
        ("", true, client_closed),
    ] {
        let signal = || {
            let signal = CancellationToken::new();
            if cancelled {
                signal.cancel();
            }
            signal
        };
        let http = fixture.get_with_signal(suffix, signal()).await;
        assert_eq!(http.0, status, "{suffix} {}", http.1);
        assert_eq!(
            fixture.get_forwarded(suffix, signal()).await,
            http,
            "{suffix}"
        );
    }
}

#[tokio::test]
async fn direct_read_of_a_known_foreign_chat_keeps_lists_scoped_to_origin() {
    use garcon_contract::script_permissions::{
        CliPermissionKey, CliPermissionValue, CliTargetScope, EffectiveCliPermissions,
    };

    let fixture = Fixture::new(false, async |_, _| Ok(page())).await;
    let origin = "11111111-1111-4111-8111-111111111111";
    for (scope, expected) in [
        (CliTargetScope::ThisExecutor, StatusCode::NOT_FOUND),
        (CliTargetScope::AllExecutors, StatusCode::OK),
    ] {
        let context = HttpRouteContext::delegated(origin.into(), || Ok(())).with_cli_permissions(
            EffectiveCliPermissions {
                scope,
                rules: [(CliPermissionKey::Transcripts, CliPermissionValue::Allow)].into(),
                allows_management: false,
            },
        );
        assert_eq!(context.chat_list_access().executor_id, Some(origin));
        let (status, _) = fixture
            .read_window_forwarded(&json!({"chatId":CHAT}), CancellationToken::new(), context)
            .await;
        assert_eq!(status, expected);
    }
}

#[tokio::test]
async fn forwarded_and_http_read_windows_answer_alike() {
    let fixture = Fixture::new(false, async |_, _| Ok(page())).await;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    for (body, signal, status) in [
        (json!({"chatId":CHAT}), CancellationToken::new(), 200),
        (
            json!({"chatId":"1000000000000009"}),
            CancellationToken::new(),
            404,
        ),
        (
            json!({"chatId":CHAT,"before":1}),
            CancellationToken::new(),
            400,
        ),
        (
            json!({"chatId":CHAT,"limit":"synthetic"}),
            CancellationToken::new(),
            400,
        ),
        (
            json!({"chatId":CHAT,"pad":"x".repeat(64 * 1024)}),
            CancellationToken::new(),
            413,
        ),
        (json!({"chatId":CHAT}), cancelled, 499),
    ] {
        let http = fixture.read_window(&body, signal.clone()).await;
        assert_eq!(http.0, status, "{body}");
        assert_eq!(
            fixture
                .read_window_forwarded(
                    &body,
                    signal,
                    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
                )
                .await,
            http,
            "{body}"
        );
    }
}

#[tokio::test]
async fn stale_view_text_does_not_trigger_a_stale_response() {
    let fixture = Fixture::new(false, async |_, _| {
        Err(std::io::Error::other(
            LedgerError::StaleView {
                chat_id: CHAT.into(),
                requested_view_id: "old".into(),
                current_view_id: "new".into(),
            }
            .to_string(),
        )
        .into())
    })
    .await;
    let (status, body) = fixture.get("").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["errorCode"], "INTERNAL_ERROR");
}
