use super::*;
use garcon_agents_common::execution::provider_proxy::{apply_proxy, launch_proxy_for_admission};

impl PiRpcRuntime {
    pub(super) async fn resolve_turn_session(
        &self,
        request: &PiResumeRequest,
    ) -> ExecutorResult<(Session, bool)> {
        let id = request.agent_session_id.as_str();
        if let Some(existing) = self.session(id) {
            let exit = {
                let existing = existing.borrow();
                (existing.state == SessionState::Retiring)
                    .then(|| existing.exit_promise.clone())
                    .flatten()
            };
            if let Some(exit) = exit {
                exit.await?;
            }
        }
        let current = self.session(id);
        if current.as_ref().is_some_and(|current| {
            let current = current.borrow();
            current.turn.is_some()
                || matches!(
                    current.state,
                    SessionState::Starting | SessionState::Prompting
                )
        }) {
            return Err(format!("Session {id} is already running").into());
        }
        let model = require_explicit_pi_model(&json!(request.execution.model))?.to_owned();
        let thinking = map_thinking_mode(Some(request.execution.thinking_mode));
        if let Some(current) = current {
            let path = current.borrow().native_path.clone();
            let existing = match path {
                Some(path) => canonical_existing_pi_session_path(&path).await?.is_some(),
                None => false,
            };
            let reusable = {
                let current = current.borrow();
                current.can_reuse_process()
                    && current.ready
                    && current.plan
                        == (request.execution.permission_mode
                            == garcon_contract::chat_modes::PermissionMode::Plan)
                    && current.project == request.execution.project_path
                    && current.model == model
                    && current.thinking == thinking
                    && (existing || !current.conversation_observed)
            };
            if reusable {
                return Ok((current, false));
            }
            self.retire(
                &current,
                "Pi launch settings or project changed",
                PiRetireOptions::default(),
            )
            .await?;
        }
        let path = self.resolve_resume_path(request).await?;
        Ok((
            self.spawn_session(&request.execution, Some((id, &path)))
                .await?,
            true,
        ))
    }

    async fn resolve_resume_path(&self, request: &PiResumeRequest) -> ExecutorResult<String> {
        if let Some(path) = &request.native_path
            && !path.starts_with(ARTIFICIAL_NATIVE_PATH_PREFIX)
            && let Some(path) = canonical_existing_pi_session_path(path).await?
        {
            return Ok(path);
        }
        if let Some(found) = find_pi_session_file_by_session_id(
            &request.agent_session_id,
            &request.execution.project_path,
            &self.0.config,
        )
        .await?
            && let Some(path) = canonical_existing_pi_session_path(&found).await?
        {
            return Ok(path);
        }
        Err(provider_failure(format!(
            "Pi session file for {} could not be resolved",
            request.agent_session_id
        ))
        .into())
    }

    pub(super) async fn activate_session_process(
        &self,
        binary: &str,
        prepared: garcon_agents_common::lifecycle::process_group::PreparedProcessGroupChild,
    ) -> ExecutorResult<ProcessGroupChild> {
        self.accepting_operations()?;
        match prepared.activate().await {
            Ok(child) => Ok(child),
            Err(error) => Err(spawn_failure_async(binary, error).await.into()),
        }
    }

