use super::*;

impl PiRpcRuntime {
    fn validate_steer_target(
        &self,
        chat: &str,
        id: &str,
        captured: &CapturedPiSteerTarget,
    ) -> Option<AgentSteerResult> {
        if self.0.shutting_down.get() {
            return Some(rejected_pi_steer(Reason::NoActiveTurn, "No active Pi turn"));
        }
        let session = captured.session.borrow();
        let turn = captured.turn.borrow();
        if self
            .session(id)
            .is_none_or(|active| !Rc::ptr_eq(&active, &captured.session))
            || session.chat_id != chat
            || !session.ready
            || session.state != SessionState::Active
            || session
                .turn
                .as_ref()
                .is_none_or(|active| !Rc::ptr_eq(active, &captured.turn))
            || session.generation != captured.generation
            || turn.stop_requested
        {
            return Some(rejected_pi_steer(
                Reason::TurnChanged,
                "The active Pi turn changed",
            ));
        }
        if turn.settlement.observed() || session.pending_finish {
            return Some(rejected_pi_steer(
                Reason::TurnChanged,
                "The active Pi turn settled before steering",
            ));
        }
        None
    }

    pub(super) async fn steer_owned(
        &self,
        request: RuntimeSteerRequest,
    ) -> ExecutorResult<AgentSteerResult> {
        if trim_start(&request.input).starts_with('/') {
            return Ok(rejected_pi_steer(
                Reason::InvalidInput,
                "Pi interprets leading-/ steering text as a command; rephrase without the slash",
            ));
        }
        let captured = request
            .target
            .and_then(|target| target.downcast::<CapturedPiSteerTarget>().ok())
            .filter(|target| {
                target
                    .scope
                    .upgrade()
                    .is_some_and(|scope| Rc::ptr_eq(&scope, &self.0.steer_scope))
                    && !target.consumed.replace(true)
            });
        let Some(captured) = captured else {
            return Ok(rejected_pi_steer(Reason::NoActiveTurn, "No active Pi turn"));
        };
        let validate = || {
            if captured.turn.borrow().settlement == Settlement::AwaitingSettlement {
                return Some(rejected_pi_steer(
                    Reason::TurnChanged,
                    "Pi returned its final response before steering",
                ));
            }
            self.validate_steer_target(&request.chat_id, &request.agent_session_id, &captured)
        };
        if let Some(rejection) = validate() {
            return Ok(rejection);
        }
        captured.session.borrow_mut().delivery_reservations += 1;
        let _reservation = SteerReservation {
            runtime: self,
            session: &captured.session,
        };
        let prepared = (request.prepare_delivery)().await;
        microtask_hop().await;
        prepared?;
        if let Some(rejection) = validate() {
            return Ok(rejection);
        }

        let (confirmation, acknowledged) = oneshot::channel();
        let observer = Box::new({
            let runtime = self.clone();
            let captured = captured.clone();
            let chat = request.chat_id.clone();
            let id = request.agent_session_id.clone();
            move |_response: &PiRpcResponse| {
                if runtime
                    .validate_steer_target(&chat, &id, &captured)
                    .is_none()
                {
                    let mut turn = captured.turn.borrow_mut();
                    if turn.settlement == Settlement::AwaitingSettlement {
                        turn.pending_steer_confirmations.push(confirmation);
                    } else {
                        let _ = confirmation.send(());
                    }
                }
                Ok(())
            }
        });
        let client = captured
            .session
            .borrow()
            .client
            .clone()
            .ok_or("Pi session has no RPC client")?;
        let response = client
            .send(
                command("steer", [("message", json!(request.input))]),
                STEER_RESPONSE_TIMEOUT_MS,
                Some(observer),
            )
            .await;
        let disposition = response
            .and_then(|response| Ok(pi_input_disposition(&response, PiInputCommand::Steer)?));
        match disposition {
            Ok(PiInputDisposition::Handled) => return Ok(AgentSteerResult::Accepted),
            Ok(_) => {}
            Err(error) => {
                if let Some(error) = error.downcast_ref::<PiRpcCommandError>() {
                    return Ok(classify_pi_steer_rejection(error));
                }
                let Some(error) = error.downcast_ref::<PiRpcTransportError>() else {
                    return Err(error);
                };
                let message = error.to_string();
                let outcome = if error.write_attempted {
                    self.retire_in_background(
                        &captured.session,
                        "steering delivery became uncertain",
                        PiRetireOptions {
                            turn_outcome: Some(Completion::Failed),
                            failure_message: Some(message.clone()),
                        },
                    );
                    AgentSteerFailureOutcome::Unknown
                } else {
                    AgentSteerFailureOutcome::NotSent
                };
                return Ok(AgentSteerResult::Failed { outcome, message });
            }
        }
        let confirmation = tokio::time::timeout(
            std::time::Duration::from_millis(STEER_RESPONSE_TIMEOUT_MS),
            acknowledged,
        )
        .await;
        if !matches!(confirmation, Ok(Ok(()))) {
            if confirmation.is_ok() {
                self.retire_in_background(
                    &captured.session,
                    "steer missed the run",
                    PiRetireOptions::default(),
                );
            }
            return Ok(AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::Unknown,
                message:
                    "Pi queued the steering input, but delivery to the target turn is unconfirmed"
                        .to_owned(),
            });
        }
        let session = captured.session.borrow();
        self.0.logger.debug(
            "Pi steering accepted",
            Some(&fields([
                ("chatId", json!(session.chat_id)),
                ("runId", json!(captured.turn.borrow().operation.run_id)),
                ("sessionId", json!(utf16::truncate(&session.id, 8))),
            ])),
        );
        Ok(AgentSteerResult::Accepted)
    }
}

struct SteerReservation<'a> {
    runtime: &'a PiRpcRuntime,
    session: &'a Session,
}

impl Drop for SteerReservation<'_> {
    fn drop(&mut self) {
        self.session.borrow_mut().delivery_reservations -= 1;
        self.runtime.flush_pending_finish(self.session);
    }
}
