use std::time::Duration;

use garcon_cases::{CaseError, replay, unknown};
use garcon_interface::services::AgentSteerRejectionReason;
use serde_json::{Value, json};
use tokio::task::{LocalSet, yield_now};
use tokio::time::{advance, timeout};

use super::*;
use crate::errors::AcpRpcError;

struct TestSteering;

impl AcpSteeringProtocol for TestSteering {
    fn predecessor_outcome(&self, result: &AcpSessionPromptResult) -> AcpPredecessorOutcome {
        match result.get("stopReason").and_then(Value::as_str) {
            Some("cancelled") => AcpPredecessorOutcome::Superseded,
            Some("end_turn") if result.get("usage").is_some() => AcpPredecessorOutcome::Completed,
            _ => AcpPredecessorOutcome::Inconclusive,
        }
    }

    fn rejection_reason(&self, error: &AcpRpcError) -> Option<AgentSteerRejectionReason> {
        error
            .has_code(-32001.0)
            .then_some(AgentSteerRejectionReason::ProviderRejected)
    }
}

struct Delivery;

impl AcpTurnSteering for Delivery {
    fn mark_steering(&self, params: &mut Map<String, Value>) {
        params.insert("_meta".to_owned(), json!({"test": {"steer": true}}));
    }

    fn echoed_request(&self, update: &Map<String, Value>) -> Option<AcpJsonRpcId> {
        AcpJsonRpcId::of(update.get("_meta")?.get("steer")?.get("requestId")?)
    }

    fn delivered(&self, result: &AcpSessionPromptResult) -> Option<AcpSteerDelivery> {
        match result.pointer("/_meta/steer")?.as_str()? {
            "absorbed" => Some(AcpSteerDelivery::Absorbed),
            "dropped" => Some(AcpSteerDelivery::Dropped),
            _ => None,
        }
    }

    fn refusal(&self, error: &AcpRpcError) -> Option<AcpSteerRefusal> {
        if error.has_code(-32602.0) {
            return Some(AcpSteerRefusal::NotSent);
        }
        error
            .has_code(-32600.0)
            .then_some(AcpSteerRefusal::Rejected(
                AgentSteerRejectionReason::ProviderRejected,
            ))
    }
}

struct Terminal;

impl AcpTerminalStatus for Terminal {
    fn failure_reason(&self, result: &AcpSessionPromptResult) -> Option<String> {
        match result.get("stopReason").and_then(Value::as_str) {
            Some("end_turn" | "cancelled") => None,
            Some(reason) => Some(format!("Terminal {reason}")),
            None => Some("Terminal missing".to_owned()),
        }
    }
}

struct Sender {
    sent: Option<SentCallback>,
    request_id: Option<RequestIdCallback>,
    reply: ReplyCallback,
    pending: Option<oneshot::Sender<ExecutorResult<AcpSessionPromptResult>>>,
}

#[derive(Default)]
struct Script {
    failure: RefCell<Option<String>>,
    succeeded: RefCell<Vec<bool>>,
    provisional: Cell<usize>,
    superseded: Cell<usize>,
    refused_after_predecessor: Cell<usize>,
    events: RefCell<Vec<Value>>,
    senders: RefCell<Vec<Sender>>,
    boundary_error: RefCell<Option<String>>,
    delivery: bool,
}

impl Script {
    fn delivery() -> Rc<Self> {
        Rc::new(Self {
            delivery: true,
            ..Default::default()
        })
    }

