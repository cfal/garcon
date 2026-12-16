mod session_setup;
mod tls;

use std::{cell::Cell, rc::Weak, time::Duration};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_base::panic_containment::test_fault;
use garcon_cases::child_test::{run_child_test, run_passing_child_test};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_js::json::{Opaque, parse, stringify};
use hmac::{Hmac, Mac};
use hyper::Request;
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::{LocalSet, spawn_local, yield_now};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use url::Url;

use crate::bulk_connection::{BulkConnectionTiming, BulkPhase};
use crate::fault_points;
use crate::limits::{BULK_CONTROL_RESERVE_MESSAGES, RPC_QUEUE_MESSAGES};
use crate::link_handshake::{LinkDialTarget, LinkHello};
use crate::message_session::SessionSocket;
use crate::noise_ws::{
    NoiseClientOptions, NoiseErrorCode, NoiseFrame, NoiseMessage, NoiseOptions, NoiseTransport,
    RejectedWrite, connect_noise_web_socket,
};
use crate::rpc::{ExecutorRpc, RpcCallOptions};
use crate::rpc_admission::RpcAdmissionBudgets;
use crate::rpc_connection::{ExecutorRpcConnection, ParkedRpcLanes, RpcConnectionOptions};
use crate::rpc_journal::{RpcReplyJournal, RpcReplyJournalOptions};
use crate::rpc_lane::{BulkConnectionControl, BulkControlType};
use crate::session_transport::SessionTransportOptions;
use serde_json::json;

use super::handshake::hex;
use super::listener::{LISTENER_ACCEPT_BACKOFF, LISTENER_MAX_PANICS, accept_client};
use super::*;
use crate::rpc_protocol::RpcMethod;

const EXECUTOR_ID: &str = "22222222-2222-4222-8222-222222222222";

fn options(role: LinkRole) -> WebSocketLinkOptions {
    let mut options = WebSocketLinkOptions::new(role, URL_SAFE_NO_PAD.encode([42; 32]));
    options.executor_id = Some(EXECUTOR_ID.to_owned());
    options.no_tls = true;
    options.redial_delays_ms = Some(vec![20]);
    options
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(3), future).await.unwrap()
}

