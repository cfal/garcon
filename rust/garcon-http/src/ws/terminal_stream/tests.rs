use garcon_base::log::create_logger;
use garcon_contract::{auth::AuthTokenIdentity, terminal::parse_terminal_stream_client_message};
use garcon_execution::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_js::{ManualClock, json};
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
    ws::{primary_delivery::PrimarySocketDelivery, transport::PrimaryTransport},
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
