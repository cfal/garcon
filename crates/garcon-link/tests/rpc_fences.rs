//! Fence regressions for the executor RPC. Each test drives real `SessionTransport`s joined
//! by an in-memory socket, on both lanes wherever the lane carries the method.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use garcon_base::domain_error::DomainError;
use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::git_error::GitServiceError;
use garcon_contract::terminal::TerminalErrorCode;
use garcon_contract::terminal_error::TerminalError;
use garcon_interface::errors::AgentDeliveryOutcome;
use garcon_js::json::{Opaque, parse};
use garcon_link::limits::BULK_CONTROL_BYTES;
use garcon_link::message_session::{MessageSessionAttachment, SessionError, SessionSocket};
use garcon_link::rpc::{
    ExecutorRpc, ExecutorRpcContinuity, ParkedRpcCalls, RpcCallOptions, RpcResult, RpcTimeout,
};
use garcon_link::rpc_journal::{RpcReplyJournal, RpcReplyJournalOptions};
use garcon_link::rpc_lane::{BulkControlType, RPC_LANES, RpcLane};
use garcon_link::rpc_protocol::ProducerAcknowledgement;
use garcon_link::session_transport::{SessionTransport, SessionTransportOptions};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{LocalSet, yield_now};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

/// An in-memory socket: it records every frame and hands each one to the joined session,
/// unless the test holds the frames to answer them itself.
#[derive(Default)]
struct Wire {
    blocked: Cell<bool>,
    held: Cell<bool>,
    sent: RefCell<Vec<Value>>,
    peer: RefCell<Option<Rc<MessageSessionAttachment>>>,
}

impl SessionSocket for Wire {
    fn send(&self, body: String) -> Result<(), SessionError> {
        self.sent.borrow_mut().push(parse(&body).unwrap());
        let peer = self.peer.borrow().clone();
        if let (Some(peer), false) = (peer, self.held.get()) {
            peer.receive(body);
        }
        Ok(())
    }

    fn can_send(&self, _: usize) -> bool {
        !self.blocked.get()
    }

    fn close(&self) {
        self.peer.borrow_mut().take();
    }
}

struct Side {
    rpc: Rc<ExecutorRpc>,
    wire: Rc<Wire>,
    connection: Rc<MessageSessionAttachment>,
}

impl Side {
    fn frames(&self) -> Vec<Value> {
        self.wire.sent.borrow().clone()
    }

