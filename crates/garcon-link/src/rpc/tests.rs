use std::cell::{Cell, RefCell};
use std::time::Duration;

use futures::channel::oneshot;
use garcon_base::domain_error::DomainError;
use garcon_contract::terminal_error::TerminalError;
use garcon_interface::errors::{AgentCallError, AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::json::{contains_unpaired_surrogate_escape, parse};
use serde_json::json;

use crate::failure_reason::MALFORMED_DATA;
use crate::message_session::{MessageSessionAttachment, SessionSocket};
use crate::rpc_journal::RpcReplyJournalOptions;
use crate::session_transport::SessionTransportOptions;

use super::codec::{decode_failure, encode_failure};
use super::outgoing::REPLY_ACK_DELAY_MS;
use super::*;

#[derive(Default)]
struct Peer {
    outgoing: RefCell<Option<Rc<MessageSessionAttachment>>>,
}

impl SessionSocket for Peer {
    fn send(&self, payload: String) -> Result<(), SessionError> {
        let outgoing = self.outgoing.borrow().clone();
        if let Some(outgoing) = outgoing {
            spawn_local(async move { outgoing.receive(payload) });
        }
        Ok(())
    }

    fn close(&self) {
        self.outgoing.borrow_mut().take();
    }
}

fn pair(
    session: &str,
    lane: RpcLane,
    controller: ExecutorRpcContinuity,
    worker: ExecutorRpcContinuity,
) -> (Rc<ExecutorRpc>, Rc<ExecutorRpc>) {
    pair_with_loggers(session, lane, controller, worker, None, None)
}

fn pair_with_loggers(
    session: &str,
    lane: RpcLane,
    controller: ExecutorRpcContinuity,
    worker: ExecutorRpcContinuity,
    controller_log: Option<Rc<dyn Logger>>,
    worker_log: Option<Rc<dyn Logger>>,
) -> (Rc<ExecutorRpc>, Rc<ExecutorRpc>) {
    let transport = || {
        SessionTransport::new(
            session.to_owned(),
            "peer".to_owned(),
            Rc::new(|_| {}),
            SessionTransportOptions {
                lane,
                ..SessionTransportOptions::default()
            },
        )
        .unwrap()
    };
    let controller = ExecutorRpc::with_logger(transport(), controller, controller_log);
    let worker = ExecutorRpc::with_logger(transport(), worker, worker_log);
    let to_worker = Rc::new(Peer::default());
    let to_controller = Rc::new(Peer::default());
    let controller_endpoint = controller.transport.attach(to_worker.clone()).unwrap();
    let worker_endpoint = worker.transport.attach(to_controller.clone()).unwrap();
    *to_worker.outgoing.borrow_mut() = Some(Rc::new(worker_endpoint));
    *to_controller.outgoing.borrow_mut() = Some(Rc::new(controller_endpoint));
    (controller, worker)
}

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
    fn error(&self, _: &str) {}
}

#[tokio::test]
async fn rpc_is_active_only_while_activated_connected_and_not_retired() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (controller, worker) = pair(
                "rpc-activation",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    recovering: true,
                    ..Default::default()
                },
                ExecutorRpcContinuity::default(),
            );
            assert!(controller.transport.connected());
            assert!(
                !controller.active(),
                "recovery does not admit outgoing calls"
            );
            controller.activate();
            assert!(controller.active());
            assert!(worker.active());

            controller.retire_unknown();
            assert!(controller.transport.connected());
            assert!(!controller.active(), "retirement fences a live socket");
            worker.transport.close(None);
            assert!(!worker.active(), "closing the socket ends admission");
            controller.transport.close(None);
        })
        .await;
}

