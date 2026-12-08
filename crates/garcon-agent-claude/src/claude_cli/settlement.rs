//! Settles turns on completion, transport failure, end of output and process exit.

use super::*;

impl ClaudeCli {
    pub fn finish_turn(&self, session: &ClaudeRunningSession) {
        self.settle_turn(session, None);
    }

    pub fn fail_session(&self, session: &ClaudeRunningSession, message: String) {
        self.settle_turn(session, Some(message));
    }

    fn settle_turn(&self, session: &ClaudeRunningSession, failure: Option<String>) {
        let Some(turn) = session.active_turn.take() else {
            return;
        };
        turn.clear_abort_timer();
        if failure.is_some() || !turn.protocol.borrow().abort_requested() {
            self.control
                .reject_session(&session.id, "Claude turn settled", Some("interrupt"));
        }
        self.cancel_pending_permissions(session);
        session.last_activity_at.set(Instant::now());
        if let Some(failure) = failure {
            let failure = turn
                .protocol
                .borrow()
                .recorded_result_failure_message()
                .map(str::to_owned)
                .unwrap_or(failure);
            self.publisher.failed(&session.id, &turn, failure);
        } else {
            self.publisher.finished(&session.id, &turn);
        }
        turn.finish();
    }

    pub(super) fn cancel_pending_permissions(&self, session: &ClaudeRunningSession) {
        let cancelled: Vec<_> = self
            .pending_permissions
            .borrow_mut()
            .extract_if(.., |pending| pending.agent_session_id == session.id)
            .collect();
        for pending in cancelled {
            self.publisher.event(
                &session.id,
                &pending.turn,
                AgentRuntimeEvent::Permission {
                    run_id: pending.turn.operation.run_id.clone(),
                    lifecycle: AgentProviderPermissionLifecycle::Terminal(
                        AgentTerminalPermission::Cancelled {
                            permission_occurrence_id: pending.permission_occurrence_id,
                            reason: Some("cancelled".into()),
                        },
                    ),
                    decision: None,
                },
            );
        }
    }

    pub(super) fn handle_transport_failure(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        failure: ClaudeTransportFailure,
    ) {
        let kind = match failure.kind {
            ClaudeTransportFailureKind::Stdout => "stdout",
            ClaudeTransportFailureKind::Stderr => "stderr",
            ClaudeTransportFailureKind::Write => "write",
        };
        let turn = session.active_turn.borrow().clone();
        if let Some(turn) = turn {
            turn.mark_interrupt_request_failed();
            self.control.reject_session(
                &session.id,
                &format!("Claude CLI {kind} transport failed: {}", failure.message),
                Some("interrupt"),
            );
            self.fail_session(
                session,
                format!("Claude CLI {kind} failed: {}", failure.message),
            );
        }
        self.retire_process_in_background(session);
    }

    pub(super) fn handle_stdout_eof(self: &Rc<Self>, session: &Rc<ClaudeRunningSession>) {
        let Some(turn) = session.active_turn.borrow().clone() else {
            return;
        };
        turn.mark_interrupt_request_failed();
        self.control.reject_session(
            &session.id,
            "Claude CLI stdout ended during an active turn",
            Some("interrupt"),
        );
        self.fail_session(
            session,
            "Claude CLI stdout ended before the submitted message produced a terminal result."
                .into(),
        );
        self.retire_process_in_background(session);
    }

    pub(super) fn handle_process_exit(&self, session: &ClaudeRunningSession, code: i32) {
        session.process.take();
        session.last_activity_at.set(Instant::now());
        let turn = session.active_turn.borrow().clone();
        if let Some(turn) = &turn {
            turn.clear_abort_timer();
        }
        let message = format!("Claude CLI process exited with code {code}");
        self.control.reject_session(&session.id, &message, None);
        self.cancel_pending_permissions(session);
        if let Some(turn) = turn {
            turn.mark_interrupt_request_failed();
            self.fail_session(session, message);
        }
    }

    pub(super) fn log_process_exit(
        &self,
        session: &ClaudeRunningSession,
        pid: Option<u32>,
        exit: &ClaudeProcessExit,
        current: bool,
    ) {
        let turn = session.active_turn.borrow().clone();
        let during_turn = current && turn.is_some();
        let fields = cli_log_fields([
            ("chatId", json!(session.chat_id)),
            (
                "runId",
                json!(turn.as_ref().map(|turn| turn.operation.run_id.as_str())),
            ),
            ("sessionId", json!(session_log_id(&session.id))),
            ("processId", json!(pid)),
            ("exitCode", json!(exit.exit_code)),
            ("stderrBytes", json!(exit.stderr_bytes)),
            ("stderrLines", json!(exit.stderr_lines)),
            ("stderrRetainedBytes", json!(exit.stderr_retained_bytes)),
            ("stderrTailDigest", json!(exit.stderr_tail_digest)),
            ("stderrTruncated", json!(exit.stderr_truncated)),
            ("duringTurn", json!(during_turn)),
        ]);
        if during_turn {
            self.logger.error(
                "Claude CLI process exited during an active turn",
                Some(&fields),
            );
        } else {
            self.logger.info("Claude CLI process exited", Some(&fields));
        }
    }
}
