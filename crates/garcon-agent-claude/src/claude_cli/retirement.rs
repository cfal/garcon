//! Releases, purges, aborts and retires session processes, and shuts the runtime down.

use super::*;

impl ClaudeCli {
    pub async fn release_session(
        &self,
        chat_id: &str,
        agent_session_id: Option<&str>,
    ) -> ExecutorResult<()> {
        let Some(id) = agent_session_id.filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let Some(session) = self.session(id) else {
            return self.retirements.wait(id, chat_id).await;
        };
        if session.chat_id != chat_id {
            return Ok(());
        }
        self.sessions.borrow_mut().shift_remove(id);
        session.resume_owner.take();
        self.retire_session(&session).await
    }

    pub fn start_purge_timer(self: &Rc<Self>) {
        let runtime = Rc::downgrade(self);
        self.idle_purger
            .start(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, move || {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                let now = Instant::now();
                let max_age = Duration::from_millis(DEFAULT_IDLE_SESSION_MAX_AGE_MS as u64);
                let mut evicted = Vec::new();
                runtime.sessions.borrow_mut().retain(|_, session| {
                    if session.active_turn.borrow().is_none()
                        && now.duration_since(session.last_activity_at.get()) >= max_age
                    {
                        evicted.push(session.clone());
                        false
                    } else {
                        true
                    }
                });
                for session in evicted {
                    let runtime = runtime.clone();
                    let retirement = runtime.begin_session_retirement(&session);
                    tokio::task::spawn_local(async move {
                        if let Err(error) = await_retirement(retirement).await {
                            let fields = cli_log_fields([
                                ("sessionId", json!(session_log_id(&session.id))),
                                ("error", json!(error.to_string())),
                            ]);
                            runtime
                                .logger
                                .error("Claude idle process retirement failed", Some(&fields));
                        }
                    });
                }
            });
    }

    pub async fn shutdown(&self) -> Result<(), ClaudeExitUnconfirmed> {
        self.shutting_down.set(true);
        self.idle_purger.stop();
        self.control.shutdown("Claude runtime shut down");
        let (version, processes) =
            tokio::join!(self.version_probe.shutdown(), self.drain_processes());
        self.attachment_directories.close();
        self.attachment_directories.wait().await;
        ClaudeExitUnconfirmed::combine(version, processes)
    }

    async fn drain_processes(&self) -> Result<(), ClaudeExitUnconfirmed> {
        let sessions: Vec<_> = self.sessions.borrow().values().cloned().collect();
        let retirements =
            futures::future::join_all(sessions.iter().map(|session| self.retire_session(session)))
                .await;
        for (session, result) in sessions.iter().zip(retirements) {
            if let Err(error) = result {
                let fields = cli_log_fields([
                    ("sessionId", json!(session_log_id(&session.id))),
                    ("error", json!(error.to_string())),
                ]);
                self.logger
                    .error("Claude process shutdown failed", Some(&fields));
            }
        }
        self.sessions.borrow_mut().clear();
        self.pending_permissions.borrow_mut().clear();
        self.retirements.wait_all().await
    }

    pub(super) async fn retire_session(
        &self,
        session: &Rc<ClaudeRunningSession>,
    ) -> ExecutorResult<()> {
        await_retirement(self.begin_session_retirement(session)).await
    }

    fn begin_session_retirement(
        &self,
        session: &Rc<ClaudeRunningSession>,
    ) -> ExecutorResult<Option<Rc<Retirement>>> {
        if let Some(turn) = session.active_turn.take() {
            turn.clear_abort_timer();
            turn.finish();
        }
        complete_session_initialization(session);
        self.cancel_pending_permissions(session);
        self.retire_session_process(session)
    }

    pub(super) async fn wait_for_session_retirement(
        &self,
        session: &Rc<ClaudeRunningSession>,
    ) -> ExecutorResult<()> {
        await_retirement(self.retire_session_process(session)).await
    }

    pub fn retire_process_in_background(self: &Rc<Self>, session: &Rc<ClaudeRunningSession>) {
        match self.retire_session_process(session) {
            Ok(Some(retirement)) => {
                let logger = self.logger.clone();
                let id = session.id.clone();
                let chat_id = session.chat_id.clone();
                tokio::task::spawn_local(async move {
                    if let Err(error) = retirement.as_ref().clone().await {
                        let fields = IndexMap::from_iter([
                            ("chatId".into(), Opaque::from_value(json!(chat_id))),
                            (
                                "sessionId".into(),
                                Opaque::from_value(json!(session_log_id(&id))),
                            ),
                            ("error".into(), Opaque::from_value(json!(error))),
                        ]);
                        logger.error("Claude CLI process retirement failed", Some(&fields));
                    }
                });
            }
            Ok(None) => {}
            Err(error) => self.logger.error(&error.to_string(), None),
        }
    }

