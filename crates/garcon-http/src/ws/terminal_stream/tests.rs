use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_contract::{
    auth::AuthTokenIdentity,
    executors::LOCAL_EXECUTOR_ID,
    terminal::{
        TerminalCreateRequest, TerminalMetadata, TerminalOutputChunk, TerminalProcessStatus,
        TerminalServerAttachmentStatus, parse_terminal_stream_client_message,
    },
};
use garcon_js::{ManualClock, Number, json};
use garcon_stores::auth::token::VerifiedAuthClaims;
use serde_json::{Value, json};
use tokio::task::LocalSet;

use crate::{
    terminal_controller::tests::{Terminals, stream_fixture},
    websocket_capacity::WebSocketAdmissionController,
    ws::{
        primary::PrimaryHandler,
        primary_delivery::PrimarySocketDelivery,
        server_sockets::{BrowserCloseDiagnostic, PrimaryRequests},
        terminal_requests::read_browser_terminal_message,
        transport::PrimaryTransport,
    },
};

use super::*;

#[derive(Default)]
struct Wire {
    writes: RefCell<Vec<Value>>,
    lengths: RefCell<Vec<usize>>,
    blocked: Cell<bool>,
}

impl PrimaryTransport for Wire {
    fn send(&self, payload: Bytes) -> SendResult {
        self.lengths.borrow_mut().push(payload.len());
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
    controller: Rc<TerminalController>,
    service: Rc<Terminals>,
}

impl Fixture {
    async fn new() -> Self {
        let (root, controller, service) = stream_fixture().await;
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
            streams: TerminalStreams::new(controller.clone(), clock.clone()),
            clock,
            socket,
            wire,
            controller,
            service,
        }
    }

    fn authority() -> TerminalAuthority {
        terminal_authority("authenticated", "owner", Some(2_000))
    }

    async fn new_shell(&self) -> String {
        let terminal_runtime_id = self
            .controller
            .list(Self::authority(), LOCAL_EXECUTOR_ID)
            .await
            .unwrap()
            .terminal_runtime_id;
        self.controller
            .create(
                Self::authority(),
                TerminalCreateRequest {
                    request_id: Uuid::new_v4().to_string(),
                    executor_id: None,
                    expected_terminal_runtime_id: terminal_runtime_id,
                    requested_initial_working_directory: None,
                },
            )
            .await
            .unwrap()
            .terminal
            .terminal_id
    }

    async fn message(&self, data: Value) {
        self.streams
            .message(&self.socket, parse_terminal_stream_client_message(&data))
            .await;
    }

    async fn attach(&self, terminal: &str, attachment: &str) {
        self.message(json!({
            "type":"terminal-attach", "terminalId":terminal, "attachmentId":attachment,
            "attachmentEpoch":"epoch", "clientId":"browser", "afterSequence":0, "intent":"restore",
            "principal":{"mode":"local","key":"untrusted"},
        }))
        .await;
    }

    async fn inventory(&self) -> Vec<TerminalMetadata> {
        self.controller
            .list(Self::authority(), LOCAL_EXECUTOR_ID)
            .await
            .unwrap()
            .terminals
    }
}

fn output(peer: &StreamPeer, terminal: &str, attachment: &str, sequence: u32, data: &str) {
    peer.send_terminal_message(TerminalStreamServerMessage {
        payload: TerminalStreamServerPayload::TerminalOutput {
            terminal_id: terminal.into(),
            sequence: Number(f64::from(sequence)),
            data: data.into(),
        },
        attachment_id: Some(attachment.into()),
    });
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
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            )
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