    fn turn(self: &Rc<Self>) -> AcpTurnPrompts {
        AcpTurnPrompts::new(AcpTurnPromptEvents {
            steering: (!self.delivery)
                .then(|| Rc::new(TestSteering) as Rc<dyn AcpSteeringProtocol>),
            delivery: self
                .delivery
                .then(|| Rc::new(Delivery) as Rc<dyn AcpTurnSteering>),
            terminal_status: self
                .delivery
                .then(|| Rc::new(Terminal) as Rc<dyn AcpTerminalStatus>),
            take_failure: Rc::new({
                let script = Rc::clone(self);
                move || Ok(script.failure.borrow_mut().take())
            }),
            on_boundary: Rc::new({
                let script = Rc::clone(self);
                move |boundary| {
                    let (succeeded, failure) = match boundary {
                        AcpPromptBoundary::Terminal { succeeded, failure } => (succeeded, failure),
                        AcpPromptBoundary::Provisional => {
                            script.provisional.set(script.provisional.get() + 1);
                            (false, None)
                        }
                        AcpPromptBoundary::Superseded => {
                            script.superseded.set(script.superseded.get() + 1);
                            return Ok(());
                        }
                        AcpPromptBoundary::RefusedAfterPredecessor => {
                            script
                                .refused_after_predecessor
                                .set(script.refused_after_predecessor.get() + 1);
                            return Ok(());
                        }
                    };
                    script.succeeded.borrow_mut().push(succeeded);
                    script
                        .events
                        .borrow_mut()
                        .push(json!({"event": "boundary", "failure": failure}));
                    match script.boundary_error.borrow_mut().take() {
                        Some(error) => Err(plain_error(error)),
                        None => Ok(()),
                    }
                }
            }),
            on_steerable: Rc::new({
                let script = Rc::clone(self);
                move || {
                    script
                        .events
                        .borrow_mut()
                        .push(json!({"event": "steerable"}))
                }
            }),
        })
    }

    fn capture(
        &self,
        reply: ReplyCallback,
        sent: Option<SentCallback>,
        request_id: Option<RequestIdCallback>,
    ) -> impl Future<Output = ExecutorResult<Value>> + use<> {
        let (settle, pending) = oneshot::channel();
        self.senders.borrow_mut().push(Sender {
            sent,
            request_id,
            reply,
            pending: Some(settle),
        });
        async move {
            pending
                .await
                .unwrap_or_else(|_| Err(plain_error("test dropped a prompt")))
        }
    }

    fn reply(&self, index: usize, result: ExecutorResult<Value>) {
        let (callback, pending) = {
            let mut senders = self.senders.borrow_mut();
            let sender = &mut senders[index];
            (Rc::clone(&sender.reply), sender.pending.take())
        };
        let reply = match &result {
            Ok(result) => AcpReply::Result(result),
            Err(error) => AcpReply::Error(error.as_ref()),
        };
        callback(reply).unwrap();
        if let Some(pending) = pending {
            let _ = pending.send(result);
        }
    }

    fn mark_sent(&self, index: usize) {
        let sent = self.senders.borrow()[index].sent.clone().unwrap();
        sent().unwrap();
    }

    fn assign_id(&self, index: usize, id: f64) {
        let request_id = self.senders.borrow()[index].request_id.clone().unwrap();
        request_id(AcpJsonRpcId::Number(id));
    }
}

fn position(value: &Value) -> usize {
    usize::try_from(value.as_u64().unwrap()).unwrap()
}

async fn drain_tasks() {
    for _ in 0..8 {
        yield_now().await;
    }
}

#[tokio::test]
async fn only_a_clean_end_turn_confirms_a_prompt_boundary() {
    LocalSet::new()
        .run_until(async {
            for reason in ["cancelled", "max_tokens", "refusal", "end_turn"] {
                let script = Rc::new(Script::default());
                let turn = script.turn();
                let drained = turn.run(|reply| script.capture(reply, None, None));
                script.reply(0, Ok(json!({"stopReason":reason})));
                drained.await.unwrap();
                assert_eq!(script.succeeded.take(), [reason == "end_turn"]);
            }

            for failed in [false, true] {
                let script = Rc::new(Script::default());
                let turn = script.turn();
                let drained = turn.run(|reply| script.capture(reply, None, None));
                let decision = steer_in_slot(&turn, &script);
                script.mark_sent(1);
                if failed {
                    script.failure.replace(Some("in-band failure".into()));
                }
                script.reply(0, Ok(json!({"stopReason":"end_turn"})));
                script.reply(1, Ok(json!({"stopReason":"end_turn"})));
                decision.await.unwrap();
                assert_eq!(drained.await.is_err(), failed);
                assert_eq!(script.succeeded.take(), [false, !failed]);
            }
        })
        .await;
}

