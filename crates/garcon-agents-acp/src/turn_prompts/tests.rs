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
    fn likely_superseded(&self, result: &AcpSessionPromptResult) -> bool {
        result.get("stopReason").and_then(Value::as_str) == Some("cancelled")
    }

    fn rejection_reason(&self, error: &AcpRpcError) -> Option<AgentSteerRejectionReason> {
        error
            .has_code(-32001.0)
            .then_some(AgentSteerRejectionReason::ProviderRejected)
    }
}

struct Sender {
    sent: Option<SentCallback>,
    reply: ReplyCallback,
    pending: Option<oneshot::Sender<ExecutorResult<AcpSessionPromptResult>>>,
}

#[derive(Default)]
struct Script {
    failure: RefCell<Option<String>>,
    succeeded: RefCell<Vec<bool>>,
    events: RefCell<Vec<Value>>,
    senders: RefCell<Vec<Sender>>,
}

impl Script {
    fn turn(self: &Rc<Self>) -> AcpTurnPrompts {
        AcpTurnPrompts::new(AcpTurnPromptEvents {
            steering: Some(Rc::new(TestSteering)),
            take_failure: Rc::new({
                let script = Rc::clone(self);
                move || Ok(script.failure.borrow_mut().take())
            }),
            on_boundary: Rc::new({
                let script = Rc::clone(self);
                move |boundary| {
                    script.succeeded.borrow_mut().push(boundary.succeeded);
                    script
                        .events
                        .borrow_mut()
                        .push(json!({"event": "boundary", "failure": boundary.failure}));
                    Ok(())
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
    ) -> impl Future<Output = ExecutorResult<Value>> + use<> {
        let (settle, pending) = oneshot::channel();
        self.senders.borrow_mut().push(Sender {
            sent,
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
                let drained = turn.run(|reply| script.capture(reply, None));
                script.reply(0, Ok(json!({"stopReason":reason})));
                drained.await.unwrap();
                assert_eq!(script.succeeded.take(), [reason == "end_turn"]);
            }

            for failed in [false, true] {
                let script = Rc::new(Script::default());
                let turn = script.turn();
                let drained = turn.run(|reply| script.capture(reply, None));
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
            .steer(|sent, reply| script.capture(reply, Some(sent)), 1000.0)
            .await)
    })
}

#[tokio::test]
async fn fork_positions_require_all_steers_to_have_reached_the_provider() {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None));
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
            script.reply(0, Ok(json!({"stopReason":"end_turn"})));
            drained.await.unwrap();
            assert_eq!(script.succeeded.take(), [false]);

            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None));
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

            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None));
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

async fn script_steps(steps: &[Value]) -> Value {
    let script = Rc::new(Script::default());
    let turn = script.turn();
    let mut release = None;
    for step in steps {
        match step[0].as_str().unwrap() {
            "run" => {
                let capture = Rc::clone(&script);
                let drained = turn.run(move |reply| capture.capture(reply, None));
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
                let decision = turn.steer(move |sent, reply| capture.capture(reply, Some(sent)), step[1].as_f64().unwrap());
                let script = Rc::clone(&script);
                spawn_local(async move {
                    let result = decision.await;
                    script.events.borrow_mut().push(json!({"event": "decision", "result": result}));
                });
            }
            "sent" => script.mark_sent(position(&step[1])),
            "reply" => script.reply(position(&step[1]), Ok(json!({"stopReason": step[2]}))),
            "rpc-error" => script.reply(
                position(&step[1]),
                Err(Box::new(AcpRpcError::new(Some(&step[3]), Some(step[2].clone()), None))),
            ),
            "reject" => {
                let pending = script.senders.borrow_mut()[position(&step[1])].pending.take().unwrap();
                let _ = pending.send(Err(plain_error(step[2].as_str().unwrap())));
            }
            "failure" => {
                script.failure.replace(Some(step[1].as_str().unwrap().to_owned()));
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
        let result = runtime.block_on(
            LocalSet::new()
                .run_until(async { timeout(Duration::from_secs(1), script_steps(steps)).await }),
        );
        result.map_err(|error| CaseError::undeliverable(error.to_string()))
    });
}

#[tokio::test(start_paused = true)]
async fn timeout_marks_only_the_pending_overlap_as_late() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(1), async {
            let script = Rc::new(Script::default());
            let turn = script.turn();
            let drained = turn.run(|reply| script.capture(reply, None));
            let decision = turn.steer(|sent, reply| script.capture(reply, Some(sent)), 12.0);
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
