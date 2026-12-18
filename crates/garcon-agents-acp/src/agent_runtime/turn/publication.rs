use super::*;

impl AcpAgentRuntime {
    pub(in crate::agent_runtime) fn complete_turn(&self, session: &SessionRef, turn: &TurnRef) {
        let mut current = turn.borrow_mut();
        if current.completed {
            return;
        }
        current.completed = true;
        let mut session = session.borrow_mut();
        if same_turn(&session.active_turn, turn) {
            session.active_turn = None;
        }
        if let Some(settle) = current.settle.take() {
            let _ = settle.send(());
        }
    }

    pub(super) fn emit_flushed_messages(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
    ) -> Vec<ChatMessage> {
        if turn.borrow().source_retired {
            return Vec::new();
        }
        let context = self.session_update_context(session);
        let rows = self.0.converter.end_turn(&context.session_id, &context);
        self.publish_messages(turn, rows.iter().cloned());
        rows
    }

    pub(super) fn finish_prompt_boundary(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
    ) -> Vec<ChatMessage> {
        if turn.borrow().source_retired {
            return Vec::new();
        }
        let context = self.session_update_context(session);
        let rows = self.0.converter.finish_prompt(&context);
        let messages: Vec<ChatMessage> = rows.iter().map(|row| row.value.clone()).collect();
        self.publish_sourced_messages(turn, rows);
        messages
    }

    pub(super) fn publish_messages(
        &self,
        turn: &TurnRef,
        messages: impl IntoIterator<Item = ChatMessage>,
    ) {
        self.publish_sourced_messages(turn, messages.into_iter().map(NativeSourced::new));
    }

    pub(super) fn publish_sourced_messages(
        &self,
        turn: &TurnRef,
        messages: impl IntoIterator<Item = NativeSourced<ChatMessage>>,
    ) {
        for message in messages {
            self.publish_turn_event(
                turn,
                AgentRuntimeEvent::Rows {
                    rows: runtime_rows([message]),
                },
            );
        }
    }

    pub(super) fn publish_error(&self, turn: &TurnRef, message: &str) {
        self.publish_messages(
            turn,
            [ChatMessage::Error(ErrorMessage {
                timestamp: self.timestamp(),
                content: message.to_owned(),
            })],
        );
    }

    pub(super) fn flush_before_runtime_row(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        boundary: AcpRuntimeBoundary,
    ) {
        if can_route_source(session, turn) {
            self.publish_messages(
                turn,
                self.0
                    .converter
                    .flush_pending(&self.session_update_context(session), &boundary),
            );
        }
    }

    pub(super) fn publish_turn_event(&self, turn: &TurnRef, event: AgentRuntimeEvent) {
        let publish = {
            let turn = turn.borrow();
            if turn.source_retired {
                return;
            }
            Rc::clone(&turn.operation.publish)
        };
        let event_type = runtime_event_type(&event);
        if let Err(report) = contain_sync("acp.publish", || publish(event)) {
            let session = turn
                .try_borrow()
                .ok()
                .and_then(|turn| turn.session.upgrade());
            let [agent, session] = self.log_context(session.as_ref());
            let context = [
                agent,
                session,
                ("eventType", Value::String(event_type.to_owned())),
            ];
            let message = "ACP publisher rejected an event.";
            match &self.0.logger {
                Some(logger) => report.warn_agent(logger.as_ref(), message, &context),
                None => report.log_with(&create_logger("acp:runtime"), message, &context),
            }
        }
    }

    pub(super) fn announce_steerable(&self, session: &SessionRef, turn: &TurnRef) {
        if self.steer_rejection(session, turn).is_none() {
            self.publish_turn_event(turn, AgentRuntimeEvent::Steerable);
        }
    }
}
