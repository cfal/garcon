//! Browser-owned request identities for the ledger's manual Reload.

use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, hash_map::Entry},
    error::Error,
    future::Future,
    rc::Rc,
    time::Duration,
};

use garcon_base::{
    domain_error::as_domain_error,
    log::{Logger, create_logger},
    panic_containment::contain_future,
};
use garcon_chats::{registry_contracts::CarryOverSegmentRef, store::ChatRegistry};
use garcon_contract::{
    chat_view::TranscriptPage,
    error_codes::ErrorCode,
    ws_events::{
        ChatReloadPhase, ChatReloadProgress, ChatReloadProgressMessage, ChatReloadedMessage,
        ClientRequestErrorCode, ClientRequestErrorMessage, SessionWsMessage,
    },
    ws_requests::ChatReloadRequest,
};
use garcon_js::Number;
use garcon_ledger::{
    reload::{ReloadWorkPanic, TranscriptReloadOptions, TranscriptReloadService},
    sqlite_operations::LedgerResult,
    view_reader::TranscriptViewReader,
};
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

use super::primary_delivery::PrimaryPeer;
use crate::server_event_wiring::ServerEventWiring;

const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
type Requests = RefCell<HashMap<(*const PrimaryPeer, String), ActiveReload>>;

pub struct ChatReloadHandler {
    registry: Rc<ChatRegistry>,
    reload: Rc<TranscriptReloadService<Vec<CarryOverSegmentRef>>>,
    reader: Rc<TranscriptViewReader>,
    events: OnceCell<Rc<ServerEventWiring>>,
    requests: Requests,
}

impl ChatReloadHandler {
    pub async fn drain(&self) {
        self.reload.drain().await;
    }

    pub fn new(
        registry: Rc<ChatRegistry>,
        reload: Rc<TranscriptReloadService<Vec<CarryOverSegmentRef>>>,
        reader: Rc<TranscriptViewReader>,
    ) -> Self {
        Self {
            registry,
            reload,
            reader,
            events: OnceCell::new(),
            requests: Default::default(),
        }
    }

    pub fn bind_event_wiring(&self, events: Rc<ServerEventWiring>) {
        // INFALLIBLE: the composition root binds the socket's wiring once before serving.
        assert!(
            self.events.set(events).is_ok(),
            "reload event wiring already bound"
        );
    }

    pub(super) async fn reload(&self, peer: &Rc<PrimaryPeer>, request_id: String, chat_id: String) {
        use ClientRequestErrorCode as Code;
        if !self.registry.has_chat(&chat_id) {
            send_error(
                peer,
                &request_id,
                &chat_id,
                Code::SessionNotFound,
                format!("Chat not found: {chat_id}"),
                false,
            );
            return;
        }
        let Some(active) = ActiveRequest::begin(&self.requests, peer, &request_id, &chat_id) else {
            send_error(
                peer,
                &request_id,
                &chat_id,
                Code::RequestValidationFailed,
                "A reload with this request ID is already running".into(),
                false,
            );
            return;
        };
        let progress = Rc::new(Progress {
            latest: RefCell::new(ChatReloadProgress {
                phase: ChatReloadPhase::Preparing,
                rows: 0,
            }),
            peer: peer.clone(),
            request_id: request_id.clone(),
            chat_id: chat_id.clone(),
        });
        let signal = active.signal.clone();
        let (replied, reply) = oneshot::channel();
        let (capture, fanout) = oneshot::channel();
        let work =
            self.read_after_reload(&chat_id, signal.clone(), progress.clone(), reply, capture);
        let result = progress
            .wait(async {
                let result =
                    contain_future("ws.chat.reload", work)
                        .await
                        .unwrap_or_else(|report| {
                            Err(ReloadWorkPanic {
                                report,
                                producer_restore_error: None,
                            }
                            .into())
                        });
                // A committed replacement still precedes a failed readback's reply.
                if let Ok(fanout) = fanout.await {
                    fanout.await;
                }
                result
            })
            .await;
        match result {
            Ok(page) => send(
                peer,
                &ChatReloadedMessage::new(
                    request_id,
                    chat_id,
                    page.transcript_view_id,
                    page.messages,
                    page.last_ordinal,
                    page.page_oldest_ordinal,
                    page.page_newest_ordinal,
                    page.next_before_ordinal,
                    page.has_more,
                ),
            ),
            Err(error) => {
                if let Some(panic) = error.downcast_ref::<ReloadWorkPanic>() {
                    let mut fields = vec![
                        ("chatId", serde_json::json!(chat_id)),
                        ("clientRequestId", serde_json::json!(request_id)),
                    ];
                    if let Some(error) = &panic.producer_restore_error {
                        fields.push(("producerRestoreError", serde_json::json!(error.to_string())));
                    }
                    panic.report.log_with(
                        &create_logger("ws:chat"),
                        "WebSocket chat reload failed",
                        &fields,
                    );
                }
                send_reload_failure(
                    peer,
                    &request_id,
                    &chat_id,
                    signal.is_cancelled(),
                    error.as_ref(),
                );
            }
        }
        drop(replied);
    }

