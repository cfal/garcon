use super::*;

impl PiRpcRuntime {
    pub(super) fn route_event(
        &self,
        session: &Session,
        generation: u64,
        event: &Value,
    ) -> ExecutorResult<()> {
        {
            let session = session.borrow();
            if session.generation != generation || session.state == SessionState::Retiring {
                return Ok(());
            }
        }
        let timestamp = to_iso_string(self.now())?;
        match event["type"].as_str() {
            Some("agent_start") => {
                let turn = {
                    let mut session = session.borrow_mut();
                    session.native_run_open = true;
                    session.turn.clone()
                };
                if let Some(turn) = turn {
                    let mut turn = turn.borrow_mut();
                    if turn.settlement.observed() {
                        turn.settlement = Settlement::RestartedAfterSettle;
                    }
                } else {
                    self.retire_in_background(
                        session,
                        "unowned extension run",
                        PiRetireOptions::default(),
                    );
                }
            }
            Some("queue_update") => {
                let turn = session.borrow().turn.clone();
                if let Some(turn) = turn {
                    let mut turn = turn.borrow_mut();
                    if let Some(steering) = string_queue(&event["steering"]) {
                        turn.steering_queue = steering;
                    }
                    if let Some(follow_up) = string_queue(&event["followUp"]) {
                        turn.follow_up_queue = follow_up;
                    }
                } else if [&event["steering"], &event["followUp"]]
                    .into_iter()
                    .any(|queue| queue.as_array().is_some_and(|queue| !queue.is_empty()))
                {
                    self.retire_in_background(
                        session,
                        "unowned queued input",
                        PiRetireOptions::default(),
                    );
                }
            }
            Some("extension_ui_request") => {
                self.0.logger.warn(
                    "Pi extension requested unsupported RPC UI",
                    Some(&fields([
                        ("sessionId", json!(session.borrow().id)),
                        (
                            "method",
                            json!(event["method"].as_str().unwrap_or("unknown")),
                        ),
                    ])),
                );
            }
            Some("compaction_end") => {
                let turn = session.borrow().turn.clone();
                if let Some(turn) = turn.filter(|turn| !turn.borrow().settlement.observed())
                    && let Some(message) = pi_compaction_message(event, &timestamp)
                {
                    self.publish_messages(session, &turn, [ChatMessage::Compaction(message)]);
                }
            }
            Some("agent_end") => {
                if let Some(turn) = &session.borrow().turn {
                    let mut turn = turn.borrow_mut();
                    if turn.settlement == Settlement::Running {
                        turn.settlement = Settlement::AwaitingSettlement;
                    }
                }
            }
            Some("turn_start") => Self::resume_steering(session),
            Some("message_start") if event["message"]["role"] == "assistant" => {
                Self::resume_steering(session)
            }
            Some("message_end") => {
                self.route_message_end(session, &event["message"], &timestamp)?
            }
            Some("agent_settled") => {
                let turn = {
                    let mut session = session.borrow_mut();
                    session.native_run_open = false;
                    session.turn.clone()
                };
                if turn.is_some_and(|turn| {
                    let turn = turn.borrow();
                    turn.bound && !turn.settlement.observed()
                }) {
                    self.handle_settle(session);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn resume_steering(session: &Session) {
        if let Some(turn) = &session.borrow().turn {
            let mut turn = turn.borrow_mut();
            if turn.settlement == Settlement::AwaitingSettlement {
                turn.settlement = Settlement::Running;
                for confirmation in turn.pending_steer_confirmations.drain(..) {
                    let _ = confirmation.send(());
                }
            }
        }
    }

    fn route_message_end(
        &self,
        session: &Session,
        raw: &Value,
        timestamp: &str,
    ) -> ExecutorResult<()> {
        let turn = session.borrow().turn.clone();
        let Some(turn) = turn else {
            self.0.logger.warn(
                "Ignoring Pi message without an active turn",
                Some(&fields([("sessionId", json!(session.borrow().id))])),
            );
            return Ok(());
        };
        if turn.borrow().settlement.observed() {
            return Ok(());
        }
        let role = raw["role"].as_str();
        if matches!(role, Some("user" | "assistant")) {
            session.borrow_mut().conversation_observed = true;
        }
        if role == Some("assistant") {
            let mut turn = turn.borrow_mut();
            turn.final_response = pi_final_response(raw);
            if matches!(raw["stopReason"].as_str(), Some("error" | "aborted"))
                || !raw["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["type"] == "toolCall"))
            {
                turn.settlement = Settlement::AwaitingSettlement;
            }
            turn.failure_message = None;
        }
        if role == Some("user") {
            return Ok(());
        }
        let converted = convert_pi_message(
            raw,
            ConvertPiMessageOptions {
                include_user: false,
                ..Default::default()
            },
            self.0.clock.as_ref(),
        )?;
        if !converted.is_empty() {
            self.publish_messages(session, &turn, converted);
        }
        if let Some(reason @ ("error" | "aborted")) = raw["stopReason"].as_str() {
            let content = raw["errorMessage"]
                .as_str()
                .map_or_else(|| format!("Pi turn {reason}."), str::to_owned);
            turn.borrow_mut().failure_message = Some(content.clone());
            self.publish_messages(
                session,
                &turn,
                [ChatMessage::Error(ErrorMessage {
                    timestamp: timestamp.to_owned(),
                    content,
                })],
            );
        }
        Ok(())
    }

    fn handle_settle(&self, session: &Session) {
        {
            let mut session = session.borrow_mut();
            let Some(turn) = &session.turn else {
                return;
            };
            {
                let mut turn = turn.borrow_mut();
                turn.settlement = Settlement::Settled;
                turn.pending_steer_confirmations.clear();
            }
            session.last_activity_at = self.now();
            if session.delivery_reservations > 0 {
                session.pending_finish = true;
                return;
            }
        }
        self.finish_settle(session);
    }

    pub(super) fn flush_pending_finish(&self, session: &Session) {
        {
            let mut session = session.borrow_mut();
            if session.delivery_reservations > 0 || !session.pending_finish {
                return;
            }
            session.pending_finish = false;
        }
        self.finish_settle(session);
    }

    pub(super) fn finish_settle(&self, session: &Session) {
        let (turn, should_retire, failure_message) = {
            let session = session.borrow();
            let Some(turn) = &session.turn else {
                return;
            };
            let active = turn.borrow();
            let should_retire = !active.steering_queue.is_empty()
                || !active.follow_up_queue.is_empty()
                || active.settlement == Settlement::RestartedAfterSettle
                || session.native_run_open;
            (turn.clone(), should_retire, active.failure_message.clone())
        };
        let completion = if failure_message
            .as_ref()
            .is_some_and(|message| !message.is_empty())
        {
            Completion::Failed
        } else {
            Completion::Finished
        };
        self.complete_turn(session, &turn, completion, failure_message);
        if should_retire {
            self.retire_in_background(
                session,
                "input remained uncertain at settle",
                PiRetireOptions::default(),
            );
        }
    }

    pub(super) fn handle_stdout_overflow(&self, session: &Session, generation: u64, message: &str) {
        if session.borrow().generation != generation {
            return;
        }
        self.retire_in_background(
            session,
            "oversized RPC stdout frame",
            PiRetireOptions {
                turn_outcome: Some(Completion::Failed),
                failure_message: Some(message.to_owned()),
            },
        );
    }

    pub(super) fn handle_exit(&self, session: &Session, generation: u64, code: i32) {
        let turn = {
            let mut session = session.borrow_mut();
            if session.generation != generation {
                return;
            }
            session.process = None;
            session.client = None;
            session.state = SessionState::Retiring;
            session.last_activity_at = self.now();
            session.turn.clone()
        };
        self.remove_session(session);
        if let Some(turn) = turn {
            self.complete_turn(
                session,
                &turn,
                Completion::Failed,
                Some(format!("Pi process exited before completion (code {code})")),
            );
        }
    }

    pub(super) fn complete_turn(
        &self,
        session: &Session,
        turn: &Turn,
        outcome: Completion,
        failure_message: Option<String>,
    ) {
        let (run_id, final_response, settle) = {
            let mut turn = turn.borrow_mut();
            if turn.completion != Completion::Pending {
                return;
            }
            turn.pending_steer_confirmations.clear();
            turn.completion = outcome;
            turn.failure_message.clone_from(&failure_message);
            (
                turn.operation.run_id.clone(),
                turn.final_response.clone(),
                turn.settle.take(),
            )
        };
        {
            let mut state = session.borrow_mut();
            if state
                .turn
                .as_ref()
                .is_some_and(|active| Rc::ptr_eq(active, turn))
            {
                state.turn = None;
            }
            state.pending_finish = false;
            state.last_activity_at = self.now();
        }
        let outcome = match outcome {
            Completion::Finished => Some(ProviderRunOutcome::Finished { final_response }),
            Completion::Stopped => Some(ProviderRunOutcome::Finished {
                final_response: None,
            }),
            Completion::Failed => Some(ProviderRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: AgentIntegrationErrorCode::PROVIDER_FAILURE
                        .as_str()
                        .to_owned(),
                    message: Some(
                        failure_message
                            .unwrap_or_else(|| "Pi turn failed before completion".to_owned()),
                    ),
                }),
            }),
            Completion::Shutdown | Completion::Pending => None,
        };
        if let Some(outcome) = outcome {
            self.publish(
                session,
                turn,
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome,
                    working_directory: None,
                },
            );
        }
        if let Some(settle) = settle {
            let _ = settle.send(());
        }
        let mut state = session.borrow_mut();
        if state.state != SessionState::Retiring
            && state.process.is_some()
            && state.client.is_some()
        {
            state.state = SessionState::Idle;
        }
    }

    fn publish_messages(
        &self,
        session: &Session,
        turn: &Turn,
        rows: impl IntoIterator<Item = ChatMessage>,
    ) {
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::Rows {
                rows: runtime_rows(rows.into_iter().map(NativeSourced::new)),
            },
        );
    }

    pub(super) fn publish(&self, session: &Session, turn: &Turn, event: AgentRuntimeEvent) {
        let event_type = runtime_event_type(&event);
        let publish = turn.borrow().operation.publish.clone();
        if let Err(report) = publish_contained(&publish, event) {
            report.warn_agent(
                &*self.0.logger,
                "Pi publisher rejected an event",
                &[
                    ("sessionId", json!(session.borrow().id)),
                    ("eventType", json!(event_type)),
                ],
            );
        }
    }
}