    pub(super) async fn spawn_session(
        &self,
        request: &PiExecutionRequest,
        resume: Option<(&str, &str)>,
    ) -> ExecutorResult<Session> {
        self.accepting_operations()?;
        let model = require_explicit_pi_model(&json!(request.model))?.to_owned();
        let thinking = map_thinking_mode(Some(request.thinking_mode));
        let argv = build_pi_rpc_spawn_command(
            &self.0.config,
            &model,
            thinking,
            request.permission_mode,
            resume.map(|(_, path)| path),
        )?;
        let (binary, args) = argv.split_first().ok_or("Pi CLI command is empty")?;
        let proxy = launch_proxy_for_admission(
            None,
            self.0.config.proxy.as_ref(),
            request.execution_admission.as_deref(),
        )
        .await?;
        self.accepting_operations()?;
        let (directory, extension_path) = extension::install().await?;
        let mark = uuid::Uuid::new_v4().to_string();
        let env = build_pi_cli_env(request.env_overrides.as_ref());
        let path = env.get("PATH").map(OsStr::new);
        let admission = self.0.pending_launches.token();
        let prepared = match ProcessGroupChild::prepare_with_child_path(binary, path, |command| {
            command
                .args(args)
                .arg("--extension")
                .arg(&extension_path)
                .current_dir(&request.project_path)
                .env_clear()
                .envs(&env)
                .env(extension::MARK, &mark)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            command.kill_on_drop(true);
            apply_proxy(command, &proxy);
        })
        .await
        {
            Ok(child) => child,
            Err(error) => return Err(spawn_failure_async(binary, error).await.into()),
        };
        let now = self.now();
        let mut proc = self.activate_session_process(binary, prepared).await?;
        self.accepting_operations()?;
        let stdin = proc
            .take_stdin()
            .map(|pipe| Box::new(pipe) as Box<dyn tokio::io::AsyncWrite + Unpin>);
        let stdout = proc
            .take_stdout()
            .map(|pipe| Box::new(pipe) as Box<dyn tokio::io::AsyncRead + Unpin>);
        let stderr = proc.take_stderr();
        let process = PiProcess::supervise(proc);
        let id = resume.map_or_else(
            || format!("pending-{}", uuid::Uuid::new_v4()),
            |(id, _)| id.to_owned(),
        );
        let session = Rc::new(RefCell::new(PiRpcSession {
            project: request.project_path.clone(),
            plan: request.permission_mode == garcon_contract::chat_modes::PermissionMode::Plan,
            mark,
            ready: false,
            revision: 0,
            mode: request.permission_mode,
            generation: 0,
            state: SessionState::Starting,
            id: id.clone(),
            chat_id: request.chat_id.clone(),
            native_path: resume.map(|(_, path)| path.to_owned()),
            model,
            thinking,
            process: Some(process.clone()),
            client: None,
            turn: None,
            native_run_open: false,
            conversation_observed: resume.is_some(),
            delivery_reservations: 0,
            pending_finish: false,
            start_time: now,
            last_activity_at: now,
            exit_promise: None,
        }));
        self.0.live.borrow_mut().push(session.clone());
        drop(admission);
        let generation = session.borrow().generation;
        let client = PiRpcClient::new(
            stdin,
            stdout,
            process.exit_receiver(),
            process.killed_flag(),
            PiRpcClientOptions {
                on_event: Rc::new({
                    let runtime = Rc::downgrade(&self.0);
                    let session = Rc::downgrade(&session);
                    move |event| {
                        let (Some(runtime), Some(session)) =
                            (runtime.upgrade().map(Self), session.upgrade())
                        else {
                            return;
                        };
                        let context = || {
                            [
                                ("sessionId", json!(session.borrow().id)),
                                (
                                    "eventType",
                                    json!(event["type"].as_str().unwrap_or("unknown")),
                                ),
                            ]
                        };
                        match contain_sync("pi_rpc_runtime.route_event", || {
                            test_fault::maybe_panic("pi_rpc_runtime.route_event");
                            runtime.route_event(&session, generation, event.as_value())
                        }) {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => {
                                let [session_id, event_type] = context();
                                let details = fields([
                                    session_id,
                                    event_type,
                                    ("error", json!(error.to_string())),
                                ]);
                                if let Err(failed) = contain_sync("pi_rpc_runtime.warn", || {
                                    runtime
                                        .0
                                        .logger
                                        .warn("Pi RPC event handling failed", Some(&details));
                                }) {
                                    failed.log(
                                        &create_logger("pi-rpc-runtime"),
                                        "Pi logger panicked",
                                    );
                                }
                            }
                            Err(report) => report.warn_agent(
                                &*runtime.0.logger,
                                "Pi RPC event handling failed",
                                &context(),
                            ),
                        }
                    }
                }),
                on_malformed: Rc::new({
                    let logger = self.0.logger.clone();
                    let session = Rc::downgrade(&session);
                    move |_| {
                        if let Some(session) = session.upgrade() {
                            logger.warn(
                                "Pi emitted malformed RPC JSON",
                                Some(&fields([("sessionId", json!(session.borrow().id))])),
                            );
                        }
                    }
                }),
                on_stdout_overflow: Rc::new({
                    let runtime = Rc::downgrade(&self.0);
                    let session = Rc::downgrade(&session);
                    move |message| {
                        if let (Some(runtime), Some(session)) =
                            (runtime.upgrade().map(Self), session.upgrade())
                        {
                            runtime.handle_stdout_overflow(&session, generation, message);
                        }
                    }
                }),
            },
        );
        session.borrow_mut().client = Some(client.clone());
        if let Some(stderr) = stderr {
            let logger = self.0.logger.clone();
            tokio::task::spawn_local(async move {
                pipe_pi_stderr(logger.as_ref(), &id, stderr).await;
            });
        }
        {
            let client = client.clone();
            let runtime = self.clone();
            let session = session.clone();
            tokio::task::spawn_local(async move {
                if let Some(code) = client.exited().await {
                    runtime.handle_exit(&session, generation, code);
                }
                drop(directory);
            });
        }
        if let Err(error) = self
            .complete_handshake(&session, &client, request, resume)
            .await
        {
            self.retire_and_log(
                &session,
                "readiness handshake failed",
                PiRetireOptions::default(),
            )
            .await;
            return Err(if as_agent_integration_error(error.as_ref()).is_some() {
                error
            } else if session.borrow().ready {
                provider_failure(error.to_string()).into()
            } else {
                provider_failure(format!(
                    "Pi permission extension did not report readiness. {error}"
                ))
                .into()
            });
        }
        Ok(session)
    }

