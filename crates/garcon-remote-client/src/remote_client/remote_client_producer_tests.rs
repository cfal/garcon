use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use futures::poll;
use garcon_base::{log::create_logger, subscription::Subscription};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::ExecutorAvailability,
    producer::{
        AgentProducerBindRequest, AgentProducerNotification, AgentProducers, AgentRunFailureDetail,
        RemoteProducerConsumer, RemoteProducerDisposition, RemoteProducerFrame,
        RemoteProducerOfferRefusal, RemoteProducerReceipt, RemoteProducerSettlement,
    },
    resources::{AgentProducerBinding, AgentProducerBindingKind},
};
use garcon_js::json::{Opaque, parse};
use garcon_link::{rpc::RawProducerFrame, rpc_lane::RpcLane};
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};

use super::{
    remote_client_wire_cases::{backing, pair},
    remote_producers::{RemoteProducers, fixture::FixtureConsumer},
    sessions::{RemoteSessionBacking, RemoteSessions},
};
use garcon_link::rpc_protocol::RpcMethod;

fn scope(producers: &RemoteProducers, id: &str) -> AgentProducerBinding {
    AgentProducerBinding {
        scope: producers.scope().unwrap(),
        kind: AgentProducerBindingKind::Producer,
        id: id.into(),
    }
}

fn feed(
    producers: &RemoteProducers,
    binding: &AgentProducerBinding,
    event: &Value,
    seq: u64,
    backing: &Rc<RemoteSessionBacking>,
) {
    let body = event.to_string();
    producers
        .receive(
            RawProducerFrame {
                seq,
                binding: Opaque::from_value(serde_json::to_value(binding).unwrap()),
                notification: None,
                event: Some(&body),
                wire_bytes: body.len(),
            },
            backing,
        )
        .unwrap();
}

#[derive(Default)]
struct PendingLaunchObserver {
    events: RefCell<Vec<Value>>,
    pending: RefCell<Option<(RemoteProducerFrame<'static>, RemoteProducerReceipt)>>,
}

impl PendingLaunchObserver {
    fn complete(&self, frame: RemoteProducerFrame<'_>, receipt: RemoteProducerReceipt) {
        self.events
            .borrow_mut()
            .push(parse(frame.raw_event.as_deref().unwrap()).unwrap());
        receipt.settle(RemoteProducerSettlement {
            disposition: RemoteProducerDisposition::NoOp,
            preceding_gap_registered: false,
            finished_launch: None,
            failure: None,
        });
    }
}

impl RemoteProducerConsumer for PendingLaunchObserver {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        assert!(frame.missing_before.is_none());
        if frame.seq == 2 {
            assert!(
                self.pending
                    .borrow_mut()
                    .replace((frame.into_owned(), receipt))
                    .is_none()
            );
        } else {
            self.complete(frame, receipt);
        }
        Ok(())
    }

    fn binding_failed(&self, _: AgentProducerBinding, error: AgentRunFailureDetail) {
        panic!("healthy launch replay failed: {error:?}");
    }

    fn notify(&self, notification: AgentProducerNotification) {
        self.events
            .borrow_mut()
            .push(serde_json::to_value(notification.event).unwrap());
    }
}

#[tokio::test]
async fn rebinding_the_same_id_revokes_the_displaced_receipt_without_retiring_the_worker() {
    LocalSet::new()
        .run_until(async {
            let sessions = Rc::new(RemoteSessions::default());
            let (rpc, worker) = pair(RpcLane::Primary, "primary");
            let active = backing(rpc.clone(), "worker");
            sessions.set_backing(RpcLane::Primary, Some(active.clone()));
            sessions.set_availability(ExecutorAvailability::Ready);
            worker.handle(Rc::new(|_, _, _, _| Box::pin(async { Ok(None) })));
            let producers = RemoteProducers::new(
                "fixture".into(),
                sessions,
                Rc::new(create_logger("fixture")),
            );
            let observer = Rc::new(PendingLaunchObserver::default());
            let _installed =
                Subscription::new(producers.install_remote_consumer(observer.clone()).unwrap());
            let observed = Rc::new(Cell::new(0));
            let _tap = Subscription::new(producers.subscribe(Rc::new({
                let observed = observed.clone();
                move |_| {
                    observed.set(observed.get() + 1);
                    Ok(())
                }
            })));
            let request = AgentProducerBindRequest {
                binding: scope(&producers, "binding"),
                chat_id: "synthetic".into(),
            };
            let row = json!({"type":"rows","rows":[]});
            producers.bind(request.clone(), None).await.unwrap();
            feed(&producers, &request.binding, &row, 1, &active);
            feed(&producers, &request.binding, &row, 2, &active);
            let (_, displaced) = observer.pending.take().unwrap();
            assert!(displaced.can_settle());
            assert_eq!(observed.get(), 1, "admission alone is not a publication");

            producers.bind(request.clone(), None).await.unwrap();
            assert!(!displaced.can_settle());
            displaced.settle(RemoteProducerSettlement {
                disposition: RemoteProducerDisposition::NoOp,
                preceding_gap_registered: false,
                finished_launch: None,
                failure: None,
            });
            assert_eq!(observed.get(), 1, "the displaced receipt cannot publish");
            feed(&producers, &request.binding, &row, 1, &active);
            feed(&producers, &request.binding, &row, 2, &active);
            let (frame, current) = observer.pending.take().unwrap();
            observer.complete(frame, current);
            assert_eq!(observer.events.borrow().len(), 3);
            assert_eq!(observed.get(), 3);
            assert!(rpc.transport.connected());
            producers.retire();
            rpc.transport.close(None);
            worker.transport.close(None);
        })
        .await;
}

