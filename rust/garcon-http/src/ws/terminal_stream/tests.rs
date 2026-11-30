use garcon_base::log::create_logger;
use garcon_contract::{auth::AuthTokenIdentity, terminal::parse_terminal_stream_client_message};
use garcon_execution::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_js::{ManualClock, Number, json};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_stores::{
    auth::token::VerifiedAuthClaims, executors::config_store::ExecutorConfigStore,
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use crate::{
    websocket_capacity::WebSocketAdmissionController,
    ws::{
        primary::PrimaryHandler,
        primary_delivery::PrimarySocketDelivery,
        server_sockets::{BrowserCloseDiagnostic, PrimaryRequests},
        transport::PrimaryTransport,
    },
};

use super::*;

#[derive(Default)]
struct Wire {
    writes: RefCell<Vec<Value>>,
    blocked: Cell<bool>,
}

impl PrimaryTransport for Wire {
    fn send(&self, payload: Bytes) -> SendResult {
        self.writes
            .borrow_mut()
            .push(json::from_slice(&payload).unwrap());
        if self.blocked.get() {
            SendResult::Queued
        } else {
            SendResult::Sent(payload.len())
        }
    }

    fn buffered_amount(&self) -> usize {
        0
    }
    fn close(&self, _: BrowserClose) {}
    fn terminate(&self) {}
}

struct Fixture {
    _root: tempfile::TempDir,
    streams: TerminalStreams,
    clock: Rc<ManualClock>,
    socket: Rc<PrimaryPeer>,
    wire: Rc<Wire>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let factory = Rc::new(RemoteExecutorClientFactory);
        let logger = Rc::new(create_logger("terminal-stream-test"));
        let mut link_options = WebSocketLinkOptions::new(
            LinkRole::Controller,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAQ".into(),
        );
        link_options.executor_id = Some("local".into());
        let link = WebSocketLink::new(link_options).unwrap();
        let local = factory
            .create(CreateRemoteExecutor {
                executor_id: "local".into(),
                link,
                bind_reverse_requests: Rc::new(|_| {}),
                report_setup_error: Rc::new(|_| {}),
                previous_inventory: None,
                logger: logger.clone(),
            })
            .unwrap();
        let executors = ExecutorManager::start(ExecutorManagerOptions {
            local,
            config,
            remote_factory: factory,
            logger,
            resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
        })
        .await
        .unwrap();
        let clock = Rc::new(ManualClock::new(1_000));
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(8192);
        let wire = Rc::new(Wire::default());
        let socket = delivery.add(
            admission.try_reserve(Uuid::nil()).unwrap(),
            BrowserPrincipal::Authenticated(VerifiedAuthClaims {
                identity: AuthTokenIdentity {
                    owner_key: "owner".into(),
                    credential_revision: 1,
                    session_id: "session".into(),
                },
                username: "fixture".into(),
                expires_at_ms: 2_000,
            }),
            wire.clone(),
        );
        Self {
            _root: root,
            streams: TerminalStreams::new(TerminalController::new(executors), clock.clone()),
            clock,
            socket,
            wire,
        }
    }
}

#[tokio::test(start_paused = true)]
async fn internal_error_preserves_the_terminal_message() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.streams.peer(&f.socket).send_error(
                Some("terminal".into()),
                Some("attachment".into()),
                TerminalError::new(Code::TERMINAL_INTERNAL, "Synthetic PTY error."),
            );
            assert_eq!(
                *f.wire.writes.borrow(),
                [json!({
                    "type":"terminal-error", "terminalId":"terminal", "attachmentId":"attachment",
                    "code":"terminal-internal", "message":"Synthetic PTY error."
                })]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn invalid_messages_do_not_arm_expiry_but_a_valid_message_does() {
    LocalSet::new().run_until(async {
        let invalid = Fixture::new().await;
        let valid = Fixture::new().await;
        invalid.streams.message(&invalid.socket, None).await;
        let detach = parse_terminal_stream_client_message(&json!({
            "type":"terminal-detach", "terminalId":"local:fixture"
        })).unwrap();
        valid.streams.message(&valid.socket, Some(detach)).await;
        tokio::task::yield_now().await;
        invalid.clock.advance(1_000);
        valid.clock.advance(1_000);
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(*invalid.wire.writes.borrow(), [json!({
            "type":"terminal-error", "code":"terminal-validation", "message":"Invalid terminal stream message."
        })]);
        assert_eq!(valid.wire.writes.borrow()[0]["code"], "terminal-auth-expired");
    }).await;
}

#[tokio::test(start_paused = true)]
async fn expiry_attempts_delivery_without_waiting_for_drain() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let peer = f.streams.peer(&f.socket);
            f.wire.blocked.set(true);
            peer.send_error(
                None,
                None,
                TerminalError::new(Code::TERMINAL_VALIDATION, "First."),
            );
            peer.send_error(
                None,
                None,
                TerminalError::new(Code::TERMINAL_VALIDATION, "Queued."),
            );
            assert_eq!(f.wire.writes.borrow().len(), 1);
            peer.expire();
            assert_eq!(f.wire.writes.borrow().len(), 2);
            assert_eq!(f.wire.writes.borrow()[1]["code"], "terminal-auth-expired");
            f.wire.blocked.set(false);
            peer.drain(&f.socket);
            assert_eq!(f.wire.writes.borrow().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn closes_terminal_before_chat_and_logs_the_close_diagnostic() {
    use garcon_base::log::{LogMethod, Sink};

    struct CleanupLog {
        peer: Rc<StreamPeer>,
        written: Rc<RefCell<Vec<String>>>,
    }

    impl Sink for CleanupLog {
        fn write(&self, method: LogMethod, line: &str) {
            assert_eq!(method, LogMethod::Info);
            assert!(self.peer.retired.get());
            assert!(self.peer.closed.is_cancelled());
            self.written.borrow_mut().push(line.into());
        }
    }

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let untracked = Fixture::new().await;
            let written = Rc::new(RefCell::new(Vec::new()));
            let peer = fixture.streams.peer(&fixture.socket);
            let handler = PrimaryHandler::new("fixture".into(), fixture.clock.clone(), None)
                .with_terminal_streams(fixture.streams)
                .with_chat_log_sink(CleanupLog {
                    peer,
                    written: written.clone(),
                });
            handler.closed(
                &fixture.socket,
                BrowserCloseDiagnostic {
                    code: 1013,
                    reason: "capacity".into(),
                },
            );
            handler.closed(
                &untracked.socket,
                BrowserCloseDiagnostic {
                    code: 1006,
                    reason: String::new(),
                },
            );
            assert_eq!(
                *written.borrow(),
                [
                    "[ws:chat] ws: chat client disconnected 1013 (capacity)",
                    "[ws:chat] ws: chat client disconnected 1006 ",
                ],
            );
        })
        .await;
}