    async fn read_after_reload(
        &self,
        chat_id: &str,
        signal: CancellationToken,
        progress: Rc<Progress>,
        reply: oneshot::Receiver<()>,
        capture: oneshot::Sender<futures::future::LocalBoxFuture<'static, ()>>,
    ) -> LedgerResult<TranscriptPage> {
        // INFALLIBLE: the controller binds this handler before serving requests.
        let events = self
            .events
            .get()
            .expect("reload event wiring is bound")
            .clone();
        let chat = chat_id.to_owned();
        self.reload
            .reload(
                chat_id,
                TranscriptReloadOptions {
                    signal,
                    on_progress: Some(Rc::new(move |update| {
                        progress.update(update);
                        Ok(())
                    })),
                    on_cutover: Some(Box::new(move |view| {
                        let publication =
                            events.order_reload_reply(chat, view.view_id.clone(), reply);
                        let _ = capture.send(publication);
                    })),
                },
            )
            .await?;
        garcon_base::panic_containment::test_fault::maybe_panic("ws.chat.reload.readback");
        self.reader
            .page(chat_id, Number(100.0), None, None, None)
            .await
    }

    pub(super) fn cancel(&self, peer: &Rc<PrimaryPeer>, chat_id: &str, request_id: &str) {
        ActiveRequest::cancel(&self.requests, peer, chat_id, request_id);
    }
}

fn send_reload_failure(
    peer: &Rc<PrimaryPeer>,
    request_id: &str,
    chat_id: &str,
    cancelled: bool,
    error: &(dyn Error + 'static),
) {
    use ClientRequestErrorCode as Code;
    if cancelled {
        send_error(
            peer,
            request_id,
            chat_id,
            Code::RequestCancelled,
            "Reload cancelled".into(),
            true,
        );
        return;
    }
    let domain = as_domain_error(error);
    let code = if domain.is_some_and(|error| error.code == ErrorCode::CHAT_RUNNING) {
        Code::ChatRunning
    } else {
        Code::HistoryLoadFailed
    };
    let message = error.to_string();
    let message = if message.is_empty() {
        "Failed to reload chat".into()
    } else {
        message
    };
    send_error(
        peer,
        request_id,
        chat_id,
        code,
        message,
        domain.is_none_or(|error| error.retryable),
    );
}

struct ActiveReload {
    chat_id: String,
    signal: CancellationToken,
}

struct ActiveRequest<'a> {
    requests: &'a Requests,
    key: (*const PrimaryPeer, String),
    signal: CancellationToken,
}

impl<'a> ActiveRequest<'a> {
    fn begin(
        requests: &'a Requests,
        peer: &Rc<PrimaryPeer>,
        request_id: &str,
        chat_id: &str,
    ) -> Option<Self> {
        let key = (Rc::as_ptr(peer), request_id.into());
        let mut active = requests.borrow_mut();
        let Entry::Vacant(slot) = active.entry(key.clone()) else {
            return None;
        };
        let signal = CancellationToken::new();
        slot.insert(ActiveReload {
            chat_id: chat_id.into(),
            signal: signal.clone(),
        });
        Some(Self {
            requests,
            key,
            signal,
        })
    }