#[test]
fn closes_chat_and_reports_a_terminal_cleanup_panic_once() {
    use garcon_base::log::{LogMethod, Sink};

    use crate::listener::panic_child;

    #[derive(Clone, Default)]
    struct ChatLog(Rc<RefCell<Vec<String>>>);

    impl Sink for ChatLog {
        fn write(&self, method: LogMethod, line: &str) {
            assert_eq!(method, LogMethod::Info);
            self.0.borrow_mut().push(line.into());
        }
    }

    if let Some(stderr) = panic_child::stderr_of(
        "ws::terminal_stream::tests::closes_chat_and_reports_a_terminal_cleanup_panic_once",
    ) {
        let logged = panic_child::report(
            "[ws:primary] primary WebSocket close failed",
            "ws.primary.closed panicked: terminal cleanup failed",
        );
        assert_eq!(stderr.matches(&logged).count(), 1, "{stderr}");
        assert_eq!(panic_child::backtraces(&stderr), 1, "{stderr}");
        assert!(!stderr.contains("[panic]"), "{stderr}");
        return;
    }
    panic_child::run_local(async {
        let fixture = Fixture::new().await;
        fixture
            .attach(&fixture.new_shell().await, "attachment")
            .await;
        fixture.service.fail_detach.set(true);
        let written = ChatLog::default();
        let handler = PrimaryHandler::new(
            "fixture".into(),
            fixture.clock.clone(),
            crate::ws::primary::no_chat_services(),
            fixture.streams,
            Rc::new(ActivityTracker::default()),
        )
        .with_chat_log_sink(written.clone());
        handler.closed(
            &fixture.socket,
            BrowserCloseDiagnostic {
                code: 1013,
                reason: "capacity".into(),
            },
        );
        assert_eq!(
            *written.0.borrow(),
            ["[ws:chat] ws: chat client disconnected 1013 (capacity)"],
        );
    });
}

#[tokio::test]
async fn routes_known_chat_and_terminal_types_to_only_their_handler() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            );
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

