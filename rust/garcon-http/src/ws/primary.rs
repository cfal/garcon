//! Session requests from the controller's primary browser WebSocket.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;
use std::rc::Rc;

use bytes::Bytes;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::terminal::parse_terminal_stream_client_message;
use garcon_contract::ws_events::{
    ChatProcessingSnapshotResult, ClientRequestErrorCode, ClientRequestErrorMessage,
    ReconnectStateMessage, SessionWsMessage, WsFaultMessage, WsPongMessage,
};
use garcon_contract::ws_protocol::is_terminal_stream_client_message_type;
use garcon_contract::ws_requests::{
    ChatReloadCancelRequest, ChatReloadRequest, ChatSubscribeRequest, ClientWsMessage,
    ReconnectStateQueryRequest, parse_client_ws_message,
};
use garcon_js::{Clock, json, to_iso_string};
use serde::Serialize;
use serde_json::Value;

use crate::http_route::log_unported;

use super::server_sockets::{BrowserCloseDiagnostic, PrimaryRequests};
use super::terminal_stream::TerminalStreams;
use super::{chat_session_state::BrowserChatServices, primary_delivery::PrimaryPeer};

const CHAT_LOG_SCOPE: &str = "ws:chat";

pub(super) struct PrimaryHandler {
    instance_id: String,
    clock: Rc<dyn Clock>,
    unported_log: Option<PathBuf>,
    chat_services: Option<BrowserChatServices>,
    terminal_streams: Option<TerminalStreams>,
    activities: Option<Rc<ActivityTracker>>,
    logger: ScopedLogger,
    chat_logger: Rc<dyn Logger>,
}

impl PrimaryHandler {
    pub(super) fn new(
        instance_id: String,
        clock: Rc<dyn Clock>,
        unported_log: Option<PathBuf>,
    ) -> Self {
        Self {
            instance_id,
            clock,
            unported_log,
            chat_services: None,
            terminal_streams: None,
            activities: None,
            logger: create_logger("ws:primary"),
            chat_logger: Rc::new(create_logger(CHAT_LOG_SCOPE)),
        }
    }

    pub(super) fn with_chat_services(mut self, chat: BrowserChatServices) -> Self {
        self.chat_services = Some(chat);
        self
    }

    pub(super) fn with_terminal_streams(mut self, terminals: TerminalStreams) -> Self {
        self.terminal_streams = Some(terminals);
        self
    }

    pub(super) fn with_activity_tracker(mut self, activities: Rc<ActivityTracker>) -> Self {
        self.activities = Some(activities);
        self
    }

    #[cfg(test)]
    pub(super) fn with_chat_log_sink(
        mut self,
        sink: impl garcon_base::log::Sink + 'static,
    ) -> Self {
        self.chat_logger = Rc::new(ScopedLogger::with_sink(
            CHAT_LOG_SCOPE,
            garcon_base::log::LogLevel::Info,
            sink,
        ));
        self
    }

    #[cfg(test)]
    async fn reply(&self, input: &[u8]) -> Option<Reply> {
        let Ok(raw) = json::parse(&String::from_utf8_lossy(input)) else {
            return Some(Reply::fault("Malformed JSON"));
        };
        self.reply_raw(&raw, None).await
    }