    fn latest_id(&self) -> String {
        self.frames().last().expect("a frame was sent")["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Waits for the session to fail and returns the reason it failed with.
    async fn failure(&self) -> String {
        within(async {
            while self.rpc.transport.connected() {
                // Sleeping, rather than only yielding, lets paused time reach the
                // timeout when the session never fails.
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        self.rpc.transport.channel.failure().unwrap().to_string()
    }
}

fn detached(
    lane: RpcLane,
    session: &str,
    continuity: ExecutorRpcContinuity,
    limits: SessionTransportOptions,
) -> (Rc<ExecutorRpc>, Rc<Wire>) {
    let transport = SessionTransport::new(
        session.to_owned(),
        "peer".to_owned(),
        Rc::new(|_| {}),
        SessionTransportOptions { lane, ..limits },
    )
    .unwrap();
    let wire = Rc::new(Wire::default());
    (ExecutorRpc::new(transport, continuity), wire)
}

fn attached(
    lane: RpcLane,
    session: &str,
    continuity: ExecutorRpcContinuity,
    limits: SessionTransportOptions,
) -> Side {
    let (rpc, wire) = detached(lane, session, continuity, limits);
    let connection = rpc.transport.attach(wire.clone()).unwrap();
    Side {
        rpc,
        wire,
        connection: Rc::new(connection),
    }
}

/// A caller joined to the session that handles its calls.
fn joined(
    lane: RpcLane,
    caller: ExecutorRpcContinuity,
    handler: ExecutorRpcContinuity,
    handler_limits: SessionTransportOptions,
) -> (Side, Side) {
    joined_as(
        lane,
        &format!("{lane:?}-caller"),
        &format!("{lane:?}-handler"),
        caller,
        handler,
        handler_limits,
    )
}

fn joined_as(
    lane: RpcLane,
    caller_session: &str,
    handler_session: &str,
    caller: ExecutorRpcContinuity,
    handler: ExecutorRpcContinuity,
    handler_limits: SessionTransportOptions,
) -> (Side, Side) {
    let caller = attached(
        lane,
        caller_session,
        caller,
        SessionTransportOptions::default(),
    );
    let handler = attached(lane, handler_session, handler, handler_limits);
    *caller.wire.peer.borrow_mut() = Some(handler.connection.clone());
    *handler.wire.peer.borrow_mut() = Some(caller.connection.clone());
    (caller, handler)
}

/// Per lane: a call that ends with its session, a journaled call, and one whose work may
/// outlive the session.
struct Methods {
    session: &'static str,
    journaled: (&'static str, Value),
    durable: (&'static str, Value),
}

fn methods(lane: RpcLane) -> Methods {
    match lane {
        RpcLane::Primary => Methods {
            session: "executor.describe",
            journaled: ("projects.inspect", json!({"projectPath":"/test-project"})),
            durable: ("execution.start", json!({"prompt":"p"})),
        },
        RpcLane::Bulk => Methods {
            session: "history.open",
            journaled: ("files.read", json!({"path":"/test-file"})),
            durable: ("files.read", json!({"path":"/test-file"})),
        },
    }
}

fn call(
    rpc: &Rc<ExecutorRpc>,
    method: &str,
    request: Value,
    options: RpcCallOptions,
) -> impl Future<Output = RpcResult> + use<> {
    rpc.call("", method, Opaque::from_value(request), options)
}

/// Options for a call that only its reply or its session's loss settles.
fn unanswered() -> RpcCallOptions {
    RpcCallOptions {
        timeout: RpcTimeout::None,
        ..RpcCallOptions::default()
    }
}

/// A request frame as the far end of the lane sends it.
fn frame(id: &str, seq: u64, method: &str, request: Value) -> String {
    json!({
        "type": "request", "id": id, "seq": seq, "integrationId": "",
        "method": method, "request": request,
    })
    .to_string()
}

fn assert_outcome(result: RpcResult, outcome: AgentDeliveryOutcome, message: &str) {
    let error = result.unwrap_err();
    assert_eq!(
        as_agent_call_error(error.as_ref()).unwrap().outcome,
        outcome
    );
    assert_eq!(error.to_string(), message);
}

/// Compares a recorded frame with `expected`. The socket records numbers as JavaScript does.
fn assert_frame(actual: &Value, expected: Value) {
    assert_eq!(actual, &parse(&expected.to_string()).unwrap());
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(2), future).await.unwrap()
}

/// Yields until the session's spawned work has run.
async fn settled() {
    for _ in 0..8 {
        yield_now().await;
    }
}

/// An answering handler that records the id of every call it runs.
fn answering(
    handler: &Side,
    reply: impl Fn(&str) -> Value + 'static,
) -> mpsc::UnboundedReceiver<String> {
    let (ran, received) = mpsc::unbounded_channel();
    handler.rpc.handle(Rc::new(move |call, _, _, _| {
        let ran = ran.clone();
        let reply = reply(&call.id);
        Box::pin(async move {
            ran.send(call.id.clone()).unwrap();
            Ok(Some(Opaque::from_value(reply)))
        })
    }));
    received
}

#[tokio::test(start_paused = true)]
async fn an_in_flight_request_publishes_no_reply_once_its_rpc_retires() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let methods = methods(lane);
                for (method, request, ends_with_session) in [
                    (methods.session, Value::Null, true),
                    (methods.journaled.0, methods.journaled.1.clone(), false),
                    (methods.durable.0, methods.durable.1.clone(), false),
                ] {
                    let (caller, handler) = joined(
                        lane,
                        ExecutorRpcContinuity::default(),
                        ExecutorRpcContinuity::default(),
                        SessionTransportOptions::default(),
                    );
                    let (entered, mut entered_rx) = mpsc::unbounded_channel::<String>();
                    let (release, released) = oneshot::channel();
                    let released = Rc::new(RefCell::new(Some(released)));
                    let cancelled = Rc::new(Cell::new(None));
                    let observed = Rc::clone(&cancelled);
                    handler.rpc.handle(Rc::new(move |call, signal, _, _| {
                        let entered = entered.clone();
                        let released = released.clone();
                        let cancelled = cancelled.clone();
                        Box::pin(async move {
                            entered.send(call.id.clone()).unwrap();
                            let released = released.borrow_mut().take().unwrap();
                            released.await.unwrap();
                            cancelled.set(Some(signal.is_cancelled()));
                            Ok(Some(Opaque::from_value(json!("late"))))
                        })
                    }));
                    let pending = call(&caller.rpc, method, request, unanswered());
                    tokio::pin!(pending);
                    let id = within(entered_rx.recv()).await.unwrap();

                    // The socket stays open, as it does when a replaced executor session retires.
                    handler.rpc.retire_unknown();
                    assert!(handler.rpc.transport.connected());
                    release.send(()).unwrap();
                    settled().await;

                    // A handler runs in its own task, where a failed assertion would not reach
                    // this test, so its observation of the cancellation token is checked here.
                    assert_eq!(
                        observed.get(),
                        Some(ends_with_session),
                        "{method}: cancellation at retirement"
                    );

                    assert!(
                        handler
                            .frames()
                            .iter()
                            .all(|frame| frame["id"] != id.as_str()),
                        "{method}: a retired session published {:?}",
                        handler.frames()
                    );
                    assert!(futures::poll!(pending.as_mut()).is_pending());
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_request_id_that_is_in_flight_is_refused_without_a_second_execution() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let method = methods(lane).session;
                let (caller, handler) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        new_id: Some(Rc::new(|| "reused-id".to_owned())),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                let (ran, mut ran_rx) = mpsc::unbounded_channel();
                let (_release, released) = oneshot::channel::<()>();
                let released = Rc::new(RefCell::new(Some(released)));
                handler.rpc.handle(Rc::new(move |_, _, _, _| {
                    let ran = ran.clone();
                    let released = released.clone();
                    Box::pin(async move {
                        ran.send(()).unwrap();
                        let released = released.borrow_mut().take().unwrap();
                        released.await.unwrap();
                        Ok(None)
                    })
                }));
                let _first = call(&caller.rpc, method, Value::Null, unanswered());
                within(ran_rx.recv()).await.unwrap();
                let _second = call(&caller.rpc, method, Value::Null, unanswered());

                assert_eq!(handler.failure().await, "Duplicate RPC request ID");
                assert!(ran_rx.try_recv().is_err(), "the duplicate ran");
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_journaled_request_id_retained_by_the_journal_is_refused_without_a_second_run() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let (method, request) = methods(lane).journaled;
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let (caller, handler) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::default()),
                        new_id: Some(Rc::new(|| "reused-id".to_owned())),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity {
                        journal: Some(journal.clone()),
                        ..ExecutorRpcContinuity::default()
                    },
                    SessionTransportOptions::default(),
                );
                let mut ran = answering(&handler, |_| json!("done"));
                let options = || RpcCallOptions {
                    timeout: RpcTimeout::Milliseconds(60_000),
                    ..RpcCallOptions::default()
                };
                let reply = within(call(&caller.rpc, method, request.clone(), options()))
                    .await
                    .unwrap();
                assert_eq!(reply.unwrap().as_value(), "done");
                assert!(within(ran.recv()).await.is_some());
                assert!(
                    journal.has("reused-id"),
                    "the reply stays journaled until it is acknowledged"
                );

                let _again = call(&caller.rpc, method, request, options());
                assert_eq!(handler.failure().await, "Duplicate RPC request ID");
                assert!(ran.try_recv().is_err(), "the duplicate ran");
                journal.dispose();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_call_on_a_retired_or_socketless_session_fails_before_dispatch() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let method = methods(lane).session;

                // Retired while its socket stays open: the fence, not the socket, refuses.
                let (caller, _handler) = joined(
                    lane,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                caller.rpc.retire_unknown();
                assert_outcome(
                    within(call(&caller.rpc, method, Value::Null, unanswered())).await,
                    AgentDeliveryOutcome::NotDispatched,
                    "Executor is unavailable",
                );
                assert!(caller.frames().is_empty(), "nothing was dispatched");
                assert!(caller.rpc.transport.connected());

                // No socket attached yet, as before a session opens.
                let (socketless, wire) = detached(
                    lane,
                    "socketless",
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                assert_outcome(
                    within(call(&socketless, method, Value::Null, unanswered())).await,
                    AgentDeliveryOutcome::NotDispatched,
                    "Executor is unavailable",
                );
                assert!(wire.sent.borrow().is_empty(), "nothing was dispatched");
                assert!(
                    socketless.transport.channel.failure().is_none(),
                    "the refusal must not fail the transport"
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retirement_parks_journaled_calls_and_fails_the_others_as_unknown() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let methods = methods(lane);
                let parked = Rc::new(ParkedRpcCalls::default());
                let (caller, handler) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(parked.clone()),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                handler.rpc.handle(Rc::new(|_, _, _, _| {
                    Box::pin(async move { std::future::pending().await })
                }));
                let ordinary = call(&caller.rpc, methods.session, Value::Null, unanswered());
                tokio::pin!(ordinary);
                let journaled = call(
                    &caller.rpc,
                    methods.journaled.0,
                    methods.journaled.1.clone(),
                    unanswered(),
                );
                tokio::pin!(journaled);

                caller.rpc.transport.close(None);
                assert_outcome(
                    within(&mut ordinary).await,
                    AgentDeliveryOutcome::Unknown,
                    "The connection to the executor dropped before it replied.",
                );
                assert_eq!(
                    parked.size(),
                    1,
                    "only the journaled call waits for recovery"
                );
                assert!(futures::poll!(journaled.as_mut()).is_pending());
                parked.close();
                assert!(within(&mut journaled).await.is_err());
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_parked_call_superseded_under_its_id_cannot_remove_the_call_that_replaced_it() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let (method, request) = methods(lane).journaled;
                let parked = Rc::new(ParkedRpcCalls::default());
                // The lost call, the reconciliation and the call that replaces the lost id.
                let ids = Rc::new(RefCell::new(VecDeque::from(["lost", "reconcile", "lost"])));
                let ids_for_new = ids.clone();
                let new_id =
                    Rc::new(move || ids_for_new.borrow_mut().pop_front().unwrap().to_owned());
                let (original, _first) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(parked.clone()),
                        new_id: Some(new_id.clone()),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                let lost = call(
                    &original.rpc,
                    method,
                    request.clone(),
                    RpcCallOptions {
                        dispatch_deadline: Some(Instant::now()),
                        ..unanswered()
                    },
                );
                tokio::pin!(lost);
                original.rpc.transport.close(None);
                assert_eq!(parked.size(), 1);

                let (replacement, _second) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(parked.clone()),
                        new_id: Some(new_id.clone()),
                        recovering: true,
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                // The test answers the executor itself.
                replacement.wire.held.set(true);
                let reconciling = replacement.rpc.reconcile_parked();
                tokio::pin!(reconciling);
                assert!(futures::poll!(reconciling.as_mut()).is_pending());
                replacement.rpc.activate();
                let fresh = call(
                    &replacement.rpc,
                    method,
                    request.clone(),
                    RpcCallOptions {
                        timeout: RpcTimeout::Milliseconds(60_000),
                        ..RpcCallOptions::default()
                    },
                );
                tokio::pin!(fresh);
                assert!(futures::poll!(fresh.as_mut()).is_pending());

                // The worker never received the lost call, and its deadline has passed.
                replacement.connection.receive(
                    json!({"type":"result","id":"reconcile","value":{"states":[
                        {"id":"lost","state":"not-received"}
                    ]}})
                    .to_string(),
                );
                within(reconciling).await.unwrap();
                // The fresh call still owns the id, so its reply reaches its caller.
                replacement.connection.receive(
                    json!({"type":"result","id":"lost","value":"fresh reply"}).to_string(),
                );
                assert_eq!(
                    within(&mut fresh).await.unwrap().unwrap().as_value(),
                    "fresh reply"
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn producer_acknowledgements_travel_on_a_live_primary_session_only() {
    LocalSet::new()
        .run_until(async {
            let acknowledgements = || {
                vec![
                    ProducerAcknowledgement {
                        binding_id: "binding-1".to_owned(),
                        seq: 7,
                    },
                    ProducerAcknowledgement {
                        binding_id: "binding-2".to_owned(),
                        seq: 0,
                    },
                ]
            };
            let (controller, worker) = joined(
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
                SessionTransportOptions::default(),
            );
            let (heard, mut heard_rx) = mpsc::unbounded_channel();
            worker.rpc.set_producer_ack_handler(Rc::new(move |acknowledgements| {
                heard.send(acknowledgements).unwrap();
                Ok(())
            }));
            controller.rpc.acknowledge_producers(acknowledgements());
            let heard = within(heard_rx.recv()).await.unwrap();
            assert_eq!(
                heard
                    .iter()
                    .map(|ack| (ack.binding_id.as_str(), ack.seq))
                    .collect::<Vec<_>>(),
                [("binding-1", 7), ("binding-2", 0)]
            );
            assert_frame(
                &controller.frames()[0],
                json!({
                    "type":"producer-ack",
                    "acknowledgements":[{"bindingId":"binding-1","seq":7},{"bindingId":"binding-2","seq":0}]
                }),
            );

            // Nothing is sent for an empty list or from a retired session, even on an open socket.
            controller.rpc.acknowledge_producers(Vec::new());
            controller.rpc.retire_unknown();
            controller.rpc.acknowledge_producers(acknowledgements());
            assert_eq!(controller.frames().len(), 1);
            assert!(heard_rx.try_recv().is_err());

            // The bulk lane refuses the primary notification.
            let (_, bulk_worker) = joined(
                RpcLane::Bulk,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
                SessionTransportOptions::default(),
            );
            bulk_worker.connection.receive(
                json!({"type":"producer-ack","acknowledgements":[]}).to_string(),
            );
            assert_eq!(
                bulk_worker.failure().await,
                "Primary notification on the bulk lane"
            );

            // A malformed acknowledgement retires the primary session.
            let (_, worker) = joined(
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
                SessionTransportOptions::default(),
            );
            worker.connection.receive(
                json!({"type":"producer-ack","acknowledgements":[{"bindingId":"binding-1","seq":-1}]})
                    .to_string(),
            );
            assert_eq!(
                worker.failure().await,
                "Invalid producer acknowledgement"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn request_and_outstanding_sequences_must_be_positive_safe_integers() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let method = methods(lane).session;
                let pair = || {
                    joined(
                        lane,
                        ExecutorRpcContinuity::default(),
                        ExecutorRpcContinuity::default(),
                        SessionTransportOptions::default(),
                    )
                };
                for seq in [
                    json!(0),
                    json!(-1),
                    json!(1.5),
                    json!("2"),
                    json!(9_007_199_254_740_992u64),
                ] {
                    let (_, handler) = pair();
                    let mut ran = answering(&handler, |_| Value::Null);
                    handler.connection.receive(
                        json!({
                            "type":"request","id":"bad","seq":seq,"integrationId":"",
                            "method":method,"request":null
                        })
                        .to_string(),
                    );
                    assert_eq!(
                        handler.failure().await,
                        "Invalid RPC request sequence",
                        "{seq}"
                    );
                    assert!(ran.try_recv().is_err(), "the request ran");
                }
                let (_, handler) = pair();
                handler.connection.receive(frame(
                    "reconcile",
                    1,
                    "calls.reconcile",
                    json!({"calls":[{"id":"call","session":"session","seq":0}]}),
                ));
                assert_frame(
                    &handler.frames()[0],
                    json!({
                        "type":"error","id":"reconcile",
                        "error":{
                            "code":"UNAVAILABLE","message":"Invalid call reconciliation request",
                            "retryable":false,"outcome":"rejected"
                        }
                    }),
                );
                assert!(handler.rpc.transport.connected());
            }

            // A producer sequence has the same rule; the notification is primary-only.
            for seq in [json!(0), json!(-1), json!(1.5)] {
                let (_, handler) = joined(
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                let offered = Rc::new(Cell::new(false));
                handler.rpc.set_producer_handler(Rc::new({
                    let offered = offered.clone();
                    move |_| {
                        offered.set(true);
                        Ok(())
                    }
                }));
                handler
                    .connection
                    .receive(json!({"type":"producer","seq":seq,"notification":null}).to_string());
                assert_eq!(
                    handler.failure().await,
                    "Invalid producer sequence",
                    "{seq}"
                );
                assert!(!offered.get());
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn error_replies_decode_their_outcome_domain_and_status_or_retire_the_session() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let method = methods(lane).session;
                let started = || {
                    let (caller, _) = joined(
                        lane,
                        ExecutorRpcContinuity::default(),
                        ExecutorRpcContinuity::default(),
                        SessionTransportOptions::default(),
                    );
                    let pending = call(&caller.rpc, method, Value::Null, unanswered());
                    (caller, Box::pin(pending))
                };
                let error = |caller: &Side, error: Value| {
                    let id = caller.latest_id();
                    caller.connection.receive(
                        json!({"type":"error","id":id,"error":error}).to_string(),
                    );
                };

                use AgentDeliveryOutcome::{NotDispatched, Rejected, Unknown};
                for (outcome, expected) in [
                    ("unknown", Unknown),
                    ("not-dispatched", NotDispatched),
                    ("rejected", Rejected),
                ] {
                    let (caller, mut pending) = started();
                    error(
                        &caller,
                        json!({"code":"PROVIDER_FAILURE","message":"Synthetic","retryable":false,"outcome":outcome}),
                    );
                    assert_outcome(within(&mut pending).await, expected, "Synthetic");
                    assert!(caller.rpc.transport.connected());
                }

                let (caller, mut pending) = started();
                error(
                    &caller,
                    json!({"domain":"executor","code":"VALIDATION_FAILED","message":"Synthetic","status":503,"retryable":true}),
                );
                let failure = within(&mut pending).await.unwrap_err();
                let failure = failure.downcast_ref::<DomainError>().unwrap();
                assert_eq!(
                    (failure.code, failure.status, failure.retryable),
                    (ErrorCode::VALIDATION_FAILED, 503, true)
                );

                let (caller, mut pending) = started();
                error(
                    &caller,
                    json!({"domain":"git","code":"GIT_REQUEST_TOO_LARGE","message":"Synthetic","retryable":false}),
                );
                let failure = within(&mut pending).await.unwrap_err();
                let failure = failure.downcast_ref::<GitServiceError>().unwrap();
                assert_eq!(failure.code.as_str(), "GIT_REQUEST_TOO_LARGE");
                assert_eq!(failure.message, "Synthetic");

                let (caller, mut pending) = started();
                error(
                    &caller,
                    json!({"domain":"terminal","code":"terminal-not-found","message":"Synthetic","status":404,"retryable":false}),
                );
                let failure = within(&mut pending).await.unwrap_err();
                let failure = failure.downcast_ref::<TerminalError>().unwrap();
                assert_eq!(
                    (failure.code.as_str(), failure.status),
                    ("terminal-not-found", 404)
                );

                // A domain error carries an integral HTTP status; anything else is invalid.
                for status in [json!(1.5), json!(399), json!(600), json!(700), json!("503")] {
                    let (caller, _pending) = started();
                    error(
                        &caller,
                        json!({"domain":"executor","code":"VALIDATION_FAILED","message":"Synthetic","status":status,"retryable":true}),
                    );
                    assert_eq!(
                        caller.failure().await,
                        "Invalid executor RPC error",
                        "{status}"
                    );
                }
                for (domain, reason) in [
                    ("other", "Invalid provider RPC error"),
                    ("executor", "Invalid executor RPC error"),
                    ("git", "Invalid Git RPC error"),
                    ("terminal", "Invalid terminal RPC error"),
                ] {
                    let (caller, _pending) = started();
                    error(
                        &caller,
                        json!({"domain":domain,"code":"NOT_A_CODE","message":"Synthetic","retryable":false}),
                    );
                    assert_eq!(caller.failure().await, reason, "{domain}");
                }
                // An unknown domain is refused even when its code is a valid provider code.
                let (caller, _pending) = started();
                error(
                    &caller,
                    json!({"domain":"other","code":"PROVIDER_FAILURE","message":"Synthetic","retryable":false}),
                );
                assert_eq!(caller.failure().await, "Invalid provider RPC error");
                let (caller, _pending) = started();
                error(
                    &caller,
                    json!({"code":"PROVIDER_FAILURE","message":"Synthetic","retryable":false,"outcome":"maybe"}),
                );
                assert_eq!(caller.failure().await, "Invalid RPC error");
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_session_reconciles_once_and_an_unknown_state_fails_its_parked_call() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let (method, request) = methods(lane).journaled;
                let parked = Rc::new(ParkedRpcCalls::default());
                let ids = Rc::new(RefCell::new(VecDeque::from(["call", "reconcile"])));
                let ids_for_new = ids.clone();
                let new_id =
                    Rc::new(move || ids_for_new.borrow_mut().pop_front().unwrap().to_owned());
                let (original, _) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(parked.clone()),
                        new_id: Some(new_id.clone()),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                let lost = call(&original.rpc, method, request, unanswered());
                tokio::pin!(lost);
                original.rpc.transport.close(None);
                assert_eq!(parked.size(), 1);

                let (replacement, _) = joined(
                    lane,
                    ExecutorRpcContinuity {
                        parked: Some(parked.clone()),
                        new_id: Some(new_id),
                        recovering: true,
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                // The test answers the executor itself.
                replacement.wire.held.set(true);
                let reconciling = replacement.rpc.reconcile_parked();
                tokio::pin!(reconciling);
                assert!(futures::poll!(reconciling.as_mut()).is_pending());
                replacement.connection.receive(
                    json!({"type":"result","id":"reconcile","value":{"states":[
                        {"id":"call","state":"unknown"}
                    ]}})
                    .to_string(),
                );
                within(reconciling).await.unwrap();
                assert_outcome(
                    within(&mut lost).await,
                    AgentDeliveryOutcome::Unknown,
                    "The executor no longer holds the reply to this request.",
                );
                assert_eq!(parked.size(), 0);

                // The caller reconciles its parked calls once per session.
                let again = within(replacement.rpc.reconcile_parked())
                    .await
                    .unwrap_err();
                assert_eq!(
                    as_agent_call_error(again.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
                assert_eq!(again.to_string(), "Session reconciliation already started");
                assert_eq!(replacement.frames().len(), 1);

                // The executor answers reconciliation once per session.
                let (_, executor) = joined(
                    lane,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity {
                        journal: Some(RpcReplyJournal::new(RpcReplyJournalOptions::default())),
                        ..ExecutorRpcContinuity::default()
                    },
                    SessionTransportOptions::default(),
                );
                executor.connection.receive(frame(
                    "reconcile",
                    1,
                    "calls.reconcile",
                    json!({"calls":[]}),
                ));
                assert_frame(
                    &executor.frames()[0],
                    json!({"type":"result","id":"reconcile","value":{"states":[]}}),
                );
                executor.connection.receive(frame(
                    "again",
                    2,
                    "calls.reconcile",
                    json!({"calls":[]}),
                ));
                assert_frame(
                    &executor.frames()[1],
                    json!({
                        "type":"error","id":"again",
                        "error":{
                            "code":"UNAVAILABLE","message":"Invalid call reconciliation request",
                            "retryable":false,"outcome":"rejected"
                        }
                    }),
                );
                assert!(executor.rpc.transport.connected());
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_recovering_lane_runs_only_the_journaled_resends_that_reconciliation_announced() {
    LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let worker = attached(
                RpcLane::Bulk,
                "recovering",
                ExecutorRpcContinuity {
                    journal: Some(journal.clone()),
                    recovering: true,
                    ..ExecutorRpcContinuity::default()
                },
                SessionTransportOptions::default(),
            );
            let mut ran = answering(&worker, |id| json!({ "id": id }));
            let send = |id: &str, seq: u64, method: &str, calls: Value| {
                worker.connection.receive(frame(id, seq, method, calls))
            };
            // Reconciliation proves that none of these requests reached the worker.
            send(
                "reconcile",
                1,
                "calls.reconcile",
                json!({"calls":[
                    {"id":"resend-journaled","session":"recovering","seq":2},
                    {"id":"resend-session","session":"recovering","seq":3}
                ]}),
            );
            assert_frame(
                &worker.frames()[0],
                json!({
                    "type":"result","id":"reconcile",
                    "value":{"states":[
                        {"id":"resend-journaled","state":"not-received"},
                        {"id":"resend-session","state":"not-received"}
                    ]}
                }),
            );

            // A journaled resend that reconciliation announced runs.
            send("resend-journaled", 2, "files.read", Value::Null);
            settled().await;
            assert_frame(
                &worker.frames()[1],
                json!({"type":"result","id":"resend-journaled","value":{"id":"resend-journaled"}}),
            );

            // The same id for a session call, and journaled calls that were never
            // announced, wait for the lane to open.
            for (index, (id, seq, method)) in [
                ("resend-session", 3, "history.open"),
                ("fresh-journaled", 4, "files.read"),
                ("fresh-session", 5, "history.open"),
            ]
            .into_iter()
            .enumerate()
            {
                send(id, seq, method, Value::Null);
                assert_frame(
                    &worker.frames()[index + 2],
                    json!({
                        "type":"error","id":id,
                        "error":{
                            "code":"UNAVAILABLE","message":"Executor bulk connection is recovering",
                            "retryable":false,"outcome":"not-dispatched"
                        }
                    }),
                );
            }
            let mut handled = Vec::new();
            while let Ok(id) = ran.try_recv() {
                handled.push(id);
            }
            assert_eq!(handled, ["resend-journaled"]);

            // Opening the lane admits ordinary calls again.
            worker.rpc.activate_incoming();
            send("opened", 6, "history.open", Value::Null);
            settled().await;
            assert_eq!(
                within(ran.recv()).await.as_deref(),
                Some("opened"),
                "an opened lane runs ordinary calls"
            );
            journal.dispose();
        })
        .await;
}

/// A journal-keeping session of `lane` whose first request records its receipt.
fn receipt(journal: &Rc<RpcReplyJournal>, lane: RpcLane, session: &str) -> Side {
    let side = attached(
        lane,
        session,
        ExecutorRpcContinuity {
            journal: Some(journal.clone()),
            ..ExecutorRpcContinuity::default()
        },
        SessionTransportOptions::default(),
    );
    answering(&side, |_| Value::Null);
    side.connection
        .receive(frame("first", 1, methods(lane).session, Value::Null));
    side
}

/// Reconciles `calls` from `side` and returns each call's status by id.
fn states(side: &Side, calls: &[(&str, &str, u64)]) -> Vec<(String, String)> {
    side.connection.receive(frame(
        "reconcile",
        2,
        "calls.reconcile",
        json!({ "calls": calls
            .iter()
            .map(|(id, session, seq)| json!({"id":id,"session":session,"seq":seq}))
            .collect::<Vec<_>>() }),
    ));
    let reply = side
        .frames()
        .into_iter()
        .rev()
        .find(|frame| frame["type"] == "result" && frame["id"] == "reconcile")
        .expect("reconciliation answered");
    reply["value"]["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|state| {
            (
                state["id"].as_str().unwrap().to_owned(),
                state["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn each_lane_prunes_only_its_own_oldest_receipts_once_it_keeps_too_many_sessions() {
    // The journal answers NotReceived from a receipt; without one the outcome is Unknown.
    const RECEIPT_SESSIONS: usize = 16;
    LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let primary: Vec<Side> = (1..=RECEIPT_SESSIONS)
                .map(|index| receipt(&journal, RpcLane::Primary, &format!("primary-{index}")))
                .collect();
            let observer = attached(
                RpcLane::Primary,
                "primary-observer",
                ExecutorRpcContinuity {
                    journal: Some(journal.clone()),
                    ..ExecutorRpcContinuity::default()
                },
                SessionTransportOptions::default(),
            );
            // The observer's reconciliation is the seventeenth primary session.
            assert_eq!(
                states(
                    &observer,
                    &[("oldest", "primary-1", 2), ("next", "primary-2", 2)]
                ),
                [
                    ("oldest".to_owned(), "unknown".to_owned()),
                    ("next".to_owned(), "not-received".to_owned())
                ]
            );

            // Sixteen bulk sessions leave the primary receipts alone.
            let bulk: Vec<Side> = (1..=RECEIPT_SESSIONS)
                .map(|index| receipt(&journal, RpcLane::Bulk, &format!("bulk-{index}")))
                .collect();
            assert_eq!(bulk.len(), RECEIPT_SESSIONS);
            assert_eq!(
                states(&primary[RECEIPT_SESSIONS - 1], &[("kept", "primary-2", 2)]),
                [("kept".to_owned(), "not-received".to_owned())]
            );
            let bulk_observer = attached(
                RpcLane::Bulk,
                "bulk-observer",
                ExecutorRpcContinuity {
                    journal: Some(journal.clone()),
                    ..ExecutorRpcContinuity::default()
                },
                SessionTransportOptions::default(),
            );
            assert_eq!(
                states(
                    &bulk_observer,
                    &[("oldest", "bulk-1", 2), ("next", "bulk-2", 2)]
                ),
                [
                    ("oldest".to_owned(), "unknown".to_owned()),
                    ("next".to_owned(), "not-received".to_owned())
                ]
            );
            journal.dispose();
        })
        .await;
}

/// A caller and a journal-keeping handler whose journaled calls take `ids` in order.
fn journaled_pair(
    lane: RpcLane,
    journal: &Rc<RpcReplyJournal>,
    ids: &[&str],
    handler_limits: SessionTransportOptions,
) -> (Side, Side) {
    let ids = Rc::new(RefCell::new(
        ids.iter()
            .map(|id| id.to_string())
            .collect::<VecDeque<String>>(),
    ));
    let next = ids.clone();
    joined(
        lane,
        ExecutorRpcContinuity {
            new_id: Some(Rc::new(move || next.borrow_mut().pop_front().unwrap())),
            ..ExecutorRpcContinuity::default()
        },
        ExecutorRpcContinuity {
            journal: Some(journal.clone()),
            ..ExecutorRpcContinuity::default()
        },
        handler_limits,
    )
}

fn journaled_call(side: &Side, lane: RpcLane) -> impl Future<Output = RpcResult> + use<> {
    let (method, request) = methods(lane).journaled;
    call(
        &side.rpc,
        method,
        request,
        RpcCallOptions {
            timeout: RpcTimeout::Milliseconds(60_000),
            ..RpcCallOptions::default()
        },
    )
}

const UNDELIVERABLE: &str =
    "The executor's reply could not be delivered, so the outcome is unknown.";

#[tokio::test(start_paused = true)]
async fn retention_pressure_never_evicts_the_other_lane_or_a_call_without_a_reply() {
    LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions {
                retained_bytes: Some(600),
                bulk_retained_bytes: Some(300),
            });
            let (caller, handler) = journaled_pair(
                RpcLane::Primary,
                &journal,
                &["primary"],
                SessionTransportOptions::default(),
            );
            let _ran = answering(&handler, |_| json!("primary"));
            let reply = within(journaled_call(&caller, RpcLane::Primary))
                .await
                .unwrap();
            assert_eq!(reply.unwrap().as_value(), "primary");
            assert_eq!(journal.running(), 0);
            assert!(journal.has("primary"));

            // The bulk lane retains nothing beyond 300 bytes: each 500-byte reply is
            // reduced to its placeholder until the lane is over its limit again.
            let (caller, handler) = journaled_pair(
                RpcLane::Bulk,
                &journal,
                &["running", "oversized", "oversized-again"],
                SessionTransportOptions::default(),
            );
            let (entered, mut entered_rx) = mpsc::unbounded_channel();
            let (release, released) = oneshot::channel();
            let released = Rc::new(RefCell::new(Some(released)));
            handler.rpc.handle(Rc::new(move |call, _, _, _| {
                let entered = entered.clone();
                let released = released.clone();
                Box::pin(async move {
                    if call.id != "running" {
                        return Ok(Some(Opaque::from_value(json!("x".repeat(500)))));
                    }
                    entered.send(()).unwrap();
                    let released = released.borrow_mut().take().unwrap();
                    released.await.unwrap();
                    Ok(Some(Opaque::from_value(json!("kept"))))
                })
            }));
            let running = journaled_call(&caller, RpcLane::Bulk);
            tokio::pin!(running);
            within(entered_rx.recv()).await.unwrap();
            assert_eq!(journal.running(), 1);
            assert_outcome(
                within(journaled_call(&caller, RpcLane::Bulk)).await,
                AgentDeliveryOutcome::Unknown,
                UNDELIVERABLE,
            );
            assert!(journal.has("oversized"), "its placeholder fits");

            // The second placeholder puts the lane over its limit again.
            assert_outcome(
                within(journaled_call(&caller, RpcLane::Bulk)).await,
                AgentDeliveryOutcome::Unknown,
                UNDELIVERABLE,
            );
            assert_eq!(journal.running(), 1, "the first bulk call is still running");
            assert!(
                !journal.has("oversized"),
                "the older placeholder is what the pressure removes"
            );
            assert!(journal.has("oversized-again"));
            assert!(
                journal.has("running"),
                "a call without a reply is never evicted"
            );
            assert!(
                journal.has("primary"),
                "the bulk lane's pressure cannot reach the primary lane"
            );
            release.send(()).unwrap();
            assert_eq!(
                within(&mut running).await.unwrap().unwrap().as_value(),
                "kept"
            );
            assert_eq!(journal.running(), 0);
            assert!(journal.has("running"));
            journal.dispose();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reply_over_the_retention_limit_stays_answerable_as_its_placeholder() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions {
                    retained_bytes: Some(300),
                    bulk_retained_bytes: Some(300),
                });
                let (caller, handler) = journaled_pair(
                    lane,
                    &journal,
                    &["large"],
                    SessionTransportOptions::default(),
                );
                let _ran = answering(&handler, |_| json!("x".repeat(500)));
                assert_outcome(
                    within(journaled_call(&caller, lane)).await,
                    AgentDeliveryOutcome::Unknown,
                    UNDELIVERABLE,
                );
                assert!(
                    journal.has("large"),
                    "the placeholder keeps the id answerable to a reconciliation"
                );
                journal.dispose();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retention_pressure_forgets_a_lost_sessions_reply_before_the_new_reply() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions {
                    retained_bytes: Some(500),
                    bulk_retained_bytes: Some(500),
                });
                let (first_caller, lost) = journaled_pair(
                    lane,
                    &journal,
                    &["lost"],
                    SessionTransportOptions::default(),
                );
                let _ran = answering(&lost, |_| json!("x".repeat(300)));
                within(journaled_call(&first_caller, lane)).await.unwrap();
                assert!(journal.has("lost"));
                // The executor's session goes away without acknowledging its reply.
                lost.rpc.retire_unknown();

                // A replacement session of the same lane completes a journaled call.
                let (second_caller, replacement) = journaled_pair(
                    lane,
                    &journal,
                    &["fresh"],
                    SessionTransportOptions::default(),
                );
                let _ran = answering(&replacement, |_| json!("y".repeat(230)));
                within(journaled_call(&second_caller, lane)).await.unwrap();
                assert!(
                    !journal.has("lost"),
                    "retention pressure forgets the reply of a lost session"
                );
                assert!(journal.has("fresh"));
                journal.dispose();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_acknowledgement_releases_only_a_retained_reply_of_the_acknowledging_session() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let (caller, handler) = journaled_pair(
                    lane,
                    &journal,
                    &["running"],
                    SessionTransportOptions::default(),
                );
                let (entered, mut entered_rx) = mpsc::unbounded_channel();
                let (release, released) = oneshot::channel();
                let released = Rc::new(RefCell::new(Some(released)));
                handler.rpc.handle(Rc::new(move |_, _, _, _| {
                    let entered = entered.clone();
                    let released = released.clone();
                    Box::pin(async move {
                        entered.send(()).unwrap();
                        let released = released.borrow_mut().take().unwrap();
                        released.await.unwrap();
                        Ok(Some(Opaque::from_value(json!("done"))))
                    })
                }));
                let running = journaled_call(&caller, lane);
                tokio::pin!(running);
                within(entered_rx.recv()).await.unwrap();
                let acknowledge = |side: &Side| {
                    side.connection
                        .receive(json!({"type":"reply-ack","ids":["running"]}).to_string())
                };

                // A call still running has nothing to release.
                acknowledge(&handler);
                assert!(journal.has("running"));
                release.send(()).unwrap();
                within(&mut running).await.unwrap();
                assert!(journal.has("running"));

                // A different session of the same lane cannot release it.
                let other = attached(
                    lane,
                    "other",
                    ExecutorRpcContinuity {
                        journal: Some(journal.clone()),
                        ..ExecutorRpcContinuity::default()
                    },
                    SessionTransportOptions::default(),
                );
                acknowledge(&other);
                assert!(journal.has("running"));

                // The session that ran the call can.
                acknowledge(&handler);
                assert!(!journal.has("running"));
                journal.dispose();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_terminal_failure_is_retryable_on_the_wire_from_status_500() {
    LocalSet::new()
        .run_until(async {
            // Retryable starts at 500 exactly.
            for (code, status, retryable) in [
                (TerminalErrorCode::TERMINAL_UNAVAILABLE, 500, true),
                (TerminalErrorCode::TERMINAL_UNAVAILABLE, 503, true),
                (TerminalErrorCode::TERMINAL_NOT_FOUND, 499, false),
                (TerminalErrorCode::TERMINAL_NOT_FOUND, 404, false),
            ] {
                let (caller, handler) = joined(
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                handler.rpc.handle(Rc::new(move |_, _, _, _| {
                    let error: SessionError =
                        Rc::new(TerminalError::with_status(code, "Synthetic", status));
                    Box::pin(async move { Err(error) })
                }));
                let failure = within(call(
                    &caller.rpc,
                    "executor.describe",
                    Value::Null,
                    RpcCallOptions::default(),
                ))
                .await
                .unwrap_err();
                assert_eq!(
                    failure.downcast_ref::<TerminalError>().unwrap().status,
                    status
                );
                let id = caller.latest_id();
                assert_frame(
                    &handler.frames()[0],
                    json!({
                        "type":"error","id":id,
                        "error":{
                            "domain":"terminal","code":code.as_str(),"message":"Synthetic",
                            "status":status,"retryable":retryable
                        }
                    }),
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bulk_connection_control_reaches_only_a_primary_handler_and_only_within_its_limit() {
    const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";
    const REFUSED: &str = "Unexpected bulk connection control";
    type Heard = Rc<RefCell<Vec<(Option<BulkControlType>, String)>>>;
    // A handler records what it is given; a primary session takes one, and keeps the peer.
    let hearing = |lane: RpcLane, heard: &Heard| {
        let (receiver, peer) = joined(
            lane,
            ExecutorRpcContinuity::default(),
            ExecutorRpcContinuity::default(),
            SessionTransportOptions::default(),
        );
        let record = Rc::clone(heard);
        receiver
            .rpc
            .set_bulk_control_handler(Rc::new(move |control| {
                record
                    .borrow_mut()
                    .push((control.control_type(), control.session_id.clone()));
                Ok(())
            }));
        (receiver, peer)
    };
    let control = json!({"type":"bulk-prepare","sessionId":EXECUTOR}).to_string();
    LocalSet::new()
        .run_until(async {
            let heard: Heard = Rc::default();
            let (receiver, _peer) = hearing(RpcLane::Primary, &heard);
            receiver.connection.receive(control.clone());
            settled().await;
            assert!(
                receiver.rpc.transport.connected(),
                "the handler took the control"
            );
            assert_eq!(
                *heard.borrow(),
                [(Some(BulkControlType::Prepare), EXECUTOR.to_owned())]
            );

            // Whitespace alone can take a valid control over the byte limit.
            let heard: Heard = Rc::default();
            let (receiver, _peer) = hearing(RpcLane::Primary, &heard);
            receiver
                .connection
                .receive(format!("{}{control}", " ".repeat(BULK_CONTROL_BYTES)));
            assert_eq!(receiver.failure().await, REFUSED);
            assert!(heard.borrow().is_empty());

            // A primary session without a handler refuses the control as well.
            let (receiver, _peer) = joined(
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
                SessionTransportOptions::default(),
            );
            receiver.connection.receive(control.clone());
            assert_eq!(receiver.failure().await, REFUSED);

            let heard: Heard = Rc::default();
            let (bulk, _peer) = hearing(RpcLane::Bulk, &heard);
            bulk.connection.receive(control);
            assert_eq!(bulk.failure().await, REFUSED);
            assert!(
                heard.borrow().is_empty(),
                "the bulk lane never handles a control"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_parked_call_the_executor_never_received_is_sent_again_unless_its_deadline_passed() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let (method, request) = methods(lane).journaled;
                for overdue in [false, true] {
                    let parked = Rc::new(ParkedRpcCalls::default());
                    let ids = Rc::new(RefCell::new(VecDeque::from(["lost", "reconcile"])));
                    let ids_for_new = ids.clone();
                    let new_id =
                        Rc::new(move || ids_for_new.borrow_mut().pop_front().unwrap().to_owned());
                    let (original, _) = joined(
                        lane,
                        ExecutorRpcContinuity {
                            parked: Some(parked.clone()),
                            new_id: Some(new_id.clone()),
                            ..ExecutorRpcContinuity::default()
                        },
                        ExecutorRpcContinuity::default(),
                        SessionTransportOptions::default(),
                    );
                    let deadline = Instant::now()
                        + if overdue {
                            Duration::ZERO
                        } else {
                            Duration::from_secs(60)
                        };
                    let lost = call(
                        &original.rpc,
                        method,
                        request.clone(),
                        RpcCallOptions {
                            dispatch_deadline: Some(deadline),
                            ..unanswered()
                        },
                    );
                    tokio::pin!(lost);
                    original.rpc.transport.close(None);

                    let (replacement, _executor) = joined(
                        lane,
                        ExecutorRpcContinuity {
                            parked: Some(parked.clone()),
                            new_id: Some(new_id),
                            recovering: true,
                            ..ExecutorRpcContinuity::default()
                        },
                        ExecutorRpcContinuity::default(),
                        SessionTransportOptions::default(),
                    );
                    // The test answers the executor itself, so it holds the lane's frames.
                    replacement.wire.held.set(true);
                    let reconciling = replacement.rpc.reconcile_parked();
                    tokio::pin!(reconciling);
                    assert!(futures::poll!(reconciling.as_mut()).is_pending());
                    replacement.connection.receive(
                        json!({"type":"result","id":"reconcile","value":{"states":[
                            {"id":"lost","state":"not-received"}
                        ]}})
                        .to_string(),
                    );
                    within(reconciling).await.unwrap();
                    let resent = replacement
                        .frames()
                        .into_iter()
                        .find(|frame| frame["id"] == "lost");

                    if overdue {
                        assert!(resent.is_none(), "an overdue call is not sent again");
                        assert_outcome(
                            within(&mut lost).await,
                            AgentDeliveryOutcome::NotDispatched,
                            "The executor did not reconnect in time.",
                        );
                    } else {
                        let Some(resent) = resent else {
                            panic!("the call was not sent again");
                        };
                        let mut expected = json!({
                            "type":"request","id":"lost",
                            "integrationId":"","method":method,"request":request
                        });
                        expected["seq"] = resent["seq"].clone();
                        assert_eq!(
                            resent, expected,
                            "the call leaves again unchanged, under its own id"
                        );
                        assert!(resent["seq"].as_f64().is_some_and(|seq| seq >= 1.0));
                        replacement.connection.receive(
                            json!({"type":"result","id":"lost","value":"sent again"}).to_string(),
                        );
                        assert_eq!(
                            within(&mut lost).await.unwrap().unwrap().as_value(),
                            "sent again"
                        );
                    }
                    assert_eq!(parked.size(), 0);
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retention_pressure_reduces_an_undelivered_reply_before_a_delivered_placeholder() {
    // The placeholder frame is about 190 bytes: two fit in 440 beside neither a 300-byte
    // reply frame nor a 640-byte one.
    LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions {
                retained_bytes: Some(440),
                bulk_retained_bytes: Some(440),
            });
            let (caller, handler) = journaled_pair(
                RpcLane::Bulk,
                &journal,
                &["delivered", "fresh"],
                SessionTransportOptions::default(),
            );
            let _ran = answering(&handler, |id| {
                if id == "delivered" {
                    json!("x".repeat(600))
                } else {
                    json!("y".repeat(260))
                }
            });
            assert_outcome(
                within(journaled_call(&caller, RpcLane::Bulk)).await,
                AgentDeliveryOutcome::Unknown,
                UNDELIVERABLE,
            );
            assert_eq!(
                journal.size(),
                1,
                "the delivered placeholder stays answerable"
            );

            // The new reply fits on its own but not beside the retained placeholder.
            assert_outcome(
                within(journaled_call(&caller, RpcLane::Bulk)).await,
                AgentDeliveryOutcome::Unknown,
                UNDELIVERABLE,
            );
            assert!(
                journal.has("delivered"),
                "pressure reduces the reply that is still undelivered first"
            );
            assert_eq!(journal.size(), 2);
            journal.dispose();
            assert_eq!(journal.size(), 0);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn disposing_the_journal_forgets_every_reply_and_receipt() {
    LocalSet::new()
        .run_until(async {
            for lane in RPC_LANES {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let (caller, handler) = journaled_pair(
                    lane,
                    &journal,
                    &["kept"],
                    SessionTransportOptions::default(),
                );
                let _ran = answering(&handler, |_| json!("kept"));
                within(journaled_call(&caller, lane)).await.unwrap();
                assert_eq!(journal.size(), 1);
                let observer = attached(
                    lane,
                    "observer",
                    ExecutorRpcContinuity {
                        journal: Some(Rc::clone(&journal)),
                        ..ExecutorRpcContinuity::default()
                    },
                    SessionTransportOptions::default(),
                );
                let executor = format!("{lane:?}-handler");
                assert_eq!(
                    states(&observer, &[("after", executor.as_str(), 2)]),
                    [("after".to_owned(), "not-received".to_owned())],
                    "the executor's receipt proves a later sequence never arrived"
                );

                journal.dispose();
                assert_eq!(journal.size(), 0);
                assert!(!journal.has("kept"));
                // The receipt went with the entries, so a later session finds no proof either.
                let later = attached(
                    lane,
                    "later",
                    ExecutorRpcContinuity {
                        journal: Some(Rc::clone(&journal)),
                        ..ExecutorRpcContinuity::default()
                    },
                    SessionTransportOptions::default(),
                );
                assert_eq!(
                    states(&later, &[("after", executor.as_str(), 2)]),
                    [("after".to_owned(), "unknown".to_owned())]
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reply_already_waiting_does_not_win_over_an_earlier_cancellation() {
    const CANCELLED: &str = "The request was cancelled after it was sent to the executor.";
    LocalSet::new()
        .run_until(async {
            for retained in [false, true] {
                let (caller, _handler) = joined(
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                    SessionTransportOptions::default(),
                );
                let signal = CancellationToken::new();
                let (late_sent, mut late_received) = mpsc::unbounded_channel();
                let on_late_result = retained.then(|| {
                    Rc::new(
                        move |value: Option<Opaque>| -> futures::future::LocalBoxFuture<
                            'static,
                            Result<(), SessionError>,
                        > {
                            late_sent.send(value).unwrap();
                            Box::pin(async { Ok(()) })
                        },
                    ) as garcon_link::rpc::LateResultHandler
                });
                let pending = call(
                    &caller.rpc,
                    "executor.describe",
                    Value::Null,
                    RpcCallOptions {
                        timeout: RpcTimeout::None,
                        signal: Some(signal.clone()),
                        on_late_result,
                        ..RpcCallOptions::default()
                    },
                );
                tokio::pin!(pending);
                let id = caller.latest_id();

                // The reply was read from the socket before the caller cancels, and it is handled
                // before the call's cancellation watcher gets a turn, as a reader that was
                // woken first would handle it.
                signal.cancel();
                caller
                    .connection
                    .receive(json!({"type":"result","id":id,"value":"late"}).to_string());
                settled().await;

                assert_outcome(
                    within(&mut pending).await,
                    AgentDeliveryOutcome::Unknown,
                    CANCELLED,
                );
                assert_frame(&caller.frames()[1], json!({"type":"cancel","id":id}));
                if retained {
                    let late = within(late_received.recv()).await.unwrap().unwrap();
                    assert_eq!(
                        late.as_value(),
                        "late",
                        "the reply is a retained late result"
                    );
                } else {
                    assert!(late_received.try_recv().is_err());
                }
            }
        })
        .await;
}