#[tokio::test]
async fn browser_terminal_input_preserves_the_shared_parser_contract() {
    use garcon_contract::terminal::TERMINAL_MAX_INPUT_BYTES;

    enum Outcome<'a> {
        Input(&'a str),
        Refused,
        Ignored,
    }
    use Outcome::{Ignored, Input, Refused};

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let terminal = fixture.new_shell().await;
            let attachment = "browser-attachment";
            fixture.attach(&terminal, attachment).await;
            let peer = {
                let calls = std::mem::take(&mut *fixture.service.control_calls.borrow_mut());
                let attach = calls.last().unwrap();
                assert_eq!(attach[0], "attach");
                attach[2].as_str().unwrap().to_owned()
            };
            fixture.wire.writes.borrow_mut().clear();
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            );
            let frame = |operation, fields| {
                format!(
                    r#"{{"type":"{operation}","terminalId":{},"attachmentId":"{attachment}",{fields}}}"#,
                    json!(terminal),
                )
            };
            let at_limit = "\u{00e9}".repeat(TERMINAL_MAX_INPUT_BYTES / 2);
            let at_limit_field = format!(r#""data":{}"#, json!(at_limit));
            let over_limit_field = format!(r#""data":{}"#, json!(format!("{at_limit}x")));
            let cases = [
                (
                    "valid",
                    "terminal-input",
                    r#""data":"pwd\n","extra":true"#,
                    Input("pwd\n"),
                ),
                ("wrong kind", "terminal-input", r#""data":42"#, Refused),
                (
                    "unknown operation",
                    "terminal-unknown",
                    r#""data":"text""#,
                    Ignored,
                ),
                (
                    "last field valid",
                    "terminal-input",
                    r#""data":42,"data":"last""#,
                    Input("last"),
                ),
                (
                    "last field invalid",
                    "terminal-input",
                    r#""data":"first","data":42"#,
                    Refused,
                ),
                (
                    "exact UTF-8 cap",
                    "terminal-input",
                    at_limit_field.as_str(),
                    Input(at_limit.as_str()),
                ),
                (
                    "one byte over cap",
                    "terminal-input",
                    over_limit_field.as_str(),
                    Refused,
                ),
            ];
            for (label, operation, fields, outcome) in cases {
                let frame = frame(operation, fields);
                let raw = json::parse(&frame).unwrap();
                let expected = match &outcome {
                    Input(data) => Some(TerminalStreamClientMessage {
                        payload: TerminalStreamClientPayload::TerminalInput {
                            terminal_id: terminal.clone(),
                            data: (*data).into(),
                        },
                        attachment_id: Some(attachment.into()),
                    }),
                    Refused | Ignored => None,
                };
                assert_eq!(
                    parse_terminal_stream_client_message(&raw),
                    expected,
                    "{label}",
                );
                match &outcome {
                    Input(_) | Ignored => {
                        assert_eq!(read_browser_terminal_message(&raw).unwrap(), expected, "{label}");
                    }
                    Refused => {
                        assert!(!read_browser_terminal_message(&raw).unwrap_err().is_unsupported_shape(), "{label}");
                    }
                }
                handler.message(&fixture.socket, frame.into()).await;
                let calls = std::mem::take(&mut *fixture.service.control_calls.borrow_mut());
                let replies = std::mem::take(&mut *fixture.wire.writes.borrow_mut());
                assert!(fixture.socket.is_open(), "{label} must not close the socket");
                match outcome {
                    Input(data) => {
                        assert_eq!(
                            calls,
                            [json!(["input", Fixture::authority(), peer, terminal, data])],
                            "{label}",
                        );
                        assert!(!replies.is_empty(), "{label}");
                        assert!(
                            replies.iter().all(|reply| {
                                reply["terminalId"] == terminal
                                    && reply["attachmentId"] == attachment
                                    && matches!(
                                        reply["type"].as_str(),
                                        Some("terminal-output" | "terminal-output-fragment")
                                    )
                            }),
                            "{label}",
                        );
                    }
                    Refused => {
                        assert!(calls.is_empty(), "{label}");
                        assert_eq!(
                            replies,
                            [json!({
                                "type":"terminal-error", "code":"terminal-validation",
                                "message":"Invalid terminal stream message.",
                            })],
                            "{label}",
                        );
                    }
                    Ignored => {
                        assert!(calls.is_empty(), "{label}");
                        assert!(replies.is_empty(), "{label}");
                    }
                }
            }
        })
        .await;
}

