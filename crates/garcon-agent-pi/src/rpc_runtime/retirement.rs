use super::*;

impl PiRpcRuntime {
    pub(super) fn remove_session(&self, session: &Session) {
        self.0
            .live
            .borrow_mut()
            .retain(|live| !Rc::ptr_eq(live, session));
        let id = session.borrow().id.clone();
        let mut sessions = self.0.sessions.borrow_mut();
        if sessions
            .get(&id)
            .is_some_and(|current| Rc::ptr_eq(current, session))
        {
            sessions.shift_remove(&id);
        }
    }

    pub(super) fn retire(
        &self,
        session: &Session,
        reason: &str,
        options: PiRetireOptions,
    ) -> SharedProbe<()> {
        let (turn, client, process) = {
            let mut state = session.borrow_mut();
            if state.state == SessionState::Retiring
                && let Some(exit) = state.exit_promise.clone()
            {
                return exit;
            }
            state.state = SessionState::Retiring;
            state.generation += 1;
            (
                state.turn.clone(),
                state.client.clone(),
                state.process.clone(),
            )
        };
        if let (Some(turn), Some(outcome)) = (turn, options.turn_outcome) {
            self.complete_turn(session, &turn, outcome, options.failure_message);
        }
        if let Some(client) = client {
            client.dispose(reason);
        }
        let task = shared_probe(
            &self.0.retirements,
            &format!("{:p}", Rc::as_ptr(session)),
            {
                let session = session.clone();
                let runtime = self.clone();
                || {
                    async move {
                        if let Some(process) = process {
                            let terminated = terminate_pi_process(&process).await;
                            microtask_hop().await;
                            terminated?;
                        }
                        {
                            let mut state = session.borrow_mut();
                            state.process = None;
                            state.client = None;
                        }
                        runtime.remove_session(&session);
                        Ok(())
                    }
                    .boxed_local()
                }
            },
        );
        session.borrow_mut().exit_promise = Some(task.clone());
        self.0.logger.debug(
            "Pi session retired",
            Some(&fields([
                ("sessionId", json!(utf16::truncate(&session.borrow().id, 8))),
                ("reason", json!(reason)),
            ])),
        );
        task
    }

    pub(super) async fn retire_after_failure(
        &self,
        session: &Session,
        reason: &str,
        error: &dyn std::error::Error,
    ) {
        self.retire_and_log(
            session,
            reason,
            PiRetireOptions {
                turn_outcome: pending_turn(session).map(|_| Completion::Failed),
                failure_message: Some(error.to_string()),
            },
        )
        .await;
    }

    pub(super) async fn retire_and_log(
        &self,
        session: &Session,
        reason: &str,
        options: PiRetireOptions,
    ) {
        if let Err(error) = self.retire(session, reason, options).await {
            self.log_retire_error(session, reason, error.as_ref());
        }
    }

    pub(super) fn retire_in_background(
        &self,
        session: &Session,
        reason: &'static str,
        options: PiRetireOptions,
    ) {
        let task = self.retire(session, reason, options);
        let runtime = self.clone();
        let session = session.clone();
        tokio::task::spawn_local(async move {
            if let Err(error) = task.await {
                runtime.log_retire_error(&session, reason, error.as_ref());
            }
        });
    }

    fn log_retire_error(&self, session: &Session, reason: &str, error: &dyn std::error::Error) {
        self.0.logger.error(
            "Pi session retirement failed",
            Some(&fields([
                ("sessionId", json!(utf16::truncate(&session.borrow().id, 8))),
                ("reason", json!(reason)),
                ("error", json!(error.to_string())),
            ])),
        );
    }
}
