use super::*;

impl PiRpcRuntime {
    pub(super) async fn dispatch_prompt(
        &self,
        session: &Session,
        request: &PiExecutionRequest,
        prompt: PreparedPiRpcPrompt<'_>,
    ) -> ExecutorResult<PiPromptDispatch> {
        let client = session
            .borrow()
            .client
            .clone()
            .ok_or("Pi session has no RPC client")?;
        let (settle_tx, settle) = oneshot::channel();
        let turn = Rc::new(RefCell::new(PiActiveTurn {
            operation: request.operation.clone(),
            bound: false,
            dialogs: Default::default(),
            notices: Default::default(),
            stop_requested: false,
            pending_steer_confirmations: Vec::new(),
            settlement: Settlement::Running,
            completion: Completion::Pending,
            failure_message: None,
            final_response: None,
            steering_queue: Vec::new(),
            follow_up_queue: Vec::new(),
            settle: Some(settle_tx),
        }));
        let mut prompt_frame = command("prompt", [("message", json!(prompt.message))]);
        if !prompt.images.is_empty() {
            prompt_frame.insert("images".to_owned(), serde_json::to_value(prompt.images)?);
        }
        assert_pi_execution_open(request)?;
        client
            .check_stdout()
            .map_err(|error| provider_failure(error.to_string()))?;
        session.borrow_mut().mode = request.permission_mode;
        mark_pi_execution_started(request).await?;
        client
            .check_stdout()
            .map_err(|error| provider_failure(error.to_string()))?;
        let generation = {
            let mut session = session.borrow_mut();
            if !session.ready {
                return Err(provider_failure("Pi permission extension unavailable").into());
            }
            session.turn = Some(turn.clone());
            session.state = SessionState::Prompting;
            session.start_time = self.now();
            session.last_activity_at = session.start_time;
            session.generation
        };
        let response = client.send_unbounded(
            prompt_frame,
            Some(Box::new({
                let runtime = self.clone();
                let session = session.clone();
                let turn = turn.clone();
                move |response| {
                    if session.borrow().generation != generation
                        || turn.borrow().completion != Completion::Pending
                    {
                        return Ok(());
                    }
                    runtime.accept_prompt(&session, &turn, response)
                }
            })),
        );
        let (accepted_tx, accepted) = oneshot::channel();
        let runtime = self.clone();
        let session = session.clone();
        tokio::task::spawn_local(async move {
            let result = runtime
                .await_prompt_acceptance(&session, &turn, generation, response.await)
                .await;
            let _ = accepted_tx.send(result);
        });
        Ok(PiPromptDispatch { accepted, settle })
    }

    async fn await_prompt_acceptance(
        &self,
        session: &Session,
        turn: &Turn,
        generation: u64,
        response: ExecutorResult<PiRpcResponse>,
    ) -> ExecutorResult<()> {
        let Err(error) = response else {
            return Ok(());
        };
        let exited = session
            .borrow()
            .process
            .as_ref()
            .and_then(|process| *process.exit_receiver().borrow());
        if let Some(code) = exited {
            self.handle_exit(session, generation, code);
        }
        let completion = turn.borrow().completion;
        match completion {
            Completion::Stopped => Ok(()),
            Completion::Shutdown => {
                Err(abort_error_with_message("Pi turn stopped during shutdown").into())
            }
            Completion::Failed => Err(provider_failure(
                turn.borrow()
                    .failure_message
                    .clone()
                    .unwrap_or_else(|| error.to_string()),
            )
            .into()),
            _ => {
                let message = error.to_string();
                self.complete_turn(
                    session,
                    turn,
                    Completion::Failed,
                    Some(format!("Pi rejected the turn: {message}")),
                );
                self.retire_in_background(session, "prompt rejected", PiRetireOptions::default());
                Err(provider_failure(message).into())
            }
        }
    }

    fn accept_prompt(
        &self,
        session: &Session,
        turn: &Turn,
        response: &PiRpcResponse,
    ) -> ExecutorResult<()> {
        let accepted = (|| {
            let disposition = pi_input_disposition(response, PiInputCommand::Prompt)?;
            let native_run_open = session.borrow().native_run_open;
            if disposition == PiInputDisposition::Queued
                || (disposition == PiInputDisposition::Started && native_run_open)
            {
                return Err(PiRpcTransportError::new(
                    "Pi accepted a prompt into an unexpected native run",
                    true,
                ));
            }
            if disposition == PiInputDisposition::Handled && !native_run_open {
                self.finish_settle(session);
                return Ok(false);
            }
            turn.borrow_mut().bound = true;
            session.borrow_mut().state = SessionState::Active;
            Ok(true)
        })();
        match accepted {
            Ok(true) => self.publish(session, turn, AgentRuntimeEvent::Steerable),
            Ok(false) => {}
            Err(error) => {
                self.complete_turn(session, turn, Completion::Failed, Some(error.to_string()));
                self.retire_in_background(
                    session,
                    "invalid prompt acceptance",
                    PiRetireOptions::default(),
                );
                return Err(error.into());
            }
        }
        Ok(())
    }
}
