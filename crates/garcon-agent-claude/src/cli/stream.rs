use super::*;

impl ClaudeCli {
    pub(super) fn on_control_or_lifecycle(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        message: &Value,
    ) -> bool {
        let turn = session.active_turn();
        if let Some(turn) = turn {
            let input = turn.protocol.borrow_mut().observe_input(message);
            match input {
                Some(ClaudeTurnInputEvent::Started { source }) => {
                    self.publisher
                        .event(&session.id, &turn, AgentRuntimeEvent::Steerable);
                    let details = cli_log_fields([
                        ("chatId", json!(session.chat_id)),
                        ("runId", json!(turn.operation.run_id)),
                        ("sessionId", json!(session_log_id(&session.id))),
                        ("processId", json!(session.process_id())),
                        (
                            "inputId",
                            json!(session_log_id(&turn.protocol.borrow().input_uuid)),
                        ),
                        ("source", json!(source)),
                        (
                            "submitToStartMs",
                            json!(turn.started_at.elapsed().as_millis()),
                        ),
                    ]);
                    self.logger
                        .debug("Claude CLI user input started", Some(&details));
                }
                Some(ClaudeTurnInputEvent::TerminalBeforeStart { state }) => {
                    self.handle_input_terminal_before_start(session, &turn, state);
                    return true;
                }
                None => {}
            }
            if let Some(observation) = turn.steering.observe(message) {
                self.steering
                    .handle_observation(session, &turn, observation);
            }
        }
        match message["type"].as_str() {
            Some("control_response") => {
                self.control.handle_response(&session.id, message);
            }
            Some("control_request") => match message["request"]["subtype"].as_str() {
                Some("hook_callback") => self.handle_hook_callback(session, message),
                _ => self.handle_permission_control_request(session, message),
            },
            Some("control_cancel_request") => {
                self.handle_permission_control_cancel(session, message)
            }
            Some("system") => return self.handle_system_message(session, message),
            Some("assistant" | "user") => self.handle_content_message(session, message),
            Some("result") => self.handle_result_message(session, message),
            Some("conversation_reset") => self.handle_conversation_reset(session, message),
            Some(
                "command_lifecycle" | "stream_event" | "tool_progress" | "tool_use_summary"
                | "auth_status" | "keep_alive",
            ) => {}
            _ => return false,
        }
        true
    }