    fn cancel(requests: &Requests, peer: &Rc<PrimaryPeer>, chat_id: &str, request_id: &str) {
        if let Some(active) = requests
            .borrow()
            .get(&(Rc::as_ptr(peer), request_id.into()))
            && active.chat_id == chat_id
        {
            active.signal.cancel();
        }
    }
}

impl Drop for ActiveRequest<'_> {
    fn drop(&mut self) {
        self.requests.borrow_mut().remove(&self.key);
    }
}

struct Progress {
    latest: RefCell<ChatReloadProgress>,
    peer: Rc<PrimaryPeer>,
    request_id: String,
    chat_id: String,
}

impl Progress {
    async fn wait<T>(&self, work: impl Future<Output = T>) -> T {
        self.deliver();
        let mut timer = interval_at(Instant::now() + PROGRESS_INTERVAL, PROGRESS_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                result = &mut work => return result,
                _ = timer.tick() => self.deliver(),
            }
        }
    }

    fn deliver(&self) {
        let progress = self.latest.borrow();
        send(
            &self.peer,
            &ChatReloadProgressMessage::new(
                self.request_id.clone(),
                self.chat_id.clone(),
                progress.phase,
                progress.rows,
            ),
        );
    }

    fn update(&self, update: ChatReloadProgress) {
        let phase_changed = self.latest.replace(update.clone()).phase != update.phase;
        if phase_changed {
            self.deliver();
        }
    }
}

fn send_error(
    peer: &PrimaryPeer,
    request_id: &str,
    chat_id: &str,
    code: ClientRequestErrorCode,
    message: String,
    retryable: bool,
) {
    send(
        peer,
        &SessionWsMessage::ClientRequestError(ClientRequestErrorMessage::new(
            request_id.into(),
            ChatReloadRequest::TYPE.into(),
            code,
            message,
            retryable,
            Some(chat_id.into()),
        )),
    );
}

