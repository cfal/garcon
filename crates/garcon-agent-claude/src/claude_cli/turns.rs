//! Runs user turns and applies session setting changes.

use super::*;

impl ClaudeCli {
    pub async fn run_claude_turn(
        self: &Rc<Self>,
        request: ClaudeResumeRequest,
    ) -> ExecutorResult<()> {
        let ClaudeResumeRequest {
            execution,
            agent_session_id,
        } = request;
        let admission = execution.execution_admission.as_deref();
        assert_claude_execution_open(admission)?;
        resolve_claude_model(&execution.model)?;
        if agent_session_id.is_empty() {
            return Err("Cannot resume without session ID".into());
        }
        if execution.chat_id.is_empty() {
            return Err("Cannot resume without chat ID".into());
        }
        let version = self
            .version_probe
            .assert_compatible(&(self.executable)()?)
            .await?;
        assert_claude_execution_open(admission)?;
        if self.shutting_down.get() {
            return Err("Claude runtime is shutting down".into());
        }

        let options = execution.session_options(&agent_session_id);
        let mut session = self.session(&agent_session_id);
        let initialization = session
            .as_ref()
            .and_then(|session| session.initialization.borrow().clone());
        if let Some(initialization) = initialization {
            initialization.cancelled().await;
            session = self.session(&agent_session_id);
        }
        if self.shutting_down.get() {
            return Err("Claude runtime is shutting down".into());
        }
        let session = session.unwrap_or_else(|| {
            let session = Rc::new(ClaudeRunningSession::new(options.clone()));
            self.register_session(session.clone());
            session
        });
        let aborting = session
            .active_turn
            .borrow()
            .clone()
            .filter(|turn| turn.protocol.borrow().abort_requested());
        if let Some(turn) = aborting {
            turn.completion().await;
            assert_claude_execution_open(admission)?;
        }
        if session.active_turn.borrow().is_some() || session.resume_owner.borrow().is_some() {
            return Err(
                format!("Claude session {agent_session_id} already has an active turn").into(),
            );
        }
        let owner = Rc::new(());
        session.resume_owner.replace(Some(owner.clone()));
        let is_resume_owner = || {
            session
                .resume_owner
                .borrow()
                .as_ref()
                .is_some_and(|current| Rc::ptr_eq(current, &owner))
        };
        let mut owned_turn = None;
        let mut prepared = None;
        let mut result = async {
            if execution.chat_id != session.chat_id {
                return Err("Chat ID mismatch".into());
            }
            let desired_options = merge_claude_session_options(&session.options.borrow(), options);
            resolve_claude_model(&desired_options.model)?;
            session.options.replace(desired_options.clone());
            session.last_activity_at.set(Instant::now());

            let permission_mode = desired_options.permission_mode;
            let previous_mode = if session.process.borrow().is_some() {
                provider_startup_permission_mode(Some(session.current_permission_mode.get()))
            } else {
                PermissionMode::Default
            };
            let desired_mode = provider_startup_permission_mode(Some(permission_mode));
            let permission_startup_changed = previous_mode != desired_mode
                && [previous_mode, desired_mode].contains(&PermissionMode::BypassPermissions);
            let thinking_mode =
                normalize_claude_thinking_mode_for_state(desired_options.claude_thinking_mode);
            let env_changed = env_overrides_changed(
                session.current_env_overrides.borrow().as_ref(),
                desired_options.env_overrides.as_ref(),
            );
            let needs_retirement = session.process.borrow().is_some()
                && (desired_options.thinking_mode != session.current_thinking_mode.get()
                    || thinking_mode != session.current_claude_thinking_mode.get()
                    || permission_startup_changed
                    || env_changed);
            if needs_retirement {
                self.wait_for_session_retirement(&session).await?;
            }

            let retire = || self.wait_for_session_retirement(&session).boxed_local();
            let spawn = || {
                self.spawn_registered_cli(&session, desired_options.clone(), true, version)
                    .boxed_local()
            };
            configure_claude_session_model(
                &session,
                &desired_options.model,
                ClaudeSessionModelOptions {
                    execution_admission: admission,
                    control_broker: &self.control,
                    logger: self.logger.as_ref(),
                    is_current_session: &|| {
                        !self.shutting_down.get()
                            && self.is_current_session(&session)
                            && is_resume_owner()
                    },
                    retire_process: &retire,
                    resume_process: &spawn,
                },
            )
            .await?;

            if permission_mode != session.current_permission_mode.get() {
                self.set_internal_permission_mode(&agent_session_id, permission_mode);
            }
            session.current_permission_mode.set(permission_mode);

            assert_claude_execution_open(admission)?;
            let turn = owned_turn.insert(self.begin_turn(&session, execution.operation)?);
            let attachments = prepared.insert(
                self.prepare_attachments(&execution.command, &execution.images)
                    .await?,
            );
            if let Some(admission) = admission {
                admission.mark_started().await?;
            }
            self.send_user_message(&session, turn, attachments).await?;
            turn.completion().await;
            Ok(())
        }
        .await;
        if result.is_err()
            && owned_turn
                .as_ref()
                .is_some_and(|turn| session.is_current_turn(turn))
            && let Err(retirement) = self.retire_session(&session).await
        {
            result = Err(retirement);
        }
        if is_resume_owner() {
            session.resume_owner.take();
        }
        if let Some(prepared) = prepared {
            prepared.cleanup().await;
        }
        result
    }

