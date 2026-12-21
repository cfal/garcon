use std::rc::Rc;

use bytes::Bytes;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::panic_containment::contain_sync;
use garcon_contract::browser::{BROWSER_STREAM_CLIENT_MESSAGE_TYPES, BrowserStreamClientMessage};
use garcon_contract::ws_events::{
    ClientRequestErrorCode, ClientRequestErrorMessage, SessionWsMessage, WsFaultMessage,
    WsPongMessage,
};
use garcon_contract::ws_protocol::BrowserPreviewControlClientMessage;
use garcon_contract::ws_requests::{
    ChatReloadCancelRequest, ChatReloadRequest, ChatSubscribeRequest, ClientWsMessage,
    parse_client_ws_message,
};
use garcon_js::{Clock, json, to_iso_string};
use serde::Deserialize;
use serde_json::Value;

use super::server_sockets::{BrowserCloseDiagnostic, PrimaryRequests};
use super::terminal_requests::read_browser_terminal_message;
use super::terminal_stream::TerminalStreams;
use super::{chat_session_state::BrowserChatServices, primary_delivery::PrimaryPeer};
use crate::browser_hub::BrowserHub;

const CHAT_LOG_SCOPE: &str = "ws:chat";

pub(super) struct PrimaryHandler {
    instance_id: String,
    clock: Rc<dyn Clock>,
    chat_services: BrowserChatServices,
    terminal_streams: TerminalStreams,
    browser: Option<Rc<BrowserHub>>,
    activities: Rc<ActivityTracker>,
    logger: ScopedLogger,
    chat_logger: Rc<dyn Logger>,
}

impl PrimaryHandler {
    pub(super) fn new(
        instance_id: String,
        clock: Rc<dyn Clock>,
        chat_services: BrowserChatServices,
        terminal_streams: TerminalStreams,
        activities: Rc<ActivityTracker>,
    ) -> Self {
        Self {
            instance_id,
            clock,
            chat_services,
            terminal_streams,
            browser: None,
            activities,
            logger: create_logger("ws:primary"),
            chat_logger: Rc::new(create_logger(CHAT_LOG_SCOPE)),
        }
    }