    async fn reply_raw(&self, raw: &Value, peer: Option<&Rc<PrimaryPeer>>) -> Option<Reply> {
        if is_terminal_stream_client_message_type(&raw["type"])
            && let Some(request_type) = raw["type"].as_str()
        {
            return Some(Reply::unported(request_type, None, None));
        }
        let request = match parse_client_ws_message(raw) {
            Ok(Some(request)) => request,
            Ok(None) => return malformed_request(raw),
            Err(error) => return Some(Reply::fault(error.to_string())),
        };
        match request {
            ClientWsMessage::WsPing(request) => {
                let id = nonempty(request.client_request_id)?;
                let server_time = match to_iso_string(self.clock.now_ms()) {
                    Ok(time) => time,
                    Err(error) => return Some(Reply::fault(error.to_string())),
                };
                let processing = self
                    .chat_services
                    .as_ref()
                    .map_or_else(empty_processing, |chat| {
                        chat.session_state.processing_snapshot()
                    });
                Some(Reply::new(SessionWsMessage::WsPong(WsPongMessage::new(
                    id,
                    request.sent_at,
                    server_time,
                    processing,
                    self.instance_id.clone(),
                ))))
            }
            ClientWsMessage::ReconnectStateQuery(request) => {
                if let Some(chat) = &self.chat_services {
                    return Some(
                        match chat
                            .session_state
                            .reconnect(&request, &self.instance_id)
                            .await
                        {
                            Ok(payload) => Reply::encoded(payload),
                            Err(error) => Reply::new(error),
                        },
                    );
                }
                if !request.control_chat_ids.is_empty() {
                    return Some(Reply::unported(
                        ReconnectStateQueryRequest::TYPE,
                        request.client_request_id,
                        None,
                    ));
                }
                Some(Reply::new(SessionWsMessage::ReconnectState(
                    ReconnectStateMessage::new(
                        empty_processing(),
                        Vec::new(),
                        self.instance_id.clone(),
                        request.client_request_id,
                    ),
                )))
            }
            ClientWsMessage::ChatSubscribe(request) => {
                let ty = ChatSubscribeRequest::TYPE;
                let id = nonempty(request.client_request_id.clone());
                let Some(chat_id) = nonempty(request.chat_id.clone()) else {
                    return Some(missing_chat(ty, id));
                };
                let Some(id) = id else {
                    return Some(Reply::fault("chat-subscribe requires a clientRequestId"));
                };
                if let Some(chat) = &self.chat_services {
                    return Some(
                        match chat.subscriptions.subscribe(&request, &id, &chat_id).await {
                            Ok(payload) => Reply::encoded(payload),
                            Err(error) => Reply::new(SessionWsMessage::ClientRequestError(error)),
                        },
                    );
                }
                Some(Reply::unported(ty, Some(id), Some(chat_id)))
            }
            ClientWsMessage::ChatReload(request) => {
                let ty = ChatReloadRequest::TYPE;
                let id = nonempty(request.client_request_id);
                let Some(chat_id) = nonempty(request.chat_id) else {
                    return Some(missing_chat(ty, id));
                };
                let id = id?;
                if let Some((peer, reload)) = peer.zip(
                    self.chat_services
                        .as_ref()
                        .and_then(|chat| chat.reload.as_ref()),
                ) {
                    reload.reload(peer, id, chat_id).await;
                    return None;
                }
                Some(Reply::unported(ty, Some(id), Some(chat_id)))
            }
            ClientWsMessage::ChatReloadCancel(request) => {
                let Some(chat_id) = nonempty(request.chat_id) else {
                    return Some(missing_chat(ChatReloadCancelRequest::TYPE, None));
                };
                if let Some((peer, reload)) = peer.zip(
                    self.chat_services
                        .as_ref()
                        .and_then(|chat| chat.reload.as_ref()),
                ) && let Some(id) = nonempty(request.reload_request_id)
                {
                    reload.cancel(peer, &chat_id, &id);
                }
                None
            }
        }
    }

    async fn handle_raw(&self, peer: &Rc<PrimaryPeer>, raw: &Value) -> Option<Reply> {
        if let Some(terminals) = &self.terminal_streams
            && is_terminal_stream_client_message_type(&raw["type"])
        {
            terminals
                .message(peer, parse_terminal_stream_client_message(raw))
                .await;
            return None;
        }
        self.reply_raw(raw, Some(peer)).await
    }
}

fn activity_message_type(raw: &Value) -> &str {
    raw["type"]
        .as_str()
        .filter(|name| {
            matches!(name.as_bytes(), [first, rest @ ..] if first.is_ascii_lowercase()
                && rest.len() < 64
                && rest.iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-'))
        })
        .unwrap_or("unknown")
}

#[async_trait::async_trait(?Send)]
impl PrimaryRequests for PrimaryHandler {
    async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
        let reply = match json::parse(&String::from_utf8_lossy(&bytes)) {
            Ok(raw) => {
                let handle = self.handle_raw(peer, &raw);
                if let Some(activities) = &self.activities {
                    activities
                        .with_activity(&format!("ws {}", activity_message_type(&raw)), handle)
                        .await
                } else {
                    handle.await
                }
            }
            Err(_) => Some(Reply::fault("Malformed JSON")),
        };
        let Some(reply) = reply else {
            return;
        };
        match reply.encode() {
            Ok(bytes) => {
                peer.send(bytes);
            }
            Err(error) => self.logger.error(&format!(
                "Could not encode browser WebSocket reply: {error}"
            )),
        }
        if let (Some(path), Some(request_type)) = (&self.unported_log, reply.unported.as_deref())
            && let Err(error) = log_unported(path, "WS", request_type).await
        {
            self.logger
                .error(&format!("Could not write the unported route log: {error}"));
        }
    }

    fn closed(&self, peer: &Rc<PrimaryPeer>, close: BrowserCloseDiagnostic) {
        // The chat diagnostic is written even when terminal cleanup panics; the
        // panic then continues, as the original's finally rethrows.
        let cleanup = catch_unwind(AssertUnwindSafe(|| {
            if let Some(terminals) = &self.terminal_streams {
                terminals.closed(peer);
            }
        }));
        let reason = if close.reason.is_empty() {
            String::new()
        } else {
            format!("({})", close.reason)
        };
        self.chat_logger.info(&format!(
            "ws: chat client disconnected {} {reason}",
            close.code
        ));
        if let Err(panic) = cleanup {
            resume_unwind(panic);
        }
    }

    fn drained(&self, peer: &Rc<PrimaryPeer>) {
        if let Some(terminals) = &self.terminal_streams {
            terminals.drained(peer);
        }
    }
}