    pub(super) async fn prepare_attachments<'a>(
        &self,
        command: &str,
        images: &'a [AgentAttachment],
    ) -> ExecutorResult<MaterializedClaudeDiskAttachments<'a>> {
        if self.shutting_down.get() {
            return Err("Claude runtime is shutting down".into());
        }
        materialize_claude_disk_attachments(command, images, Some(&self.attachment_directories))
            .await
    }

    pub(super) async fn send_user_message(
        &self,
        session: &ClaudeRunningSession,
        turn: &ClaudeActiveTurn,
        prepared: &MaterializedClaudeDiskAttachments<'_>,
    ) -> ExecutorResult<()> {
        let input_uuid = turn.protocol.borrow().input_uuid.clone();
        let content =
            build_claude_initial_user_content(&prepared.command, &prepared.inline_attachments)?;
        let frame = build_claude_user_input_frame(ClaudeUserInputFrameOptions {
            content: &content,
            session_id: &session.id,
            uuid: &input_uuid,
            priority: None,
        })?;
        let process = self
            .session(&session.id)
            .and_then(|session| session.process.borrow().clone())
            .ok_or_else(|| format!("Claude session {} has no writable process", session.id))?;
        process
            .transport
            .write_line(frame, Default::default())
            .await
    }

    pub(super) fn is_current_session(&self, session: &Rc<ClaudeRunningSession>) -> bool {
        self.session(&session.id)
            .is_some_and(|current| Rc::ptr_eq(&current, session))
    }

    pub async fn prepare_claude_project_path_update(
        &self,
        request: ClaudeProjectPathUpdate,
    ) -> ExecutorResult<()> {
        let Some(id) = request
            .agent_session_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            return Ok(());
        };
        let busy = |message| {
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::SESSION_BUSY,
                message,
                false,
                None,
            )
        };
        let session = self.session(id);
        if session
            .as_ref()
            .is_some_and(|session| session.chat_id != request.chat_id)
        {
            return Err(busy("Chat ID mismatch").into());
        }
        if session
            .as_ref()
            .is_some_and(|session| session.active_turn.borrow().is_some())
        {
            return Err(busy("Cannot update project path while Claude is running").into());
        }
        if self
            .pending_permissions
            .borrow()
            .iter()
            .any(|pending| pending.agent_session_id == id)
        {
            return Err(
                busy("Cannot update project path while Claude is waiting for permission").into(),
            );
        }
        if let Some(session) = session {
            self.wait_for_session_retirement(&session).await?;
        }
        self.retirements.wait(id, &request.chat_id).await
    }

    pub fn set_internal_permission_mode(&self, id: &str, mode: PermissionMode) {
        let Some(session) = self.session(id) else {
            return;
        };
        session.current_permission_mode.set(mode);
        session.options.borrow_mut().permission_mode = mode;
        if session.process.borrow().is_some() {
            let provider_mode = provider_startup_permission_mode(Some(mode));
            let update = self.control.request(
                id,
                json!({"subtype":"set_permission_mode", "mode":provider_mode}).into(),
                Default::default(),
            );
            let logger = self.logger.clone();
            let session_id = session_log_id(id);
            tokio::task::spawn_local(async move {
                if let Err(error) = update.await {
                    let fields = cli_log_fields([
                        ("sessionId", json!(session_id)),
                        ("error", json!(error.to_string())),
                    ]);
                    logger.warn("Claude CLI permission-mode update failed", Some(&fields));
                }
            });
        }
    }

    pub fn set_internal_thinking_mode(self: &Rc<Self>, id: &str, mode: ThinkingMode) {
        let Some(session) = self.session(id) else {
            return;
        };
        session.options.borrow_mut().thinking_mode = mode;
        if session.process.borrow().is_some()
            && session.active_turn.borrow().is_none()
            && mode != session.current_thinking_mode.get()
        {
            self.retire_process_in_background(&session);
        }
    }

    pub fn set_internal_claude_thinking_mode(self: &Rc<Self>, id: &str, mode: ClaudeThinkingMode) {
        let Some(session) = self.session(id) else {
            return;
        };
        session.options.borrow_mut().claude_thinking_mode = Some(mode);
        if session.process.borrow().is_some()
            && session.active_turn.borrow().is_none()
            && mode != session.current_claude_thinking_mode.get()
        {
            self.retire_process_in_background(&session);
        }
    }

    pub fn fail_claude_internal_session(
        self: &Rc<Self>,
        agent_session_id: &str,
        message: String,
        operation: AgentRuntimeOperation,
    ) {
        if let Some(session) = self.session(agent_session_id) {
            self.fail_session(&session, message);
            self.retire_process_in_background(&session);
        } else {
            let ended = AgentRuntimeEvent::RunEnded {
                run_id: operation.run_id,
                outcome: ProviderRunOutcome::Failed {
                    error: Some(AgentRunFailureDetail {
                        code: "PROVIDER_FAILURE".into(),
                        message: Some(message),
                    }),
                },
                working_directory: None,
            };
            if let Err(report) = contain_sync("claude.turn.publish", || (operation.publish)(ended))
            {
                report.log_agent(
                    self.logger.as_ref(),
                    "Claude publisher rejected a failed start event",
                    &[
                        ("agentSessionId", json!(agent_session_id)),
                        ("eventType", json!("run-ended")),
                    ],
                );
            }
        }
    }
}