    fn handle_system_message(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        message: &Value,
    ) -> bool {
        if handle_claude_provider_lifecycle_message(
            message,
            session,
            &self.provider_state_handlers(),
        ) {
            return true;
        }
        let turn = session.active_turn();
        let common = || {
            [
                ("chatId", json!(session.chat_id)),
                (
                    "runId",
                    json!(turn.as_ref().map(|turn| turn.operation.run_id.as_str())),
                ),
                ("sessionId", json!(session_log_id(&session.id))),
                ("processId", json!(session.process_id())),
            ]
        };
        match message["subtype"].as_str() {
            Some("init") => {
                let provider_id = message["session_id"].as_str().unwrap_or_default();
                let mut details = cli_log_fields(common());
                details.insert("providerSessionId".into(), json!(provider_id).into());
                details.insert(
                    "model".into(),
                    json!(message["model"].as_str().unwrap_or_default()).into(),
                );
                self.logger
                    .info("Claude CLI session initialized", Some(&details));
                if provider_id != session.id {
                    let id = if provider_id.is_empty() {
                        "missing"
                    } else {
                        provider_id
                    };
                    self.fail_session(session, format!("Unexpected Claude session ID: {id}"));
                    self.retire_process_in_background(session);
                }
            }
            Some("api_retry") => {
                if let Some(turn) = &turn {
                    let (retry, started) = {
                        let mut protocol = turn.protocol.borrow_mut();
                        (protocol.record_api_retry(message), protocol.input_started())
                    };
                    let mut details = cli_log_fields(common());
                    details.insert("matchedUserInput".into(), json!(started).into());
                    let number = |value: Option<Number>| {
                        Opaque::from_value(value.map_or(Value::Null, |value| Value::from(value.0)))
                    };
                    details.extend(
                        [
                            ("attempt", number(retry.attempt)),
                            ("maxRetries", number(retry.max_retries)),
                            ("delayMs", number(retry.delay_ms)),
                            ("errorStatus", retry.error_status.unwrap_or_default()),
                            (
                                "error",
                                retry.error.map_or(Value::Null, Value::String).into(),
                            ),
                        ]
                        .map(|(key, value)| (key.to_owned(), value)),
                    );
                    self.logger
                        .warn("Claude API request is retrying", Some(&details));
                }
            }
            Some("status") if message["compact_result"] == "failed" => {
                if let Some(turn) = turn.filter(|turn| turn.protocol.borrow().input_started()) {
                    turn.pending_compaction.take();
                    let timestamp = match session.now_iso() {
                        Ok(timestamp) => timestamp,
                        Err(error) => {
                            self.fail_session(session, error.to_string());
                            return true;
                        }
                    };
                    let reason = message["compact_error"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .unwrap_or("Compaction failed");
                    turn.protocol.borrow_mut().add_output_messages(1, false);
                    self.publisher.messages(
                        &session.id,
                        &turn,
                        vec![NativeSourced::new(ChatMessage::Error(ErrorMessage {
                            timestamp,
                            content: reason.to_owned(),
                        }))],
                    );
                }
            }
            Some("compact_boundary") => {
                if let Some(turn) = turn.filter(|turn| turn.protocol.borrow().input_started()) {
                    self.flush_pending_compaction(session, &turn);
                    let timestamp = match session.now_iso() {
                        Ok(timestamp) => timestamp,
                        Err(error) => {
                            self.fail_session(session, error.to_string());
                            return true;
                        }
                    };
                    let info = parse_compact_metadata(&message["compact_metadata"]);
                    turn.pending_compaction.set(Some(CompactionMessage {
                        timestamp,
                        trigger: info.trigger,
                        summary: String::new(),
                        pre_tokens: info.pre_tokens,
                        post_tokens: info.post_tokens,
                    }));
                }
            }
            _ => return false,
        }
        true
    }

    fn handle_content_message(&self, session: &ClaudeRunningSession, message: &Value) {
        let Some(turn) = session.active_turn() else {
            return;
        };
        let assistant = message["type"] == "assistant";
        if !turn.protocol.borrow().input_started() {
            if assistant {
                self.logger.info(
                    "Claude CLI emitted assistant output for an internal turn",
                    Some(&cli_log_fields([
                        ("chatId", json!(session.chat_id)),
                        ("runId", json!(turn.operation.run_id)),
                        ("sessionId", json!(session_log_id(&session.id))),
                        ("processId", json!(session.process_id())),
                    ])),
                );
            }
            return;
        }
        let timestamp = match session.now_iso() {
            Ok(timestamp) => timestamp,
            Err(error) => {
                self.fail_session(session, error.to_string());
                return;
            }
        };
        let rows = convert_cli_message_to_chat_messages(message, &timestamp);
        if !rows.is_empty() {
            self.flush_pending_compaction(session, &turn);
            let assistant_text = assistant
                && rows
                    .iter()
                    .any(|row| matches!(row.value, ChatMessage::Assistant(_)));
            let progress = rows
                .iter()
                .any(|row| matches!(row.value, ChatMessage::AssistantProgress(_)));
            let mut protocol = turn.protocol.borrow_mut();
            protocol.add_output_messages(rows.len(), assistant_text);
            if progress {
                protocol.note_progress_output();
            }
            drop(protocol);
            self.publisher.messages(&session.id, &turn, rows);
        } else if !assistant
            && let Some(content) = compaction_summary_text(&message["message"]["content"])
        {
            self.publish_pending_compaction(
                session,
                &turn,
                extract_compaction_summary(content),
                message["uuid"].as_str(),
            );
        }
    }

    pub(crate) fn flush_pending_compaction(
        &self,
        session: &ClaudeRunningSession,
        turn: &ClaudeActiveTurn,
    ) {
        self.publish_pending_compaction(session, turn, "", None);
    }

    fn publish_pending_compaction(
        &self,
        session: &ClaudeRunningSession,
        turn: &ClaudeActiveTurn,
        summary: &str,
        summary_id: Option<&str>,
    ) {
        let Some(mut pending) = turn.pending_compaction.take() else {
            return;
        };
        pending.summary = summary.to_owned();
        let mut row = NativeSourced::new(ChatMessage::Compaction(pending));
        if let Some(entry_id) = summary_id.filter(|id| !id.is_empty()) {
            attach_native_message_source(
                &mut row,
                Some(NativeMessageSourceInput {
                    entry_id: Some(entry_id),
                    within_source_ordinal: Some(0.0),
                    ..Default::default()
                }),
            );
        }
        turn.protocol.borrow_mut().add_output_messages(1, false);
        self.publisher.messages(&session.id, turn, vec![row]);
    }

    fn handle_conversation_reset(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        message: &Value,
    ) {
        let turn = session.active_turn();
        let details = cli_log_fields([
            ("chatId", json!(session.chat_id)),
            (
                "runId",
                json!(turn.as_ref().map(|turn| turn.operation.run_id.as_str())),
            ),
            ("sessionId", json!(session_log_id(&session.id))),
            ("processId", json!(session.process_id())),
            ("newConversationId", message["new_conversation_id"].clone()),
        ]);
        self.logger
            .warn("Claude CLI discarded the conversation", Some(&details));
        if let Some(turn) = turn {
            turn.protocol.borrow_mut().clear_recorded_result_failure();
            self.fail_session(session, CONVERSATION_RESET_FAILURE.into());
        }
        self.retire_process_in_background(session);
    }

    fn handle_result_message(&self, session: &ClaudeRunningSession, message: &Value) {
        let Some(turn) = session.active_turn() else {
            return;
        };
        let mut protocol = turn.protocol.borrow_mut();
        let error = is_truthy(&message["is_error"]);
        let text = message["result"].as_str().map(trim).unwrap_or_default();
        let details = cli_log_fields([
            ("chatId", json!(session.chat_id)),
            ("runId", json!(turn.operation.run_id)),
            ("sessionId", json!(session_log_id(&session.id))),
            ("processId", json!(session.process_id())),
            ("inputId", json!(session_log_id(&protocol.input_uuid))),
            (
                "resultInputId",
                json!(message["user_message_uuid"].as_str().map(session_log_id)),
            ),
            (
                "outcome",
                json!(message["subtype"].as_str().unwrap_or(if error {
                    "error"
                } else {
                    "unknown"
                })),
            ),
            ("isError", json!(error)),
            ("apiErrorStatus", message["api_error_status"].clone()),
            ("terminalReason", message["terminal_reason"].clone()),
            ("stopReason", message["stop_reason"].clone()),
            ("durationMs", message["duration_ms"].clone()),
            ("numTurns", message["num_turns"].clone()),
            ("outputMessages", json!(protocol.output_message_count())),
            ("hasResult", json!(!text.is_empty())),
            (
                "permissionDenials",
                json!(message["permission_denials"].as_array().map_or(0, Vec::len)),
            ),
        ]);
        let correlation = protocol.correlate_result(message);
        if correlation == ClaudeResultCorrelation::BeforeStart {
            protocol.record_result_before_start(message.clone().into());
            drop(protocol);
            let log = "Claude CLI emitted an uncorrelated result while user input was pending";
            if error {
                self.logger.warn(log, Some(&details));
            } else {
                self.logger.info(log, Some(&details));
            }
            return;
        }
        if correlation == ClaudeResultCorrelation::Mismatched {
            drop(protocol);
            self.logger.warn(
                "Claude CLI emitted a result for another user input",
                Some(&details),
            );
            return;
        }
        let fallback =
            !error && !protocol.assistant_content_since_last_result() && !text.is_empty();
        if fallback {
            protocol.add_output_messages(1, true);
        }
        drop(protocol);
        self.flush_pending_compaction(session, &turn);
        if fallback {
            let timestamp = match session.now_iso() {
                Ok(timestamp) => timestamp,
                Err(error) => {
                    self.fail_session(session, error.to_string());
                    return;
                }
            };
            self.publisher.messages(
                &session.id,
                &turn,
                vec![NativeSourced::new(ChatMessage::Assistant(
                    AssistantMessage {
                        timestamp,
                        content: text.to_owned(),
                        questions: None,
                    },
                ))],
            );
        }
        let clean_abort = {
            let mut protocol = turn.protocol.borrow_mut();
            protocol.record_accepted_result(message);
            protocol.clean_abort_result_seen()
        };
        let log = if correlation == ClaudeResultCorrelation::Input {
            "Claude CLI input result received; awaiting provider idle"
        } else {
            "Claude CLI continuation result received; awaiting provider idle"
        };
        if error && !clean_abort {
            self.logger.warn(log, Some(&details));
        } else {
            self.logger.info(log, Some(&details));
        }
    }

    fn handle_input_terminal_before_start(
        &self,
        session: &ClaudeRunningSession,
        turn: &ClaudeActiveTurn,
        state: ClaudeTurnTerminalState,
    ) {
        let mut protocol = turn.protocol.borrow_mut();
        let prior = protocol.take_result_before_start();
        let aborted = protocol.abort_requested();
        let state_name = match state {
            ClaudeTurnTerminalState::Completed => "completed",
            ClaudeTurnTerminalState::Cancelled => "cancelled",
            ClaudeTurnTerminalState::Discarded => "discarded",
        };
        let details = cli_log_fields([
            ("chatId", json!(session.chat_id)),
            ("runId", json!(turn.operation.run_id)),
            ("sessionId", json!(session_log_id(&session.id))),
            ("processId", json!(session.process_id())),
            ("inputId", json!(session_log_id(&protocol.input_uuid))),
            ("state", json!(state_name)),
            ("abortRequested", json!(aborted)),
            (
                "precedingResultOutcome",
                prior
                    .as_ref()
                    .map_or(serde_json::Value::Null, |msg| msg["subtype"].clone()),
            ),
            (
                "precedingResultWasError",
                json!(
                    prior
                        .as_ref()
                        .is_some_and(|msg| is_truthy(&msg["is_error"]))
                ),
            ),
        ]);
        drop(protocol);
        if state == ClaudeTurnTerminalState::Cancelled && aborted {
            self.logger.info(
                "Claude CLI cancelled queued user input after an interrupt",
                Some(&details),
            );
            turn.confirm_pre_start_abort();
            self.finish_turn(session);
            return;
        }
        self.logger.warn(
            "Claude CLI submitted input ended before starting",
            Some(&details),
        );
        let failure = if let Some(prior) = prior.filter(|prior| is_truthy(&prior["is_error"])) {
            claude_result_failure_message(prior.as_value())
        } else if state == ClaudeTurnTerminalState::Completed {
            "Claude CLI marked the submitted message complete without starting it or producing a response.".to_owned()
        } else {
            format!("Claude CLI {state_name} the submitted message before it started.")
        };
        self.fail_session(session, failure);
    }

    fn provider_state_handlers(self: &Rc<Self>) -> ClaudeProviderStateHandlers {
        let weak = Rc::downgrade(self);
        ClaudeProviderStateHandlers {
            logger: self.logger.clone(),
            finish: Rc::new({
                let weak = weak.clone();
                move |session| {
                    if let Some(runtime) = weak.upgrade() {
                        runtime.finish_turn(session);
                    }
                }
            }),
            fail: Rc::new({
                let weak = weak.clone();
                move |session, message| {
                    if let Some(runtime) = weak.upgrade() {
                        runtime.fail_session(session, message);
                    }
                }
            }),
            retire: Rc::new(move |session| {
                if let Some(runtime) = weak.upgrade() {
                    runtime.retire_process_in_background(session);
                }
            }),
            steering_idle_fence_timeout: CLAUDE_STEER_IDLE_FENCE_TIMEOUT,
        }
    }

    pub(super) fn flush_provider_idle(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        turn: &ClaudeActiveTurn,
    ) {
        if session.is_current_turn(turn) {
            flush_deferred_claude_provider_idle(session, &self.provider_state_handlers());
        }
    }
}