#[test]
fn browser_terminal_reader_matches_the_worker_except_for_invalid_attachment_epoch() {
    let attach = json!({
        "type":"terminal-attach", "terminalId":" terminal ", "attachmentId":" attachment ",
        "clientId":" client ", "intent":"restore", "afterSequence":-0.0, "extra":true,
    });
    let palette = [
        None,
        Some(Value::Null),
        Some(json!(false)),
        Some(json!([])),
        Some(json!({"restore":null})),
        Some(json!("")),
        Some(json!("\u{feff}\u{00a0}")),
        Some(json!("takeover")),
        Some(json!("\u{00e9}".repeat(128))),
        Some(json!("\u{00e9}".repeat(129))),
        Some(json!(-1)),
        Some(json!(0)),
        Some(json!(1)),
        Some(json!(1.5)),
        Some(json!(1e21)),
        Some(json!("80")),
    ];
    for (base, fields) in [
        (
            attach.clone(),
            &[
                "terminalId",
                "attachmentId",
                "clientId",
                "intent",
                "afterSequence",
            ][..],
        ),
        (
            json!({"type":"terminal-input","terminalId":"terminal","attachmentId":"attachment","data":"text"}),
            &["terminalId", "attachmentId", "data"],
        ),
        (
            json!({"type":"terminal-resize","terminalId":"terminal","attachmentId":"attachment","cols":80,"rows":24}),
            &["terminalId", "attachmentId", "cols", "rows"],
        ),
        (
            json!({"type":"terminal-detach","terminalId":"terminal","attachmentId":"attachment"}),
            &["terminalId", "attachmentId"],
        ),
    ] {
        assert_terminal_reader_matches_worker(&base);
        for field in fields {
            for value in &palette {
                let mut raw = base.clone();
                if let Some(value) = value {
                    raw[*field] = value.clone();
                } else {
                    raw.as_object_mut().unwrap().shift_remove(*field);
                }
                assert_terminal_reader_matches_worker(&raw);
            }
        }
    }

    for (value, expected_epoch) in [
        (None, None),
        (Some(Value::Null), Some("")),
        (Some(json!(" epoch ")), Some(" epoch ")),
    ] {
        let mut raw = attach.clone();
        if let Some(value) = value {
            raw["attachmentEpoch"] = value;
        }
        assert_terminal_reader_matches_worker(&raw);
        let message = read_browser_terminal_message(&raw).unwrap().unwrap();
        let TerminalStreamClientPayload::TerminalAttach {
            attachment_epoch, ..
        } = message.payload
        else {
            panic!("expected terminal-attach");
        };
        assert_eq!(attachment_epoch.as_deref(), expected_epoch);
    }
    let mut null_epoch = attach.clone();
    null_epoch["attachmentEpoch"] = Value::Null;
    let expected_worker = parse_terminal_stream_client_message(&null_epoch).unwrap();
    for invalid in [
        json!(42),
        json!(false),
        json!([]),
        json!({}),
        json!(""),
        json!(" "),
        json!("e".repeat(257)),
    ] {
        let mut raw = attach.clone();
        raw["attachmentEpoch"] = invalid;
        assert_eq!(
            parse_terminal_stream_client_message(&raw).as_ref(),
            Some(&expected_worker),
            "{raw}",
        );
        assert!(
            !read_browser_terminal_message(&raw)
                .unwrap_err()
                .is_unsupported_shape(),
            "{raw}"
        );
    }
    for raw in [
        Value::Null,
        json!(["terminal-input"]),
        json!({}),
        json!({"type": 42}),
        json!({"type":"terminal-unknown"}),
        json!({"type":"ws-ping"}),
    ] {
        assert!(
            parse_terminal_stream_client_message(&raw).is_none(),
            "{raw}"
        );
        assert_eq!(read_browser_terminal_message(&raw).unwrap(), None, "{raw}");
    }
}

fn assert_terminal_reader_matches_worker(raw: &Value) {
    let worker = parse_terminal_stream_client_message(raw);
    let browser = read_browser_terminal_message(raw);
    if let Some(expected) = worker {
        assert_eq!(browser.unwrap(), Some(expected), "{raw}");
    } else {
        assert!(!browser.unwrap_err().is_unsupported_shape(), "{raw}");
    }
}

#[tokio::test]
async fn malformed_attachment_epoch_refuses_only_the_live_terminal_stream() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let terminal = fixture.new_shell().await;
            fixture.service.control_calls.borrow_mut().clear();
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            );
            let frame = Bytes::from(garcon_js::json::stringify(&json!({
                "type":"terminal-attach", "terminalId":terminal, "attachmentId":"attachment",
                "clientId":"browser", "afterSequence":0, "intent":"restore", "attachmentEpoch":42,
            })));
            handler.message(&fixture.socket, frame.clone()).await;
            assert_eq!(
                std::mem::take(&mut *fixture.wire.writes.borrow_mut()),
                [json!({
                    "type":"terminal-error", "code":"terminal-validation",
                    "message":"Invalid terminal stream message.",
                })],
            );
            fixture.clock.set(2_001);
            handler.message(&fixture.socket, frame).await;
            handler
                .message(&fixture.socket, Bytes::from_static(PING))
                .await;
            let replies = fixture.wire.writes.borrow();
            assert_eq!(replies.len(), 2);
            assert_eq!(replies[0]["code"], "terminal-auth-expired");
            assert_eq!(replies[1]["type"], "ws-pong");
            assert!(fixture.service.control_calls.borrow().is_empty());
            assert!(fixture.socket.is_open());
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
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            );
            for data in ["ignored", "still ignored"] {
                handler
                    .message(
                        &fixture.socket,
                        format!(
                            r#"{{"type":"terminal-input","terminalId":"shell","data":"{data}"}}"#
                        )
                        .into(),
                    )
                    .await;
            }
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
            let handler = PrimaryHandler::new(
                "fixture".into(),
                fixture.clock.clone(),
                crate::ws::primary::no_chat_services(),
                fixture.streams,
                Rc::new(ActivityTracker::default()),
            );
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

