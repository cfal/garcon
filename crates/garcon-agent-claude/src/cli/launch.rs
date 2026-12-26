use garcon_contract::provider_proxy::ProviderProxyPolicy;

use super::session_file::TRANSCRIPT_HOOK_CALLBACK_ID;
use super::*;

pub(super) struct RegisteredLaunch<'a> {
    pub(super) version: CliVersion,
    pub(super) proxy: ProviderProxyPolicy,
    pub(super) admission: Option<&'a dyn garcon_interface::execution::AgentExecutionAdmission>,
    pub(super) native_fork: Option<crate::native_fork::ClaudeNativeForkPlan>,
}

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
            .map(|_| ())
    }

    async fn spawn_cli_with_version(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        options: ClaudeSessionOptions,
        resume: bool,
        launch: Option<RegisteredLaunch<'_>>,
        on_message: Rc<ClaudeStreamHandler>,
    ) -> ExecutorResult<Rc<()>> {
        let prior_retirement = session.retirement();
        if let Some(prior) = prior_retirement {
            prior.as_ref().clone().await?;
        }
        self.retirements.wait(&session.id, &session.chat_id).await?;
        if let Some(launch) = &launch {
            assert_claude_execution_open(launch.admission)?;
        }
        if self.shutting_down.get()
            || !self
                .session(&session.id)
                .is_some_and(|current| Rc::ptr_eq(&current, session))
        {
            return Err("Claude session ended before its process could start".into());
        }
        if session.has_process() {
            return Err(format!("Claude session {} already has a process", session.id).into());
        }
        let executable = (self.executable)()?;
        let args = build_claude_cli_args(ClaudeCliArgOptions {
            model: Some(&options.model),
            permission_mode: Some(options.permission_mode),
            thinking_mode: Some(options.thinking_mode),
            session_id: (!resume).then_some(session.id.as_str()),
            resume_session_id: resume.then_some(session.id.as_str()),
            native_fork: launch
                .as_ref()
                .and_then(|launch| launch.native_fork.as_ref()),
            stream_json: true,
            ..Default::default()
        })?;
        if let Some(RegisteredLaunch { version, .. }) = &launch {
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
            proxy: launch.map(|launch| launch.proxy).unwrap_or_default(),
            executable,
            arguments: args.into_iter().map(OsString::from).collect(),
            cwd: options.project_path.clone().into(),
            environment,
        })
        .await?;
        session.apply_process_options(options);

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
        session.attach_process(ClaudeSessionProcess {
            identity: identity.clone(),
            transport,
        });
        let started_at = Instant::now();
        let initialize = self
            .control
            .request(
                &session.id,
                json!({
                    "subtype": "initialize",
                    "hooks": {"UserPromptSubmit": [{"hookCallbackIds": [TRANSCRIPT_HOOK_CALLBACK_ID]}]}
                })
                .into(),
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
                Ok(identity)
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
        launch: RegisteredLaunch<'_>,
    ) -> ExecutorResult<Rc<()>> {
        let logger = self.logger.clone();
        self.spawn_cli_with_version(
            session,
            options,
            resume,
            Some(launch),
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

    pub(crate) async fn start_claude_cli_session(
        self: &Rc<Self>,
        request: ClaudeStartRequest,
    ) -> ExecutorResult<String> {
        let ClaudeStartRequest {
            execution,
            agent_session_id,
            on_session_activated,
            native_fork,
        } = request;
        let activate_before_launch = native_fork.is_none();
        let mut on_session_activated = on_session_activated;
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

        let proxy = execution.proxy.resolve_for_admission(admission).await?;
        if self.shutting_down.get() {
            return Err("Claude runtime is shutting down".into());
        }
        let options = execution.session_options(&agent_session_id);
        let session = Rc::new(ClaudeRunningSession::new(options.clone()));
        session.begin_initialization();
        session.replace_native_session(execution.native_session.clone());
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
            if activate_before_launch && let Some(activate) = on_session_activated.take() {
                activate();
            }
            self.version_probe
                .assert_compatible(&(self.executable)()?)
                .await
                .map(Some)
        }
        .await;
        let version = match version {
            Ok(Some(version)) if self.is_current_session(&session) => version,
            Ok(_) => return Ok(agent_session_id),
            Err(error) => {
                if self.is_current_session(&session) {
                    session.take_active_turn();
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
            self.spawn_registered_cli(
                &session,
                options,
                false,
                RegisteredLaunch {
                    version,
                    proxy,
                    admission,
                    native_fork,
                },
            )
            .await?;
            if activate_before_launch {
                assert_claude_execution_open(admission)?;
            }
            let attachments = prepared.insert(
                self.prepare_attachments(&execution.command, &execution.images)
                    .await?,
            );
            if !activate_before_launch {
                assert_claude_execution_open(admission)?;
            }
            if let Some(admission) = admission {
                admission.mark_started().await?;
            }
            if let Some(activate) = on_session_activated.take() {
                activate();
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