    pub(super) fn with_browser_hub(mut self, browser: Rc<BrowserHub>) -> Self {
        self.browser = Some(browser);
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
                let processing = self.chat_services.session_state.processing_snapshot();
                Some(Reply::new(SessionWsMessage::WsPong(WsPongMessage::new(
                    id,
                    request.sent_at,
                    server_time,
                    processing,
                    self.instance_id.clone(),
                ))))
            }
            ClientWsMessage::ReconnectStateQuery(request) => Some(
                match self
                    .chat_services
                    .session_state
                    .reconnect(&request, &self.instance_id)
                    .await
                {
                    Ok(payload) => Reply::encoded(payload),
                    Err(error) => Reply::new(error),
                },
            ),
            ClientWsMessage::ChatSubscribe(request) => {
                let ty = ChatSubscribeRequest::TYPE;
                let id = nonempty(request.client_request_id.clone());
                let Some(chat_id) = nonempty(request.chat_id.clone()) else {
                    return Some(missing_chat(ty, id));
                };
                let Some(id) = id else {
                    return Some(Reply::fault("chat-subscribe requires a clientRequestId"));
                };
                Some(
                    match self
                        .chat_services
                        .subscriptions
                        .subscribe(&request, &id, &chat_id)
                        .await
                    {
                        Ok(payload) => Reply::encoded(payload),
                        Err(error) => Reply::new(SessionWsMessage::ClientRequestError(error)),
                    },
                )
            }
            ClientWsMessage::ChatReload(request) => {
                let ty = ChatReloadRequest::TYPE;
                let id = nonempty(request.client_request_id);
                let Some(chat_id) = nonempty(request.chat_id) else {
                    return Some(missing_chat(ty, id));
                };
                let id = id?;
                let (peer, reload) = peer.zip(self.chat_services.reload.as_ref())?;
                reload.reload(peer, id, chat_id).await;
                None
            }
            ClientWsMessage::ChatReloadCancel(request) => {
                let Some(chat_id) = nonempty(request.chat_id) else {
                    return Some(missing_chat(ChatReloadCancelRequest::TYPE, None));
                };
                if let Some((peer, reload)) = peer.zip(self.chat_services.reload.as_ref())
                    && let Some(id) = nonempty(request.reload_request_id)
                {
                    reload.cancel(peer, &chat_id, &id);
                }
                None
            }
        }
    }

    async fn handle_raw(&self, peer: &Rc<PrimaryPeer>, raw: &Value) -> Option<Reply> {
        let kind = super::message_type(raw);
        if kind == Some("browser-preview-ticket-request") {
            let Ok(BrowserPreviewControlClientMessage::BrowserPreviewTicketRequest { request_id }) =
                BrowserPreviewControlClientMessage::deserialize(raw)
            else {
                return Some(Reply::fault("Invalid browser preview ticket request"));
            };
            if !garcon_contract::browser::is_valid_browser_id(&request_id) {
                return Some(Reply::fault("Invalid browser preview ticket request"));
            }
            let message = peer.issue_ticket(&request_id)?;
            return serde_json::to_vec(&message)
                .ok()
                .map(|bytes| Reply::encoded(bytes.into()));
        }
        match read_browser_terminal_message(raw) {
            Ok(Some(message)) => {
                self.terminal_streams.message(peer, Some(message)).await;
                return None;
            }
            Ok(None) => {}
            Err(error) if error.is_unsupported_shape() => {
                return Some(Reply::fault("Internal server error"));
            }
            Err(_) => {
                self.terminal_streams.message(peer, None).await;
                return None;
            }
        }
        if kind.is_some_and(|name| BROWSER_STREAM_CLIENT_MESSAGE_TYPES.contains(&name)) {
            if let Some(browser) = &self.browser {
                browser
                    .message(peer, BrowserStreamClientMessage::deserialize(raw).ok())
                    .await;
            }
            return None;
        }
        self.reply_raw(raw, Some(peer)).await
    }
}