fn empty_processing() -> ChatProcessingSnapshotResult {
    ChatProcessingSnapshotResult::Snapshot { chats: Vec::new() }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

fn missing_chat(request_type: &str, id: Option<String>) -> Reply {
    let message = format!("Missing chatId for \"{request_type}\"");
    match id {
        Some(id) => Reply::request_error(
            id,
            request_type,
            ClientRequestErrorCode::MissingChatId,
            message,
            None,
        ),
        None => Reply::fault(message),
    }
}

fn malformed_request(raw: &Value) -> Option<Reply> {
    let ty = ChatSubscribeRequest::TYPE;
    if raw.get("type").and_then(Value::as_str) != Some(ty) {
        return None;
    }
    let field = |name| {
        raw.get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let Some(id) = field("clientRequestId") else {
        return Some(Reply::fault("chat-subscribe requires a clientRequestId"));
    };
    let Some(chat_id) = field("chatId") else {
        return Some(missing_chat(ty, Some(id)));
    };
    Some(Reply::request_error(
        id,
        ty,
        ClientRequestErrorCode::RequestValidationFailed,
        "Invalid chat-subscribe request",
        Some(chat_id),
    ))
}

struct Reply {
    message: ReplyMessage,
    unported: Option<String>,
}

enum ReplyMessage {
    Session(SessionWsMessage),
    Encoded(Bytes),
}

impl Reply {
    fn new(message: SessionWsMessage) -> Self {
        Self {
            message: ReplyMessage::Session(message),
            unported: None,
        }
    }

    fn encoded(payload: Bytes) -> Self {
        Self {
            message: ReplyMessage::Encoded(payload),
            unported: None,
        }
    }

    fn fault(message: impl Into<String>) -> Self {
        Self::new(SessionWsMessage::WsFault(WsFaultMessage::new(
            message.into(),
        )))
    }

    fn request_error(
        id: String,
        request_type: &str,
        code: ClientRequestErrorCode,
        message: impl Into<String>,
        chat_id: Option<String>,
    ) -> Self {
        Self::new(SessionWsMessage::ClientRequestError(
            ClientRequestErrorMessage::new(
                id,
                request_type.into(),
                code,
                message.into(),
                false,
                chat_id,
            ),
        ))
    }

    fn unported(request_type: &str, id: Option<String>, chat_id: Option<String>) -> Self {
        let mut reply = if let Some(id) = id {
            Self::request_error(
                id,
                request_type,
                ClientRequestErrorCode::InternalError,
                "not ported",
                chat_id,
            )
        } else {
            Self::fault("not ported")
        };
        reply.unported = Some(request_type.into());
        reply
    }

    fn encode(&self) -> serde_json::Result<Bytes> {
        #[derive(Serialize)]
        struct Marked<'a> {
            #[serde(flatten)]
            message: &'a SessionWsMessage,
            #[serde(rename = "garconRsUnported")]
            unported: bool,
        }
        let message = match &self.message {
            ReplyMessage::Session(message) => message,
            ReplyMessage::Encoded(payload) => return Ok(payload.clone()),
        };
        let bytes = if self.unported.is_some() {
            json::to_vec(&Marked {
                message,
                unported: true,
            })
        } else {
            json::to_vec(message)
        }?;
        Ok(Bytes::from(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::{ChatSessionState, ChatSubscriptions};
    use garcon_js::ManualClock;
    use serde_json::json;

    #[test]
    fn uses_bounded_replay_pages_without_the_temporary_slow_replay_watchdog() {
        for source in [
            include_str!("chat_subscribe.rs"),
            include_str!("primary.rs"),
        ] {
            let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            assert!(!production.contains("SLOW_REPLAY_WARNING_MS"));
            assert!(!production.contains("watch_slow_replay"));
            assert!(!production.contains("chat-subscribe replay is still pending"));
        }
    }

    #[test]
    fn stall_labels_only_include_protocol_shaped_message_types() {
        assert_eq!(
            activity_message_type(&json!({"type": "ws-ping"})),
            "ws-ping"
        );
        for name in ["", "secret/path", "  path", "UPPERCASE", &"a".repeat(65)] {
            assert_eq!(activity_message_type(&json!({"type": name})), "unknown");
        }
        assert_eq!(activity_message_type(&json!([])), "unknown");
    }

    async fn reply(request: &str) -> Option<Value> {
        let handler = PrimaryHandler::new(
            "controller-instance".into(),
            Rc::new(ManualClock::new(1000)),
            None,
        );
        let bytes = handler.reply(request.as_bytes()).await?.encode().unwrap();
        Some(json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn answers_heartbeat_and_returns_an_authoritative_empty_reconnect_snapshot() {
        let processing = json!({"outcome":"snapshot","chats":[]});
        assert_eq!(
            reply(r#"{"type":"ws-ping","clientRequestId":"ping","sentAt":1.5}"#).await,
            Some(json!({
                "type":"ws-pong","clientRequestId":"ping","sentAt":1.5,
                "serverTime":"1970-01-01T00:00:01.000Z","processing":processing,
                "serverInstanceId":"controller-instance",
            })),
        );
        assert_eq!(
            reply(
                r#"{"type":"reconnect-state-query","clientRequestId":"sync","controlChatIds":[" " , 5]}"#
            ).await,
            Some(json!({
                "type":"reconnect-state","clientRequestId":"sync","processing":processing,
                "controlResults":[],"serverInstanceId":"controller-instance",
            })),
        );
        let uncorrelated = reply(r#"{"type":"reconnect-state-query"}"#).await.unwrap();
        assert!(uncorrelated.get("clientRequestId").is_none());
    }

    #[tokio::test]
    async fn correlates_invalid_chat_ids_and_keeps_uncorrelatable_faults_global() {
        for ty in ["chat-subscribe", "chat-reload"] {
            for chat_id in [None, Some(Value::Null), Some(json!("")), Some(json!(123))] {
                for cursor in [false, true] {
                    let mut request = json!({"type":ty, "clientRequestId":"missing"});
                    if let Some(chat_id) = &chat_id {
                        request["chatId"] = chat_id.clone();
                    }
                    if cursor {
                        request["transcriptViewId"] = json!("view-1");
                        request["afterOrdinal"] = json!(0);
                    }
                    assert_eq!(
                        reply(&request.to_string()).await,
                        Some(json!({
                            "type":"client-request-error", "clientRequestId":"missing",
                            "requestType":ty, "code":"MISSING_CHAT_ID", "retryable":false,
                            "message":format!("Missing chatId for {ty:?}"),
                        })),
                    );
                }
            }
            let request = json!({"type":ty});
            let fault = reply(&request.to_string()).await.unwrap();
            assert_eq!(fault["type"], "ws-fault");
            assert!(fault.get("clientRequestId").is_none());
        }
        let fault = reply(r#"{"type":"chat-reload-cancel","reloadRequestId":"target"}"#)
            .await
            .unwrap();
        assert_eq!(fault["type"], "ws-fault");
        assert!(fault.get("clientRequestId").is_none());
    }

    #[tokio::test]
    async fn separates_validation_errors_from_unsupported_chat_requests() {
        for (request, expected) in [
            (
                r#"{"type":"chat-subscribe","clientRequestId":"req","chatId":"chat","afterOrdinal":-1}"#,
                json!({
                    "type":"client-request-error","clientRequestId":"req","requestType":"chat-subscribe",
                    "code":"REQUEST_VALIDATION_FAILED","message":"Invalid chat-subscribe request",
                    "retryable":false,"chatId":"chat",
                }),
            ),
            (
                r#"{"type":"chat-subscribe","clientRequestId":"req","chatId":5}"#,
                json!({
                    "type":"client-request-error","clientRequestId":"req","requestType":"chat-subscribe",
                    "code":"MISSING_CHAT_ID","message":"Missing chatId for \"chat-subscribe\"","retryable":false,
                }),
            ),
            (
                r#"{"type":"chat-subscribe","chatId":"chat","afterOrdinal":0,"transcriptViewId":"view"}"#,
                json!({
                    "type":"ws-fault","error":"chat-subscribe requires a clientRequestId",
                }),
            ),
            (
                r#"{"type":"chat-reload-cancel","clientRequestId":"ignored","reloadRequestId":"target"}"#,
                json!({
                    "type":"ws-fault","error":"Missing chatId for \"chat-reload-cancel\"",
                }),
            ),
            (
                r#"{"type":"chat-reload","clientRequestId":"req","chatId":"chat"}"#,
                json!({
                    "type":"client-request-error","clientRequestId":"req","requestType":"chat-reload",
                    "code":"INTERNAL_ERROR","message":"not ported","retryable":false,"chatId":"chat",
                    "garconRsUnported":true,
                }),
            ),
            (
                r#"{"type":"reconnect-state-query","controlChatIds":["chat"]}"#,
                json!({
                    "type":"ws-fault","error":"not ported","garconRsUnported":true,
                }),
            ),
        ] {
            assert_eq!(reply(request).await, Some(expected), "{request}");
        }
    }

    #[tokio::test]
    async fn uses_chat_ports_when_composed_and_keeps_the_subscribe_marker_without_them() {
        struct Chat;

        #[async_trait::async_trait(?Send)]
        impl ChatSubscriptions for Chat {
            async fn subscribe(
                &self,
                request: &ChatSubscribeRequest,
                id: &str,
                chat_id: &str,
            ) -> Result<Bytes, ClientRequestErrorMessage> {
                assert_eq!(request.transcript_view_id, "view");
                assert_eq!(request.after_ordinal, 11);
                assert_eq!(request.through_ordinal, Some(20));
                Err(ClientRequestErrorMessage::new(
                    id.into(),
                    ChatSubscribeRequest::TYPE.into(),
                    ClientRequestErrorCode::StaleTranscriptView,
                    "stale view".into(),
                    false,
                    Some(chat_id.into()),
                ))
            }
        }

        #[async_trait::async_trait(?Send)]
        impl ChatSessionState for Chat {
            fn processing_snapshot(&self) -> ChatProcessingSnapshotResult {
                ChatProcessingSnapshotResult::Unavailable
            }

            async fn reconnect(
                &self,
                request: &ReconnectStateQueryRequest,
                server_instance_id: &str,
            ) -> Result<Bytes, SessionWsMessage> {
                assert_eq!(request.control_chat_ids, ["chat"]);
                Ok(serde_json::to_vec(&ReconnectStateMessage::new(
                    self.processing_snapshot(),
                    vec![],
                    server_instance_id.into(),
                    request.client_request_id.clone(),
                ))
                .unwrap()
                .into())
            }
        }

        let request = br#"{"type":"chat-subscribe","clientRequestId":"request",
            "chatId":"chat","transcriptViewId":"view","afterOrdinal":11,"throughOrdinal":20}"#;
        let handler = PrimaryHandler::new(
            "controller-instance".into(),
            Rc::new(ManualClock::new(1000)),
            None,
        );
        let reply = handler.reply(request).await.unwrap();
        assert_eq!(reply.unported.as_deref(), Some("chat-subscribe"));
        let handler = handler.with_chat_services(BrowserChatServices {
            subscriptions: Rc::new(Chat),
            session_state: Rc::new(Chat),
            reload: None,
        });
        let reply = handler.reply(request).await.unwrap();
        assert_eq!(reply.unported, None);
        let value: Value = json::from_slice(&reply.encode().unwrap()).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "client-request-error", "requestType": "chat-subscribe",
                "clientRequestId": "request", "chatId": "chat",
                "code": "STALE_TRANSCRIPT_VIEW", "message": "stale view", "retryable": false,
            })
        );
        for (request, expected_type) in [
            (
                r#"{"type":"ws-ping","clientRequestId":"ping","sentAt":0}"#,
                "ws-pong",
            ),
            (
                r#"{"type":"reconnect-state-query","clientRequestId":"reconnect","controlChatIds":["chat"]}"#,
                "reconnect-state",
            ),
        ] {
            let reply = handler.reply(request.as_bytes()).await.unwrap();
            assert!(reply.unported.is_none());
            let value: Value = json::from_slice(&reply.encode().unwrap()).unwrap();
            assert_eq!(value["type"], expected_type);
            assert_eq!(value["processing"], json!({"outcome":"unavailable"}));
            assert_eq!(value["serverInstanceId"], "controller-instance");
        }
    }

    #[tokio::test]
    async fn rejects_a_replay_request_when_its_response_is_dropped_by_the_socket() {
        use std::cell::RefCell;

        use crate::websocket_auth::{BrowserClose, BrowserPrincipal};
        use crate::websocket_capacity::WebSocketAdmissionController;
        use crate::ws::transport::{PrimaryTransport, SendResult};
        use crate::ws::{BrowserChatServices, primary_delivery::PrimarySocketDelivery};

        struct Replay(RefCell<Vec<(String, String, u64)>>);

        #[async_trait::async_trait(?Send)]
        impl ChatSubscriptions for Replay {
            async fn subscribe(
                &self,
                request: &ChatSubscribeRequest,
                id: &str,
                chat_id: &str,
            ) -> Result<Bytes, ClientRequestErrorMessage> {
                self.0.borrow_mut().push((
                    chat_id.into(),
                    request.transcript_view_id.clone(),
                    request.after_ordinal,
                ));
                Ok(Bytes::from(format!(
                    r#"{{"type":"chat-subscribed","clientRequestId":"{id}"}}"#
                )))
            }
        }

        struct Unused;

        #[async_trait::async_trait(?Send)]
        impl ChatSessionState for Unused {
            fn processing_snapshot(&self) -> ChatProcessingSnapshotResult {
                unreachable!()
            }

            async fn reconnect(
                &self,
                _: &ReconnectStateQueryRequest,
                _: &str,
            ) -> Result<Bytes, SessionWsMessage> {
                unreachable!()
            }
        }

        struct ClosedSocket(RefCell<Vec<Value>>);

        impl PrimaryTransport for ClosedSocket {
            fn send(&self, payload: Bytes) -> SendResult {
                self.0
                    .borrow_mut()
                    .push(json::from_slice(&payload).unwrap());
                SendResult::Dropped
            }

            fn buffered_amount(&self) -> usize {
                0
            }
            fn close(&self, _: BrowserClose) {}
            fn terminate(&self) {}
        }

        let replay = Rc::new(Replay(RefCell::default()));
        let handler = PrimaryHandler::new(
            "controller-instance".into(),
            Rc::new(ManualClock::new(1000)),
            None,
        )
        .with_chat_services(BrowserChatServices {
            subscriptions: replay.clone(),
            session_state: Rc::new(Unused),
            reload: None,
        });
        let socket = Rc::new(ClosedSocket(RefCell::default()));
        let peer = PrimarySocketDelivery::new(1024).add(
            WebSocketAdmissionController::new(1)
                .unwrap()
                .try_reserve(uuid::Uuid::nil())
                .unwrap(),
            BrowserPrincipal::Local,
            socket.clone(),
        );
        assert!(peer.is_open());
        handler
            .message(
                &peer,
                Bytes::from_static(
                    br#"{"type":"chat-subscribe","chatId":"123","clientRequestId":"req-sub-dropped",
                        "transcriptViewId":"view-1","afterOrdinal":10}"#,
                ),
            )
            .await;
        assert_eq!(
            *replay.0.borrow(),
            [("123".to_owned(), "view-1".to_owned(), 10)]
        );
        assert_eq!(
            *socket.0.borrow(),
            [json!({"type":"chat-subscribed","clientRequestId":"req-sub-dropped"})]
        );
        // A reply the socket drops ends the peer, which is how the request is rejected.
        assert!(!peer.is_open());
    }

    #[tokio::test]
    async fn faults_for_malformed_json_and_does_not_reply_to_ignored_requests() {
        assert_eq!(
            reply("{").await,
            Some(json!({"type":"ws-fault","error":"Malformed JSON"}))
        );
        assert_eq!(
            reply("null").await,
            Some(
                json!({"type":"ws-fault","error":"null is not an object (evaluating 'data.type')"})
            )
        );
        for request in [
            "\"\"",
            r#"{"type":"unknown","clientRequestId":"ignored"}"#,
            r#"{"type":"ws-ping","clientRequestId":""}"#,
            r#"{"type":"ws-ping","clientRequestId":42}"#,
            r#"{"type":"chat-reload","chatId":"chat"}"#,
            r#"{"type":"chat-reload-cancel","chatId":"chat","reloadRequestId":"inactive"}"#,
        ] {
            assert_eq!(reply(request).await, None, "{request}");
        }
    }
}
