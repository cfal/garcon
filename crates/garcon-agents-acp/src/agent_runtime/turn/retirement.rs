use super::*;

impl AcpAgentRuntime {
    pub(in crate::agent_runtime) fn retire_superseded_chat_sessions(&self, current: &SessionRef) {
        let chat_id = current.borrow().chat_id.clone();
        for session in self.sessions() {
            if !Rc::ptr_eq(current, &session) && session.borrow().chat_id == chat_id {
                self.retire_session(&session, AcpRetireReason::SessionComplete, false);
            }
        }
    }

    pub(super) fn retire_turn_source(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        reason: AcpRetireReason,
    ) {
        if turn.borrow().source_retired {
            return;
        }
        self.cancel_permissions_for_turn(session, turn, reason);
        let subscriptions = {
            let mut turn = turn.borrow_mut();
            turn.source_retired = true;
            mem::take(&mut turn.source_subscriptions)
        };
        drop(subscriptions);
        let mut session = session.borrow_mut();
        if same_turn(&session.source_turn, turn) {
            session.source_turn = None;
        }
    }

    pub(super) fn cancel_open_interaction(&self, session: &SessionRef, turn: &TurnRef) {
        let waiting = {
            let turn = turn.borrow();
            !turn.completed && !turn.aborted && !turn.pending_permissions.is_empty()
        };
        if !waiting || self.0.policy.abort_strategy != AcpAbortStrategy::Cancel {
            return;
        }
        let (id, client) = session_client(session);
        if client.is_connected() {
            self.cancel_session(&id, &client);
        }
    }

    pub(in crate::agent_runtime) fn retire_session(
        &self,
        session: &SessionRef,
        reason: AcpRetireReason,
        process_exited: bool,
    ) {
        let (id, client, turns, exit_subscription) = {
            let mut current = session.borrow_mut();
            if current.retired {
                return;
            }
            current.retired = true;
            current.last_activity_at = self.0.clock.now_ms();
            let mut turns: Vec<TurnRef> = Vec::new();
            for turn in [
                &current.active_turn,
                &current.source_turn,
                &current.pending_turn,
            ]
            .into_iter()
            .flatten()
            {
                if !turns.iter().any(|known| Rc::ptr_eq(known, turn)) {
                    turns.push(Rc::clone(turn));
                }
            }
            (
                current.id.clone(),
                Rc::clone(&current.client),
                turns,
                current.exit_subscription.take(),
            )
        };
        drop(exit_subscription);
        for turn in turns {
            self.cancel_open_interaction(session, &turn);
            if can_route_source(session, &turn) {
                self.0.converter.take_turn_failure(&id);
                self.emit_flushed_messages(session, &turn);
            }
            if reason == AcpRetireReason::Aborted
                || (!process_exited && same_turn(&session.borrow().pending_turn, &turn))
            {
                turn.borrow_mut().aborted = true;
            }
            self.complete_turn(session, &turn);
            self.retire_turn_source(session, &turn, reason);
        }
        if self
            .session(&id)
            .is_some_and(|owner| Rc::ptr_eq(&owner, session))
        {
            self.0.state.borrow_mut().sessions.shift_remove(&id);
            self.0.converter.release_session(&id);
        }
        client.close();
    }
}