fn activity_message_type(raw: &Value) -> &str {
    super::message_type(raw)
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
                self.activities
                    .with_activity(&format!("ws {}", activity_message_type(&raw)), handle)
                    .await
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
    }

    fn closed(&self, peer: &Rc<PrimaryPeer>, close: BrowserCloseDiagnostic) {
        let cleanup = contain_sync("ws.primary.closed", || {
            self.terminal_streams.closed(peer);
            if let Some(browser) = &self.browser {
                browser.closed(peer);
            }
        });
        let reason = if close.reason.is_empty() {
            String::new()
        } else {
            format!("({})", close.reason)
        };
        self.chat_logger.info(&format!(
            "ws: chat client disconnected {} {reason}",
            close.code
        ));
        if let Err(report) = cleanup {
            report.log(&self.logger, "primary WebSocket close failed");
        }
    }

    fn drained(&self, peer: &Rc<PrimaryPeer>) {
        self.terminal_streams.drained(peer);
    }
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
    if super::message_type(raw) != Some(ty) {
        return None;
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Correlation {
        #[serde(default, deserialize_with = "identifier")]
        client_request_id: Option<String>,
        #[serde(default, deserialize_with = "identifier")]
        chat_id: Option<String>,
    }
    fn identifier<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
        Ok(nonempty(String::deserialize(input).ok()))
    }
    let correlation = Correlation::deserialize(raw).ok()?;
    let Some(id) = correlation.client_request_id else {
        return Some(Reply::fault("chat-subscribe requires a clientRequestId"));
    };
    let Some(chat_id) = correlation.chat_id else {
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

enum Reply {
    Session(SessionWsMessage),
    Encoded(Bytes),
}

impl Reply {
    fn new(message: SessionWsMessage) -> Self {
        Self::Session(message)
    }

    fn encoded(payload: Bytes) -> Self {
        Self::Encoded(payload)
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

    fn encode(&self) -> serde_json::Result<Bytes> {
        match self {
            Self::Session(message) => json::to_vec(message).map(Bytes::from),
            Self::Encoded(payload) => Ok(payload.clone()),
        }
    }
}

#[cfg(test)]
pub(super) fn no_chat_services() -> BrowserChatServices {
    use garcon_contract::{
        ws_events::{ChatProcessingSnapshotResult, ReconnectStateMessage},
        ws_requests::ReconnectStateQueryRequest,
    };

    struct NoChats;

    #[async_trait::async_trait(?Send)]
    impl super::ChatSubscriptions for NoChats {
        async fn subscribe(
            &self,
            _: &ChatSubscribeRequest,
            _: &str,
            _: &str,
        ) -> Result<Bytes, ClientRequestErrorMessage> {
            unreachable!("no chat to subscribe to")
        }
    }

    #[async_trait::async_trait(?Send)]
    impl super::ChatSessionState for NoChats {
        fn processing_snapshot(&self) -> ChatProcessingSnapshotResult {
            ChatProcessingSnapshotResult::Snapshot { chats: Vec::new() }
        }

        async fn reconnect(
            &self,
            request: &ReconnectStateQueryRequest,
            server_instance_id: &str,
        ) -> Result<Bytes, SessionWsMessage> {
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

    let chats = Rc::new(NoChats);
    BrowserChatServices {
        subscriptions: chats.clone(),
        session_state: chats,
        reload: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::{ChatSessionState, ChatSubscriptions};
    use garcon_contract::ws_events::{ChatProcessingSnapshotResult, ReconnectStateMessage};
    use garcon_contract::ws_requests::ReconnectStateQueryRequest;
    use garcon_js::ManualClock;
    use serde_json::json;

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
        assert_eq!(activity_message_type(&json!(["ws-ping"])), "unknown");
        assert_eq!(
            activity_message_type(&json!({"type": ["ws-ping"]})),
            "unknown"
        );
    }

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

    async fn test_handler(chat: BrowserChatServices) -> (tempfile::TempDir, PrimaryHandler) {
        let (root, controller, _) = crate::terminal_controller::tests::stream_fixture().await;
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(1000));
        let handler = PrimaryHandler::new(
            "controller-instance".into(),
            clock.clone(),
            chat,
            TerminalStreams::new(controller, clock),
            Rc::new(ActivityTracker::default()),
        );
        (root, handler)
    }

    async fn reply(request: &str) -> Option<Value> {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, handler) = test_handler(no_chat_services()).await;
                let bytes = handler.reply(request.as_bytes()).await?.encode().unwrap();
                Some(json::from_slice(&bytes).unwrap())
            })
            .await
    }

    #[tokio::test]
    async fn answers_heartbeat_with_the_server_time_and_instance() {
        assert_eq!(
            reply(r#"{"type":"ws-ping","clientRequestId":"ping","sentAt":1.5}"#).await,
            Some(json!({
                "type":"ws-pong","clientRequestId":"ping","sentAt":1.5,
                "serverTime":"1970-01-01T00:00:01.000Z",
                "processing":{"outcome":"snapshot","chats":[]},
                "serverInstanceId":"controller-instance",
            })),
        );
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
    async fn rejects_malformed_chat_requests() {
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
        ] {
            assert_eq!(reply(request).await, Some(expected), "{request}");
        }
    }

    #[tokio::test]
    async fn uses_composed_chat_ports_for_subscribe_and_reconnect() {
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
        let local = tokio::task::LocalSet::new();
        let (_root, handler) = local
            .run_until(test_handler(BrowserChatServices {
                subscriptions: Rc::new(Chat),
                session_state: Rc::new(Chat),
                reload: None,
            }))
            .await;
        let reply = handler.reply(request).await.unwrap();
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
        let local = tokio::task::LocalSet::new();
        let (_root, handler) = local
            .run_until(test_handler(BrowserChatServices {
                subscriptions: replay.clone(),
                session_state: Rc::new(Unused),
                reload: None,
            }))
            .await;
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