    pub fn retire_session_process(
        &self,
        session: &Rc<ClaudeRunningSession>,
    ) -> ExecutorResult<Option<Rc<crate::cli_process_transport::Retirement>>> {
        if let Some(turn) = session.active_turn.borrow().as_ref() {
            turn.clear_abort_timer();
        }
        self.control
            .reject_session(&session.id, "Claude CLI process was retired", None);
        let Some(process) = session.process.take() else {
            return Ok(session.retirement.borrow().clone());
        };
        let exited = Rc::new(process.transport.exited());
        let prior = session.retirement.borrow().clone();
        let retirement = Rc::new(if let Some(prior) = prior {
            let retirement = async move {
                let prior = prior.as_ref().clone().await;
                prior.and(process.transport.retire().await)
            }
            .boxed_local()
            .shared();
            tokio::task::spawn_local(retirement.clone());
            retirement
        } else {
            process.transport.retire()
        });
        session.retirement.replace(Some(retirement.clone()));
        self.retirements
            .track(&session.id, &session.chat_id, exited.clone())?;
        let weak_session = Rc::downgrade(session);
        let guard = retirement.clone();
        tokio::task::spawn_local(async move {
            if exited.as_ref().clone().await.is_ok()
                && let Some(session) = weak_session.upgrade()
                && session
                    .retirement
                    .borrow()
                    .as_ref()
                    .is_some_and(|current| Rc::ptr_eq(current, &guard))
            {
                session.retirement.take();
            }
        });
        Ok(Some(retirement))
    }

    pub async fn abort_session(self: &Rc<Self>, id: &str) -> ExecutorResult<bool> {
        let Some(session) = self.session(id) else {
            return Ok(false);
        };
        let Some(turn) = session.active_turn.borrow().clone() else {
            return Ok(false);
        };
        if session.process.borrow().is_none() {
            return Ok(false);
        }

        turn.protocol.borrow_mut().mark_abort_requested();
        self.arm_abort_fallback(&session, &turn, InterruptFallbackStage::Receipt);
        let cancellation = tokio_util::sync::CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let response = self.control.request(
            id,
            json!({"subtype":"interrupt", "cancel_queued":true}).into(),
            ClaudeControlRequestOptions {
                signal: Some(cancellation),
                ..Default::default()
            },
        );
        let receipt = tokio::select! {
            biased;
            response = response => response,
            () = turn.pre_start_abort_confirmation() => return Ok(true),
            () = turn.completion() => return Ok(false),
        };
        match receipt {
            Ok(receipt) => Ok(handle_claude_interrupt_receipt(
                ClaudeInterruptSession {
                    id,
                    chat_id: &session.chat_id,
                    process_id: session.process_id(),
                    is_current: &|candidate| session.is_current_turn(candidate),
                },
                &turn,
                receipt.as_value(),
                ClaudeInterruptReceiptHandlers {
                    logger: self.logger.as_ref(),
                    finish: &|| self.finish_turn(&session),
                    clear_abort_timer: &|| turn.clear_abort_timer(),
                    arm_completion_fallback: &|| {
                        self.arm_abort_fallback(&session, &turn, InterruptFallbackStage::Completion)
                    },
                    flush_deferred_idle: &|| self.flush_provider_idle(&session, &turn),
                },
            )),
            Err(error) => {
                if !session.is_current_turn(&turn) {
                    return if turn.interrupt_request_failed() {
                        Err(error)
                    } else {
                        Ok(false)
                    };
                }
                self.logger
                    .warn("Claude CLI interrupt request failed", None);
                self.force_abort_process(&session, &turn, "Claude CLI interrupt request failed.");
                Err(error)
            }
        }
    }

    fn force_abort_process(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        turn: &ClaudeActiveTurn,
        reason: &str,
    ) {
        if !session.is_current_turn(turn) {
            return;
        }
        let process = session.process.borrow().clone();
        self.fail_session(session, reason.into());
        if let Some(process) = process {
            if !process.transport.killed() {
                let _ = process.transport.kill(ClaudeProcessSignal::Sigterm);
            }
            self.retire_process_in_background(session);
        }
    }

    fn arm_abort_fallback(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        turn: &Rc<ClaudeActiveTurn>,
        stage: InterruptFallbackStage,
    ) {
        let Some(process) = session.process.borrow().clone() else {
            return;
        };
        let duration = match stage {
            InterruptFallbackStage::Receipt => INTERRUPT_RECEIPT_TIMEOUT,
            InterruptFallbackStage::Completion => INTERRUPT_COMPLETION_TIMEOUT,
        };
        let runtime = Rc::downgrade(self);
        let session = Rc::downgrade(session);
        turn.clear_abort_timer();
        let deadline = Instant::now() + duration;
        let active_turn = Rc::downgrade(turn);
        turn.abort_timer.set(Some(
            tokio::task::spawn_local(async move {
                tokio::time::sleep_until(deadline).await;
                let (Some(runtime), Some(session), Some(turn)) =
                    (runtime.upgrade(), session.upgrade(), active_turn.upgrade())
                else {
                    return;
                };
                turn.abort_timer.take();
                if !session.is_current_process(&process.identity) || process.transport.killed() {
                    return;
                }
                runtime
                    .logger
                    .warn("Claude CLI interrupt was not confirmed", None);
                if matches!(stage, InterruptFallbackStage::Receipt) {
                    turn.mark_interrupt_request_failed();
                    runtime.control.reject_session(
                        &session.id,
                        "Claude CLI interrupt control request timed out",
                        Some("interrupt"),
                    );
                }
                runtime.force_abort_process(
                    &session,
                    &turn,
                    "Claude CLI did not confirm the interrupt.",
                );
            })
            .abort_handle(),
        ));
    }
}