fn steer_in_slot(
    turn: &AcpTurnPrompts,
    script: &Rc<Script>,
) -> impl Future<Output = ExecutorResult<AgentSteerResult>> + use<> {
    let prompts = turn.clone();
    let script = script.clone();
    turn.with_steer_slot(move || async move {
        Ok(prompts
            .steer(
                |write| {
                    script.capture(
                        write.on_reply,
                        Some(write.on_sent),
                        Some(write.on_request_id),
                    )
                },
                1000.0,
            )
            .await)
    })
}

#[tokio::test]
async fn a_completed_predecessor_keeps_its_boundary_and_requires_a_successful_steer_write() {
    LocalSet::new()
        .run_until(async {
            for written_first in [true, false] {
                let script = Rc::new(Script::default());
                let turn = script.turn();
                let drained = turn.run(|reply| script.capture(reply, None, None));
                let mut decision = std::pin::pin!(steer_in_slot(&turn, &script));
                if written_first {
                    script.mark_sent(1);
                }
                script.reply(0, Ok(json!({"stopReason":"end_turn", "usage":{}})));
                assert_eq!(script.succeeded.take(), [false]);
                assert_eq!(script.provisional.get(), 1);
                if !written_first {
                    drain_tasks().await;
                    assert!(futures::poll!(&mut decision).is_pending());
                    script.mark_sent(1);
                }
                assert_eq!(decision.await.unwrap(), AgentSteerResult::Submitted);
                script.reply(1, Ok(json!({"stopReason":"end_turn"})));
                drained.await.unwrap();
                assert_eq!(script.succeeded.take(), [true]);
            }
        })
        .await;
}

#[tokio::test]
async fn a_refusal_before_write_confirmation_still_rejects_a_steer_after_its_predecessor_ends() {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None, None));
            let decision = steer_in_slot(&turn, &script);
            script.reply(0, Ok(json!({"stopReason":"end_turn", "usage":{}})));
            script.reply(
                1,
                Err(Box::new(AcpRpcError::new(None, Some(json!(-32001)), None))),
            );
            assert!(matches!(
                decision.await.unwrap(),
                AgentSteerResult::Rejected { .. }
            ));
            drained.await.unwrap();
            assert_eq!(script.succeeded.take(), [false]);
            assert_eq!(script.refused_after_predecessor.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn fork_positions_require_all_steers_to_have_reached_the_provider() {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None, None));
            let decision = steer_in_slot(&turn, &script);
            script.mark_sent(1);
            script.reply(
                1,
                Err(Box::new(AcpRpcError::new(None, Some(json!(-32001)), None))),
            );
            assert!(matches!(
                decision.await.unwrap(),
                AgentSteerResult::Rejected { .. }
            ));
            assert_eq!(script.refused_after_predecessor.get(), 0);
            script.reply(0, Ok(json!({"stopReason":"end_turn"})));
            drained.await.unwrap();
            assert_eq!(script.succeeded.take(), [false]);

            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None, None));
            let first = steer_in_slot(&turn, &script);
            let second = steer_in_slot(&turn, &script);
            script.mark_sent(1);
            script.reply(0, Ok(json!({"stopReason":"cancelled"})));
            script.reply(1, Ok(json!({"stopReason":"end_turn"})));
            first.await.unwrap();
            drain_tasks().await;
            script.mark_sent(2);
            script.reply(2, Ok(json!({"stopReason":"end_turn"})));
            second.await.unwrap();
            drained.await.unwrap();
            assert_eq!(script.succeeded.take(), [false, true]);
            assert_eq!(script.superseded.get(), 1);

            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None, None));
            let decision = steer_in_slot(&turn, &script);
            script.mark_sent(1);
            script.reply(1, Ok(json!({"stopReason":"end_turn"})));
            decision.await.unwrap();
            script.reply(0, Ok(json!({"stopReason":"end_turn"})));
            drained.await.unwrap();
            assert_eq!(script.succeeded.take(), [false]);
        })
        .await;
}

