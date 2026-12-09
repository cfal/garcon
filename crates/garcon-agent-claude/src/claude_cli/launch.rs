//! Spawns Claude CLI processes and starts or resumes their sessions.

use super::*;

impl ClaudeCli {
    #[cfg(all(test, unix))]
    pub(super) async fn spawn_cli(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        options: ClaudeSessionOptions,
        resume: bool,
        on_message: Rc<ClaudeStreamHandler>,
    ) -> ExecutorResult<()> {
        self.spawn_cli_with_version(session, options, resume, None, on_message)
            .await
    }

    async fn spawn_cli_with_version(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        options: ClaudeSessionOptions,
        resume: bool,
        version: Option<CliVersion>,
        on_message: Rc<ClaudeStreamHandler>,
    ) -> ExecutorResult<()> {
        let prior_retirement = session.retirement.borrow().clone();
        if let Some(prior) = prior_retirement {
            prior.as_ref().clone().await?;
        }
        self.retirements.wait(&session.id, &session.chat_id).await?;
        if self.shutting_down.get()
            || !self
                .session(&session.id)
                .is_some_and(|current| Rc::ptr_eq(&current, session))
        {
            return Err("Claude session ended before its process could start".into());
        }
        if session.process.borrow().is_some() {
            return Err(format!("Claude session {} already has a process", session.id).into());
        }
        let executable = (self.executable)()?;
        let args = build_claude_cli_args(ClaudeCliArgOptions {
            model: Some(&options.model),
            permission_mode: Some(options.permission_mode),
            thinking_mode: Some(options.thinking_mode),
            session_id: (!resume).then_some(session.id.as_str()),
            resume_session_id: resume.then_some(session.id.as_str()),
            stream_json: true,
            ..Default::default()
        })?;
        if let Some(version) = version {
            let fields = cli_log_fields([
                ("binary", json!(executable.to_string_lossy())),
                ("chatId", json!(session.chat_id)),
                ("sessionId", json!(session_log_id(&session.id))),
                ("resumed", json!(resume)),
                (
                    "cliVersion",
                    json!(version.map(Number::to_js_string).join(".")),
                ),
            ]);
            self.logger.info("Spawning Claude CLI", Some(&fields));
        }
        let mut environment = build_claude_cli_environment(
            &options.model,
            std::env::vars_os(),
            options
                .env_overrides
                .iter()
                .flatten()
                .map(|(key, value)| (key.into(), value.into())),
        )?;
        environment.insert("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS".into(), "1".into());
        let process = spawn_claude_subprocess(ClaudeProcessOptions {
            executable,
            arguments: args.into_iter().map(OsString::from).collect(),
            cwd: options.project_path.clone().into(),
            environment,
        })
        .await?;
        session
            .provider_state
            .set(ClaudeProviderSessionState::Unknown);
        session.background_task_count.set(0);
        session.unowned_provider_activity.set(false);
        session.current_thinking_mode.set(options.thinking_mode);
        session
            .current_claude_thinking_mode
            .set(normalize_claude_thinking_mode_for_state(
                options.claude_thinking_mode,
            ));
        session.current_model.replace(options.model.clone());
        session
            .current_env_overrides
            .replace(options.env_overrides.clone());
        session.options.replace(options);

        let pid = process.pid;
        let identity = Rc::new(());
        let current = {
            let runtime = Rc::downgrade(self);
            let session = Rc::downgrade(session);
            let identity = identity.clone();
            move || {
                runtime
                    .upgrade()
                    .zip(session.upgrade())
                    .filter(|(_, session)| session.is_current_process(&identity))
            }
        };
        let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
            process,
            logger: self.logger.clone(),
            session_id: session.id.clone(),
            on_message: Rc::new({
                let current = current.clone();
                move |message| {
                    if let Some((runtime, session)) = current()
                        && runtime
                            .session(&session.id)
                            .is_some_and(|registered| Rc::ptr_eq(&registered, &session))
                        && !is_claude_subagent_content(message.as_value())
                        && !runtime.on_control_or_lifecycle(&session, message.as_value())
                    {
                        on_message(&session, message);
                    }
                }
            }),
            on_failure: Rc::new({
                let current = current.clone();
                move |failure| {
                    if let Some((runtime, session)) = current() {
                        runtime.handle_transport_failure(&session, failure);
                    }
                }
            }),
            on_eof: Rc::new({
                let current = current.clone();
                move || {
                    if let Some((runtime, session)) = current() {
                        runtime.handle_stdout_eof(&session);
                    }
                }
            }),
            on_exit: Rc::new({
                let runtime = Rc::downgrade(self);
                let session = Rc::downgrade(session);
                let identity = identity.clone();
                move |exit| {
                    if let Some((runtime, session)) = runtime.upgrade().zip(session.upgrade()) {
                        let current = session.is_current_process(&identity);
                        runtime.log_process_exit(&session, pid, &exit, current);
                        if current {
                            runtime.handle_process_exit(&session, exit.exit_code);
                        }
                    }
                }
            }),
            max_stdout_frame_bytes: None,
        });
        session.process.replace(Some(ClaudeSessionProcess {
            identity: identity.clone(),
            transport,
        }));
        let started_at = Instant::now();
        let initialize = self
            .control
            .request(
                &session.id,
                json!({"subtype":"initialize"}).into(),
                ClaudeControlRequestOptions {
                    timeout: Some(CLAUDE_INITIALIZE_TIMEOUT),
                    ..Default::default()
                },
            )
            .await;
        match initialize {
            Ok(response) => {
                let details = cli_log_fields([
                    ("chatId", json!(session.chat_id)),
                    ("sessionId", json!(session_log_id(&session.id))),
                    ("processId", json!(pid)),
                    ("durationMs", json!(started_at.elapsed().as_millis())),
                    (
                        "commandCount",
                        json!(response["commands"].as_array().map_or(0, Vec::len)),
                    ),
                ]);
                self.logger
                    .info("Claude CLI control protocol initialized", Some(&details));
                Ok(())
            }
            Err(error) => {
                if session.is_current_process(&identity)
                    && let Some(retirement) = self.retire_session_process(session)?
                {
                    retirement.as_ref().clone().await?;
                }
                Err(error)
            }
        }
    }

    pub(super) async fn spawn_registered_cli(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        options: ClaudeSessionOptions,
        resume: bool,
        version: CliVersion,
    ) -> ExecutorResult<()> {
        let logger = self.logger.clone();
        self.spawn_cli_with_version(
            session,
            options,
            resume,
            Some(version),
            Rc::new(move |_, message| {
                if message["type"] == "system" {
                    return;
                }
                let fields = message
                    .get("type")
                    .cloned()
                    .map(|kind| IndexMap::from([("messageType".into(), kind.into())]));
                logger.info(
                    "Claude CLI emitted an unrecognized message type",
                    fields.as_ref(),
                );
            }),
        )
        .await
    }

    pub async fn start_claude_cli_session(
        self: &Rc<Self>,
        request: ClaudeStartRequest,
    ) -> ExecutorResult<String> {
        let ClaudeStartRequest {
            execution,
            agent_session_id,
            on_session_activated,
        } = request;
        let admission = execution.execution_admission.as_deref();
        assert_claude_execution_open(admission)?;
        if self.shutting_down.get() {
            return Err("Claude runtime is shutting down".into());
        }
        resolve_claude_model(&execution.model)?;
        if execution.chat_id.is_empty() {
            return Err("chatId is required when starting a Claude session".into());
        }
        if agent_session_id.is_empty() {
            return Err("agentSessionId is required when starting a Claude session".into());
        }

        let options = execution.session_options(&agent_session_id);
        let session = Rc::new(ClaudeRunningSession::new(options.clone()));
        session
            .initialization
            .replace(Some(CancellationToken::new()));
        let active_turn = self.begin_turn(&session, execution.operation)?;
        let previous = self.register_session(session.clone());
        let version = async {
            if let Some(previous) = previous {
                self.retire_session(&previous).await?;
            }
            if self.shutting_down.get() {
                return Err("Claude runtime is shutting down".into());
            }
            if !self.is_current_session(&session) {
                return Ok(None);
            }
            if let Some(activate) = on_session_activated {
                activate();
            }
            let compatible = self
                .version_probe
                .assert_compatible(&(self.executable)()?)
                .await;
            // A cached compatibility result must not launch a CLI in the caller's poll.
            microtask_hop().await;
            compatible.map(Some)
        }
        .await;
        let version = match version {
            Ok(Some(version)) if self.is_current_session(&session) => version,
            Ok(_) => return Ok(agent_session_id),
            Err(error) => {
                if self.is_current_session(&session) {
                    session.active_turn.take();
                    active_turn.finish();
                    self.sessions.borrow_mut().shift_remove(&agent_session_id);
                }
                complete_session_initialization(&session);
                return Err(error);
            }
        };

        let mut prepared = None;
        let mut result = async {
            assert_claude_execution_open(admission)?;
            self.spawn_registered_cli(&session, options, false, version)
                .await?;
            assert_claude_execution_open(admission)?;
            let attachments = prepared.insert(
                self.prepare_attachments(&execution.command, &execution.images)
                    .await?,
            );
            if let Some(admission) = admission {
                admission.mark_started().await?;
            }
            self.send_user_message(&session, &active_turn, attachments)
                .await?;
            complete_session_initialization(&session);
            active_turn.completion().await;
            Ok(())
        }
        .await;
        if result.is_err() && self.is_current_session(&session) {
            match self.retire_session(&session).await {
                Ok(()) => {
                    if self.is_current_session(&session) {
                        self.sessions.borrow_mut().shift_remove(&agent_session_id);
                    }
                }
                Err(retirement) => result = Err(retirement),
            }
        }
        complete_session_initialization(&session);
        if let Some(prepared) = prepared {
            prepared.cleanup().await;
        }
        result.map(|()| agent_session_id)
    }
}