#[tokio::test]
async fn validates_and_dispatches_multiplexed_messages_using_trusted_socket_identity() {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        let id = f.new_shell().await;
        f.service.control_calls.borrow_mut().clear();
        f.message(json!({"type":"unknown"})).await;
        f.attach(&id, "attachment").await;
        f.message(json!({
            "type":"terminal-input","terminalId":id,"attachmentId":"attachment","data":"pwd\n",
        })).await;
        f.message(json!({
            "type":"terminal-resize","terminalId":id,"attachmentId":"attachment","cols":100,"rows":30,
        })).await;
        assert_eq!(f.wire.writes.borrow()[0], json!({
            "type":"terminal-error","code":"terminal-validation","message":"Invalid terminal stream message.",
        }));
        let calls = f.service.control_calls.borrow();
        let peer = calls[0][2].as_str().unwrap();
        let authority = Fixture::authority();
        assert_eq!(*calls, [
            json!(["attach", authority, peer, id]),
            json!(["input", authority, peer, id, "pwd\n"]),
            json!(["resize", authority, peer, id, 100, 30]),
        ]);
    }).await;
}

#[tokio::test]
async fn detaches_every_owned_terminal_without_terminating_on_socket_close() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            for attachment in ["first", "second"] {
                f.attach(&f.new_shell().await, attachment).await;
            }
            assert!(
                f.inventory()
                    .await
                    .iter()
                    .all(|t| t.attachment_status == TerminalServerAttachmentStatus::Attached)
            );
            f.service.control_calls.borrow_mut().clear();
            f.streams.closed(&f.socket);
            f.streams.closed(&f.socket);
            let inventory = f.inventory().await;
            assert_eq!(inventory.len(), 2);
            assert!(inventory.iter().all(|t| t.attachment_status
                == TerminalServerAttachmentStatus::Detached
                && t.process_status == TerminalProcessStatus::Running));
            let calls = f.service.control_calls.borrow();
            assert_eq!(calls[0][0], "detach");
            assert_eq!(calls[1][0], "detach");
            assert_eq!(calls[2][0], "list");
            assert_eq!(calls.len(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn lazily_expires_an_attached_terminal_stops_passive_output_and_keeps_the_socket() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let id = f.new_shell().await;
            f.attach(&id, "attachment").await;
            let peer = f.streams.peer(&f.socket);
            assert!(!peer.retired.get());
            assert!(
                !f.service
                    .control_calls
                    .borrow()
                    .iter()
                    .any(|call| call[0] == "detach")
            );
            tokio::task::yield_now().await;
            f.clock.advance(1_000);
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
            assert!(peer.retired.get());
            output(&peer, &id, "attachment", 1, "late");
            f.message(json!({"type":"terminal-input","terminalId":id,"data":"ignored"}))
                .await;
            assert_eq!(f.wire.writes.borrow().len(), 2);
            assert_eq!(f.wire.writes.borrow()[1]["code"], "terminal-auth-expired");
            assert!(f.socket.is_open());
            assert_eq!(
                f.inventory().await[0].attachment_status,
                TerminalServerAttachmentStatus::Detached
            );
            assert_eq!(
                f.service
                    .control_calls
                    .borrow()
                    .iter()
                    .filter(|call| call[0] == "detach")
                    .count(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn flushes_pending_terminal_output_fairly_on_drain() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let peer = f.streams.peer(&f.socket);
            f.wire.blocked.set(true);
            for (terminal, sequence) in [("a", 1), ("a", 2), ("a", 3), ("b", 1)] {
                output(&peer, terminal, terminal, sequence, "output");
            }
            f.wire.blocked.set(false);
            f.streams.drained(&f.socket);
            assert_eq!(
                f.wire
                    .writes
                    .borrow()
                    .iter()
                    .map(|v| (
                        v["terminalId"].as_str().unwrap(),
                        v["sequence"].as_u64().unwrap()
                    ))
                    .collect::<Vec<_>>(),
                [("a", 1), ("a", 2), ("b", 1), ("a", 3)],
            );
            assert!(f.socket.is_open());
        })
        .await;
}

#[tokio::test]
async fn bounds_a_noisy_terminal_without_closing_other_multiplexed_sessions() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let noisy = f.new_shell().await;
            let other = f.new_shell().await;
            f.attach(&noisy, "noisy").await;
            f.attach(&other, "other").await;
            let peer = f.streams.peer(&f.socket);
            f.wire.writes.borrow_mut().clear();
            f.wire.blocked.set(true);
            output(&peer, &noisy, "noisy", 1, "blocked");
            output(&peer, &other, "other", 1, "healthy");
            for sequence in 2..=257 {
                output(&peer, &noisy, "noisy", sequence, "pending");
            }
            f.wire.blocked.set(false);
            f.streams.drained(&f.socket);
            let inventory = f.inventory().await;
            let status = |id: &str| {
                inventory
                    .iter()
                    .find(|terminal| terminal.terminal_id == id)
                    .unwrap()
                    .attachment_status
            };
            assert_eq!(status(&noisy), TerminalServerAttachmentStatus::Detached);
            assert_eq!(status(&other), TerminalServerAttachmentStatus::Attached);
            let writes = f.wire.writes.borrow();
            assert_eq!(writes.len(), 3);
            assert_eq!(writes[0]["data"], "blocked");
            assert_eq!(writes[1]["data"], "healthy");
            assert_eq!(writes[2]["code"], "terminal-backpressure");
            assert_eq!(writes[2]["terminalId"], noisy);
            assert!(f.socket.is_open());
        })
        .await;
}