#[tokio::test]
async fn retains_the_steer_slot_until_an_already_settled_delivery_is_awaited() {
    LocalSet::new()
        .run_until(async {
            let turn = Rc::new(Script::default()).turn();
            let called = Rc::new(Cell::new(false));
            let first = turn.with_steer_slot(|| async { Ok(AgentSteerResult::Accepted) });
            let second = turn.with_steer_slot({
                let called = called.clone();
                move || async move {
                    called.set(true);
                    Ok(AgentSteerResult::Accepted)
                }
            });
            assert!(
                !called.get(),
                "the second delivery must await the first slot"
            );
            let (first, second) = tokio::join!(first, second);
            assert!(matches!(first.unwrap(), AgentSteerResult::Accepted));
            assert!(matches!(second.unwrap(), AgentSteerResult::Accepted));
            assert!(called.get());
        })
        .await;
}

async fn script_steps(script: Rc<Script>, steps: &[Value]) -> Value {
    let turn = script.turn();
    let mut release = None;
    for step in steps {
        match step[0].as_str().unwrap() {
            "run" => {
                let capture = Rc::clone(&script);
                let drained = turn.run(move |on_reply| capture.capture(on_reply, None, None));
                let script = Rc::clone(&script);
                spawn_local(async move {
                    let event = match drained.await {
                        Ok(()) => json!({"event": "drained"}),
                        Err(error) => json!({"event": "drained", "error": error.to_string()}),
                    };
                    script.events.borrow_mut().push(event);
                });
            }
            "hold" => {
                let (settle, released) = oneshot::channel();
                release = Some(settle);
                drop(turn.with_steer_slot(move || async move {
                    released.await?;
                    Ok(AgentSteerResult::Accepted)
                }));
            }
            "release" => release.take().unwrap().send(()).unwrap(),
            "steer" => {
                let capture = Rc::clone(&script);
                let decision = turn.steer(
                    move |write| {
                        capture.capture(
                            write.on_reply,
                            Some(write.on_sent),
                            Some(write.on_request_id),
                        )
                    },
                    step[1].as_f64().unwrap(),
                );
                let script = Rc::clone(&script);
                spawn_local(async move {
                    let result = decision.await;
                    script.events.borrow_mut().push(json!({"event": "decision", "result": result}));
                });
            }
            "sent" => script.mark_sent(position(&step[1])),
            "id" => script.assign_id(position(&step[1]), step[2].as_f64().unwrap()),
            "echo" => {
                let consumed = turn.observe_delivery(&Map::from_iter([(
                    "_meta".to_owned(),
                    json!({"steer": {"requestId": step[1]}}),
                )]));
                script
                    .events
                    .borrow_mut()
                    .push(json!({"event": "echo", "consumed": consumed}));
            }
            "reply" => {
                let mut result = json!({"stopReason": step[2]});
                if let Some(delivered) = step.get(3) {
                    result["_meta"] = json!({"steer": delivered});
                }
                script.reply(position(&step[1]), Ok(result));
            }
            "rpc-error" => script.reply(
                position(&step[1]),
                Err(Box::new(AcpRpcError::new(
                    Some(&step[3]),
                    Some(step[2].clone()),
                    None,
                ))),
            ),
            "plain-error" => script.reply(
                position(&step[1]),
                Err(plain_error(step[2].as_str().unwrap())),
            ),
            "reject" => {
                let pending = script.senders.borrow_mut()[position(&step[1])].pending.take().unwrap();
                let _ = pending.send(Err(plain_error(step[2].as_str().unwrap())));
            }
            "failure" => {
                script.failure.replace(Some(step[1].as_str().unwrap().to_owned()));
            }
            "boundary-error" => {
                script
                    .boundary_error
                    .replace(Some(step[1].as_str().unwrap().to_owned()));
            }
            "tick" => advance(Duration::from_millis(step[1].as_u64().unwrap())).await,
            "snapshot" => script.events.borrow_mut().push(json!({
                "event": "snapshot", "closed": turn.closed(), "awaitingLateReply": turn.awaiting_late_reply(),
            })),
            other => panic!("unknown script step {other}"),
        }
        drain_tasks().await;
    }
    script.senders.borrow_mut().clear();
    let result = script.events.take();
    Value::Array(result)
}