#[tokio::test]
async fn provider_parse_failures_are_sanitized_and_logged_only_at_the_throwing_rpc() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for method in ["singleQuery.run", "execution.start"] {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let controller_log = Rc::new(Warnings::default());
                let worker_log = Rc::new(Warnings::default());
                let (controller, worker) = pair_with_loggers(
                    "synthetic",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::default()),
                        new_id: Some(Rc::new(|| "synthetic-call".into())),
                        ..Default::default()
                    },
                    ExecutorRpcContinuity {
                        journal: Some(journal.clone()),
                        ..Default::default()
                    },
                    Some(controller_log.clone()),
                    Some(worker_log.clone()),
                );
                worker.handle(Rc::new(|_, _, _, _| {
                    Box::pin(async {
                        let error = parse(r#"{"value": SYNTHETIC_SENTINEL}"#).unwrap_err();
                        Err(Rc::new(error) as SessionError)
                    })
                }));
                let call = controller.call(
                    "synthetic-agent",
                    method,
                    Opaque::from_value(Value::Null),
                    RpcCallOptions {
                        timeout: RpcTimeout::Milliseconds(2000),
                        ..RpcCallOptions::default()
                    },
                );
                let error = tokio::time::timeout(Duration::from_secs(2), call)
                    .await
                    .expect("the call settles")
                    .unwrap_err();
                let failure = error.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(failure.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
                assert_eq!(failure.message, "Malformed data");
                assert!(controller_log.0.borrow().is_empty());
                let log = worker_log.0.borrow();
                let [message] = log.as_slice() else {
                    panic!("expected one redacted RPC warning: {log:?}");
                };
                let detail = parse(
                    message
                        .strip_prefix("Executor call failed on malformed data: ")
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(
                    detail,
                    json!({
                        "callId": "synthetic-call", "integrationId": "synthetic-agent",
                        "method": method, "reason": "Malformed data"
                    })
                );
                assert!(!message.contains("SYNTHETIC_SENTINEL"));
                assert!(controller.transport.connected());
                controller.transport.close(None);
                worker.transport.close(None);
                journal.dispose();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn producer_raw_ingress_preserves_revision_73_json_acceptance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (controller, worker) = pair(
                "raw-producer",
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            let delivered = Rc::new(RefCell::new(Vec::<(u64, String)>::new()));
            controller.set_producer_handler(Rc::new({
                let delivered = delivered.clone();
                move |frame| {
                    delivered.borrow_mut().push((frame.seq, frame.event.unwrap().to_owned()));
                    Ok(())
                }
            }));
            let event = r#"{"type":"rows","rows":["\ud800"]}"#;
            let canonical = format!(r#"{{"type":"producer","seq":1,"notification":{{"event":{event}}}}}"#);
            let alternate = format!(
                r#"  {{ "notification": {{"event":false,"event":{event}}}, "type":"ignored","typ\u0065":"produc\u0065r","seq":2.0 }}"#,
            );
            let depth = garcon_js::json::MAX_TRANSCRIPT_ENVELOPE_DEPTH - 2;
            let deep = |depth: usize| format!(
                r#"{{"type":"producer","seq":3,"notification":{{"event":{}0{}}}}}"#,
                "[".repeat(depth),
                "]".repeat(depth),
            );
            for (payload, expected) in [
                (canonical, true),
                (alternate, true),
                (deep(depth), true),
                (deep(depth + 1), false),
                (
                    r#"{"type":"producer","seq":4,"notification":{"event":{"value":1e400}}}"#.into(),
                    false,
                ),
            ] {
                assert_eq!(
                    garcon_js::json::from_str_in_transcript_envelope::<Opaque>(&payload).is_ok(),
                    expected,
                    "old parser acceptance",
                );
                assert_eq!(controller.receive(&payload).is_ok(), expected, "raw ingress acceptance");
            }
            let delivered = delivered.borrow();
            assert_eq!(delivered.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [1, 2, 3]);
            assert_eq!(delivered[0].1, event);
            assert_eq!(delivered[1].1, event);
            let normalized: Opaque = garcon_js::json::from_str_in_transcript_envelope(&delivered[0].1).unwrap();
            assert_eq!(normalized["rows"][0], "\u{fffd}");
            controller.transport.close(None);
            worker.transport.close(None);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn live_primary_delivers_terminal_and_producer_frames_but_retired_rpc_cannot_publish() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (controller, worker) = pair(
                "primary-notifications",
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            let (notify, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let terminal = |attachment| {
                parse_terminal_notification(&json!({
                    "attachmentId": attachment,
                    "message": {
                        "type":"terminal-error","code":"terminal-not-found","message":"Fixture",
                    }
                }))
                .unwrap()
            };
            worker.set_terminal_handler(Rc::new({
                let notify = notify.clone();
                move |frame| {
                    notify.send(frame.attachment_id).unwrap();
                    Ok(())
                }
            }));
            worker.set_terminal_detach_handler(Rc::new({
                let notify = notify.clone();
                move |request| {
                    let notify = notify.clone();
                    Box::pin(async move {
                        assert_eq!(request.as_value(), "fixture-detach");
                        notify.send("detach".to_owned()).unwrap();
                        Ok(())
                    })
                }
            }));
            worker.set_producer_handler(Rc::new(move |frame| {
                assert_eq!(frame.seq, 3);
                assert_eq!(frame.notification, Some(r#""fixture-producer""#));
                notify.send("producer".to_owned()).unwrap();
                Ok(())
            }));
            let detach = Opaque::from_value(json!("fixture-detach"));
            let producer = r#"{"type":"producer","seq":3,"notification":"fixture-producer"}"#;

            assert!(controller.publish_terminal(&terminal("terminal")));
            assert_eq!(next_notification(&mut heard).await, "terminal");
            controller.publish_terminal_control(&terminal("control"));
            assert_eq!(next_notification(&mut heard).await, "control");
            controller.detach_terminal(detach.clone()).unwrap();
            assert_eq!(next_notification(&mut heard).await, "detach");
            assert!(controller.offer_producer(producer.to_owned()));
            assert_eq!(next_notification(&mut heard).await, "producer");

            controller.retire_unknown();
            assert!(!controller.publish_terminal(&terminal("terminal")));
            controller.publish_terminal_control(&terminal("control"));
            controller.detach_terminal(detach).unwrap();
            assert!(!controller.offer_producer(producer.to_owned()));
            tokio::task::yield_now().await;
            assert!(heard.try_recv().is_err());
            controller.transport.close(None);
            worker.transport.close(None);
        })
        .await;
}

async fn next_notification(heard: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(Duration::from_secs(1), heard.recv())
        .await
        .expect("a live primary should deliver the notification")
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_live_rpc_acknowledges_and_releases_a_delivered_journal_reply() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let (controller, worker) = pair(
                "reply-ack",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    parked: Some(Rc::default()),
                    new_id: Some(Rc::new(|| "call".into())),
                    ..Default::default()
                },
                ExecutorRpcContinuity {
                    journal: Some(journal.clone()),
                    ..Default::default()
                },
            );
            worker.handle(Rc::new(|_, _, _, _| {
                Box::pin(async { Ok(Some(Opaque::from_value(json!("reply")))) })
            }));
            let received = controller
                .call(
                    "fixture",
                    "execution.runningSessions",
                    Opaque::default(),
                    Default::default(),
                )
                .await
                .unwrap();
            assert_eq!(received.unwrap().as_value(), "reply");
            assert!(journal.has("call"));
            tokio::time::sleep(Duration::from_millis(REPLY_ACK_DELAY_MS + 1)).await;
            assert!(!journal.has("call"));
            controller.transport.close(None);
            worker.transport.close(None);
            journal.dispose();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rpc_handler_panic_sends_error_reply_completes_journal_and_releases_admission() {
    use garcon_base::panic_containment::test_fault;

    const LIMIT: usize = 2;
    const SITE: &str = "rpc.test_handler";
    tokio::task::LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let ids = Cell::new(0);
            let (controller, worker) = pair(
                "panic",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    new_id: Some(Rc::new(move || {
                        ids.set(ids.get() + 1);
                        ids.get().to_string()
                    })),
                    ..Default::default()
                },
                ExecutorRpcContinuity {
                    admission: Some(Rc::new(RpcAdmissionBudgets {
                        incoming: RpcAdmission::new(LIMIT, LIMIT),
                        outgoing: RpcAdmission::default(),
                    })),
                    journal: Some(Rc::clone(&journal)),
                    ..Default::default()
                },
            );
            worker.handle(Rc::new(|frame, _, _, _| {
                if frame.request.as_value() == "prefix" {
                    test_fault::maybe_panic(SITE);
                }
                Box::pin(async move {
                    if frame.request.as_value() == "continuation" {
                        tokio::task::yield_now().await;
                        test_fault::maybe_panic(SITE);
                    }
                    Ok(Some(Opaque::from_value(json!("healthy"))))
                })
            }));
            let mut seq = 0;
            for method in ["terminals.list", "execution.runningSessions"] {
                let _fault = test_fault::arm_times(SITE, LIMIT + 2);
                for index in 0..LIMIT + 2 {
                    seq += 1;
                    let position = if index % 2 == 0 {
                        "prefix"
                    } else {
                        "continuation"
                    };
                    let error = tokio::time::timeout(
                        Duration::from_secs(1),
                        controller.call(
                            "fixture",
                            method,
                            Opaque::from_value(json!(position)),
                            Default::default(),
                        ),
                    )
                    .await
                    .expect("a contained panic should promptly send a reply")
                    .unwrap_err();
                    let error = error.downcast_ref::<AgentCallError>().unwrap();
                    assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
                    assert_eq!(error.outcome, AgentDeliveryOutcome::Unknown);
                    assert!(!error.to_string().contains(SITE));
                    assert_eq!(worker.incoming_admission.size(), 0);
                    assert!(worker.state.borrow().incoming.is_empty());
                    assert_eq!(journal.running(), 0);
                    assert_eq!(
                        journal.has(&seq.to_string()),
                        method == "execution.runningSessions"
                    );
                }
                let result = controller
                    .call("fixture", method, Opaque::default(), Default::default())
                    .await
                    .unwrap();
                assert_eq!(result.unwrap().as_value(), "healthy");
                seq += 1;
            }
            controller.transport.close(None);
            worker.transport.close(None);
            journal.dispose();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rpc_panic_after_the_handler_still_settles_the_call_journal_and_admission() {
    use garcon_base::panic_containment::test_fault;

    const LIMIT: usize = 2;
    tokio::task::LocalSet::new()
        .run_until(async {
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let ids = Cell::new(0);
            let (controller, worker) = pair(
                "settle",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    new_id: Some(Rc::new(move || {
                        ids.set(ids.get() + 1);
                        ids.get().to_string()
                    })),
                    ..Default::default()
                },
                ExecutorRpcContinuity {
                    admission: Some(Rc::new(RpcAdmissionBudgets {
                        incoming: RpcAdmission::new(LIMIT, LIMIT),
                        outgoing: RpcAdmission::default(),
                    })),
                    journal: Some(Rc::clone(&journal)),
                    ..Default::default()
                },
            );
            worker.handle(Rc::new(|_, _, _, _| {
                Box::pin(async { Ok(Some(Opaque::from_value(json!("healthy")))) })
            }));
            let mut seq = 0;
            for method in ["terminals.list", "execution.runningSessions"] {
                let _fault = test_fault::arm_times("rpc.settle", LIMIT + 2);
                for _ in 0..LIMIT + 2 {
                    seq += 1;
                    let error = tokio::time::timeout(
                        Duration::from_secs(1),
                        controller.call("fixture", method, Opaque::default(), Default::default()),
                    )
                    .await
                    .expect("a panic after the handler should still settle the call")
                    .unwrap_err();
                    let error = error.downcast_ref::<AgentCallError>().unwrap();
                    assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
                    assert_eq!(error.outcome, AgentDeliveryOutcome::Unknown);
                    assert_eq!(worker.incoming_admission.size(), 0);
                    assert!(worker.state.borrow().incoming.is_empty());
                    assert_eq!(journal.running(), 0);
                    assert_eq!(
                        journal.has(&seq.to_string()),
                        method == "execution.runningSessions"
                    );
                }
                let result = controller
                    .call("fixture", method, Opaque::default(), Default::default())
                    .await
                    .unwrap();
                assert_eq!(result.unwrap().as_value(), "healthy");
                seq += 1;
            }
            controller.transport.close(None);
            worker.transport.close(None);
            journal.dispose();
        })
        .await;
}

#[tokio::test]
async fn handler_tasks_dropped_before_their_first_poll_release_admission_and_settle_the_journal() {
    #[derive(Default)]
    struct Capture(RefCell<Vec<String>>);

    impl SessionSocket for Capture {
        fn send(&self, payload: String) -> Result<(), SessionError> {
            self.0.borrow_mut().push(payload);
            Ok(())
        }

        fn close(&self) {}
    }

    let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
    let sent = Rc::new(Capture::default());
    let local = tokio::task::LocalSet::new();
    let (_attached, worker) = local
        .run_until(async {
            let transport = SessionTransport::new(
                "unpolled".to_owned(),
                "peer".to_owned(),
                Rc::new(|_| {}),
                SessionTransportOptions::default(),
            )
            .unwrap();
            let attached = transport.attach(sent.clone()).unwrap();
            let worker = ExecutorRpc::new(
                transport,
                ExecutorRpcContinuity {
                    admission: Some(Rc::new(RpcAdmissionBudgets {
                        incoming: RpcAdmission::new(2, 2),
                        outgoing: RpcAdmission::default(),
                    })),
                    journal: Some(Rc::clone(&journal)),
                    ..Default::default()
                },
            );
            worker.handle(Rc::new(|_, _, _, _| Box::pin(async { Ok(None) })));
            for (seq, method) in [(1, "terminals.list"), (2, "execution.runningSessions")] {
                worker
                    .receive(&format!(
                        r#"{{"type":"request","id":"call-{seq}","seq":{seq},"integrationId":"","method":"{method}","request":{{}}}}"#
                    ))
                    .unwrap();
            }
            // Both handler tasks are spawned but not yet polled.
            assert_eq!(worker.incoming_admission.size(), 2);
            assert_eq!(worker.state.borrow().incoming.len(), 1);
            assert_eq!(journal.running(), 1);
            sent.0.borrow_mut().clear();
            (attached, worker)
        })
        .await;
    drop(local);
    assert_eq!(worker.incoming_admission.size(), 0);
    assert!(worker.state.borrow().incoming.is_empty());
    assert_eq!(journal.running(), 0);
    assert!(journal.has("call-2"));
    // The session call was answered as unknown rather than left without a reply.
    assert!(
        sent.0
            .borrow()
            .iter()
            .any(|frame| frame.contains("call-1") && frame.contains("OUTCOME_UNKNOWN")),
        "{:?}",
        sent.0.borrow()
    );
}

#[tokio::test]
async fn installation_bypasses_normal_admission_only_on_primary_up_to_its_limit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for lane in [RpcLane::Primary, RpcLane::Bulk] {
                let (controller, worker) = pair(
                    "installation",
                    lane,
                    ExecutorRpcContinuity {
                        recovering: true,
                        ..Default::default()
                    },
                    ExecutorRpcContinuity::default(),
                );
                for incoming in [false, true] {
                    let admit = |id: &str| {
                        controller.admit_call(
                            if incoming {
                                Direction::Incoming
                            } else {
                                Direction::Outgoing
                            },
                            "lifecycle.start",
                            id,
                        )
                    };
                    for i in 0..RPC_INSTALLATION_CALL_LIMIT {
                        assert_eq!(
                            admit(&format!("fixture-{i}")).unwrap().is_none(),
                            lane == RpcLane::Primary
                        );
                    }
                    assert!(admit("beyond-installation-limit").unwrap().is_some());
                }
                controller.transport.close(None);
                worker.transport.close(None);
            }
        })
        .await;
}

#[test]
fn producer_acknowledgements_require_a_nonnegative_safe_integer() {
    for seq in [
        json!(-1),
        json!(1.5),
        json!(9_007_199_254_740_992u64),
        json!("0"),
    ] {
        assert!(
            parse_producer_ack(&json!({"acknowledgements":[{"bindingId":"fixture","seq":seq}]}))
                .is_none(),
            "{seq}"
        );
    }
    for seq in [0, 1, 9_007_199_254_740_991u64] {
        let parsed =
            parse_producer_ack(&json!({"acknowledgements":[{"bindingId":"fixture","seq":seq}]}))
                .unwrap();
        assert_eq!(parsed[0].seq, seq);
    }
}

#[test]
fn invalid_rpc_methods_never_enter_activity_labels() {
    assert_eq!(
        rpc_activity("execution.runningSessions"),
        "rpc execution.runningSessions"
    );
    for method in ["", "9start", "has-a-dash", "line\nbreak", &"a".repeat(65)] {
        assert_eq!(rpc_activity(method), "rpc unknown");
    }
}

#[tokio::test]
async fn setting_a_session_handler_releases_the_replaced_handler() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (controller, _worker) = pair(
                "replace-handler",
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            let captured = Rc::new(());
            let weak = Rc::downgrade(&captured);
            controller.set_reconciled_handler(Rc::new(move || {
                let _keep = &captured;
            }));
            assert!(weak.upgrade().is_some());
            controller.set_reconciled_handler(Rc::new(|| {}));
            assert!(weak.upgrade().is_none());
        })
        .await;
}

