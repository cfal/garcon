use async_trait::async_trait;
use garcon_agents_common::execution::control_adapters::RuntimeSteering;

use super::*;

#[async_trait(?Send)]
impl RuntimeSteering for AcpAgentRuntime {
    fn capture_target(&self, id: &str) -> Option<RuntimeSteerTarget> {
        self.capture_steer_target(id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        AcpAgentRuntime::steer(self, request).await
    }
}

impl AcpAgentRuntime {
    pub fn capture_steer_target(&self, id: &str) -> Option<RuntimeSteerTarget> {
        let session = self.session(id)?;
        let turn = session.borrow().active_turn.clone()?;
        self.steer_rejection(&session, &turn).is_none().then(|| {
            Rc::new(AcpSteerTarget {
                owner: Rc::downgrade(&self.0),
                turn: Cell::new(Some(Rc::downgrade(&turn))),
            }) as RuntimeSteerTarget
        })
    }

    pub async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        let target = request
            .target
            .as_ref()
            .and_then(|target| target.downcast_ref::<AcpSteerTarget>());
        let turn = target
            .filter(|target| target.owner.ptr_eq(&Rc::downgrade(&self.0)))
            .and_then(|target| target.turn.take())
            .and_then(|turn| turn.upgrade());
        let Some(turn) = turn else {
            return Ok(rejected_steer(Rejection::NoActiveTurn, "No active turn"));
        };
        let session = turn.borrow().session.upgrade();
        let Some(session) = session else {
            return Ok(rejected_steer(
                Rejection::TurnChanged,
                "The active turn changed",
            ));
        };
        {
            let owner = session.borrow();
            if owner.id != request.agent_session_id || owner.chat_id != request.chat_id {
                return Ok(rejected_steer(
                    Rejection::TurnChanged,
                    "The steering target belongs to another session",
                ));
            }
        }
        let prompts = turn.borrow().prompts.clone();
        let runtime = self.clone();
        let delivery = self.0.policy.steering_delivery.clone();
        prompts
            .clone()
            .with_steer_slot(move || async move {
                if let Some(rejection) = runtime.steer_rejection(&session, &turn) {
                    return Ok(rejection);
                }
                await_microtask((request.prepare_delivery)()).await?;
                if let Some(rejection) = runtime.steer_rejection(&session, &turn) {
                    return Ok(rejection);
                }
                let (id, client) = {
                    let session = session.borrow();
                    (session.id.clone(), Rc::clone(&session.client))
                };
                let mut prompt = Map::from_iter([
                    ("sessionId".to_owned(), json!(id)),
                    (
                        "prompt".to_owned(),
                        json!([{"type": "text", "text": request.input}]),
                    ),
                ]);
                if let Some(delivery) = &delivery {
                    delivery.mark_steering(&mut prompt);
                }
                let decision = prompts.steer_with_timeout(
                    |write| {
                        client.send_prompt(
                            prompt,
                            AcpRequestOptions {
                                on_sent: Some(write.on_sent),
                                on_reply: Some(write.on_reply),
                                on_request_id: Some(write.on_request_id),
                                output_during_write: Some(AcpOutputDuringWrite::Stream),
                                ..Default::default()
                            },
                        )
                    },
                    runtime.0.steer_decision_timeout,
                );
                Ok(decision.await)
            })
            .await
    }

    pub(super) fn steer_rejection(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
    ) -> Option<AgentSteerResult> {
        if self.0.policy.steering.is_none() && self.0.policy.steering_delivery.is_none() {
            return Some(rejected_steer(
                Rejection::TurnNotSteerable,
                format!("{} does not take steering input", self.0.policy.agent_id),
            ));
        }
        let session = session.borrow();
        let active = same_turn(&session.active_turn, turn);
        let turn = turn.borrow();
        if turn.completed
            || turn.prompts.closed()
            || (self.0.policy.steering_delivery.is_some() && !turn.prompts.turn_prompt_open())
            || turn.aborted
            || turn.source_retired
            || session.retired
            || !active
            || !session.client.is_connected()
        {
            return Some(rejected_steer(
                Rejection::TurnChanged,
                "The active turn changed",
            ));
        }
        if !turn.pending_permissions.is_empty() {
            return Some(rejected_steer(
                Rejection::TurnNotSteerable,
                "The active turn is waiting for a permission answer",
            ));
        }
        if turn.prompts.awaiting_late_reply() {
            return Some(rejected_steer(
                Rejection::TurnNotSteerable,
                "The agent has not settled the previous prompts",
            ));
        }
        None
    }
}

struct AcpSteerTarget {
    owner: Weak<RuntimeInner>,
    turn: Cell<Option<Weak<RefCell<crate::runtime_session::AcpTurnContext>>>>,
}

fn rejected_steer(reason: Rejection, message: impl Into<String>) -> AgentSteerResult {
    AgentSteerResult::Rejected {
        reason,
        message: message.into(),
    }
}