#[test]
fn recorded_acp_turn_prompt_scripts_match() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    let cases = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/acp-turn-prompts");
    replay(cases, |function, args| {
        if function != "scriptedAcpTurnPrompts" {
            return Err(CaseError::unhandled(function));
        }
        let steps = unknown(function, args.first())?;
        let steps = steps
            .as_array()
            .ok_or_else(|| CaseError::undeliverable("expected an array of prompt script steps"))?;
        let result = runtime.block_on(LocalSet::new().run_until(async {
            timeout(
                Duration::from_secs(1),
                script_steps(Rc::new(Script::default()), steps),
            )
            .await
        }));
        result.map_err(|error| CaseError::undeliverable(error.to_string()))
    });
}

async fn delivery_events(steps: Value) -> Value {
    let steps = steps.as_array().unwrap();
    LocalSet::new()
        .run_until(timeout(
            Duration::from_secs(1),
            script_steps(Script::delivery(), steps),
        ))
        .await
        .expect("the delivery script settles")
}

#[tokio::test(start_paused = true)]
async fn a_delivery_echo_confirms_once_and_a_marked_reply_adds_no_boundary() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 42],
        ["sent", 1],
        ["echo", 42],
        ["snapshot"],
        ["reply", 0, "end_turn"],
        ["reply", 1, "end_turn", "absorbed"],
        ["snapshot"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "echo", "consumed": true},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
            {"event": "snapshot", "closed": true, "awaitingLateReply": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_contradictory_reply_after_echo_fails_the_run_without_a_second_boundary() {
    for (reply, failure) in [
        (json!(["plain-error", 1, "Disconnected"]), "Disconnected"),
        (json!(["rpc-error", 1, -32603, "Failed"]), "Failed"),
        (json!(["reply", 1, "cancelled", "dropped"]), CONTRADICTORY),
    ] {
        let events = delivery_events(json!([
            ["run"],
            ["steer", 1000],
            ["id", 1, 42],
            ["sent", 1],
            ["echo", 42],
            ["reply", 0, "end_turn"],
            reply,
        ]))
        .await;
        assert_eq!(
            events,
            json!([
                {"event": "echo", "consumed": true},
                {"event": "decision", "result": {"kind": "accepted"}},
                {"event": "boundary", "failure": null},
                {"event": "drained", "error": failure},
            ])
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_echo_for_a_settled_steer_is_consumed_and_a_foreign_one_is_not() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 42],
        ["reply", 0, "end_turn"],
        ["reply", 1, "end_turn", "absorbed"],
        ["echo", 42],
        ["echo", 43],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "drained"},
            {"event": "echo", "consumed": true},
            {"event": "echo", "consumed": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn two_delivered_steers_are_each_confirmed_by_their_own_wire_request() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 10],
        ["sent", 1],
        ["steer", 1000],
        ["id", 2, 11],
        ["sent", 2],
        ["snapshot"],
        ["echo", 11],
        ["echo", 10],
        ["reply", 0, "end_turn"],
        ["reply", 1, "end_turn", "absorbed"],
        ["reply", 2, "end_turn", "absorbed"],
        ["snapshot"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "echo", "consumed": true},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "echo", "consumed": true},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
            {"event": "snapshot", "closed": true, "awaitingLateReply": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn an_absorbed_terminal_reply_confirms_a_steer_that_was_never_echoed() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 7],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["reply", 1, "end_turn", "absorbed"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_delivery_timeout_is_unknown_until_a_late_echo_restores_steering() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 12],
        ["id", 1, 5],
        ["sent", 1],
        ["tick", 11],
        ["snapshot"],
        ["tick", 1],
        ["snapshot"],
        ["echo", 5],
        ["snapshot"],
        ["reply", 0, "cancelled"],
        ["reply", 1, "cancelled", "absorbed"],
        ["snapshot"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "The agent did not confirm the steering input within 12ms"}},
            {"event": "snapshot", "closed": false, "awaitingLateReply": true},
            {"event": "steerable"},
            {"event": "echo", "consumed": true},
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
            {"event": "snapshot", "closed": true, "awaitingLateReply": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_steer_is_rejected_without_a_boundary_or_the_turn_failure() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 3],
        ["sent", 1],
        ["failure", "Model overloaded"],
        ["rpc-error", 1, -32600, "Steering queue is full"],
        ["snapshot"],
        ["reply", 0, "end_turn"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "decision", "result": {"kind": "rejected", "reason": "provider-rejected", "message": "Steering queue is full"}},
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "boundary", "failure": "Model overloaded"},
            {"event": "drained", "error": "Model overloaded"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_turn_reports_its_queued_steer_as_not_delivered() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "cancelled"],
        ["reply", 1, "cancelled", "dropped"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "failed", "outcome": "not-sent", "message": "The turn ended before the agent took the steering input"}},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_of_an_unmarked_late_prompt_does_not_prove_non_delivery() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["reply", 1, "cancelled"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": UNCONFIRMED}},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn marked_delivery_outcomes_do_not_fail_the_original_turn() {
    let absorbed = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["reply", 1, "refusal", "absorbed"],
    ]))
    .await;
    assert_eq!(
        absorbed,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "drained"},
        ])
    );
    let dropped = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["reply", 1, "refusal", "dropped"],
    ]))
    .await;
    assert_eq!(
        dropped,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "failed", "outcome": "not-sent", "message": "The turn ended before the agent took the steering input"}},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_late_unmarked_error_fails_the_run_once() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["plain-error", 1, "Late native failure"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "boundary", "failure": "Late native failure"},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Late native failure"}},
            {"event": "drained", "error": "Late native failure"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_late_unmarked_terminal_refusal_fails_the_run_once() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["reply", 1, "refusal"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "boundary", "failure": "Terminal refusal"},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Terminal refusal"}},
            {"event": "drained", "error": "Terminal refusal"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_late_boundary_exception_fails_the_run_without_a_second_boundary() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 9],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["boundary-error", "Synthetic sink failure"],
        ["reply", 1, "end_turn"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Synthetic sink failure"}},
            {"event": "drained", "error": "Synthetic sink failure"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_steer_that_started_an_ordinary_native_turn_is_accounted_without_absorption() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 4],
        ["sent", 1],
        ["reply", 0, "end_turn"],
        ["snapshot"],
        ["reply", 1, "end_turn"],
        ["snapshot"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "snapshot", "closed": false, "awaitingLateReply": false},
            {"event": "boundary", "failure": null},
            {"event": "decision", "result": {"kind": "accepted"}},
            {"event": "drained"},
            {"event": "snapshot", "closed": true, "awaitingLateReply": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn an_unmarked_reply_while_the_turn_still_runs_is_unknown() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 4],
        ["sent", 1],
        ["reply", 1, "end_turn"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "The agent gave conflicting evidence about the steering input"}},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn peer_errors_before_write_confirmation_still_prove_receipt() {
    let running = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 12],
        ["rpc-error", 1, -32603, "Model unavailable"],
        ["sent", 1],
        ["reply", 0, "end_turn"],
    ]))
    .await;
    assert_eq!(
        running,
        json!([
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Model unavailable"}},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
        ])
    );
    let crossed = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 12],
        ["reply", 0, "end_turn"],
        ["rpc-error", 1, -32603, "Session could not be saved"],
        ["sent", 1],
    ]))
    .await;
    assert_eq!(
        crossed,
        json!([
            {"event": "boundary", "failure": null},
            {"event": "boundary", "failure": "Session could not be saved"},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Session could not be saved"}},
            {"event": "drained", "error": "Session could not be saved"},
        ])
    );
}