#[tokio::test]
async fn launch_prompt_surrogate_metadata_comes_only_from_the_raw_prompt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (_controller, worker) = pair(
                "surrogate-scope",
                RpcLane::Primary,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
            worker.handle(Rc::new(move |request, _, _, _| {
                send.send(request).unwrap();
                Box::pin(async { Ok(None) })
            }));
            for (index, (method, prompt, other, expected)) in [
                ("execution.start", r#""\ud800""#, r#""plain""#, true),
                ("execution.resume", r#""\udfff""#, r#""plain""#, true),
                ("execution.start", r#""\ufffd""#, r#""plain""#, false),
                ("execution.resume", r#""\ufffd""#, r#""\ud800""#, false),
            ]
            .into_iter()
            .enumerate()
            {
                let seq = index + 1;
                let raw = format!(
                    r#"{{"type":"request","id":"call-{seq}","seq":{seq},"integrationId":"shell","method":"{method}","request":{{"prompt":{prompt},"other":{other}}}}}"#
                );
                worker.receive(&raw).unwrap();
                let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(request.request["prompt"], "\u{fffd}");
                assert_eq!(request.prompt_had_unpaired_surrogate, expected);
                assert!(!serialize(request.as_ref()).unwrap().contains("promptHadUnpairedSurrogate"));
            }
        })
        .await;
}

#[tokio::test]
async fn reverse_cli_retains_only_the_body_token_with_an_unpaired_surrogate() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (_worker, controller) = pair(
                "cli-body-scope",
                RpcLane::Bulk,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
            controller.handle(Rc::new(move |request, _, _, _| {
                send.send(request).unwrap();
                Box::pin(async { Ok(None) })
            }));
            for (index, (route, body, prior, retained)) in [
                (
                    "tickets/mutate",
                    r#"{ "payload": {"title":"ticket\uD800"} }"#,
                    "",
                    true,
                ),
                (
                    "chats/rows",
                    r#"{"rows":[{"text":"row\udfff"}]}"#,
                    "",
                    true,
                ),
                ("chats/rows", r#"{"rows":[{"text":"\ufffd"}]}"#, "", false),
                (
                    "tickets/mutate",
                    r#"{"payload":{"title":"clean"}}"#,
                    r#""body":{"payload":{"title":"discarded\ud800"}},"#,
                    false,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let seq = index + 1;
                let raw = format!(
                    r#"{{"type":"request","id":"cli-{seq}","seq":{seq},"integrationId":"","method":"controllerCli.request","request":{{"expectedServerInstanceId":"controller","http":{{"operation":"POST /api/v1/{route}","query":[],{prior}"body":{body}}}}}}}"#
                );
                controller.receive(&raw).unwrap();
                let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(request.controller_cli_raw_body.as_deref(), retained.then_some(body));
                let wire = serialize(request.as_ref()).unwrap();
                assert!(!contains_unpaired_surrogate_escape(wire.as_bytes()));
                assert!(!wire.contains("controllerCliRawBody"));
            }
        })
        .await;
}

#[tokio::test]
async fn journaled_call_reconciles_on_a_replacement_session_without_running_twice() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let parked = Rc::new(ParkedRpcCalls::default());
            let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
            let (first, worker) = pair(
                "first",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    parked: Some(Rc::clone(&parked)),
                    ..ExecutorRpcContinuity::default()
                },
                ExecutorRpcContinuity {
                    journal: Some(Rc::clone(&journal)),
                    ..ExecutorRpcContinuity::default()
                },
            );
            let (entered, running) = oneshot::channel();
            let (release, done) = oneshot::channel();
            let input = Rc::new(RefCell::new(Some((entered, done))));
            worker.handle(Rc::new(move |request, _, _, _| {
                let (entered, done) = input.borrow_mut().take().expect("only one call runs");
                Box::pin(async move {
                    entered.send(()).unwrap();
                    done.await.unwrap();
                    Ok(Some(request.request.clone()))
                })
            }));
            let request = Opaque::from_value(json!({ "value": "synthetic" }));
            let reply = first.call(
                "",
                "projects.inspect",
                request.clone(),
                RpcCallOptions::default(),
            );
            tokio::time::timeout(Duration::from_secs(2), running)
                .await
                .unwrap()
                .unwrap();
            first.transport.close(None);
            worker.transport.close(None);
            assert_eq!(parked.size(), 1);
            let (second, replacement) = pair(
                "second",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    parked: Some(Rc::clone(&parked)),
                    ..ExecutorRpcContinuity::default()
                },
                ExecutorRpcContinuity {
                    journal: Some(Rc::clone(&journal)),
                    ..ExecutorRpcContinuity::default()
                },
            );
            replacement.handle(Rc::new(|_, _, _, _| {
                panic!("the replacement must not execute the call")
            }));
            tokio::time::timeout(Duration::from_secs(2), second.reconcile_parked())
                .await
                .unwrap()
                .unwrap();
            release.send(()).unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), reply)
                    .await
                    .unwrap()
                    .unwrap(),
                Some(request)
            );
            second.transport.close(None);
            replacement.transport.close(None);
            journal.dispose();
        })
        .await;
}