#[tokio::test]
async fn fragments_large_replay_while_backpressured_without_closing_the_socket() {
    use garcon_contract::terminal::framing::TERMINAL_STREAM_TARGET_MESSAGE_BYTES;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let id = f.new_shell().await;
            let terminal = f.inventory().await.into_iter().next().unwrap();
            let peer = f.streams.peer(&f.socket);
            f.wire.blocked.set(true);
            output(&peer, "first", "first", 1, "blocked");
            peer.send_terminal_message(TerminalStreamServerMessage {
                payload: TerminalStreamServerPayload::TerminalAttached {
                    terminal,
                    replay: vec![TerminalOutputChunk {
                        sequence: Number(1.0),
                        data: "\0".repeat(200_000),
                    }],
                },
                attachment_id: Some("replay".into()),
            });
            assert_eq!(f.wire.writes.borrow().len(), 1);
            f.wire.blocked.set(false);
            f.streams.drained(&f.socket);
            let writes = f.wire.writes.borrow();
            let fragments: Vec<_> = writes
                .iter()
                .filter(|v| v["type"] == "terminal-output-fragment")
                .collect();
            assert!(fragments.len() > 1);
            for (index, fragment) in fragments.iter().enumerate() {
                assert_eq!(fragment["terminalId"], id);
                assert_eq!(fragment["fragmentIndex"], index);
                assert_eq!(fragment["fragmentCount"], fragments.len());
            }
            assert!(
                f.wire
                    .lengths
                    .borrow()
                    .iter()
                    .all(|len| *len <= TERMINAL_STREAM_TARGET_MESSAGE_BYTES)
            );
            assert!(f.socket.is_open());
        })
        .await;
}
