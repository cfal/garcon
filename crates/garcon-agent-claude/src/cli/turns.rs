use garcon_interface::resources::ExecutorCallOptions;

use super::{launch::RegisteredLaunch, *};
use crate::cli_control::{ClaudeControlRefusal, DEFAULT_CONTROL_TIMEOUT};

impl ClaudeCli {
    pub(crate) async fn run_claude_turn(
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
            .and_then(|session| session.initialization());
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
            .active_turn()
            .filter(|turn| turn.protocol.borrow().abort_requested());
        if let Some(turn) = aborting {
            turn.completion().await;
            assert_claude_execution_open(admission)?;
        }
        if session.has_turn_or_resume_owner() {
            return Err(
                format!("Claude session {agent_session_id} already has an active turn").into(),
            );
        }
        let owner = Rc::new(());
        session.claim_resume(owner.clone());
        let is_resume_owner = || session.is_resume_owner(&owner);
        let spawned_process = Cell::new(None);
        let mut owned_turn = None;
        let mut prepared = None;
        let mut result = async {
            if execution.chat_id != session.chat_id {
                return Err("Chat ID mismatch".into());
            }
            session.replace_native_session(execution.native_session.clone());
            let desired_options = merge_claude_session_options(&session.options(), options);
            resolve_claude_model(&desired_options.model)?;
            let mut pending_options = desired_options.clone();
            pending_options.permission_mode = session.current_permission_mode();
            session.set_options(pending_options);
            session.touch(Instant::now());

            let permission_mode = desired_options.permission_mode;
            let thinking_mode =
                normalize_claude_thinking_mode_for_state(desired_options.claude_thinking_mode);
            let env_changed = env_overrides_changed(
                session.current_env_overrides().as_ref(),
                desired_options.env_overrides.as_ref(),
            );
            let needs_retirement = session.has_process()
                && (desired_options.thinking_mode != session.current_thinking_mode()
                    || thinking_mode != session.current_claude_thinking_mode()
                    || session.requires_permission_restart(permission_mode)
                    || env_changed);
            if needs_retirement {
                self.wait_for_session_retirement(&session).await?;
            }

            let retire = || self.wait_for_session_retirement(&session).boxed_local();
            let spawn = || {
                async {
                    let proxy = execution.proxy.resolve_for_admission(admission).await?;
                    let identity = self
                        .spawn_registered_cli(
                            &session,
                            desired_options.clone(),
                            true,
                            RegisteredLaunch {
                                version,
                                proxy,
                                admission,
                                native_fork: None,
                            },
                        )
                        .await?;
                    spawned_process.set(Some(identity));
                    Ok(())
                }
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

            if !session.has_installed_permission_mode(permission_mode) {
                self.set_internal_permission_mode(
                    &session,
                    permission_mode,
                    admission.map(|admission| ExecutorCallOptions {
                        signal: Some(admission.signal().clone()),
                        ..Default::default()
                    }),
                )
                .await?;
            }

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
        if result.is_err() {
            let retirement = match &owned_turn {
                Some(turn) if session.is_current_turn(turn) => self.retire_session(&session).await,
                None if is_resume_owner()
                    && self.is_current_session(&session)
                    && spawned_process
                        .take()
                        .is_some_and(|identity| session.is_current_process(&identity)) =>
                {
                    self.wait_for_session_retirement(&session).await
                }
                _ => Ok(()),
            };
            if let Err(error) = retirement {
                result = Err(error);
            }
        }
        if is_resume_owner() {
            session.release_resume_owner();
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
            .and_then(|session| session.process())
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

    pub(crate) async fn prepare_claude_project_path_update(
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
            .is_some_and(|session| session.has_active_turn())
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

    pub(crate) async fn set_internal_permission_mode(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        mode: PermissionMode,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let unknown = |message| {
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::OUTCOME_UNKNOWN,
                message,
                false,
                None,
            )
        };
        if !self.is_current_session(session) || self.shutting_down.get() {
            return Err(
                unknown("Claude session changed before permission update".to_owned()).into(),
            );
        }
        let signal = options.as_ref().and_then(|options| options.signal.clone());
        if let Some(signal) = &signal {
            crate::execution::check_signal(signal)?;
        }
        let suspending_bypass = !mode.is_bypass()
            && session.current_permission_mode().is_bypass()
            && session.has_process();
        if suspending_bypass {
            session.suspend_bypass();
        }
        if !session.has_active_turn() && session.requires_permission_restart(mode) {
            self.retire_process_in_background(session);
        } else if let Some(process) = session.process() {
            let provider_mode = provider_startup_permission_mode(Some(mode));
            let update = session.begin_permission_update(mode);
            let timeout = options
                .and_then(|options| options.timeout_ms)
                .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
                .map(|timeout| timeout.min(DEFAULT_CONTROL_TIMEOUT));
            let reply = self
                .control
                .request(
                    &session.id,
                    json!({"subtype":"set_permission_mode", "mode":provider_mode}).into(),
                    ClaudeControlRequestOptions {
                        signal,
                        timeout,
                        ..Default::default()
                    },
                )
                .await;
            if !self.is_current_session(session)
                || !session.is_current_process(&process.identity)
                || self.shutting_down.get()
            {
                return Err(
                    unknown("Claude process changed during permission update".to_owned()).into(),
                );
            }
            if !session.is_latest_permission_update(&update) {
                return Err(unknown(
                    "A newer Claude permission update replaced this one".to_owned(),
                )
                .into());
            }
            let failure = match reply {
                Ok(response)
                    if response["mode"] == json!(provider_mode)
                        || (provider_mode == PermissionMode::Default
                            && response["mode"] == "manual") =>
                {
                    None
                }
                Ok(_) => Some("Claude did not confirm the requested permission mode".to_owned()),
                Err(error) if error.is::<ClaudeControlRefusal>() => {
                    let retire = mode != PermissionMode::BypassPermissions
                        && session.may_run_in_native_bypass();
                    if retire {
                        self.terminate_failed_process(session, &error.to_string());
                    }
                    if retire || suspending_bypass {
                        return Err(unknown(error.to_string()).into());
                    }
                    return Err(AgentIntegrationError::new(
                        AgentIntegrationErrorCode::INVALID_SETTINGS,
                        error.to_string(),
                        false,
                        None,
                    )
                    .into());
                }
                Err(error) => Some(error.to_string()),
            };
            if let Some(message) = failure {
                self.terminate_failed_process(session, &message);
                return Err(unknown(message).into());
            }
        }
        session.set_current_permission_mode(mode);
        session.update_options(|options| options.permission_mode = mode);
        Ok(())
    }

    pub(crate) fn set_internal_thinking_mode(self: &Rc<Self>, id: &str, mode: ThinkingMode) {
        let Some(session) = self.session(id) else {
            return;
        };
        session.update_options(|options| options.thinking_mode = mode);
        if session.has_process()
            && !session.has_active_turn()
            && mode != session.current_thinking_mode()
        {
            self.retire_process_in_background(&session);
        }
    }

    pub(crate) fn set_internal_claude_thinking_mode(
        self: &Rc<Self>,
        id: &str,
        mode: ClaudeThinkingMode,
    ) {
        let Some(session) = self.session(id) else {
            return;
        };
        session.update_options(|options| options.claude_thinking_mode = Some(mode));
        if session.has_process()
            && !session.has_active_turn()
            && mode != session.current_claude_thinking_mode()
        {
            self.retire_process_in_background(&session);
        }
    }

    pub(crate) fn fail_claude_internal_session(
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