#[tokio::test]
async fn the_same_producer_api_reads_the_new_instance_scope_and_fails_while_offline() {
    LocalSet::new()
        .run_until(async {
            let sessions = Rc::new(RemoteSessions::default());
            let producers = RemoteProducers::new(
                "fixture".into(),
                sessions.clone(),
                Rc::new(create_logger("fixture")),
            );
            assert_eq!(
                producers.scope().unwrap_err().to_string(),
                "Executor is offline"
            );
            let (old, _) = pair(RpcLane::Primary, "old");
            sessions.set_backing(RpcLane::Primary, Some(backing(old, "first-worker")));
            sessions.set_availability(ExecutorAvailability::Ready);
            assert_eq!(producers.scope().unwrap().instance_id, "first-worker");
            sessions.set_backing(RpcLane::Primary, None);
            sessions.set_availability(ExecutorAvailability::Reconnecting);
            assert_eq!(producers.scope().unwrap().instance_id, "first-worker");
            sessions.set_availability(ExecutorAvailability::Offline);
            assert_eq!(
                producers.scope().unwrap_err().to_string(),
                "Executor is offline"
            );
            let (new, _) = pair(RpcLane::Primary, "new");
            sessions.set_backing(RpcLane::Primary, Some(backing(new, "next-worker")));
            sessions.set_availability(ExecutorAvailability::Ready);
            assert_eq!(producers.scope().unwrap().instance_id, "next-worker");
        })
        .await;
}

#[tokio::test]
async fn unreadable_rows_report_one_gap_and_a_bad_control_event_fails_only_its_binding() {
    LocalSet::new().run_until(async {
        let sessions = Rc::new(RemoteSessions::default());
        let (rpc, worker) = pair(RpcLane::Primary, "primary");
        let active = backing(rpc.clone(), "worker");
        sessions.set_backing(RpcLane::Primary, Some(active.clone()));
        sessions.set_availability(ExecutorAvailability::Ready);
        worker.handle(Rc::new(|_, _, _, _| Box::pin(async { Ok(None) })));
        let producers = RemoteProducers::new("fixture".into(), sessions, Rc::new(create_logger("fixture")));
        let _installed = Subscription::new(producers.install_remote_consumer(
            Rc::new(FixtureConsumer(Rc::new(create_logger("fixture")))),
        ).unwrap());
        let first = scope(&producers, "first");
        let other = scope(&producers, "other");
        for binding in [&first, &other] {
            producers.bind(AgentProducerBindRequest { binding: binding.clone(), chat_id: "synthetic".into() }, None).await.unwrap();
        }
        let off_throwing = Subscription::new(producers.subscribe(Rc::new(|_| Err("synthetic listener failure".into()))));
        let received = Rc::new(RefCell::new(Vec::new()));
        let off = Subscription::new(producers.subscribe(Rc::new({
            let received = received.clone();
            move |notification| {
                received.borrow_mut().push((notification.binding.id, parse(&serde_json::to_string(&notification.event)?)?));
                Ok(())
            }
        })));
        for (seq, kind) in [(1, "unknown-message"), (2, "constructor")] {
            feed(&producers, &first, &json!({"type":"rows","rows":[{"message":{"type":kind}}]}), seq, &active);
        }
        assert_eq!(received.borrow().len(), 1);
        assert_eq!(received.borrow()[0].1["type"], "publication-gap");
        feed(&producers, &first, &json!({"type":"publication-failed","error":{"code":"PROVIDER_FAILURE","message":null}}), 3, &active);
        assert_eq!(received.borrow()[1].1["error"]["code"], "OUTCOME_UNKNOWN");
        let row = json!({"type":"rows","rows":[{"message":{"type":"assistant-message","content":"synthetic"}}]});
        feed(&producers, &first, &row, 4, &active);
        feed(&producers, &other, &row, 1, &active);
        assert_eq!(received.borrow().len(), 3);
        assert_eq!(received.borrow()[2].0, "other");
        assert_eq!(received.borrow()[2].1["type"], "rows");
        assert!(rpc.transport.connected());
        drop(off_throwing);
        drop(off);
        producers.retire();
        rpc.transport.close(None);
        worker.transport.close(None);
    }).await;
}