async fn eventually(mut condition: impl FnMut() -> bool) {
    within(async {
        while !condition() {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

async fn listen(link: &Rc<WebSocketLink>) -> String {
    link.listen(0, "0.0.0.0", None).await.unwrap()
}

fn connected(link: &WebSocketLink) -> Option<Rc<SessionTransport>> {
    link.current().filter(|session| session.connected())
}

fn raw_worker(address: &str, hello: LinkHello) -> Rc<NoiseConnection> {
    let hello = Opaque::parse(&serde_json::to_string(&hello).unwrap()).unwrap();
    let peer = RefCell::new(None);
    connect_noise_web_socket(
        address,
        NoiseClientOptions {
            psk: vec![42; 32],
            context: EXECUTOR_NOISE_CONTEXT.to_owned(),
            limits: None,
            on_open: Some(Rc::new({
                let hello = hello.clone();
                move |socket, ()| {
                    socket.send(NoiseMessage::Text(stringify(hello.as_value())))?;
                    Ok(())
                }
            })),
            on_message: Rc::new(move |socket, message| {
                let NoiseMessage::Text(message) = message else {
                    return Ok(());
                };
                let frame = parse(&message).unwrap();
                if frame["type"] == "hello" {
                    *peer.borrow_mut() = Some(frame);
                } else if frame["type"] == "proof" {
                    let transcript = json!([
                        "garcon-executor",
                        "worker",
                        [peer.borrow().as_ref().unwrap(), hello.as_value()]
                    ]);
                    let secret = URL_SAFE_NO_PAD.encode([42; 32]);
                    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
                    mac.update(stringify(&transcript).as_bytes());
                    socket.send(NoiseMessage::Text(
                        json!({
                            "type": "proof", "signature": hex(&mac.finalize().into_bytes())
                        })
                        .to_string(),
                    ))?;
                }
                Ok(())
            }),
            on_error: None,
            on_close: None,
            tls: None,
            allow_unverified_tls: false,
            signal: None,
        },
    )
    .unwrap()
}

fn worker_hello() -> LinkHello {
    LinkHello {
        version: LINK_VERSION.clone(),
        role: LinkRole::Worker,
        executor_id: Some(EXECUTOR_ID.to_owned()),
        runtime_id: "synthetic-runtime".to_owned(),
        nonce: "42".repeat(32),
        lane: RpcLane::Primary,
        session_id: None,
        primary_session_id: None,
    }
}

fn synthetic_hello(role: LinkRole) -> LinkHello {
    LinkHello {
        role,
        session_id: (role == LinkRole::Controller)
            .then(|| "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into()),
        ..worker_hello()
    }
}

enum HandshakeFault {
    MalformedHello,
    Hello(LinkHello),
    InvalidProof(LinkRole, bool),
    WrongKey,
    ShortRecord,
}

fn faulty_handshake(listener: &Rc<WebSocketLink>, fault: HandshakeFault) -> EncryptedPath {
    let fault = Rc::new(fault);
    let send_hello = fault.clone();
    let receive_proof = fault.clone();
    let left = NoiseConnection::new(
        true,
        NoiseOptions {
            psk: if matches!(*fault, HandshakeFault::WrongKey) {
                vec![43; 32]
            } else {
                vec![42; 32]
            },
            context: EXECUTOR_NOISE_CONTEXT.into(),
            limits: None,
            on_open: Some(Rc::new(move |socket, ()| {
                let hello = match send_hello.as_ref() {
                    HandshakeFault::MalformedHello => r#"{"type": SYNTHETIC_SENTINEL}"#.to_owned(),
                    HandshakeFault::Hello(hello) => serde_json::to_string(hello).unwrap(),
                    HandshakeFault::InvalidProof(role, _) => {
                        serde_json::to_string(&synthetic_hello(*role)).unwrap()
                    }
                    HandshakeFault::WrongKey | HandshakeFault::ShortRecord => return Ok(()),
                };
                socket.send(NoiseMessage::Text(hello))?;
                Ok(())
            })),
            on_message: Rc::new(move |socket, message| {
                if let (HandshakeFault::InvalidProof(_, reflect), NoiseMessage::Text(message)) =
                    (receive_proof.as_ref(), message)
                {
                    let frame = parse(&message).unwrap();
                    if frame["type"] == "proof" {
                        let signature = if *reflect {
                            frame["signature"].as_str().unwrap().to_owned()
                        } else {
                            "0".repeat(64)
                        };
                        socket.send(NoiseMessage::Text(
                            json!({"type":"proof","signature":signature}).to_string(),
                        ))?;
                    }
                }
                Ok(())
            }),
            on_error: None,
            on_close: None,
        },
        None,
    )
    .unwrap();
    let right = NoiseConnection::new(false, listener.noise_options(None), None).unwrap();
    let from_left = Rc::default();
    let from_right = Rc::default();
    listener.track_socket(right.clone(), None);
    right.attach(Rc::new(EncryptedWire {
        peer: Rc::downgrade(&left),
        fault: Rc::clone(&from_right),
        records: None,
    }));
    left.attach(Rc::new(EncryptedWire {
        peer: Rc::downgrade(&right),
        fault: Rc::clone(&from_left),
        records: None,
    }));
    EncryptedPath {
        from_left,
        from_right,
        left,
        right,
    }
}

fn failures(link: &WebSocketLink) -> (Subscription, mpsc::UnboundedReceiver<LinkFailure>) {
    let (send, receive) = mpsc::unbounded_channel();
    let subscription = link.on_error(Rc::new(move |failure| {
        let _ = send.send(failure.clone());
    }));
    (subscription, receive)
}

fn other_role(role: LinkRole) -> LinkRole {
    match role {
        LinkRole::Controller => LinkRole::Worker,
        LinkRole::Worker => LinkRole::Controller,
    }
}

#[tokio::test(start_paused = true)]
async fn authentication_reports_sanitized_hello_and_proof_failures_for_both_roles() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let listener = WebSocketLink::new(options(role)).unwrap();
                let (_off, mut errors) = failures(&listener);
                let accepted = Rc::new(Cell::new(0));
                let counter = accepted.clone();
                let _sessions = listener
                    .on_session(Rc::new(move |_| {
                        counter.set(counter.get() + 1);
                        Ok(())
                    }))
                    .unwrap();
                for (fault, lane, count, reason) in [
                    (
                        HandshakeFault::MalformedHello,
                        None,
                        1,
                        "Malformed executor handshake frame",
                    ),
                    (
                        HandshakeFault::InvalidProof(other_role(role), false),
                        Some(RpcLane::Primary),
                        1,
                        "Executor proof is missing or invalid",
                    ),
                    (
                        HandshakeFault::InvalidProof(other_role(role), true),
                        Some(RpcLane::Primary),
                        2,
                        "Executor proof is missing or invalid",
                    ),
                ] {
                    let path = faulty_handshake(&listener, fault);
                    within(path.left.closed()).await;
                    let failure = within(errors.recv()).await.unwrap();
                    assert_eq!(
                        failure,
                        LinkFailure {
                            lane,
                            count,
                            reason: Some(reason.into()),
                            message: "Executor authentication failed".into(),
                        }
                    );
                    assert!(
                        !serde_json::to_string(&failure)
                            .unwrap()
                            .contains("SYNTHETIC_SENTINEL")
                    );
                    assert_eq!(accepted.get(), 0);
                    assert!(listener.current().is_none());
                }
                assert!(errors.try_recv().is_err());
                listener.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn authentication_and_version_counters_restart_when_the_reason_or_build_changes() {
    LocalSet::new().run_until(async {
        let listener = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
        let (_off, mut errors) = failures(&listener);
        for (fault, count, reason) in [
            (HandshakeFault::MalformedHello, 1, "Malformed executor handshake frame"),
            (HandshakeFault::MalformedHello, 2, "Malformed executor handshake frame"),
            (HandshakeFault::Hello(synthetic_hello(LinkRole::Controller)), 1, "Executor handshake mismatch"),
        ] {
            let path = faulty_handshake(&listener, fault);
            within(path.left.closed()).await;
            assert_eq!(within(errors.recv()).await.unwrap(), LinkFailure {
                lane: None, message: "Executor authentication failed".into(), count, reason: Some(reason.into()),
            });
        }
        for (version, count) in [("synthetic-old", 1), ("synthetic-old", 2), ("synthetic-other", 1)] {
            let path = faulty_handshake(&listener, HandshakeFault::Hello(LinkHello {
                version: version.into(), ..synthetic_hello(LinkRole::Worker)
            }));
            within(path.left.closed()).await;
            assert_eq!(within(errors.recv()).await.unwrap(), LinkFailure {
                lane: Some(RpcLane::Primary), count, reason: None,
                message: format!("Executor version mismatch: local {}, peer \"{version}\". Use matching builds.", *LINK_VERSION),
            });
        }
        assert!(errors.try_recv().is_err());
        listener.dispose().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn both_roles_distinguish_all_incompatible_builds_from_authentication_failures() {
    LocalSet::new()
        .run_until(async {
            let (release, revision) = LINK_VERSION.rsplit_once("+protocol.").unwrap();
            let revision: u32 = revision.parse().unwrap();
            for role in [LinkRole::Controller, LinkRole::Worker] {
                for version in [
                    "synthetic-incompatible".to_owned(),
                    release.to_owned(),
                    format!("{release}+protocol.{}", revision - 1),
                    format!("{release}+protocol.{}", revision + 1),
                ] {
                    let listener = WebSocketLink::new(options(role)).unwrap();
                    let (_off, mut errors) = failures(&listener);
                    let path = faulty_handshake(
                        &listener,
                        HandshakeFault::Hello(LinkHello {
                            version: version.clone(),
                            ..synthetic_hello(other_role(role))
                        }),
                    );
                    within(path.left.closed()).await;
                    assert_eq!(
                        within(errors.recv()).await.unwrap(),
                        LinkFailure {
                            lane: Some(RpcLane::Primary),
                            count: 1,
                            reason: None,
                            message: format!(
                                "Executor version mismatch: local {}, peer \"{version}\". Use matching builds.",
                                *LINK_VERSION
                            ),
                        }
                    );
                    assert!(errors.try_recv().is_err());
                    assert!(listener.current().is_none());
                    listener.dispose().await;
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn alternating_encrypted_failures_count_independently_until_an_authenticated_session() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let (_off, mut errors) = failures(&controller);
            let wrong_key = || faulty_handshake(&controller, HandshakeFault::WrongKey);
            for count in 1..=3 {
                let wrong = wrong_key();
                within(wrong.left.closed()).await;
                let auth = within(errors.recv()).await.unwrap();
                assert_eq!(
                    auth,
                    LinkFailure {
                        lane: None,
                        count,
                        reason: None,
                        message: "Executor encrypted connection failed (AUTHENTICATION_FAILED)"
                            .into(),
                    }
                );
                let short = faulty_handshake(&controller, HandshakeFault::ShortRecord);
                short.right.receive(NoiseFrame::Binary(&[0; 8]));
                within(short.left.closed()).await;
                assert_eq!(
                    within(errors.recv()).await.unwrap(),
                    LinkFailure {
                        lane: None,
                        count,
                        reason: None,
                        message: "Executor encrypted connection failed (PROTOCOL_ERROR)".into(),
                    }
                );
            }
            let _path = connect_in_memory(&worker, &controller, primary_target());
            let ready = within(controller.ready()).await.unwrap();
            within(worker.ready()).await.unwrap();
            let wrong = wrong_key();
            within(wrong.left.closed()).await;
            assert_eq!(within(errors.recv()).await.unwrap().count, 1);
            assert!(ready.connected());
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[test]
fn redial_delays_reject_empty_lists_and_numbers_that_are_not_safe_integers() {
    for delays in [vec![], vec![1_u64 << 53], vec![u64::MAX]] {
        let mut options = options(LinkRole::Worker);
        options.redial_delays_ms = Some(delays);
        let error = WebSocketLink::new(options).err().unwrap();
        assert_eq!(
            error.to_string(),
            "Executor redial delays must be non-negative integers"
        );
    }
}

#[tokio::test]
async fn authenticated_reconnect_replaces_the_socket_and_does_not_replay_old_messages() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
                let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
                let (send, mut messages) = mpsc::unbounded_channel();
                let _session = controller
                    .on_session(Rc::new(move |session| {
                        let send = send.clone();
                        let id = session.id.clone();
                        session.retain_subscription(session.on_message(Rc::new(move |body| {
                            send.send((id.clone(), body.to_owned())).unwrap();
                            Ok(())
                        })));
                        Ok(())
                    }))
                    .unwrap();
                let (dialer, listener) = if role == LinkRole::Controller {
                    (&controller, &worker)
                } else {
                    (&worker, &controller)
                };
                dialer.dial(&listen(listener).await).unwrap();
                let old = within(controller.ready()).await.unwrap();
                let outgoing = within(worker.ready()).await.unwrap();
                outgoing.send("first".into()).unwrap();
                assert_eq!(
                    within(messages.recv()).await.unwrap(),
                    (old.id.clone(), "first".into())
                );
                old.close(None);
                eventually(|| !outgoing.connected()).await;
                assert!(outgoing.send("not replayed".into()).is_err());
                eventually(|| {
                    connected(&worker).is_some_and(|current| current.id != old.id)
                        && connected(&controller).is_some_and(|current| current.id != old.id)
                })
                .await;
                let next = controller.current().unwrap();
                let remote = worker.current().unwrap();
                assert_eq!(next.peer_runtime_id, worker.runtime_id);
                assert_eq!(next.id, remote.id);
                remote.send("last".into()).unwrap();
                assert_eq!(
                    within(messages.recv()).await.unwrap(),
                    (next.id.clone(), "last".into())
                );
                assert!(messages.try_recv().is_err());
                worker.dispose().await;
                controller.dispose().await;
            }
        })
        .await;
}

#[tokio::test]
async fn disposing_an_authenticated_listener_releases_its_port() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let next = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let address = listen(&controller).await;
            let port = Url::parse(&address).unwrap().port().unwrap();
            worker.dial(&address).unwrap();
            assert!(within(controller.ready()).await.unwrap().connected());
            assert!(within(worker.ready()).await.unwrap().connected());
            controller.dispose().await;
            let bound = next.listen(port, "0.0.0.0", None).await.unwrap();
            assert_eq!(Url::parse(&bound).unwrap().port(), Some(port));
            worker.dispose().await;
            next.dispose().await;
        })
        .await;
}

#[derive(Clone, Copy, Default)]
enum Fault {
    #[default]
    None,
    Blackhole,
    FirstFrameOnly,
    BlockAfterOneFrame,
    FailAfterOneFrame,
    Corrupt,
    Short,
    FailWrite,
    FullBuffer,
    IsolatedClose,
}

type WireRecords = Rc<RefCell<Vec<Vec<u8>>>>;

struct EncryptedWire {
    peer: Weak<NoiseConnection>,
    fault: Rc<Cell<Fault>>,
    records: Option<WireRecords>,
}

impl NoiseTransport for EncryptedWire {
    fn buffered_amount(&self) -> usize {
        if matches!(self.fault.get(), Fault::FullBuffer) {
            32 * 1024 * 1024
        } else {
            0
        }
    }

    fn write(&self, mut frame: Vec<u8>) -> Result<(), RejectedWrite> {
        match self.fault.get() {
            Fault::Blackhole | Fault::IsolatedClose => return Ok(()),
            Fault::FirstFrameOnly => self.fault.set(Fault::Blackhole),
            Fault::BlockAfterOneFrame => self.fault.set(Fault::FullBuffer),
            Fault::FailAfterOneFrame => self.fault.set(Fault::FailWrite),
            Fault::Corrupt => frame[0] ^= 1,
            Fault::Short => frame.truncate(8),
            Fault::FailWrite => return Err(RejectedWrite),
            _ => {}
        }
        if let Some(records) = &self.records {
            records.borrow_mut().push(frame.clone());
        }
        let peer = self.peer.upgrade().ok_or(RejectedWrite)?;
        spawn_local(async move { peer.receive(NoiseFrame::Binary(&frame)) });
        Ok(())
    }

    fn close(&self) {
        if matches!(self.fault.get(), Fault::IsolatedClose) {
            return;
        }
        if let Some(peer) = self.peer.upgrade() {
            spawn_local(async move { peer.fail(NoiseErrorCode::TransportClosed) });
        }
    }

    fn abort(&self) {
        self.close();
    }
}

struct EncryptedPath {
    from_left: Rc<Cell<Fault>>,
    from_right: Rc<Cell<Fault>>,
    left: Rc<NoiseConnection>,
    right: Rc<NoiseConnection>,
}

fn connect_in_memory(
    left: &Rc<WebSocketLink>,
    right: &Rc<WebSocketLink>,
    target: LinkDialTarget,
) -> EncryptedPath {
    connect_with_fault(left, right, target, Fault::None)
}

fn connect_with_fault(
    left: &Rc<WebSocketLink>,
    right: &Rc<WebSocketLink>,
    target: LinkDialTarget,
    fault: Fault,
) -> EncryptedPath {
    connect_observed(left, right, target, fault, None)
}

#[derive(Default)]
struct CapturedRecords {
    left: WireRecords,
    right: WireRecords,
}

fn connect_observed(
    left: &Rc<WebSocketLink>,
    right: &Rc<WebSocketLink>,
    target: LinkDialTarget,
    fault: Fault,
    captured: Option<&CapturedRecords>,
) -> EncryptedPath {
    let a = NoiseConnection::new(true, left.noise_options(Some(target)), None).unwrap();
    let b = NoiseConnection::new(false, right.noise_options(None), None).unwrap();
    left.track_socket(a.clone(), None);
    right.track_socket(b.clone(), None);
    let from_left = Rc::new(Cell::new(fault));
    let from_right = Rc::default();
    b.attach(Rc::new(EncryptedWire {
        peer: Rc::downgrade(&a),
        fault: Rc::clone(&from_right),
        records: captured.map(|captured| captured.right.clone()),
    }));
    a.attach(Rc::new(EncryptedWire {
        peer: Rc::downgrade(&b),
        fault: Rc::clone(&from_left),
        records: captured.map(|captured| captured.left.clone()),
    }));
    EncryptedPath {
        from_left,
        from_right,
        left: a,
        right: b,
    }
}

fn primary_target() -> LinkDialTarget {
    LinkDialTarget {
        lane: RpcLane::Primary,
        session_id: None,
        primary_session_id: None,
    }
}

#[tokio::test(start_paused = true)]
async fn a_wire_observer_sees_no_credentials_or_large_application_payload_across_reconnect() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let payload = "synthetic-private-execution-payload/".repeat(8192);
            let mut prior_id = None;
            let mut prior_handshake = None;
            for _ in 0..2 {
                let records = CapturedRecords::default();
                let _path = connect_observed(
                    &controller,
                    &worker,
                    primary_target(),
                    Fault::None,
                    Some(&records),
                );
                eventually(|| connected(&controller).is_some() && connected(&worker).is_some())
                    .await;
                let receiving = controller.current().unwrap();
                let sending = worker.current().unwrap();
                assert_ne!(Some(receiving.id.as_str()), prior_id.as_deref());
                let (send, mut messages) = mpsc::unbounded_channel();
                let _received = receiving.on_message(Rc::new(move |body| {
                    send.send(body.to_owned()).unwrap();
                    Ok(())
                }));
                sending.send(payload.clone()).unwrap();
                assert_eq!(within(messages.recv()).await.unwrap(), payload);
                assert!(messages.try_recv().is_err());
                {
                    let left = records.left.borrow();
                    let right = records.right.borrow();
                    assert_ne!(prior_handshake.as_ref(), right.first());
                    prior_handshake = right.first().cloned();
                    assert!(prior_handshake.is_some());
                    assert!(
                        left.iter()
                            .chain(right.iter())
                            .all(|frame| frame.len() <= 65_535)
                    );
                    let captured: Vec<_> =
                        left.iter().chain(right.iter()).flatten().copied().collect();
                    for forbidden in [
                        controller.options.secret.as_bytes(),
                        &[42; 32],
                        b"synthetic-private-execution-payload",
                        b"\"type\":\"hello\"",
                    ] {
                        assert!(
                            !captured
                                .windows(forbidden.len())
                                .any(|window| window == forbidden)
                        );
                    }
                }
                prior_id = Some(receiving.id.clone());
                receiving.close(None);
                eventually(|| !sending.connected()).await;
            }
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_encrypted_binary_hello_cannot_create_a_garcon_session() {
    LocalSet::new()
        .run_until(async {
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let raw = NoiseConnection::new(
                true,
                NoiseOptions {
                    psk: vec![42; 32],
                    context: EXECUTOR_NOISE_CONTEXT.into(),
                    limits: None,
                    on_open: Some(Rc::new(|socket, ()| {
                        socket.send(NoiseMessage::Binary(
                            br#"{"type":"hello","role":"controller"}"#.to_vec(),
                        ))?;
                        Ok(())
                    })),
                    on_message: Rc::new(|_, _| Ok(())),
                    on_error: None,
                    on_close: None,
                },
                None,
            )
            .unwrap();
            let ingress = NoiseConnection::new(false, worker.noise_options(None), None).unwrap();
            worker.track_socket(ingress.clone(), None);
            ingress.attach(Rc::new(EncryptedWire {
                peer: Rc::downgrade(&raw),
                fault: Rc::default(),
                records: None,
            }));
            raw.attach(Rc::new(EncryptedWire {
                peer: Rc::downgrade(&ingress),
                fault: Rc::default(),
                records: None,
            }));
            within(raw.closed()).await;
            assert!(worker.current().is_none());
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_encrypted_fragment_never_replays_on_the_replacement_connection() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let path = connect_in_memory(&controller, &worker, primary_target());
            let old = within(controller.ready()).await.unwrap();
            let sending = within(worker.ready()).await.unwrap();
            let (send, mut received) = mpsc::unbounded_channel();
            let listen = Rc::new(move |body: &str| {
                send.send(body.to_owned()).unwrap();
                Ok(())
            });
            let _old_messages = old.on_message(listen.clone());
            path.from_right.set(Fault::FailAfterOneFrame);
            assert!(
                sending
                    .send("synthetic-large-message/".repeat(8192))
                    .is_err()
            );
            assert!(!sending.connected());
            eventually(|| !old.connected()).await;
            let _next_path = connect_in_memory(&controller, &worker, primary_target());
            eventually(|| connected(&controller).is_some() && connected(&worker).is_some()).await;
            let replacement = controller.current().unwrap();
            assert_ne!(replacement.id, old.id);
            let _new_messages = replacement.on_message(listen);
            let next = worker.current().unwrap();
            assert_ne!(next.id, sending.id);
            next.send("new session".into()).unwrap();
            assert_eq!(within(received.recv()).await.unwrap(), "new session");
            assert!(received.try_recv().is_err());
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[test]
fn noncanonical_shared_keys_are_rejected_without_echoing_input() {
    for key in [
        "short".to_owned(),
        "test-secret-longer-than-32-characters".into(),
        "B".repeat(43),
    ] {
        let error = WebSocketLink::new(WebSocketLinkOptions::new(LinkRole::Worker, key.clone()))
            .err()
            .unwrap();
        assert!(error.to_string().contains("32-byte"));
        assert!(!error.to_string().contains(&key));
    }
}

fn tls_link(role: LinkRole, unverified: bool, secret_byte: u8) -> Rc<WebSocketLink> {
    let mut config = options(role);
    config.no_tls = false;
    config.allow_unverified_tls = unverified;
    config.secret = URL_SAFE_NO_PAD.encode([secret_byte; 32]);
    config.redial_delays_ms = Some(vec![60_000]);
    WebSocketLink::new(config).unwrap()
}

type InstalledConnection = Rc<RefCell<Option<Rc<ExecutorRpcConnection>>>>;

fn install_tls_connections(link: &Rc<WebSocketLink>) -> (Subscription, InstalledConnection) {
    let installed: InstalledConnection = Rc::default();
    let slot = installed.clone();
    let link_ref = Rc::downgrade(link);
    let subscription = link
        .on_session(Rc::new(move |transport| {
            let link = link_ref.upgrade().unwrap();
            let connection =
                ExecutorRpcConnection::new(link.clone(), transport.clone(), Default::default())?;
            let endpoint = connection.on_endpoint(Rc::new(|endpoint| {
                endpoint.handle(Rc::new(|_, _, _, _| {
                    Box::pin(async {
                        Ok(Some(Opaque::from_value(
                            json!({"files":[],"truncated":false}),
                        )))
                    })
                }));
                Ok(())
            }))?;
            connection.retain_subscription(endpoint);
            slot.replace(Some(connection.clone()));
            if link.role() == LinkRole::Controller {
                spawn_local(async move {
                    if transport.ready().await.is_ok() && transport.connected() {
                        connection.activate().unwrap();
                    }
                });
            }
            Ok(())
        }))
        .unwrap();
    (subscription, installed)
}

async fn tls_bulk(slot: &InstalledConnection) -> Rc<ExecutorRpc> {
    eventually(|| slot.borrow().is_some()).await;
    let connection = slot.borrow().as_ref().unwrap().clone();
    within(connection.bulk.wait(None, None)).await.unwrap()
}

#[tokio::test]
async fn wss_pairs_both_lanes_with_trusted_or_explicitly_unverified_tls_but_always_requires_noise()
{
    const ADDRESS: &str = "GARCON_PAIRED_WSS_TEST_ADDRESS";
    const ROLE: &str = "GARCON_PAIRED_WSS_TEST_DIALER";
    LocalSet::new().run_until(async {
        if let Ok(address) = std::env::var(ADDRESS) {
            let role = if std::env::var(ROLE).unwrap() == "controller" { LinkRole::Controller } else { LinkRole::Worker };
            let link = tls_link(role, false, 42);
            let (_endpoint, connection) = install_tls_connections(&link);
            link.dial(&address).unwrap();
            let ready = tls_bulk(&connection).await;
            assert!(ready.transport.connected());
            link.dispose().await;
            return;
        }
        let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let certificate = cert.pem().into_bytes();
        let key = signing_key.serialize_pem().into_bytes();
        let home = tempfile::tempdir().unwrap();
        let ca = home.path().join("ca.pem");
        std::fs::write(&ca, &certificate).unwrap();
        for (dialer, listener) in [(LinkRole::Controller, LinkRole::Worker), (LinkRole::Worker, LinkRole::Controller)] {
            let peer = tls_link(listener, false, 42);
            let (_peer_endpoint, listening) = install_tls_connections(&peer);
            let address = peer.listen(0, "0.0.0.0", Some(ExecutorListenerTls { cert: certificate.clone(), key: key.clone() })).await.unwrap();
            for (unverified, key) in [(false, 42), (true, 9)] {
                let rejected = tls_link(dialer, unverified, key);
                let (send, mut failures) = mpsc::unbounded_channel();
                let _failure = rejected.on_error(Rc::new(move |failure| send.send(failure.clone()).unwrap()));
                rejected.dial(&address).unwrap();
                within(failures.recv()).await.unwrap();
                assert!(rejected.current().is_none());
                assert!(peer.current().is_none());
                rejected.dispose().await;
            }
            let accepted = tls_link(dialer, true, 42);
            let (_accepted_endpoint, dialing) = install_tls_connections(&accepted);
            accepted.dial(&address).unwrap();
            let (left, right) = tokio::join!(tls_bulk(&dialing), tls_bulk(&listening));
            assert_eq!(left.transport.id, right.transport.id);
            let caller = if dialer == LinkRole::Controller { left } else { right };
            assert_eq!(within(files_list(&caller)).await.unwrap().unwrap().as_value(), &json!({"files":[],"truncated":false}));
            assert!(accepted.current().unwrap().connected());
            accepted.dispose().await;
            eventually(|| peer.current().is_none()).await;
            let mut trusted = tokio::process::Command::new(std::env::current_exe().unwrap());
            let test = "websocket_link::tests::wss_pairs_both_lanes_with_trusted_or_explicitly_unverified_tls_but_always_requires_noise";
            trusted
                .args(["--exact", test, "--test-threads=1"])
                .env(ADDRESS, address).env(ROLE, dialer.as_str())
                .env("NODE_EXTRA_CA_CERTS", &ca).env_remove("SSL_CERT_FILE").env("SSL_CERT_DIR", "")
                .env_remove("NODE_USE_SYSTEM_CA");
            let status = run_child_test(trusted).await;
            let stdout = String::from_utf8_lossy(&status.stdout);
            assert!(status.status.success() && stdout.contains("1 passed"), "trusted TLS child failed: {stdout} {}", String::from_utf8_lossy(&status.stderr));
            peer.dispose().await;
        }
    }).await;
}

#[tokio::test]
async fn allowing_unverified_certificates_does_not_authorize_plain_websocket() {
    let worker = tls_link(LinkRole::Worker, true, 42);
    let error = worker.dial("ws://127.0.0.1:1/executor").unwrap_err();
    assert!(error.to_string().contains("require TLS"));
    assert!(!worker.is_dialer());
    worker.dispose().await;
}

#[tokio::test(start_paused = true)]
async fn session_socket_frames_preserve_split_utf8_and_stop_at_the_watermark() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let path = connect_in_memory(&controller, &worker, primary_target());
            let receiver = within(worker.ready()).await.unwrap();
            within(controller.ready()).await.unwrap();
            let (send, mut messages) = mpsc::unbounded_channel();
            let _received = receiver.on_message(Rc::new(move |body| {
                send.send(body.to_owned()).unwrap();
                Ok(())
            }));
            let socket =
                crate::session_socket::SessionSocketFrames::new(path.left, Rc::new(|| {}), None);
            path.from_left.set(Fault::BlockAfterOneFrame);
            let text = "\u{20ac}".repeat(300_000);
            socket.send(text.clone()).unwrap();
            assert!(!socket.can_send(0));
            assert!(
                socket
                    .send("next".into())
                    .unwrap_err()
                    .to_string()
                    .contains("not writable")
            );
            yield_now().await;
            assert!(messages.try_recv().is_err());
            path.from_left.set(Fault::None);
            assert_eq!(within(messages.recv()).await.unwrap(), text);
            assert!(socket.can_send(0));
            assert!(messages.try_recv().is_err());
            socket.dispose();
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn disposing_a_blocked_session_socket_cancels_its_partial_send() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let path = connect_in_memory(&controller, &worker, primary_target());
            let receiver = within(worker.ready()).await.unwrap();
            within(controller.ready()).await.unwrap();
            let (send, mut messages) = mpsc::unbounded_channel();
            let _received = receiver.on_message(Rc::new(move |body| {
                send.send(body.to_owned()).unwrap();
                Ok(())
            }));
            let socket =
                crate::session_socket::SessionSocketFrames::new(path.left, Rc::new(|| {}), None);
            path.from_left.set(Fault::BlockAfterOneFrame);
            socket.send("x".repeat(1024 * 1024)).unwrap();
            assert!(!socket.can_send(0));
            socket.dispose();
            path.from_left.set(Fault::None);
            sleep(Duration::from_millis(30)).await;
            assert!(socket.can_send(0));
            assert!(messages.try_recv().is_err());
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

fn closures(link: &WebSocketLink) -> (Subscription, mpsc::UnboundedReceiver<LinkClosure>) {
    let (send, receive) = mpsc::unbounded_channel();
    let subscription = link.on_closure(Rc::new(move |closure| {
        let _ = send.send(closure.clone());
    }));
    (subscription, receive)
}

#[tokio::test(start_paused = true)]
async fn displaces_unproven_sockets_before_proven_ones_and_never_displaces_an_open_socket() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let _opened = connect_in_memory(&worker, &controller, primary_target());
            within(controller.ready()).await.unwrap();
            let proving_peer = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let proven = connect_with_fault(
                &proving_peer,
                &controller,
                primary_target(),
                Fault::FirstFrameOnly,
            );
            eventually(|| proven.right.ready_state() == NoiseReadyState::Confirming).await;
            let silent = NoiseConnection::new(false, controller.noise_options(None), None).unwrap();
            controller.track_socket(silent.clone(), None);
            let to_displace = displaceable_socket(&controller.state.borrow()).unwrap();
            assert!(Rc::ptr_eq(&to_displace, &silent));
            to_displace.close();
            let to_displace = displaceable_socket(&controller.state.borrow()).unwrap();
            assert!(Rc::ptr_eq(&to_displace, &proven.right));
            to_displace.close();
            assert!(displaceable_socket(&controller.state.borrow()).is_none());
            assert!(controller.current().unwrap().connected());
            controller.dispose().await;
            worker.dispose().await;
            proving_peer.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_dial_whose_encrypted_handshake_never_completes() {
    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                handshake_timeout_ms: Some(50),
                ..NoiseLimits::default()
            });
            let controller = WebSocketLink::new(config).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let (send, mut failures) = mpsc::unbounded_channel();
            let _off =
                controller.on_error(Rc::new(move |failure| send.send(failure.clone()).unwrap()));
            let _blackhole =
                connect_with_fault(&controller, &worker, primary_target(), Fault::Blackhole);
            assert_eq!(
                within(failures.recv()).await.unwrap(),
                LinkFailure {
                    lane: Some(RpcLane::Primary),
                    message: "Executor encrypted connection failed (HANDSHAKE_TIMEOUT)".to_owned(),
                    count: 1,
                    reason: None,
                }
            );
            assert!(controller.current().is_none());
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closure_diagnostics_distinguish_noise_record_errors_socket_writes_and_network_loss() {
    LocalSet::new()
        .run_until(async {
            use LinkClosureCause::{ProtocolError, SocketClosed, SocketError};
            for dialer in [LinkRole::Controller, LinkRole::Worker] {
                let other = if dialer == LinkRole::Controller {
                    LinkRole::Worker
                } else {
                    LinkRole::Controller
                };
                for (fault, left_cause, left_reason, right_cause, right_reason) in [
                    (
                        Fault::Corrupt,
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                        ProtocolError,
                        "AUTHENTICATION_FAILED",
                    ),
                    (
                        Fault::Short,
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                        ProtocolError,
                        "PROTOCOL_ERROR",
                    ),
                    (
                        Fault::FailWrite,
                        SocketError,
                        "TRANSPORT_ERROR",
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                    ),
                    (
                        Fault::FullBuffer,
                        SocketError,
                        "BACKPRESSURE",
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                    ),
                    (
                        Fault::Blackhole,
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                        SocketClosed,
                        "TRANSPORT_CLOSED",
                    ),
                ] {
                    let left = WebSocketLink::new(options(dialer)).unwrap();
                    let right = WebSocketLink::new(options(other)).unwrap();
                    let (_left_closed_subscription, mut left_closed) = closures(&left);
                    let (_right_closed_subscription, mut right_closed) = closures(&right);
                    let path = connect_in_memory(&left, &right, primary_target());
                    let sending = within(left.ready()).await.unwrap();
                    within(right.ready()).await.unwrap();
                    path.from_left.set(fault);
                    match fault {
                        Fault::Blackhole => {
                            path.left.fail(NoiseErrorCode::TransportClosed);
                            path.right.fail(NoiseErrorCode::TransportClosed);
                        }
                        Fault::FullBuffer => path.left.close(),
                        _ => {
                            let _ = sending.send("synthetic payload".to_owned());
                        }
                    }
                    for (closure, cause, reason) in [
                        (
                            within(left_closed.recv()).await.unwrap(),
                            left_cause,
                            left_reason,
                        ),
                        (
                            within(right_closed.recv()).await.unwrap(),
                            right_cause,
                            right_reason,
                        ),
                    ] {
                        assert_primary_closure(
                            closure,
                            &sending.id,
                            cause,
                            1,
                            Some(&format!("Encrypted connection failed ({reason})")),
                        );
                    }
                    assert!(left_closed.try_recv().is_err());
                    assert!(right_closed.try_recv().is_err());
                    left.dispose().await;
                    right.dispose().await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reconnects_after_exhausting_record_budget_and_keeps_new_session_usable() {
    LocalSet::new()
        .run_until(async {
            for dialer in [LinkRole::Controller, LinkRole::Worker] {
                let configured = |role| {
                    let mut config = options(role);
                    config.noise_limits = Some(NoiseLimits {
                        max_records_per_direction: Some(32),
                        ..NoiseLimits::default()
                    });
                    WebSocketLink::new(config).unwrap()
                };
                let controller = configured(LinkRole::Controller);
                let worker = configured(LinkRole::Worker);
                let (_worker_closed_subscription, mut worker_closed) = closures(&worker);
                let (_controller_closed_subscription, mut controller_closed) =
                    closures(&controller);
                let (dialing, listening) = if dialer == LinkRole::Controller {
                    (&controller, &worker)
                } else {
                    (&worker, &controller)
                };
                dialing.dial(&listen(listening).await).unwrap();
                let sending = within(worker.ready()).await.unwrap();
                within(controller.ready()).await.unwrap();
                let mut rejected = false;
                for index in 0..32 {
                    if sending.send(format!("synthetic message {index}")).is_err() {
                        rejected = true;
                        break;
                    }
                }
                assert!(rejected);
                assert_primary_closure(
                    within(worker_closed.recv()).await.unwrap(),
                    &sending.id,
                    LinkClosureCause::RecordLimit,
                    1,
                    Some("Encrypted connection failed (RECORD_LIMIT)"),
                );
                assert_primary_closure(
                    within(controller_closed.recv()).await.unwrap(),
                    &sending.id,
                    LinkClosureCause::SocketClosed,
                    1,
                    Some("Encrypted connection failed (TRANSPORT_CLOSED)"),
                );
                eventually(|| {
                    connected(&worker).is_some_and(|next| next.id != sending.id)
                        && connected(&controller).is_some_and(|next| next.id != sending.id)
                })
                .await;
                let (send, mut received) = mpsc::unbounded_channel();
                let _off = controller
                    .current()
                    .unwrap()
                    .on_message(Rc::new(move |message| {
                        send.send(message.to_owned()).unwrap();
                        Ok(())
                    }));
                worker
                    .current()
                    .unwrap()
                    .send("new encrypted session".to_owned())
                    .unwrap();
                assert_eq!(
                    within(received.recv()).await.as_deref(),
                    Some("new encrypted session")
                );
                worker.dispose().await;
                controller.dispose().await;
            }
        })
        .await;
}

#[tokio::test]
async fn reply_write_failure_is_observed_once_across_process_reconnect() {
    const ADDRESS: &str = "GARCON_REPLY_WRITE_FAILURE_TEST_ADDRESS";
    LocalSet::new()
        .run_until(async {
            if let Ok(address) = std::env::var(ADDRESS) {
                run_reply_write_failure_worker(&address).await;
                return;
            }

            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let (_subscription, mut closed) = closures(&controller);
            let mut worker = tokio::process::Command::new(std::env::current_exe().unwrap());
            worker
                .args([
                    "--exact",
                    "websocket_link::tests::reply_write_failure_is_observed_once_across_process_reconnect",
                ])
                .env(ADDRESS, listen(&controller).await);

            let (_, retained) = tokio::join!(run_passing_child_test(worker), async {
                let first = timeout(Duration::from_secs(30), controller.ready())
                    .await
                    .unwrap()
                    .unwrap();
                let error = within(describe(&first)).await.unwrap_err();
                assert_eq!(
                    garcon_interface::errors::executor_disconnect::as_agent_call_error(error.as_ref())
                        .unwrap()
                        .outcome,
                    AgentDeliveryOutcome::Unknown
                );
                assert_primary_closure(
                    within(closed.recv()).await.unwrap(),
                    &first.id,
                    LinkClosureCause::SocketClosed,
                    1,
                    Some("Encrypted connection failed (TRANSPORT_CLOSED)"),
                );
                eventually(|| connected(&controller).is_some_and(|next| next.id != first.id)).await;
                let second = controller.current().unwrap();
                assert_eq!(second.peer_runtime_id, first.peer_runtime_id);
                let retained = within(describe(&second)).await.unwrap().unwrap();
                controller.dispose().await;
                retained
            });
            assert_eq!(
                retained.as_value(),
                &json!({"firstRequests":1.0,"undelivered":1.0}),
                "the same worker must observe the failed reply once"
            );
        })
        .await;
}

async fn describe(transport: &Rc<SessionTransport>) -> crate::rpc::RpcResult {
    ExecutorRpc::new(transport.clone(), Default::default())
        .call(
            "",
            RpcMethod::ExecutorDescribe,
            Opaque::from_value(Value::Null),
            RpcCallOptions::default(),
        )
        .await
}

async fn run_reply_write_failure_worker(address: &str) {
    let mut config = options(LinkRole::Worker);
    config.noise_limits = Some(NoiseLimits {
        max_records_per_direction: Some(12),
        ..NoiseLimits::default()
    });
    let worker = WebSocketLink::new(config).unwrap();
    let (_subscription, mut closed) = closures(&worker);
    let endpoints = Rc::new(RefCell::new(Vec::<Rc<ExecutorRpc>>::new()));
    let _service = worker
        .on_session(Rc::new({
            let endpoints = endpoints.clone();
            let first_requests = Rc::new(Cell::new(0));
            let undelivered = Rc::new(Cell::new(0));
            move |transport| {
                let first = endpoints.borrow().is_empty();
                let endpoint = ExecutorRpc::new(transport, Default::default());
                let first_requests = first_requests.clone();
                let undelivered = undelivered.clone();
                endpoint.handle(Rc::new(move |request, _, _, observe| {
                    assert_eq!(request.method, RpcMethod::ExecutorDescribe);
                    let value = if first {
                        first_requests.set(first_requests.get() + 1);
                        let undelivered = undelivered.clone();
                        observe(Rc::new(move || undelivered.set(undelivered.get() + 1)));
                        json!("x".repeat(448 * 1024))
                    } else {
                        json!({
                            "firstRequests": first_requests.get(), "undelivered": undelivered.get()
                        })
                    };
                    Box::pin(async { Ok(Some(Opaque::from_value(value))) })
                }));
                endpoints.borrow_mut().push(endpoint);
                Ok(())
            }
        }))
        .unwrap();
    worker.dial(address).unwrap();
    let closure = within(closed.recv()).await.unwrap();
    assert_primary_closure(
        closure,
        &endpoints.borrow()[0].transport.id,
        LinkClosureCause::RecordLimit,
        1,
        Some("Encrypted connection failed (RECORD_LIMIT)"),
    );
    let closure = within(closed.recv()).await.unwrap();
    assert_eq!(closure.session_id, endpoints.borrow()[1].transport.id);
    assert_eq!(closure.cause, LinkClosureCause::SocketClosed);
    worker.dispose().await;
}

#[tokio::test(start_paused = true)]
async fn oversized_encrypted_messages_are_attributed_to_the_receiver() {
    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                max_message_bytes: Some(1024),
                ..NoiseLimits::default()
            });
            let controller = WebSocketLink::new(config).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let (_closure_subscription, mut closure) = closures(&controller);
            let _path = connect_in_memory(&worker, &controller, primary_target());
            let sending = within(worker.ready()).await.unwrap();
            within(controller.ready()).await.unwrap();
            sending.send("x".repeat(4096)).unwrap();
            assert_primary_closure(
                within(closure.recv()).await.unwrap(),
                &sending.id,
                LinkClosureCause::ProtocolError,
                1,
                Some("Encrypted connection failed (MESSAGE_TOO_LARGE)"),
            );
            worker.dispose().await;
            controller.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn counts_an_encrypted_message_that_never_completes_as_a_liveness_timeout() {
    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                message_timeout_ms: Some(20),
                ..NoiseLimits::default()
            });
            let controller = WebSocketLink::new(config).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let (_closed_subscription, mut closed) = closures(&controller);
            let path = connect_in_memory(&worker, &controller, primary_target());
            within(worker.ready()).await.unwrap();
            let receiving = within(controller.ready()).await.unwrap();
            path.from_left.set(Fault::FirstFrameOnly);
            path.left
                .send(NoiseMessage::Binary(vec![0; 70_000]))
                .unwrap();
            assert_primary_closure(
                within(closed.recv()).await.unwrap(),
                &receiving.id,
                LinkClosureCause::LivenessTimeout,
                1,
                Some("Encrypted connection failed (MESSAGE_TIMEOUT)"),
            );
            assert!(!receiving.connected());
            worker.dispose().await;
            controller.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn slow_bulk_stays_live_and_silent_bulk_retires_without_primary_loss_in_either_direction() {
    LocalSet::new()
        .run_until(async {
            for dialer in [LinkRole::Controller, LinkRole::Worker] {
                let other = if dialer == LinkRole::Controller {
                    LinkRole::Worker
                } else {
                    LinkRole::Controller
                };
                let left = WebSocketLink::new(options(dialer)).unwrap();
                let right = WebSocketLink::new(options(other)).unwrap();
                let _primary = connect_in_memory(&left, &right, primary_target());
                let sending = within(left.ready()).await.unwrap();
                let receiving = within(right.ready()).await.unwrap();
                let id = uuid::Uuid::new_v4().to_string();
                left.prepare_bulk(&sending, id.clone()).unwrap();
                right.prepare_bulk(&receiving, id.clone()).unwrap();
                let path = connect_in_memory(
                    &left,
                    &right,
                    LinkDialTarget {
                        lane: RpcLane::Bulk,
                        session_id: Some(id),
                        primary_session_id: Some(sending.id.clone()),
                    },
                );
                eventually(|| {
                    left.bulk().is_some_and(|session| session.connected())
                        && right.bulk().is_some_and(|session| session.connected())
                })
                .await;
                let (_left_closed_subscription, mut left_closed) = closures(&left);
                let (_right_closed_subscription, mut right_closed) = closures(&right);
                let bulk = right.bulk().unwrap();
                let (send, mut received) = mpsc::unbounded_channel();
                let _unsubscribe = bulk.on_message(Rc::new(move |message| {
                    send.send(message.to_owned()).unwrap();
                    Ok(())
                }));
                const FRAGMENT: usize = 32 * 1024;
                let peer = left
                    .state
                    .borrow()
                    .connections
                    .iter()
                    .find(|connection| Rc::ptr_eq(&connection.socket, &path.left))
                    .unwrap()
                    .clone();
                peer.state.borrow_mut().heartbeat.take().unwrap().abort();
                path.from_right.set(Fault::Blackhole);
                for _ in 0..7 {
                    let mut fragment = vec![b'x'; 1 + FRAGMENT];
                    fragment[0] = 0;
                    path.left.send(NoiseMessage::Binary(fragment)).unwrap();
                    yield_now().await;
                    tokio::time::advance(Duration::from_millis(2700)).await;
                }
                path.left.send(NoiseMessage::Binary(vec![1, b'x'])).unwrap();
                assert_eq!(
                    within(received.recv()).await.unwrap(),
                    "x".repeat(7 * FRAGMENT + 1)
                );
                assert!(left_closed.try_recv().is_err());
                assert!(right_closed.try_recv().is_err());

                path.from_left.set(Fault::Blackhole);
                tokio::time::sleep(Duration::from_secs(21)).await;
                let left_closure = within(left_closed.recv()).await.unwrap();
                let right_closure = within(right_closed.recv()).await.unwrap();
                assert!(
                    left_closure.cause == LinkClosureCause::LivenessTimeout
                        || right_closure.cause == LinkClosureCause::LivenessTimeout
                );
                for closure in [left_closure, right_closure] {
                    assert_eq!(closure.lane, RpcLane::Bulk);
                    assert_eq!(closure.session_id, bulk.id);
                    assert_eq!(closure.primary_session_id, sending.id);
                    assert_eq!(closure.count, 1);
                }
                assert!(Rc::ptr_eq(&left.current().unwrap(), &sending));
                assert!(Rc::ptr_eq(&right.current().unwrap(), &receiving));
                assert!(sending.connected() && receiving.connected());
                left.dispose().await;
                right.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn authenticated_primary_fragments_preserve_liveness_at_twelve_kib_per_second() {
    LocalSet::new()
        .run_until(async {
            for roles in [
                (LinkRole::Controller, LinkRole::Worker),
                (LinkRole::Worker, LinkRole::Controller),
            ] {
                let left = WebSocketLink::new(options(roles.0)).unwrap();
                let right = WebSocketLink::new(options(roles.1)).unwrap();
                let path = connect_in_memory(&left, &right, primary_target());
                let sending = within(left.ready()).await.unwrap();
                let receiving = within(right.ready()).await.unwrap();
                let (_left_subscription, mut left_closed) = closures(&left);
                let (_right_subscription, mut right_closed) = closures(&right);
                let heartbeat = left
                    .state
                    .borrow()
                    .connections
                    .iter()
                    .find(|connection| Rc::ptr_eq(&connection.socket, &path.left))
                    .unwrap()
                    .clone();
                heartbeat
                    .state
                    .borrow_mut()
                    .heartbeat
                    .take()
                    .unwrap()
                    .abort();
                path.from_right.set(Fault::Blackhole);
                let (send, mut messages) = mpsc::unbounded_channel();
                let _subscription = receiving.on_message(Rc::new(move |body| {
                    send.send(body.to_owned()).unwrap();
                    Ok(())
                }));
                let start = Instant::now();
                for index in 0..8 {
                    let mut fragment = vec![b'x'; 32 * 1024 + 1];
                    fragment[0] = u8::from(index == 7);
                    path.left.send(NoiseMessage::Binary(fragment)).unwrap();
                    yield_now().await;
                    if index != 7 {
                        tokio::time::advance(Duration::from_millis(2730)).await;
                    }
                }
                assert_eq!(
                    within(messages.recv()).await.unwrap(),
                    "x".repeat(256 * 1024)
                );
                assert!(start.elapsed() > Duration::from_secs(15));
                assert!(left_closed.try_recv().is_err());
                assert!(right_closed.try_recv().is_err());
                assert!(Rc::ptr_eq(&left.current().unwrap(), &sending));
                assert!(Rc::ptr_eq(&right.current().unwrap(), &receiving));
                left.dispose().await;
                right.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_silent_half_open_primary_retires_once_and_does_not_replay_on_a_fresh_link() {
    LocalSet::new()
        .run_until(async {
            for roles in [
                (LinkRole::Controller, LinkRole::Worker),
                (LinkRole::Worker, LinkRole::Controller),
            ] {
                let left = WebSocketLink::new(options(roles.0)).unwrap();
                let right = WebSocketLink::new(options(roles.1)).unwrap();
                let (_left_subscription, mut left_closed) = closures(&left);
                let (_right_subscription, mut right_closed) = closures(&right);
                let handled = Rc::new(Cell::new(0));
                let requests = handled.clone();
                let endpoints = Rc::new(RefCell::new(Vec::new()));
                let active = endpoints.clone();
                let _service = right
                    .on_session(Rc::new(move |transport| {
                        let endpoint = ExecutorRpc::new(transport, Default::default());
                        let requests = requests.clone();
                        endpoint.handle(Rc::new(move |_, _, _, _| {
                            requests.set(requests.get() + 1);
                            Box::pin(async { Ok(Some(Opaque::from_value(json!([])))) })
                        }));
                        active.borrow_mut().push(endpoint);
                        Ok(())
                    }))
                    .unwrap();
                let path = connect_in_memory(&left, &right, primary_target());
                let sending = within(left.ready()).await.unwrap();
                let receiving = within(right.ready()).await.unwrap();
                let failures = Rc::new(Cell::new(0));
                let add_failure = Rc::new({
                    let failures = failures.clone();
                    move |_| failures.set(failures.get() + 1)
                });
                let _one = sending.on_failure(add_failure.clone());
                let _two = receiving.on_failure(add_failure);
                path.from_left.set(Fault::Blackhole);
                path.from_right.set(Fault::Blackhole);
                let start = Instant::now();
                let pending = ExecutorRpc::new(sending.clone(), Default::default());
                let answer = pending.call(
                    "test",
                    RpcMethod::ExecutionRunningSessions,
                    Opaque::from_value(Value::Null),
                    RpcCallOptions::default(),
                );
                let (one, two) = timeout(Duration::from_secs(25), async {
                    let (one, two) = tokio::join!(left_closed.recv(), right_closed.recv());
                    (one.unwrap(), two.unwrap())
                })
                .await
                .unwrap();
                assert!(start.elapsed() >= Duration::from_secs(15));
                assert!(
                    one.cause == LinkClosureCause::LivenessTimeout
                        || two.cause == LinkClosureCause::LivenessTimeout
                );
                for closure in [one, two] {
                    assert_eq!(closure.lane, RpcLane::Primary);
                    assert_eq!(closure.count, 1);
                    assert_eq!(closure.session_id, sending.id);
                    assert!(matches!(
                        closure.cause,
                        LinkClosureCause::LivenessTimeout | LinkClosureCause::SocketClosed
                    ));
                }
                let error = within(answer).await.unwrap_err();
                assert_eq!(
                    garcon_interface::errors::executor_disconnect::as_agent_call_error(
                        error.as_ref()
                    )
                    .unwrap()
                    .outcome,
                    AgentDeliveryOutcome::Unknown
                );
                assert_eq!(handled.get(), 0);
                assert_eq!(failures.get(), 2);
                let _next = connect_in_memory(&left, &right, primary_target());
                eventually(|| connected(&left).is_some() && connected(&right).is_some()).await;
                let new = left.current().unwrap();
                assert_ne!(new.id, sending.id);
                let caller = ExecutorRpc::new(new, Default::default());
                assert_eq!(
                    within(caller.call(
                        "test",
                        RpcMethod::ExecutionRunningSessions,
                        Opaque::from_value(Value::Null),
                        RpcCallOptions::default()
                    ))
                    .await
                    .unwrap()
                    .unwrap()
                    .as_value(),
                    &json!([])
                );
                assert_eq!(handled.get(), 1);
                assert_eq!(failures.get(), 2);
                assert!(left_closed.try_recv().is_err());
                assert!(right_closed.try_recv().is_err());
                left.dispose().await;
                right.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn setup_failure_after_proof_is_reported_as_session_loss_not_authentication() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let (send, mut failures) = mpsc::unbounded_channel();
            let _failure =
                controller.on_error(Rc::new(move |failure| send.send(failure.clone()).unwrap()));
            let _session = controller
                .on_session(Rc::new(|_| {
                    Err(Rc::new(std::io::Error::other(
                        "Synthetic post-authentication failure",
                    )))
                }))
                .unwrap();
            let _path = connect_in_memory(&controller, &worker, primary_target());
            assert_eq!(
                within(failures.recv()).await.unwrap(),
                LinkFailure {
                    lane: Some(RpcLane::Primary),
                    count: 1,
                    message: "Executor connection lost".into(),
                    reason: Some("Synthetic post-authentication failure".into()),
                }
            );
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn twelve_mebibytes_of_queued_messages_survive_socket_backpressure() {
    LocalSet::new()
        .run_until(async {
            for roles in [
                (LinkRole::Controller, LinkRole::Worker),
                (LinkRole::Worker, LinkRole::Controller),
            ] {
                let sender = WebSocketLink::new(options(roles.0)).unwrap();
                let receiver = WebSocketLink::new(options(roles.1)).unwrap();
                let path = connect_in_memory(&sender, &receiver, primary_target());
                let sending = within(sender.ready()).await.unwrap();
                let receiving = within(receiver.ready()).await.unwrap();
                let (_failures, mut closed) = closures(&sender);
                let (send, mut messages) = mpsc::unbounded_channel();
                let _message = receiving.on_message(Rc::new(move |body| {
                    send.send(body.to_owned()).unwrap();
                    Ok(())
                }));
                let payload = "r".repeat(512 * 1024);
                path.from_left.set(Fault::FullBuffer);
                for _ in 0..24 {
                    sending.send(payload.clone()).unwrap();
                }
                assert_eq!(sending.channel.queued_bytes(), 12 * 1024 * 1024);
                assert!(messages.try_recv().is_err());
                path.from_left.set(Fault::None);
                for _ in 0..24 {
                    assert_eq!(within(messages.recv()).await.unwrap(), payload);
                }
                assert_eq!(sending.channel.queued_frames(), 0);
                assert!(messages.try_recv().is_err());
                assert!(closed.try_recv().is_err());
                assert!(Rc::ptr_eq(&sender.current().unwrap(), &sending));
                assert!(Rc::ptr_eq(&receiver.current().unwrap(), &receiving));
                sender.dispose().await;
                receiver.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_thirteen_mebibyte_message_and_followup_stay_ordered_on_a_slow_link() {
    LocalSet::new()
        .run_until(async {
            for roles in [
                (LinkRole::Controller, LinkRole::Worker),
                (LinkRole::Worker, LinkRole::Controller),
            ] {
                let sender = WebSocketLink::new(options(roles.0)).unwrap();
                let receiver = WebSocketLink::new(options(roles.1)).unwrap();
                let path = connect_in_memory(&sender, &receiver, primary_target());
                let sending = within(sender.ready()).await.unwrap();
                let receiving = within(receiver.ready()).await.unwrap();
                let (_sender_closed, mut sender_closed) = closures(&sender);
                let (_receiver_closed, mut receiver_closed) = closures(&receiver);
                let (send, mut messages) = mpsc::unbounded_channel();
                let _message = receiving.on_message(Rc::new(move |body| {
                    send.send(body.len()).unwrap();
                    Ok(())
                }));
                let (send, mut reverse) = mpsc::unbounded_channel();
                let _reverse = sending.on_message(Rc::new(move |body| {
                    send.send(body.to_owned()).unwrap();
                    Ok(())
                }));
                path.from_left.set(Fault::BlockAfterOneFrame);
                let start = Instant::now();
                sending.send("x".repeat(13 * 1024 * 1024)).unwrap();
                sending.send("second".into()).unwrap();
                receiving.send("concurrent reverse traffic".into()).unwrap();
                assert_eq!(
                    within(reverse.recv()).await.unwrap(),
                    "concurrent reverse traffic"
                );
                let mut lengths = Vec::new();
                while lengths.len() < 2 && start.elapsed() < Duration::from_secs(50) {
                    path.from_left.set(Fault::BlockAfterOneFrame);
                    tokio::time::advance(Duration::from_micros(62_500)).await;
                    yield_now().await;
                    lengths.extend(std::iter::from_fn(|| messages.try_recv().ok()));
                }
                assert_eq!(lengths, [13 * 1024 * 1024, 6]);
                assert!(start.elapsed() >= Duration::from_secs(25));
                assert!(sender_closed.try_recv().is_err());
                assert!(receiver_closed.try_recv().is_err());
                assert!(Rc::ptr_eq(&sender.current().unwrap(), &sending));
                assert!(Rc::ptr_eq(&receiver.current().unwrap(), &receiving));
                sender.dispose().await;
                receiver.dispose().await;
            }
        })
        .await;
}

async fn probe(address: &str, headers: &str) -> u16 {
    let address = Url::parse(address).unwrap();
    let mut socket = TcpStream::connect(address.authority()).await.unwrap();
    socket
        .write_all(
            format!(
                "GET /executor HTTP/1.1\r\nHost: {}\r\n{headers}\r\n",
                address.authority(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut head = [0; 12];
    within(socket.read_exact(&mut head)).await.unwrap();
    std::str::from_utf8(&head[9..]).unwrap().parse().unwrap()
}

#[tokio::test(start_paused = true)]
async fn accept_continues_after_aborted_clients_and_backs_off_on_other_errors() {
    use std::io::{Error, ErrorKind};
    let mut accepts = [
        Err(Error::from(ErrorKind::ConnectionAborted)),
        Err(Error::from(ErrorKind::ConnectionReset)),
        Err(Error::from(ErrorKind::ConnectionRefused)),
        Err(Error::from(ErrorKind::Interrupted)),
        Err(Error::other("synthetic resource exhaustion")),
        Ok("next client"),
    ]
    .into_iter();
    let started = Instant::now();
    let next = within(accept_client(&CancellationToken::new(), || {
        std::future::ready(accepts.next().unwrap())
    }))
    .await;
    assert_eq!(next, Some("next client"));
    assert!(started.elapsed() > Duration::ZERO);
}

#[tokio::test]
async fn listener_panic_backs_off_and_accepts_on_the_same_address() {
    LocalSet::new()
        .run_until(async {
            let _fault = test_fault::arm_once("executor-link.accept");
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let started = Instant::now();
            controller.dial(&listen(&worker).await).unwrap();
            within(controller.ready()).await.unwrap();
            within(worker.ready()).await.unwrap();
            assert!(started.elapsed() >= LISTENER_ACCEPT_BACKOFF);
            assert!(!worker.listener_failed.is_cancelled());
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn repeated_listener_panics_stop_the_listener_and_signal_its_owner() {
    LocalSet::new()
        .run_until(async {
            let _fault =
                test_fault::arm_times("executor-link.accept", LISTENER_MAX_PANICS as usize);
            let link = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            listen(&link).await;
            let started = Instant::now();
            within(link.wait_for_listener_failure()).await;
            assert!(started.elapsed() >= LISTENER_ACCEPT_BACKOFF * 15);
            link.dispose().await;
            assert_eq!(link.listener_stopped(), Some(true));
        })
        .await;
}

#[tokio::test]
async fn listener_advertises_the_requested_dns_name() {
    LocalSet::new()
        .run_until(async {
            let link = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let address = link.listen(0, "localhost", None).await.unwrap();
            let url = Url::parse(&address).unwrap();
            assert_eq!(url.host_str(), Some("localhost"));
            assert_ne!(url.port(), Some(0));
            assert_eq!(url.path(), "/executor");
            link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn repeated_connection_headers_allow_upgrade_and_preserve_version_diagnostics() {
    use futures::StreamExt;
    const HEADERS: &str = "Upgrade: websocket\r\nConnection: keep-alive\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
    LocalSet::new()
        .run_until(async {
            let link = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let address = listen(&link).await;
            assert_eq!(
                probe(&address, &format!("{HEADERS}Sec-WebSocket-Version: 12\r\n")).await,
                426
            );
            let mut silent = Vec::new();
            for _ in 0..MAX_SOCKETS {
                silent.push(within(connect_async(&address)).await.unwrap().0);
            }
            assert_eq!(
                probe(&address, &format!("{HEADERS}Sec-WebSocket-Version: 13\r\n")).await,
                101
            );
            assert!(matches!(
                within(silent[0].next()).await,
                None | Some(Err(_) | Ok(Message::Close(_)))
            ));
            assert!(
                timeout(Duration::from_millis(20), silent[1].next())
                    .await
                    .is_err()
            );
            link.dispose().await;
        })
        .await;
}

#[test]
fn repeated_upgrade_headers_do_not_look_like_a_single_websocket_upgrade() {
    let request = Request::builder()
        .header("Upgrade", "WebSocket")
        .header("Upgrade", "h2c")
        .header("Connection", "Upgrade")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(())
        .unwrap();
    assert!(!is_web_socket_upgrade(&request));
}

#[tokio::test]
async fn invalid_upgrades_do_not_evict_sockets_but_a_valid_peer_displaces_the_oldest_pending_socket()
 {
    use futures::StreamExt;

    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                handshake_timeout_ms: Some(60_000),
                ..NoiseLimits::default()
            });
            let controller = WebSocketLink::new(config).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let address = listen(&controller).await;
            let failures = Rc::new(Cell::new(0));
            let _off = controller.on_error(Rc::new({
                let failures = failures.clone();
                move |_| failures.set(failures.get() + 1)
            }));
            let mut silent = Vec::new();
            for _ in 0..MAX_SOCKETS {
                silent.push(within(connect_async(&address)).await.unwrap().0);
            }
            assert_eq!(probe(&address, "").await, 400);
            assert_eq!(
                probe(
                    &address,
                    "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                )
                .await,
                400
            );
            assert!(
                timeout(Duration::from_millis(50), silent[0].next())
                    .await
                    .is_err()
            );

            worker.dial(&address).unwrap();
            within(controller.ready()).await.unwrap();
            within(worker.ready()).await.unwrap();
            let oldest = within(silent[0].next()).await;
            assert!(matches!(
                oldest,
                None | Some(Err(_) | Ok(Message::Close(_)))
            ));
            for survivor in &mut silent[1..] {
                assert!(
                    timeout(Duration::from_millis(20), survivor.next())
                        .await
                        .is_err()
                );
            }
            assert_eq!(failures.get(), 0);
            worker.dispose().await;
            controller.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn reports_a_peer_that_never_starts_the_encrypted_handshake() {
    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                handshake_timeout_ms: Some(50),
                ..NoiseLimits::default()
            });
            let link = WebSocketLink::new(config).unwrap();
            let (send, mut failures) = mpsc::unbounded_channel();
            let _off = link.on_error(Rc::new(move |failure| send.send(failure.clone()).unwrap()));
            let _silent = within(connect_async(listen(&link).await)).await.unwrap();
            let failure = within(failures.recv()).await.unwrap();
            assert_eq!(
                failure,
                LinkFailure {
                    lane: None,
                    message: "Executor encrypted connection failed (HANDSHAKE_TIMEOUT)".to_owned(),
                    count: 1,
                    reason: None,
                }
            );
            assert!(link.current().is_none());
            link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn aborted_handshakes_release_their_pending_admission_so_later_executors_connect() {
    LocalSet::new()
        .run_until(async {
            let mut config = options(LinkRole::Controller);
            config.noise_limits = Some(NoiseLimits {
                handshake_timeout_ms: Some(50),
                ..NoiseLimits::default()
            });
            config.socket_admission = Some(Rc::new(ExecutorSocketAdmission::new(4, 2)));
            let link = WebSocketLink::new(config).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let address = listen(&link).await;
            let failures = Rc::new(Cell::new(0));
            let _off = link.on_error(Rc::new({
                let failures = failures.clone();
                move |_| failures.set(failures.get() + 1)
            }));
            for attempt in 1..=4 {
                let _aborted = within(connect_async(&address)).await.unwrap().0;
                eventually(|| failures.get() == attempt).await;
                eventually(|| link.state.borrow().sockets.is_empty()).await;
            }

            worker.dial(&address).unwrap();
            within(link.ready()).await.unwrap();
            within(worker.ready()).await.unwrap();
            worker.dispose().await;
            link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn bulk_rejects_stale_grants_peer_identities_versions_and_duplicates_without_retiring_primary()
 {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            let address = listen(&controller).await;
            worker.dial(&address).unwrap();
            let primary = within(controller.ready()).await.unwrap();
            let peer = within(worker.ready()).await.unwrap();
            let id = uuid::Uuid::new_v4().to_string();
            controller.prepare_bulk(&primary, id.clone()).unwrap();
            worker.prepare_bulk(&peer, id.clone()).unwrap();
            let valid = LinkHello {
                executor_id: Some(primary.executor_id.clone()),
                runtime_id: worker.runtime_id.clone(),
                lane: RpcLane::Bulk,
                session_id: Some(id.clone()),
                primary_session_id: Some(primary.id.clone()),
                ..worker_hello()
            };
            for invalid in [
                LinkHello {
                    session_id: Some(uuid::Uuid::new_v4().to_string()),
                    ..valid.clone()
                },
                LinkHello {
                    primary_session_id: Some(uuid::Uuid::new_v4().to_string()),
                    ..valid.clone()
                },
                LinkHello {
                    runtime_id: "a-different-runtime".to_owned(),
                    ..valid.clone()
                },
                LinkHello {
                    executor_id: Some("another-executor".to_owned()),
                    ..valid.clone()
                },
                LinkHello {
                    version: "wrong-version".to_owned(),
                    ..valid.clone()
                },
            ] {
                let attempted = raw_worker(&address, invalid);
                within(attempted.closed()).await;
                assert!(controller.bulk().is_none());
                assert!(primary.connected() && peer.connected());
            }
            worker.dial_bulk(&peer, &id).unwrap();
            eventually(|| {
                controller.bulk().is_some_and(|bulk| bulk.connected())
                    && worker.bulk().is_some_and(|bulk| bulk.connected())
            })
            .await;
            let bulk = controller.bulk().unwrap();
            assert_eq!(bulk.id, id);
            assert_eq!(bulk.primary_session_id, primary.id);
            assert_eq!(bulk.peer_runtime_id, primary.peer_runtime_id);
            within(raw_worker(&address, valid.clone()).closed()).await;
            assert!(Rc::ptr_eq(&bulk, &controller.bulk().unwrap()));
            assert!(bulk.connected() && primary.connected());
            controller
                .prepare_bulk(&primary, uuid::Uuid::new_v4().to_string())
                .unwrap();
            within(raw_worker(&address, valid).closed()).await;
            assert!(controller.bulk().is_none());
            assert!(primary.connected());
            worker.dispose().await;
            controller.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn bulk_has_its_authenticated_parent_and_only_primary_loss_retires_both_lanes() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let link = |role| {
                    let mut options = options(role);
                    options.redial_delays_ms = Some(vec![60_000]);
                    WebSocketLink::new(options).unwrap()
                };
                let controller = link(LinkRole::Controller);
                let worker = link(LinkRole::Worker);
                let (dialer, listener) = if role == LinkRole::Controller {
                    (&controller, &worker)
                } else {
                    (&worker, &controller)
                };
                dialer.dial(&listen(listener).await).unwrap();
                let controller_primary = within(controller.ready()).await.unwrap();
                let worker_primary = within(worker.ready()).await.unwrap();
                let primary = if role == LinkRole::Controller {
                    &controller_primary
                } else {
                    &worker_primary
                };
                for attempt in 0..2 {
                    let id = uuid::Uuid::new_v4().to_string();
                    controller
                        .prepare_bulk(&controller_primary, id.clone())
                        .unwrap();
                    worker.prepare_bulk(&worker_primary, id.clone()).unwrap();
                    dialer.dial_bulk(primary, &id).unwrap();
                    eventually(|| {
                        controller.bulk().is_some_and(|link| link.connected())
                            && worker.bulk().is_some_and(|link| link.connected())
                    })
                    .await;
                    let controller_bulk = controller.bulk().unwrap();
                    let worker_bulk = worker.bulk().unwrap();
                    for (parent, bulk) in [
                        (&controller_primary, &controller_bulk),
                        (&worker_primary, &worker_bulk),
                    ] {
                        assert_eq!(bulk.id, id);
                        assert_eq!(bulk.primary_session_id, parent.id);
                        assert_eq!(bulk.peer_runtime_id, parent.peer_runtime_id);
                    }
                    assert!(Rc::ptr_eq(
                        &controller.current().unwrap(),
                        &controller_primary
                    ));
                    assert!(Rc::ptr_eq(&worker.current().unwrap(), &worker_primary));
                    if attempt == 0 {
                        controller_bulk.close(None);
                        eventually(|| worker.bulk().is_none()).await;
                        assert!(controller_primary.connected() && worker_primary.connected());
                    }
                }
                controller_primary.close(None);
                assert!(controller.bulk().is_none());
                eventually(|| worker.bulk().is_none() && !worker_primary.connected()).await;
                assert!(
                    worker
                        .dial_bulk(&worker_primary, &uuid::Uuid::new_v4().to_string())
                        .is_err()
                );
                controller.dispose().await;
                worker.dispose().await;
            }
        })
        .await;
}

#[tokio::test]
async fn noise_handler_panic_closes_only_its_lane_and_allows_bulk_to_reconnect() {
    LocalSet::new()
        .run_until(async {
            let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
            controller.dial(&listen(&worker).await).unwrap();
            let c = within(controller.ready()).await.unwrap();
            let w = within(worker.ready()).await.unwrap();
            let connect_bulk = || async {
                let id = uuid::Uuid::new_v4().to_string();
                controller.prepare_bulk(&c, id.clone()).unwrap();
                worker.prepare_bulk(&w, id.clone()).unwrap();
                controller.dial_bulk(&c, &id).unwrap();
                eventually(|| {
                    controller.bulk().is_some_and(|bulk| bulk.connected())
                        && worker.bulk().is_some_and(|bulk| bulk.connected())
                })
                .await;
                (controller.bulk().unwrap(), worker.bulk().unwrap())
            };
            let (sending, receiving) = connect_bulk().await;
            let (_closure, mut closed) = closures(&worker);
            let _handler = receiving.on_message(Rc::new(|_| {
                test_fault::maybe_panic("noise.test_handler");
                Ok(())
            }));
            let _fault = test_fault::arm_once("noise.test_handler");
            sending.send("panic".to_owned()).unwrap();
            let failure = within(closed.recv()).await.unwrap();
            assert_eq!(failure.lane, RpcLane::Bulk);
            assert_eq!(failure.session_id, receiving.id);
            assert_eq!(
                failure.reason.as_deref(),
                Some("Encrypted connection failed (HANDLER_ERROR)")
            );
            eventually(|| worker.bulk().is_none() && controller.bulk().is_none()).await;
            assert!(c.connected() && w.connected());
            let (sending, receiving) = connect_bulk().await;
            let (sent, mut heard) = mpsc::unbounded_channel();
            let _handler = receiving.on_message(Rc::new(move |message| {
                sent.send(message.to_owned()).unwrap();
                Ok(())
            }));
            sending.send("healthy".to_owned()).unwrap();
            assert_eq!(within(heard.recv()).await.as_deref(), Some("healthy"));
            controller.dispose().await;
            worker.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn reports_a_lost_connection_while_its_session_is_current_before_its_closure() {
    LocalSet::new()
        .run_until(async {
            let link = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
            let events = Rc::new(RefCell::new(Vec::new()));
            let _on_error = link.on_error(Rc::new({
                let weak = Rc::downgrade(&link);
                let events = events.clone();
                move |failure| {
                    assert!(weak.upgrade().unwrap().current().is_some());
                    assert_eq!(failure.message, "Executor connection lost");
                    assert_eq!(
                        failure.reason.as_deref(),
                        Some("Session packets require binary framing")
                    );
                    events.borrow_mut().push("failure");
                }
            }));
            let _on_closure = link.on_closure(Rc::new({
                let events = events.clone();
                move |closure| {
                    assert_eq!(closure.cause, LinkClosureCause::ProtocolError);
                    assert_eq!(closure.count, 1);
                    events.borrow_mut().push("closure");
                }
            }));
            let peer = raw_worker(&listen(&link).await, worker_hello());
            let session = within(link.ready()).await.unwrap();
            peer.send(NoiseMessage::Text("synthetic text frame".to_owned()))
                .unwrap();
            eventually(|| events.borrow().len() == 2).await;
            assert_eq!(*events.borrow(), ["failure", "closure"]);
            assert!(!session.connected());
            assert!(link.current().is_none());
            peer.close();
            link.dispose().await;
        })
        .await;
}

fn assert_primary_closure(
    closure: LinkClosure,
    id: &str,
    cause: LinkClosureCause,
    count: usize,
    reason: Option<&str>,
) {
    assert_eq!(closure.lane, RpcLane::Primary);
    assert_eq!(closure.session_id, id);
    assert_eq!(closure.primary_session_id, id);
    assert!(closure.queues.is_some());
    assert_eq!(closure.cause, cause);
    assert_eq!(closure.count, count);
    assert_eq!(closure.reason.as_deref(), reason);
}

#[tokio::test]
async fn counts_session_closures_by_cause_and_attributes_retirement_and_disposal_in_each_direction()
{
    LocalSet::new()
        .run_until(async {
            for dialer in [LinkRole::Controller, LinkRole::Worker] {
                let dialing = WebSocketLink::new(options(dialer)).unwrap();
                let peer_role = if dialer == LinkRole::Controller {
                    LinkRole::Worker
                } else {
                    LinkRole::Controller
                };
                let listening = WebSocketLink::new(options(peer_role)).unwrap();
                let (send_dialing, mut dialing_events) = mpsc::unbounded_channel();
                let _off_dialing = dialing.on_closure(Rc::new(move |closure| {
                    let _ = send_dialing.send(closure.clone());
                }));
                let (send_listening, mut listening_events) = mpsc::unbounded_channel();
                let _off_listening = listening.on_closure(Rc::new(move |closure| {
                    let _ = send_listening.send(closure.clone());
                }));
                dialing.dial(&listen(&listening).await).unwrap();
                within(dialing.ready()).await.unwrap();
                within(listening.ready()).await.unwrap();

                for count in 1..=2 {
                    let id = connected(&dialing).unwrap().id.clone();
                    listening.disconnect();
                    assert_primary_closure(
                        within(listening_events.recv()).await.unwrap(),
                        &id,
                        LinkClosureCause::LocalClose,
                        count,
                        None,
                    );
                    assert_primary_closure(
                        within(dialing_events.recv()).await.unwrap(),
                        &id,
                        LinkClosureCause::SocketClosed,
                        count,
                        None,
                    );
                    eventually(|| {
                        connected(&dialing).is_some_and(|session| session.id != id)
                            && connected(&listening).is_some_and(|session| session.id != id)
                    })
                    .await;
                }
                let session = connected(&dialing).unwrap();
                session.close(Some(Rc::new(LinkError("Synthetic session retirement"))));
                assert_primary_closure(
                    within(dialing_events.recv()).await.unwrap(),
                    &session.id,
                    LinkClosureCause::SessionRetired,
                    1,
                    Some("Synthetic session retirement"),
                );
                assert_primary_closure(
                    within(listening_events.recv()).await.unwrap(),
                    &session.id,
                    LinkClosureCause::SocketClosed,
                    1,
                    None,
                );
                eventually(|| {
                    connected(&dialing).is_some_and(|next| next.id != session.id)
                        && connected(&listening).is_some_and(|next| next.id != session.id)
                })
                .await;
                let id = connected(&listening).unwrap().id.clone();
                listening.dispose().await;
                assert_primary_closure(
                    within(listening_events.recv()).await.unwrap(),
                    &id,
                    LinkClosureCause::LocalClose,
                    3,
                    None,
                );
                assert_primary_closure(
                    within(dialing_events.recv()).await.unwrap(),
                    &id,
                    LinkClosureCause::SocketClosed,
                    3,
                    None,
                );
                dialing.dispose().await;
            }
        })
        .await;
}

#[tokio::test]
async fn redials_at_once_after_a_stable_session_and_backs_off_after_a_short_one() {
    LocalSet::new()
        .run_until(async {
            for dialer in [LinkRole::Controller, LinkRole::Worker] {
                let other = if dialer == LinkRole::Controller {
                    LinkRole::Worker
                } else {
                    LinkRole::Controller
                };
                let mut config = options(dialer);
                config.redial_delays_ms = Some(vec![0, 60_000]);
                config.stable_session_ms = Some(250);
                let dialing = WebSocketLink::new(config).unwrap();
                let listening = WebSocketLink::new(options(other)).unwrap();
                dialing.dial(&listen(&listening).await).unwrap();
                let first = within(dialing.ready()).await.unwrap();
                within(listening.ready()).await.unwrap();
                sleep(Duration::from_millis(275)).await;
                listening.disconnect();
                eventually(|| {
                    connected(&dialing).is_some_and(|next| next.id != first.id)
                        && connected(&listening).is_some_and(|next| next.id != first.id)
                })
                .await;
                listening.disconnect();
                eventually(|| dialing.current().is_none()).await;
                sleep(Duration::from_millis(50)).await;
                assert!(dialing.current().is_none());
                assert!(listening.current().is_none());
                dialing.dispose().await;
                listening.dispose().await;
            }
        })
        .await;
}

#[test]
fn link_failures_count_by_kind_and_reason_and_log_at_powers_of_two() {
    let link = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let _off = link.on_error(Rc::new({
        let reports = reports.clone();
        move |failure| reports.borrow_mut().push(failure.clone())
    }));
    for (kind, reason) in [
        ("KEY", "original"),
        ("CONTEXT", "separate"),
        ("KEY", "original"),
        ("KEY", "different"),
    ] {
        link.report_failure(
            kind,
            "Synthetic failure".into(),
            Some(reason.into()),
            Some(RpcLane::Primary),
        );
    }
    assert_eq!(
        reports
            .borrow()
            .iter()
            .map(|report| report.count)
            .collect::<Vec<_>>(),
        [1, 1, 2, 1]
    );
    let mut report = reports.borrow()[0].clone();
    let logged: Vec<_> = (1..=16)
        .filter(|count| {
            report.count = *count;
            should_log_link_failure(&report)
        })
        .collect();
    assert_eq!(logged, [1, 2, 4, 8, 16]);
}

#[derive(Default)]
struct Gate {
    blocked: Cell<bool>,
    sent: RefCell<Vec<Value>>,
}

impl SessionSocket for Gate {
    fn send(&self, frame: String) -> Result<(), SessionError> {
        self.sent.borrow_mut().push(parse(&frame).unwrap());
        Ok(())
    }

    fn close(&self) {}

    fn can_send(&self, _: usize) -> bool {
        !self.blocked.get()
    }
}

fn gated_primary(role: LinkRole) -> (Rc<WebSocketLink>, Rc<SessionTransport>, Rc<Gate>) {
    let link = WebSocketLink::new(options(role)).unwrap();
    let primary = SessionTransport::new(
        uuid::Uuid::new_v4().to_string(),
        "synthetic-peer".to_owned(),
        Rc::new(|_| {}),
        SessionTransportOptions {
            budget: Some(link.queue_budget.clone()),
            ..SessionTransportOptions::default()
        },
    )
    .unwrap();
    let gate = Rc::new(Gate::default());
    gate.blocked.set(true);
    primary.attach(gate.clone()).unwrap();
    link.state.borrow_mut().current = Some(primary.clone());
    (link, primary, gate)
}

fn not_dispatched<T>(result: Result<T, SessionError>) {
    let Err(error) = result else {
        panic!("unavailable connection returned an endpoint")
    };
    assert_eq!(
        error.downcast_ref::<AgentCallError>().unwrap().outcome,
        AgentDeliveryOutcome::NotDispatched
    );
}

#[tokio::test]
async fn bulk_setup_timeout_captures_phase_identities_retry_and_pressure_without_closing_primary() {
    LocalSet::new()
        .run_until(async {
            let (link, primary, _) = gated_primary(LinkRole::Controller);
            let (send, mut failures) = mpsc::unbounded_channel();
            let connection = ExecutorRpcConnection::new(
                link.clone(),
                primary.clone(),
                RpcConnectionOptions {
                    bulk_timing: BulkConnectionTiming {
                        setup_timeout_ms: Some(300),
                        redial_delays_ms: Some(vec![60_000]),
                        ..BulkConnectionTiming::default()
                    },
                    bulk_failed: Some(Rc::new(move |failure| send.send(failure).unwrap())),
                    ..RpcConnectionOptions::default()
                },
            )
            .unwrap();
            connection.activate().unwrap();
            let attempt = connection.status().session_id.unwrap();
            let report = within(failures.recv()).await.unwrap();
            let failure = report.failure;
            assert_eq!(failure.lane, RpcLane::Bulk);
            assert_eq!(failure.phase, BulkPhase::Preparing);
            assert_eq!(failure.primary_session_id, primary.id);
            assert_eq!(failure.session_id, attempt);
            assert_eq!(failure.reason, "Bulk preparing timed out");
            assert_eq!(failure.retries, 0);
            assert_eq!(failure.setup_timeout_ms, 300);
            let queues = failure.queues.unwrap();
            assert_eq!(
                (
                    queues.total.messages,
                    queues.primary.messages,
                    queues.bulk.messages
                ),
                (1, 1, 0)
            );
            assert!(queues.primary.oldest_age_ms >= 250);
            assert_eq!(report.calls, RpcAdmissionBudgets::default().snapshot());
            assert!(primary.connected());
            assert_eq!(connection.status().phase, BulkPhase::Reconnecting);
            primary.close(None);
            link.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn full_ordinary_primary_queue_preserves_lifecycle_control_reserve_without_retirement() {
    LocalSet::new()
        .run_until(async {
            let (link, primary, gate) = gated_primary(LinkRole::Controller);
            let connection = ExecutorRpcConnection::new(
                link.clone(),
                primary.clone(),
                RpcConnectionOptions::default(),
            )
            .unwrap();
            let ordinary = json!({"type":"reply-ack","ids":[]}).to_string();
            while primary.channel.can_admit(&ordinary) {
                primary.send(ordinary.clone()).unwrap();
            }
            let capacity = RPC_QUEUE_MESSAGES - BULK_CONTROL_RESERVE_MESSAGES;
            assert_eq!(primary.channel.queued_frames(), capacity);
            connection.activate().unwrap();
            assert_eq!(primary.channel.queued_frames(), capacity + 1);
            let frame = BulkConnectionControl::new(
                BulkControlType::Prepare,
                connection.status().session_id.unwrap(),
            );
            for _ in 1..BULK_CONTROL_RESERVE_MESSAGES {
                assert!(primary.channel.offer_bulk_control(&frame));
            }
            assert!(!primary.channel.offer_bulk_control(&frame));
            assert!(primary.connected());
            gate.blocked.set(false);
            eventually(|| primary.channel.queued_frames() == 0).await;
            assert_eq!(gate.sent.borrow().len(), RPC_QUEUE_MESSAGES);
            assert!(primary.channel.offer_bulk_control(&frame));
            assert!(primary.connected());
            assert!(link.bulk().is_none());
            primary.close(None);
            link.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_wait_cancellation_and_quiescence_do_not_retire_a_live_primary() {
    LocalSet::new()
        .run_until(async {
            let (link, primary, _) = gated_primary(LinkRole::Controller);
            let connection = ExecutorRpcConnection::new(
                link.clone(),
                primary.clone(),
                RpcConnectionOptions::default(),
            )
            .unwrap();
            let cancelled = CancellationToken::new();
            let wait = connection.bulk.wait(Some(cancelled.clone()), None);
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            cancelled.cancel();
            not_dispatched(within(wait).await);
            connection.activate().unwrap();
            assert_eq!(connection.status().phase, BulkPhase::Preparing);
            let wait = connection.bulk.wait(None, None);
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            link.quiesce();
            not_dispatched(within(wait).await);
            assert!(primary.connected());
            assert!(link.state.borrow().bulk_grant.is_none());
            connection.activate().unwrap();
            assert!(connection.bulk.current().is_none());
            primary.close(None);
            link.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reverse_lane_acquisition_is_budgeted_and_cannot_follow_a_replacement_primary() {
    LocalSet::new()
        .run_until(async {
            let (link, primary, _) = gated_primary(LinkRole::Worker);
            let admission = Rc::new(RpcAdmissionBudgets::default());
            let connection = ExecutorRpcConnection::new(
                link.clone(),
                primary.clone(),
                RpcConnectionOptions {
                    admission: admission.clone(),
                    ..RpcConnectionOptions::default()
                },
            )
            .unwrap();
            let signal = CancellationToken::new();
            let wait = connection.acquire(RpcLane::Bulk, signal.clone(), None);
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            assert_eq!(admission.outgoing.size(), 1);
            let (rpc, deadline) = connection
                .acquire(RpcLane::Primary, signal.clone(), Some(5000))
                .await
                .unwrap();
            assert!(Rc::ptr_eq(&rpc, &connection.primary));
            assert_eq!(deadline, Some(5000));
            primary.close(None);
            not_dispatched(within(wait).await);
            assert_eq!(admission.outgoing.size(), 0);
            assert_eq!(connection.status().phase, BulkPhase::Offline);
            not_dispatched(connection.acquire(RpcLane::Bulk, signal, None).await);
            link.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn parent_loss_fences_a_pending_bulk_attempt_and_rejects_its_waiters() {
    LocalSet::new()
        .run_until(async {
            let (link, primary, _) = gated_primary(LinkRole::Controller);
            let connection = ExecutorRpcConnection::new(
                link.clone(),
                primary.clone(),
                RpcConnectionOptions::default(),
            )
            .unwrap();
            connection.activate().unwrap();
            assert_eq!(connection.status().phase, BulkPhase::Preparing);
            let id = connection.status().session_id.unwrap();
            let wait = connection.bulk.wait(None, None);
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            primary.close(None);
            not_dispatched(within(wait).await);
            assert_eq!(connection.status().phase, BulkPhase::Offline);
            assert!(connection.bulk.current().is_none());
            assert!(link.state.borrow().bulk_grant.is_none());
            assert!(link.dial_bulk(&primary, &id).is_err());
            link.dispose().await;
        })
        .await;
}

struct PairedRpc {
    controller: Rc<WebSocketLink>,
    worker: Rc<WebSocketLink>,
    caller: Rc<ExecutorRpcConnection>,
    service: Rc<ExecutorRpcConnection>,
    journal: Rc<RpcReplyJournal>,
    executions: Rc<Cell<usize>>,
    primary_path: EncryptedPath,
}

impl PairedRpc {
    async fn new(dialer: LinkRole) -> Self {
        let pair = Self::new_unstarted(dialer).await;
        pair.caller.activate().unwrap();
        pair
    }

    async fn new_unstarted(dialer: LinkRole) -> Self {
        Self::with_caller_options(dialer, RpcConnectionOptions::default()).await
    }

    async fn with_caller_options(dialer: LinkRole, caller_options: RpcConnectionOptions) -> Self {
        let controller = WebSocketLink::new(options(LinkRole::Controller)).unwrap();
        let worker = WebSocketLink::new(options(LinkRole::Worker)).unwrap();
        let (left, right) = if dialer == LinkRole::Controller {
            (&controller, &worker)
        } else {
            (&worker, &controller)
        };
        let primary = connect_in_memory(left, right, primary_target());
        let caller_transport = within(controller.ready()).await.unwrap();
        let worker_transport = within(worker.ready()).await.unwrap();
        let caller = ExecutorRpcConnection::new(
            controller.clone(),
            caller_transport,
            RpcConnectionOptions {
                parked: Some(ParkedRpcLanes {
                    primary: Rc::default(),
                    bulk: Rc::default(),
                }),
                bulk_timing: BulkConnectionTiming {
                    redial_delays_ms: Some(vec![0]),
                    ..BulkConnectionTiming::default()
                },
                ..caller_options
            },
        )
        .unwrap();
        let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
        let service = ExecutorRpcConnection::new(
            worker.clone(),
            worker_transport,
            RpcConnectionOptions {
                journal: Some(journal.clone()),
                ..RpcConnectionOptions::default()
            },
        )
        .unwrap();
        let executions = Rc::new(Cell::new(0));
        let endpoint = service
            .on_endpoint(Rc::new({
                let executions = executions.clone();
                move |endpoint| {
                    let executions = executions.clone();
                    endpoint.handle(Rc::new(move |call, _, _, _| {
                        if call.method == RpcMethod::FilesList {
                            executions.set(executions.get() + 1);
                            Box::pin(async {
                                Ok(Some(Opaque::from_value(json!(["synthetic-file"]))))
                            })
                        } else {
                            Box::pin(async { Ok(Some(Opaque::from_value(json!({"ok":true})))) })
                        }
                    }));
                    Ok(())
                }
            }))
            .unwrap();
        service.retain_subscription(endpoint);
        Self {
            controller,
            worker,
            caller,
            service,
            journal,
            executions,
            primary_path: primary,
        }
    }

    async fn attach_bulk(
        &self,
        dialer: LinkRole,
        hold_controller_reconciliation: bool,
    ) -> BulkPath {
        eventually(|| {
            self.caller.status().phase == BulkPhase::Connecting
                && self.service.status().phase == BulkPhase::Connecting
        })
        .await;
        let (left, right) = if dialer == LinkRole::Controller {
            (&self.controller, &self.worker)
        } else {
            (&self.worker, &self.controller)
        };
        let encrypted = connect_in_memory(
            left,
            right,
            LinkDialTarget {
                lane: RpcLane::Bulk,
                session_id: self.caller.status().session_id,
                primary_session_id: Some(self.caller.primary.transport.id.clone()),
            },
        );
        let (controller_gate, worker_gate) = if dialer == LinkRole::Controller {
            (encrypted.from_left.clone(), encrypted.from_right.clone())
        } else {
            (encrypted.from_right.clone(), encrypted.from_left.clone())
        };
        let off = self
            .controller
            .on_bulk_session(Rc::new({
                let gate = controller_gate.clone();
                move |_| {
                    if hold_controller_reconciliation {
                        gate.set(Fault::FullBuffer);
                    }
                    Ok(())
                }
            }))
            .unwrap();
        eventually(|| {
            self.controller.bulk().is_some_and(|bulk| bulk.connected())
                && self.worker.bulk().is_some_and(|bulk| bulk.connected())
        })
        .await;
        drop(off);
        BulkPath {
            controller_gate,
            worker_gate,
            _encrypted: encrypted,
        }
    }

    async fn active_bulk(&self) -> (Rc<ExecutorRpc>, Rc<ExecutorRpc>) {
        let (caller, service) = within(futures::future::join(
            self.caller.bulk.wait(None, None),
            self.service.bulk.wait(None, None),
        ))
        .await;
        (caller.unwrap(), service.unwrap())
    }

    async fn dispose(self) {
        self.controller.dispose().await;
        self.worker.dispose().await;
        self.journal.dispose();
    }
}

struct BulkPath {
    controller_gate: Rc<Cell<Fault>>,
    worker_gate: Rc<Cell<Fault>>,
    _encrypted: EncryptedPath,
}

fn files_list(rpc: &Rc<ExecutorRpc>) -> impl Future<Output = crate::rpc::RpcResult> + use<> {
    rpc.call(
        "",
        RpcMethod::FilesList,
        Opaque::from_value(json!({"projectPath":"/synthetic"})),
        RpcCallOptions::default(),
    )
}

#[tokio::test(start_paused = true)]
async fn a_late_silent_link_tick_does_not_expire_bulk_before_primary() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new(role).await;
                let path = pair.attach_bulk(role, false).await;
                pair.active_bulk().await;
                for gate in [
                    &pair.primary_path.from_left,
                    &pair.primary_path.from_right,
                    &path.controller_gate,
                    &path.worker_gate,
                ] {
                    gate.set(Fault::Blackhole);
                }
                for link in [&pair.controller, &pair.worker] {
                    for connection in &link.state.borrow().connections {
                        connection
                            .state
                            .borrow_mut()
                            .heartbeat
                            .take()
                            .unwrap()
                            .abort();
                    }
                }
                let tracked = |lane| {
                    pair.controller
                        .state
                        .borrow()
                        .connections
                        .iter()
                        .find(|connection| connection.lane() == Some(lane))
                        .unwrap()
                        .clone()
                };
                let primary = tracked(RpcLane::Primary);
                let bulk = tracked(RpcLane::Bulk);
                let (_off, mut closed) = closures(&pair.controller);
                let start = Instant::now();
                pair.controller.start_heartbeat(&primary);
                let bulk_offset = Duration::from_millis(10);
                tokio::time::advance(bulk_offset).await;
                bulk.state.borrow_mut().last_received_at =
                    Instant::now() - Duration::from_micros(500);
                pair.controller.start_heartbeat(&bulk);
                tokio::time::advance(bulk_offset).await;
                primary.state.borrow_mut().last_received_at = Instant::now();

                for tick in [5, 10, 15] {
                    let at =
                        start + Duration::from_secs(tick) + bulk_offset + Duration::from_millis(2);
                    tokio::time::advance(at - Instant::now()).await;
                    yield_now().await;
                }
                assert!(
                    closed.try_recv().is_err(),
                    "bulk must survive its third tick"
                );
                assert_eq!(pair.caller.status().phase, BulkPhase::Ready);
                assert!(pair.caller.status().error.is_none());

                let at = start + Duration::from_secs(20) + Duration::from_millis(2);
                tokio::time::advance(at - Instant::now()).await;
                let first = within(closed.recv()).await.unwrap();
                let retired = within(closed.recv()).await.unwrap();
                assert_eq!(first.lane, RpcLane::Primary);
                assert_eq!(first.cause, LinkClosureCause::LivenessTimeout);
                assert_eq!(retired.lane, RpcLane::Bulk);
                assert_eq!(retired.cause, LinkClosureCause::SessionRetired);
                bulk.socket.fail(NoiseErrorCode::TransportClosed);
                assert!(closed.try_recv().is_err());
                assert_eq!(pair.caller.status().phase, BulkPhase::Offline);
                assert!(pair.caller.status().error.is_none());
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn primary_serves_requests_before_bulk_and_survives_three_replacements() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new_unstarted(role).await;
                let primary = pair.caller.primary.clone();
                assert!(pair.caller.bulk.current().is_none());
                let result = within(primary.call(
                    "",
                    RpcMethod::ProjectsInspect,
                    Opaque::from_value(json!({"projectPath":"/synthetic"})),
                    RpcCallOptions::default(),
                ))
                .await
                .unwrap()
                .unwrap();
                assert_eq!(result.as_value(), &json!({"ok":true}));
                pair.caller.activate().unwrap();
                let mut path = pair.attach_bulk(role, false).await;
                let (mut bulk, _) = pair.active_bulk().await;
                for _ in 0..3 {
                    let old_id = bulk.transport.id.clone();
                    bulk.transport.close(None);
                    assert!(pair.caller.bulk.current().is_none());
                    drop(path);
                    path = pair.attach_bulk(role, false).await;
                    (bulk, _) = pair.active_bulk().await;
                    assert_ne!(bulk.transport.id, old_id);
                    assert!(Rc::ptr_eq(&pair.caller.primary, &primary));
                    assert!(primary.transport.connected());
                }
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_recovery_adopts_running_work_without_waiting_for_it() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new(role).await;
                let release = CancellationToken::new();
                let executions = Rc::new(Cell::new(0));
                let subscription = pair
                    .service
                    .on_endpoint(Rc::new({
                        let (release, executions) = (release.clone(), executions.clone());
                        move |endpoint| {
                            if endpoint.transport.lane == RpcLane::Bulk {
                                let (release, executions) = (release.clone(), executions.clone());
                                endpoint.handle(Rc::new(move |_, _, _, _| {
                                    executions.set(executions.get() + 1);
                                    let release = release.clone();
                                    Box::pin(async move {
                                        release.cancelled().await;
                                        Ok(Some(Opaque::from_value(json!([
                                            "settled after activation"
                                        ]))))
                                    })
                                }));
                            }
                            Ok(())
                        }
                    }))
                    .unwrap();
                let _path = pair.attach_bulk(role, false).await;
                let (old, _) = pair.active_bulk().await;
                let answer = files_list(&old);
                eventually(|| executions.get() == 1).await;
                old.transport.close(None);
                let _replacement = pair.attach_bulk(role, false).await;
                pair.active_bulk().await;
                assert_eq!(executions.get(), 1);
                assert_eq!(pair.service.diagnostics().calls.incoming.total, 1);
                release.cancel();
                assert_eq!(
                    within(answer).await.unwrap().unwrap().as_value(),
                    &json!(["settled after activation"])
                );
                assert_eq!(executions.get(), 1);
                eventually(|| pair.service.diagnostics().calls.incoming.total == 0).await;
                drop(subscription);
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cutting_only_the_worker_bulk_leg_reports_loss_over_the_live_primary() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let (send, mut failures) = mpsc::unbounded_channel();
                let pair = PairedRpc::with_caller_options(
                    role,
                    RpcConnectionOptions {
                        bulk_failed: Some(Rc::new(move |failure| send.send(failure).unwrap())),
                        ..RpcConnectionOptions::default()
                    },
                )
                .await;
                pair.caller.activate().unwrap();
                let path = pair.attach_bulk(role, false).await;
                let (bulk, worker_bulk) = pair.active_bulk().await;
                let controller = &pair.caller.primary.transport;
                let worker = &pair.service.primary.transport;

                path.worker_gate.set(Fault::IsolatedClose);
                worker_bulk.transport.close(None);
                let failure = within(failures.recv()).await.unwrap().failure;
                assert_eq!(failure.reason, "Peer lost the bulk connection");
                assert_eq!(failure.phase, BulkPhase::Ready);
                assert_eq!(failure.session_id, bulk.transport.id);
                assert_eq!(failure.primary_session_id, controller.id);
                assert!(controller.connected());
                assert!(worker.connected());
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_recovers_a_lost_reply_without_cancelling_pending_primary_work() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new(role).await;
                let path = pair.attach_bulk(role, false).await;
                let (bulk, worker_bulk) = pair.active_bulk().await;
                let release = CancellationToken::new();
                let observed_signal = Rc::new(RefCell::new(None));
                pair.service.primary.handle(Rc::new({
                    let (release, observed_signal) = (release.clone(), observed_signal.clone());
                    move |_, signal, _, _| {
                        observed_signal.replace(Some(signal));
                        let release = release.clone();
                        Box::pin(async move {
                            release.cancelled().await;
                            Ok(Some(Opaque::from_value(json!([]))))
                        })
                    }
                }));
                let primary = pair.caller.primary.call(
                    "test",
                    RpcMethod::ExecutionRunningSessions,
                    Opaque::from_value(Value::Null),
                    RpcCallOptions::default(),
                );
                eventually(|| observed_signal.borrow().is_some()).await;
                path.worker_gate.set(Fault::FullBuffer);
                let answer = files_list(&bulk);
                eventually(|| worker_bulk.transport.channel.queued_frames() > 0).await;
                bulk.transport.close(None);
                let _replacement = pair.attach_bulk(role, false).await;
                pair.active_bulk().await;
                assert_eq!(
                    within(answer).await.unwrap().unwrap().as_value(),
                    &json!(["synthetic-file"])
                );
                assert_eq!(pair.executions.get(), 1);
                assert_eq!(pair.service.diagnostics().calls.incoming.primary, 1);
                assert!(!observed_signal.borrow().as_ref().unwrap().is_cancelled());
                release.cancel();
                assert_eq!(
                    within(primary).await.unwrap().unwrap().as_value(),
                    &json!([])
                );
                eventually(|| pair.service.diagnostics().calls.incoming.total == 0).await;
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_replacement_discards_the_unacknowledged_reply_to_a_consumed_save() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new(role).await;
                let saves = Rc::new(RefCell::new(Vec::new()));
                let (seen_ack, mut peer_acks) = mpsc::unbounded_channel();
                let _endpoints = pair
                    .service
                    .on_endpoint(Rc::new({
                        let saves = saves.clone();
                        move |peer| {
                            if peer.transport.lane != RpcLane::Bulk {
                                return Ok(());
                            }
                            let saves = saves.clone();
                            peer.handle(Rc::new(move |call, _, _, _| {
                                assert_eq!(call.method, RpcMethod::FilesSave);
                                saves.borrow_mut().push(call.id.clone());
                                Box::pin(async {
                                    Ok(Some(Opaque::from_value(json!({
                                        "success":true,"path":"/synthetic/file.txt",
                                        "message":"Saved","revision":"saved-revision",
                                    }))))
                                })
                            }));
                            let seen_ack = seen_ack.clone();
                            peer.retain_subscription(peer.transport.on_message(Rc::new(
                                move |frame| {
                                    let frame: Value = garcon_js::json::from_str(frame).unwrap();
                                    if frame["type"] == "reply-ack" {
                                        let _ = seen_ack.send(frame);
                                    }
                                    Ok(())
                                },
                            )));
                            Ok(())
                        }
                    }))
                    .unwrap();
                let path = pair.attach_bulk(role, false).await;
                let (old, worker) = pair.active_bulk().await;
                path.worker_gate.set(Fault::FullBuffer);
                let answer = old.call(
                    "",
                    RpcMethod::FilesSave,
                    Opaque::from_value(json!({
                        "projectPath":"/synthetic","filePath":"file.txt","data":"eA==",
                        "expectedRevision":"original-revision","conflictResolution":"reject",
                    })),
                    RpcCallOptions::default(),
                );
                eventually(|| worker.transport.channel.queued_frames() == 1).await;
                let id = saves.borrow()[0].clone();
                let unrelated = json!({"type":"reply-ack","ids":["unrelated"]});
                old.transport.send(unrelated.to_string()).unwrap();
                assert_eq!(within(peer_acks.recv()).await.unwrap(), unrelated);

                path.controller_gate.set(Fault::FullBuffer);
                path.worker_gate.set(Fault::None);
                let saved = within(answer).await.unwrap().unwrap();
                assert_eq!(saved.as_value()["revision"], "saved-revision");
                eventually(|| old.transport.channel.queued_frames() == 1).await;
                let queued = old.transport.channel.only_queued_frame();
                assert_eq!(old.transport.channel.queued_bytes(), queued.len());
                assert_eq!(
                    garcon_js::json::from_str::<Value>(&queued).unwrap(),
                    json!({"type":"reply-ack","ids":[id]}),
                );
                assert!(peer_acks.try_recv().is_err());
                assert!(pair.journal.has(&id));

                old.transport.close(None);
                let _replacement = pair.attach_bulk(role, false).await;
                let (fresh, _) = pair.active_bulk().await;
                assert_ne!(fresh.transport.id, old.transport.id);
                assert_eq!(
                    fresh.transport.peer_runtime_id,
                    old.transport.peer_runtime_id
                );
                assert!(peer_acks.try_recv().is_err());
                assert!(!pair.journal.has(&id));
                assert_eq!(saves.borrow().as_slice(), &[id]);
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn full_ordinary_queue_leaves_room_for_bulk_recovery_on_the_existing_primary() {
    LocalSet::new()
        .run_until(async {
            let pair = PairedRpc::new(LinkRole::Worker).await;
            let _first = pair.attach_bulk(LinkRole::Worker, false).await;
            let (_, worker_bulk) = pair.active_bulk().await;
            let gate = &pair.primary_path.from_right;
            gate.set(Fault::FullBuffer);
            let primary = &pair.caller.primary.transport;
            let ordinary = json!({"type":"reply-ack","ids":[]}).to_string();
            while primary.channel.can_admit(&ordinary) {
                primary.send(ordinary.clone()).unwrap();
            }
            let capacity = RPC_QUEUE_MESSAGES - BULK_CONTROL_RESERVE_MESSAGES;
            assert_eq!(primary.channel.queued_frames(), capacity);
            worker_bulk.transport.close(None);
            eventually(|| pair.caller.status().phase == BulkPhase::Preparing).await;
            assert_eq!(primary.channel.queued_frames(), capacity + 1);
            let frame = BulkConnectionControl::new(
                BulkControlType::Prepare,
                pair.caller.status().session_id.unwrap(),
            );
            for _ in 1..BULK_CONTROL_RESERVE_MESSAGES {
                assert!(primary.channel.offer_bulk_control(&frame));
            }
            assert!(!primary.channel.offer_bulk_control(&frame));
            assert!(primary.connected());
            gate.set(Fault::None);
            let _replacement = pair.attach_bulk(LinkRole::Worker, false).await;
            pair.active_bulk().await;
            assert!(Rc::ptr_eq(primary, &pair.controller.current().unwrap()));
            pair.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn delayed_worker_socket_readiness_cannot_undo_bulk_activation() {
    LocalSet::new()
        .run_until(async {
            let pair = PairedRpc::new(LinkRole::Controller).await;
            let gates = Rc::new(RefCell::new(Vec::new()));
            let observer = pair
                .worker
                .on_bulk_session(Rc::new({
                    let gates = gates.clone();
                    move |session| {
                        gates.borrow_mut().push(test_fault::hold(
                            fault_points::WORKER_BULK_SESSION_READY,
                            &session.id,
                        ));
                        Ok(())
                    }
                }))
                .unwrap();
            let _path = pair.attach_bulk(LinkRole::Controller, false).await;
            let (caller, _) = pair.active_bulk().await;
            for gate in gates.take() {
                gate.release();
            }
            yield_now().await;
            assert_eq!(pair.service.status().phase, BulkPhase::Ready);
            assert_eq!(
                within(files_list(&caller))
                    .await
                    .unwrap()
                    .unwrap()
                    .as_value(),
                &json!(["synthetic-file"])
            );
            drop(observer);
            pair.dispose().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn both_directions_stay_recovery_only_until_bulk_reconciliation_activates() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                let pair = PairedRpc::new(role).await;
                let primary = pair.caller.primary.call(
                    "",
                    RpcMethod::ProjectsInspect,
                    Opaque::from_value(json!({"projectPath":"/synthetic"})),
                    RpcCallOptions::default(),
                );
                assert!(within(primary).await.is_ok());
                let (send, mut received) = mpsc::unbounded_channel();
                let _off = pair
                    .service
                    .on_endpoint(Rc::new(move |endpoint| {
                        if endpoint.transport.lane == RpcLane::Bulk {
                            send.send(endpoint).unwrap();
                        }
                        Ok(())
                    }))
                    .unwrap();
                let path = pair.attach_bulk(role, true).await;
                let worker = within(received.recv()).await.unwrap();
                assert!(pair.caller.bulk.current().is_none());
                assert!(pair.service.bulk.current().is_none());
                let request = Opaque::from_value(json!({
                    "expectedServerInstanceId":"synthetic",
                    "http":{"operation":"GET /api/v1/preambles","query":[],"body":null},
                }));
                not_dispatched(
                    worker
                        .call(
                            "",
                            RpcMethod::ControllerCliRequest,
                            request,
                            RpcCallOptions::default(),
                        )
                        .await,
                );
                path.controller_gate.set(Fault::None);
                let (_, ready) = pair.active_bulk().await;
                assert!(Rc::ptr_eq(&ready, &worker));
                pair.dispose().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_recovery_resends_nonreceipt_and_reuses_a_lost_reply_without_repeating_execution() {
    LocalSet::new()
        .run_until(async {
            for role in [LinkRole::Controller, LinkRole::Worker] {
                for received in [false, true] {
                    let pair = PairedRpc::new(role).await;
                    let path = pair.attach_bulk(role, false).await;
                    let (bulk, peer) = pair.active_bulk().await;
                    assert_eq!(
                        bulk.transport.primary_session_id,
                        pair.caller.primary.transport.id
                    );
                    if received {
                        path.worker_gate.set(Fault::FullBuffer);
                    } else {
                        path.controller_gate.set(Fault::FullBuffer);
                    }
                    let call = bulk.call(
                        "",
                        RpcMethod::FilesList,
                        Opaque::from_value(json!({"projectPath":"/synthetic"})),
                        RpcCallOptions::default(),
                    );
                    if received {
                        eventually(|| peer.transport.channel.queued_frames() > 0).await;
                        assert_eq!(pair.executions.get(), 1);
                    } else {
                        assert_eq!(bulk.transport.channel.queued_frames(), 1);
                        assert_eq!(pair.executions.get(), 0);
                    }
                    bulk.transport.close(None);
                    let _replacement = pair.attach_bulk(role, false).await;
                    let (fresh, _) = pair.active_bulk().await;
                    assert_ne!(fresh.transport.id, bulk.transport.id);
                    assert!(!peer.transport.connected());
                    let result = within(call).await.unwrap().unwrap();
                    assert_eq!(result.as_value(), &json!(["synthetic-file"]));
                    assert_eq!(pair.executions.get(), 1);
                    assert!(pair.caller.primary.active());
                    assert!(pair.service.primary.active());
                    pair.dispose().await;
                }
            }
        })
        .await;
}