#[tokio::test]
async fn routes_known_chat_and_terminal_types_to_only_their_handler() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let handler = PrimaryHandler::new("fixture".into(), fixture.clock.clone(), None)
                .with_terminal_streams(fixture.streams);
            for ty in [
                "terminal-attach",
                "terminal-input",
                "terminal-resize",
                "terminal-detach",
            ] {
                handler
                    .message(&fixture.socket, format!(r#"{{"type":"{ty}"}}"#).into())
                    .await;
                assert_eq!(
                    std::mem::take(&mut *fixture.wire.writes.borrow_mut()),
                    [json!({
                        "type":"terminal-error",
                        "code":"terminal-validation",
                        "message":"Invalid terminal stream message.",
                    })],
                    "{ty}",
                );
            }
            for (request, response_type) in [
                (r#"{"type":"chat-subscribe"}"#, "ws-fault"),
                (
                    r#"{"type":"chat-reload","clientRequestId":"reload"}"#,
                    "client-request-error",
                ),
                (
                    r#"{"type":"chat-reload-cancel","reloadRequestId":"cancel"}"#,
                    "ws-fault",
                ),
                (r#"{"type":"reconnect-state-query"}"#, "reconnect-state"),
                (
                    r#"{"type":"ws-ping","clientRequestId":"ping","sentAt":42}"#,
                    "ws-pong",
                ),
            ] {
                handler
                    .message(&fixture.socket, Bytes::from_static(request.as_bytes()))
                    .await;
                let writes = std::mem::take(&mut *fixture.wire.writes.borrow_mut());
                assert_eq!(writes.len(), 1, "{request}: {writes:?}");
                assert_eq!(writes[0]["type"], response_type, "{request}: {writes:?}");
            }
        })
        .await;
}

const PING: &[u8] = br#"{"type":"ws-ping","clientRequestId":"ping","sentAt":42}"#;

#[tokio::test]
async fn keeps_chat_responsive_after_terminal_authorization_expires() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.clock.set(2_001);
            let handler = PrimaryHandler::new("fixture".into(), fixture.clock.clone(), None)
                .with_terminal_streams(fixture.streams);
            handler
                .message(
                    &fixture.socket,
                    Bytes::from_static(
                        br#"{"type":"terminal-input","terminalId":"shell","data":"ignored"}"#,
                    ),
                )
                .await;
            handler
                .message(&fixture.socket, Bytes::from_static(PING))
                .await;
            let writes = fixture.wire.writes.borrow();
            assert_eq!(writes.len(), 2);
            assert_eq!(writes[0]["type"], "terminal-error");
            assert_eq!(writes[0]["code"], "terminal-auth-expired");
            assert_eq!(writes[1]["type"], "ws-pong");
            assert_eq!(writes[1]["clientRequestId"], "ping");
            assert_eq!(writes[1]["sentAt"], 42);
            assert_eq!(writes[1]["serverInstanceId"], "fixture");
            assert!(fixture.socket.is_open());
        })
        .await;
}

#[tokio::test]
async fn keeps_chat_responsive_while_terminal_output_waits_for_drain() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let terminal = fixture.streams.peer(&fixture.socket);
            let handler = PrimaryHandler::new("fixture".into(), fixture.clock.clone(), None)
                .with_terminal_streams(fixture.streams);
            fixture.wire.blocked.set(true);
            for (sequence, data) in [(1.0, "blocked"), (2.0, "queued")] {
                terminal.send_terminal_message(TerminalStreamServerMessage {
                    payload: TerminalStreamServerPayload::TerminalOutput {
                        terminal_id: "shell".into(),
                        sequence: Number(sequence),
                        data: data.into(),
                    },
                    attachment_id: None,
                });
            }
            handler
                .message(&fixture.socket, Bytes::from_static(PING))
                .await;
            assert_eq!(fixture.wire.writes.borrow().len(), 2);
            fixture.wire.blocked.set(false);
            handler.drained(&fixture.socket);
            let writes = fixture.wire.writes.borrow();
            assert_eq!(writes.len(), 3);
            assert_eq!(writes[0]["type"], "terminal-output");
            assert_eq!(writes[0]["data"], "blocked");
            assert_eq!(writes[1]["type"], "ws-pong");
            assert_eq!(writes[1]["clientRequestId"], "ping");
            assert_eq!(writes[2]["type"], "terminal-output");
            assert_eq!(writes[2]["data"], "queued");
            assert!(fixture.socket.is_open());
        })
        .await;
}