#[tokio::test]
async fn wrong_lane_calls_fail_before_dispatch_and_leave_the_transport_healthy() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (controller, worker) = pair(
                "bulk",
                RpcLane::Bulk,
                ExecutorRpcContinuity::default(),
                ExecutorRpcContinuity::default(),
            );
            worker.handle(Rc::new(|_, _, _, _| {
                panic!("a wrong-lane call did not dispatch")
            }));
            let error = controller
                .call(
                    "",
                    "projects.inspect",
                    Opaque::from_value(Value::Null),
                    RpcCallOptions::default(),
                )
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentCallError>().unwrap().outcome,
                AgentDeliveryOutcome::NotDispatched
            );
            assert!(controller.transport.connected());
            controller.transport.close(None);
            worker.transport.close(None);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn no_deadline_remains_cancellable_and_releases_budget_before_late_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let admission = Rc::new(RpcAdmissionBudgets::default());
            let (controller, worker) = pair(
                "session",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    admission: Some(Rc::clone(&admission)),
                    ..ExecutorRpcContinuity::default()
                },
                ExecutorRpcContinuity::default(),
            );
            let (entered, running) = oneshot::channel();
            let (release, response) = oneshot::channel();
            let held = RefCell::new(Some((entered, response)));
            worker.handle(Rc::new(move |_, _, _, _| {
                let (entered, response) = held.borrow_mut().take().unwrap();
                Box::pin(async move {
                    entered.send(()).unwrap();
                    response.await.unwrap();
                    Ok(Some(Opaque::from_value(json!("late-resource"))))
                })
            }));
            let (cleaned, cleanup) = oneshot::channel();
            let cleaned = RefCell::new(Some(cleaned));
            let signal = CancellationToken::new();
            let result = controller.call(
                "",
                "forking.fork",
                Opaque::from_value(Value::Null),
                RpcCallOptions {
                    timeout: RpcTimeout::None,
                    signal: Some(signal.clone()),
                    on_late_result: Some(Rc::new({
                        let admission = Rc::clone(&admission);
                        move |value| {
                            assert_eq!(admission.outgoing.size(), 0);
                            assert_eq!(value.unwrap().as_value(), "late-resource");
                            let cleaned = cleaned.borrow_mut().take().unwrap();
                            Box::pin(async move {
                                cleaned.send(()).unwrap();
                                Ok(())
                            })
                        }
                    })),
                    ..RpcCallOptions::default()
                },
            );
            // A call that never reaches its handler must fail here, not hang.
            tokio::time::timeout(Duration::from_secs(2), running)
                .await
                .expect("the call reaches its handler")
                .unwrap();
            tokio::time::advance(Duration::from_millis(DEFAULT_RPC_TIMEOUT_MS + 1000)).await;
            assert_eq!(admission.outgoing.size(), 1);
            signal.cancel();
            let error = tokio::time::timeout(Duration::from_secs(2), result)
                .await
                .expect("a cancelled call settles without a deadline")
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "The request was cancelled after it was sent to the executor."
            );
            assert_eq!(admission.outgoing.size(), 1);
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), cleanup)
                .await
                .unwrap()
                .unwrap();
            assert!(controller.transport.connected());
            controller.transport.close(None);
            worker.transport.close(None);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn parked_calls_stop_waiting_at_the_dispatch_deadline() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let parked = Rc::new(ParkedRpcCalls::default());
            let (controller, worker) = pair(
                "session",
                RpcLane::Primary,
                ExecutorRpcContinuity {
                    parked: Some(Rc::clone(&parked)),
                    ..ExecutorRpcContinuity::default()
                },
                ExecutorRpcContinuity::default(),
            );
            let reply = controller.call(
                "",
                "projects.inspect",
                Opaque::from_value(Value::Null),
                RpcCallOptions {
                    dispatch_deadline: Some(Instant::now() + Duration::from_millis(50)),
                    ..RpcCallOptions::default()
                },
            );
            controller.transport.close(None);
            worker.transport.close(None);
            assert_eq!(parked.size(), 1);
            tokio::time::advance(Duration::from_millis(51)).await;
            let reply = tokio::time::timeout(Duration::from_secs(1), reply)
                .await
                .expect("a parked call stops waiting at its dispatch deadline");
            assert_eq!(
                reply.unwrap_err().to_string(),
                "The executor did not reconnect in time, so the outcome is unknown."
            );
            assert_eq!(parked.size(), 0);
            assert_eq!(parked.admission.size(), 0);
        })
        .await;
}