fn send(peer: &PrimaryPeer, message: &impl Serialize) {
    match garcon_js::json::to_vec(message) {
        Ok(bytes) => {
            peer.send(bytes.into());
        }
        Err(error) => {
            create_logger("ws:chat").error(&format!("Could not encode chat reload reply: {error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use serde_json::{Value, json};
    use uuid::Uuid;

    use crate::{
        websocket_auth::{BrowserClose, BrowserPrincipal},
        websocket_capacity::WebSocketAdmissionController,
        ws::{
            primary_delivery::PrimarySocketDelivery,
            transport::{PrimaryTransport, SendResult},
        },
    };

    #[derive(Default)]
    struct Wire(RefCell<Vec<Value>>);

    impl PrimaryTransport for Wire {
        fn send(&self, payload: Bytes) -> SendResult {
            self.0
                .borrow_mut()
                .push(garcon_js::json::from_slice(&payload).unwrap());
            SendResult::Sent(payload.len())
        }

        fn buffered_amount(&self) -> usize {
            0
        }

        fn close(&self, _: BrowserClose) {}

        fn terminate(&self) {}
    }

    fn peer(
        admission: &Rc<WebSocketAdmissionController>,
        delivery: &PrimarySocketDelivery,
        id: u128,
    ) -> (Rc<PrimaryPeer>, Rc<Wire>) {
        let transport = Rc::new(Wire::default());
        let slot = admission.try_reserve(Uuid::from_u128(id)).unwrap();
        (
            delivery.add(slot, BrowserPrincipal::Local, transport.clone()),
            transport,
        )
    }

    #[test]
    fn reload_cancellation_needs_the_originating_peer_chat_and_request() {
        let admission = WebSocketAdmissionController::new(2).unwrap();
        let delivery = PrimarySocketDelivery::new(8192);
        let (first, _) = peer(&admission, &delivery, 1);
        let (second, _) = peer(&admission, &delivery, 2);
        let requests = Requests::default();
        let owned = ActiveRequest::begin(&requests, &first, "same-id", "chat").unwrap();
        assert!(ActiveRequest::begin(&requests, &first, "same-id", "other-chat").is_none());
        let other = ActiveRequest::begin(&requests, &second, "same-id", "chat").unwrap();
        ActiveRequest::cancel(&requests, &first, "other-chat", "same-id");
        ActiveRequest::cancel(&requests, &first, "chat", "other-id");
        assert!(!owned.signal.is_cancelled());
        ActiveRequest::cancel(&requests, &first, "chat", "same-id");
        assert!(owned.signal.is_cancelled());
        assert!(!other.signal.is_cancelled());
        drop(owned);
        assert!(ActiveRequest::begin(&requests, &first, "same-id", "chat").is_some());
    }

    #[test]
    fn returns_correlated_retryable_reload_failures_and_cancellation() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(8192);
        let (peer, wire) = peer(&admission, &delivery, 1);
        let running = garcon_base::domain_error::DomainError::new(
            ErrorCode::CHAT_RUNNING,
            "Cannot reload running chat: chat",
            409,
            true,
        );
        let absent = std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "native history is not present yet",
        );
        for (cancelled, error, code, message) in [
            (
                false,
                &running as &dyn Error,
                "CHAT_RUNNING",
                "Cannot reload running chat: chat",
            ),
            (
                false,
                &absent,
                "HISTORY_LOAD_FAILED",
                "native history is not present yet",
            ),
            (true, &absent, "REQUEST_CANCELLED", "Reload cancelled"),
        ] {
            send_reload_failure(&peer, "request", "chat", cancelled, error);
            assert_eq!(
                wire.0.borrow_mut().pop().unwrap(),
                json!({
                    "type":"client-request-error", "clientRequestId":"request", "requestType":"chat-reload",
                    "chatId":"chat", "code":code, "message":message, "retryable":true,
                })
            );
        }
    }

    #[tokio::test]
    async fn keeps_reloading_when_a_progress_frame_cannot_be_delivered() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(8192);
        let (peer, wire) = peer(&admission, &delivery, 1);
        peer.close(BrowserClose {
            code: 1001,
            reason: "closed",
        });
        let progress = Progress {
            latest: RefCell::new(ChatReloadProgress {
                phase: ChatReloadPhase::Preparing,
                rows: 0,
            }),
            peer,
            request_id: "request".into(),
            chat_id: "chat".into(),
        };
        let result = progress
            .wait(async {
                tokio::task::yield_now().await;
                progress.update(ChatReloadProgress {
                    phase: ChatReloadPhase::Reading,
                    rows: 1,
                });
                "replacement"
            })
            .await;
        assert_eq!(result, "replacement");
        assert!(wire.0.borrow().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn progress_sends_phase_changes_then_the_latest_rows_on_the_tick() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(8192);
        let (peer, wire) = peer(&admission, &delivery, 1);
        let progress = Progress {
            latest: RefCell::new(ChatReloadProgress {
                phase: ChatReloadPhase::Preparing,
                rows: 0,
            }),
            peer,
            request_id: "request".into(),
            chat_id: "chat".into(),
        };
        progress
            .wait(async {
                progress.update(ChatReloadProgress {
                    phase: ChatReloadPhase::Reading,
                    rows: 3,
                });
                progress.update(ChatReloadProgress {
                    phase: ChatReloadPhase::Reading,
                    rows: 11,
                });
                tokio::time::sleep(PROGRESS_INTERVAL + Duration::from_millis(1)).await;
                progress.update(ChatReloadProgress {
                    phase: ChatReloadPhase::Saving,
                    rows: 11,
                });
            })
            .await;
        let messages = wire.0.borrow();
        let seen: Vec<_> = messages
            .iter()
            .map(|message| json!([message["phase"], message["rows"]]))
            .collect();
        assert_eq!(
            seen,
            [
                json!(["preparing", 0]),
                json!(["reading", 3]),
                json!(["reading", 11]),
                json!(["saving", 11])
            ]
        );
    }
}