#[tokio::test]
async fn a_delivery_boundary_requires_all_steers_to_be_represented() {
    LocalSet::new()
        .run_until(async {
            for code in [-32600, -32602, -32603] {
                let script = Script::delivery();
                let turn = script.turn();
                let drained = turn.run(|reply| script.capture(reply, None, None));
                let decision = steer_in_slot(&turn, &script);
                script.mark_sent(1);
                script.reply(
                    1,
                    Err(Box::new(AcpRpcError::new(None, Some(json!(code)), None))),
                );
                assert!(!matches!(
                    decision.await.unwrap(),
                    AgentSteerResult::Accepted
                ));
                script.reply(0, Ok(json!({"stopReason":"end_turn"})));
                drained.await.unwrap();
                assert_eq!(script.succeeded.take(), [false]);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_unclassified_rpc_failure_after_a_write_is_unknown_while_the_turn_runs() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 12],
        ["sent", 1],
        ["rpc-error", 1, -32603, "Model unavailable"],
        ["reply", 0, "end_turn"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Model unavailable"}},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_steer_whose_turn_failed_after_the_write_is_unknown() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 12],
        ["sent", 1],
        ["rpc-error", 0, -32603, "Model unavailable"],
        ["rpc-error", 1, -32603, "Model unavailable"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": "Model unavailable"},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "Model unavailable"}},
            {"event": "drained", "error": "Model unavailable"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_steer_that_never_left_or_was_refused_mid_turn_is_not_delivered() {
    let unwritten = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 8],
        ["plain-error", 1, "ACP transport stdin is unavailable"],
        ["reply", 0, "end_turn"],
    ]))
    .await;
    assert_eq!(
        unwritten,
        json!([
            {"event": "decision", "result": {"kind": "failed", "outcome": "not-sent", "message": "ACP transport stdin is unavailable"}},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
        ])
    );
    let refused = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 8],
        ["sent", 1],
        ["rpc-error", 1, -32602, "Session is not active"],
        ["reply", 0, "end_turn"],
    ]))
    .await;
    assert_eq!(
        refused,
        json!([
            {"event": "decision", "result": {"kind": "failed", "outcome": "not-sent", "message": "Session is not active"}},
            {"event": "boundary", "failure": null},
            {"event": "drained"},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn retiring_the_transport_settles_a_written_steer_as_unknown() {
    let events = delivery_events(json!([
        ["run"],
        ["steer", 1000],
        ["id", 1, 6],
        ["sent", 1],
        ["reject", 0, "ACP transport closed"],
        ["reject", 1, "ACP transport closed"],
        ["snapshot"],
    ]))
    .await;
    assert_eq!(
        events,
        json!([
            {"event": "boundary", "failure": "ACP transport closed"},
            {"event": "decision", "result": {"kind": "failed", "outcome": "unknown", "message": "ACP transport closed"}},
            {"event": "drained", "error": "ACP transport closed"},
            {"event": "snapshot", "closed": true, "awaitingLateReply": false},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn timeout_marks_only_the_pending_overlap_as_late() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(1), async {
            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|on_reply| script.capture(on_reply, None, None));
            let decision = turn.steer(
                |write| {
                    script.capture(
                        write.on_reply,
                        Some(write.on_sent),
                        Some(write.on_request_id),
                    )
                },
                12.0,
            );
            tokio::pin!(decision);
            script.mark_sent(1);
            drain_tasks().await;
            advance(Duration::from_millis(11)).await;
            drain_tasks().await;
            assert!(!turn.awaiting_late_reply());
            assert!(decision.as_mut().now_or_never().is_none());
            advance(Duration::from_millis(1)).await;
            assert_eq!(
                decision.await,
                unconfirmed("The agent did not confirm the steering input within 12ms")
            );
            assert!(turn.awaiting_late_reply());
            script.reply(0, Ok(json!({"stopReason": "cancelled"})));
            assert!(!turn.awaiting_late_reply());
            script.reply(1, Ok(json!({"stopReason": "end_turn"})));
            drained.await.unwrap();
            assert!(turn.closed());
            script.senders.borrow_mut().clear();
        }))
        .await
        .expect("steering test must finish");
}

#[test]
fn steering_timer_preserves_the_reported_delay() {
    let default = SteerTimeout::default();
    assert_eq!(default.duration, Duration::from_secs(15));
    assert_eq!(default.reported_ms, 15_000.0);
    for (ms, expected) in [(12.75, 12), (-1.0, 0), (f64::INFINITY, 0), (f64::NAN, 0)] {
        let timer = SteerTimeout::new(ms);
        assert_eq!(timer.duration, Duration::from_millis(expected));
        assert_eq!(timer.reported_ms.to_bits(), ms.to_bits());
    }
}