#[test]
fn rpc_error_statuses_are_integral_client_or_server_errors() {
    for status in [json!(200), json!(399), json!(400.5), json!(600)] {
        assert!(
            decode_failure(&json!({
                "domain":"executor","code":"CLI_OUTCOME_UNKNOWN","status":status,
                "message":"fixture","retryable":false,
            }))
            .is_err(),
            "{status}"
        );
    }
    for status in [400, 599] {
        let error = decode_failure(&json!({
            "domain":"executor","code":"CLI_OUTCOME_UNKNOWN","status":status,
            "message":"fixture","retryable":false,
        }))
        .unwrap();
        assert_eq!(error.downcast_ref::<DomainError>().unwrap().status, status);
    }
}

#[test]
fn terminal_rpc_errors_keep_their_code_and_status() {
    let error = decode_failure(&json!({
        "domain":"terminal","code":"terminal-not-found","status":404,
        "message":"fixture","retryable":false,
    }))
    .unwrap();
    let terminal = error.downcast_ref::<TerminalError>().unwrap();
    assert_eq!(terminal.code.as_str(), "terminal-not-found");
    assert_eq!(terminal.status, 404);
    assert_eq!(terminal.message, "fixture");
}

#[test]
fn failure_frames_keep_domain_errors_and_hide_parse_payloads() {
    let parse_error = parse("SYNTHETIC_SECRET").unwrap_err();
    let failure = encode_failure(&parse_error);
    assert_eq!(failure.message, MALFORMED_DATA);
    let error = decode_failure(&json!({
        "domain": "executor", "code": "CLI_OUTCOME_UNKNOWN", "status": 503,
        "message": "synthetic", "retryable": false,
    }))
    .unwrap();
    assert!(error.downcast_ref::<DomainError>().is_some());
    assert!(
        decode_failure(&json!({
            "domain": "executor", "code": "UNKNOWN_CODE", "status": 503,
            "message": "synthetic", "retryable": false,
        }))
        .is_err()
    );
}