    async fn complete_handshake(
        &self,
        session: &Session,
        client: &PiRpcClient,
        request: &PiExecutionRequest,
        resume: Option<(&str, &str)>,
    ) -> ExecutorResult<()> {
        let open = || {
            client.check_stdout()?;
            assert_pi_execution_open(request)?;
            self.accepting_operations()
        };
        open()?;
        client
            .send(
                command("set_steering_mode", [("mode", json!("all"))]),
                READY_TIMEOUT_MS,
                None,
            )
            .await?;
        open()?;
        let state = client
            .send(command("get_state", []), READY_TIMEOUT_MS, None)
            .await?;
        open()?;
        let data = state
            .data
            .as_ref()
            .map(Opaque::as_value)
            .unwrap_or(&Value::Null);
        let session_id = data["sessionId"].as_str().unwrap_or_default();
        let session_file = data["sessionFile"].as_str().unwrap_or_default();
        if session_id.is_empty() || session_file.is_empty() {
            return Err("Pi readiness handshake returned no session identity".into());
        }
        if let Some((resume_id, resume_path)) = resume {
            if session_id != resume_id {
                return Err(
                    format!("Pi resumed session {session_id} instead of {resume_id}").into(),
                );
            }
            let path = canonical_existing_pi_session_path(session_file).await?;
            open()?;
            if path.as_deref() != Some(resume_path) {
                return Err(format!(
                    "Pi resumed session file {session_file} instead of {resume_path}"
                )
                .into());
            }
        } else {
            if !native::is_absolute(session_file) {
                return Err(format!(
                    "Pi readiness handshake returned a relative session file: {session_file}"
                )
                .into());
            }
            let mut session = session.borrow_mut();
            session.id = session_id.to_owned();
            session.native_path = Some(native::normalize(session_file));
        }
        let model = &data["model"];
        let resolved = model["provider"]
            .as_str()
            .zip(model["id"].as_str())
            .map(|(provider, id)| format!("{provider}/{id}"));
        {
            let state = session.borrow();
            if resolved.as_deref() != Some(state.model.as_str()) {
                return Err(format!(
                    "Pi resolved model {} instead of {}",
                    resolved.as_deref().unwrap_or("unknown"),
                    state.model
                )
                .into());
            }
        }
        if let Some(expected) = map_thinking_mode(Some(request.thinking_mode)) {
            let effective = resolve_pi_thinking_level(model, expected).as_str();
            if data["thinkingLevel"].as_str() != Some(effective) {
                let actual = data
                    .get("thinkingLevel")
                    .map_or(ErrorInput::Undefined, ErrorInput::Json);
                return Err(format!(
                    "Pi thinking level is {} instead of {effective}",
                    js_string(actual)
                )
                .into());
            }
        }
        open()?;
        if !session.borrow().ready {
            return Err(
                provider_failure("Pi permission extension failed to report readiness").into(),
            );
        }
        session.borrow_mut().state = SessionState::Idle;
        Ok(())
    }
}