#[tokio::test]
async fn a_resumed_launch_is_resent_once_only_after_the_reported_replay_position() {
    LocalSet::new().run_until(async {
        for worker_received in [false, true] {
            let sessions = Rc::new(RemoteSessions::default());
            let (old, old_worker) = pair(RpcLane::Primary, "old");
            let first = backing(old.clone(), "worker");
            sessions.set_backing(RpcLane::Primary, Some(first.clone()));
            sessions.set_availability(ExecutorAvailability::Ready);
            let producers = RemoteProducers::new("fixture".into(), sessions.clone(), Rc::new(create_logger("fixture")));
            let observer = Rc::new(PendingLaunchObserver::default());
            let _installed = Subscription::new(producers.install_remote_consumer(observer.clone()).unwrap());
            let events = &observer.events;
            let binding = scope(&producers, "binding");
            let (saw_launch, launched) = oneshot::channel();
            let launch_admitted = RefCell::new(Some(saw_launch));
            old_worker.handle(Rc::new(move |call, signal, _, _| {
                let launch = (call.method == RpcMethod::ExecutionStart).then(|| launch_admitted.take().unwrap());
                Box::pin(async move {
                    if let Some(launch) = launch {
                        launch.send(()).unwrap();
                        signal.cancelled().await;
                    }
                    Ok(None)
                })
            }));
            producers.bind(AgentProducerBindRequest { binding: binding.clone(), chat_id: "1783725900000000".into() }, None).await.unwrap();
            let input = Opaque::from_value(json!({"runId":"run","producerBinding": binding}));
            let mut launch =
                Box::pin(producers.launch(RpcMethod::ExecutionStart, &binding, "run", input, None));
            assert!(poll!(&mut launch).is_pending());
            tokio::time::timeout(Duration::from_secs(2), launched).await.unwrap().unwrap();
            old.transport.close(None);
            old_worker.transport.close(None);
            sessions.set_backing(RpcLane::Primary, None);
            sessions.set_availability(ExecutorAvailability::Reconnecting);
            let error = launch.await.unwrap_err();
            assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::Unknown);

            let (new, new_worker) = pair(RpcLane::Primary, "new");
            let replacement = backing(new.clone(), "worker");
            let dispatches = Rc::new(Cell::new(0));
            let (settle, settled) = oneshot::channel();
            let settle = RefCell::new(Some(settle));
            new_worker.handle(Rc::new({
                let binding = binding.clone();
                let dispatches = dispatches.clone();
                move |call, _, _, _| {
                    let result = match call.method.as_str() {
                        "producers.resume" => {
                            assert_eq!(call.request["bindings"][0]["acknowledgedSeq"].as_f64(), Some(0.0));
                            let seen = if worker_received { vec!["run"] } else { vec![] };
                            json!({"resumed":[{"bindingId":binding.id,"replayThroughSeq":2,"launch":null,"receivedRunIds":seen}]})
                        }
                        "execution.start" => {
                            dispatches.set(dispatches.get() + 1);
                            settle.take().unwrap().send(()).unwrap();
                            let mut handle = serde_json::to_value(&binding.scope).unwrap();
                            handle["kind"] = json!("execution");
                            handle["id"] = json!("execution");
                            handle
                        }
                        method => panic!("unexpected producer request: {method}"),
                    };
                    Box::pin(async move { Ok(Some(Opaque::from_value(result))) })
                }
            }));
            producers.resume(&replacement).await.unwrap();
            assert_eq!(dispatches.get(), 0);
            let first_row = json!({"type":"rows","rows":[{"message":{"type":"assistant-message","content":"first"}}]});
            feed(&producers, &binding, &first_row, 1, &replacement);
            feed(&producers, &binding, &first_row, 1, &replacement);
            assert_eq!(dispatches.get(), 0);
            let second_row = json!({"type":"rows","rows":[{"message":{"type":"assistant-message","content":"second"}}]});
            feed(&producers, &binding, &second_row, 2, &first);
            assert_eq!(events.borrow().len(), 1);
            feed(&producers, &binding, &second_row, 2, &replacement);
            assert_eq!(dispatches.get(), 0, "replay receipt is still pending");
            assert_eq!(events.borrow().len(), 1, "no launch outcome before settlement");
            let (frame, receipt) = observer.pending.take().unwrap();
            observer.complete(frame, receipt);
            if !worker_received {
                tokio::time::timeout(Duration::from_secs(2), async {
                    settled.await.unwrap();
                    while events.borrow().len() < 3 { tokio::task::yield_now().await; }
                }).await.unwrap();
            }
            assert_eq!(events.borrow().len(), 3);
            assert_eq!(events.borrow()[2]["type"], "launch-settled");
            assert_eq!(dispatches.get(), usize::from(!worker_received));
            if worker_received {
                assert_eq!(events.borrow()[2]["error"]["code"], "EXECUTOR_UNAVAILABLE");
            } else {
                assert_eq!(events.borrow()[2]["handle"]["id"], "execution");
            }
            producers.retire();
            new.transport.close(None);
            new_worker.transport.close(None);
        }
    }).await;
}
