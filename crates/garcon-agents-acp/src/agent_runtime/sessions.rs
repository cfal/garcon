use super::*;
use crate::config_options::{config_option_value, find_config_option};

#[derive(PartialEq, Eq, Hash)]
pub(super) struct ModelScope {
    project_path: String,
    provider: Option<String>,
}

impl ModelScope {
    pub(super) fn new(project_path: &str, options: Option<&Value>) -> Self {
        Self {
            project_path: project_path.to_owned(),
            provider: options
                .and_then(|options| find_config_option(options, "provider"))
                .and_then(config_option_value)
                .map(str::to_owned),
        }
    }
}

impl AcpAgentRuntime {
    pub(super) async fn open_session(
        &self,
        request: &AcpExecutionRequest,
        native_id: Option<&str>,
        signal: &RuntimeSignal,
    ) -> ExecutorResult<SessionRef> {
        signal.check()?;
        let command = tokio::select! {
            biased;
            () = signal.token.cancelled() => {
                signal.check()?;
                return Err(plain_error("ACP session opening cancelled"));
            }
            command = (self.0.policy.command)() => command,
        };
        signal.check()?;
        let command = command?;
        let transport = (self.0.create_transport)().with_shutdown(self.shutdown_scope());
        let policy = &self.0.policy;
        let initialize = garcon_initialize_params(Some(&json!({
            "clientCapabilities": policy.client_capabilities,
            "mcpServers": policy.mcp_servers.as_deref().unwrap_or_default(),
        })))?;
        let authenticate_method_id = policy
            .authenticate_method_id
            .as_ref()
            .map(|resolve| resolve())
            .transpose()?;
        let client = Rc::new(AcpClient::new(
            transport,
            AcpClientOptions {
                initialize,
                authenticate_method_id,
            },
        ));
        let mut opening = OpeningClient(Some(Rc::clone(&client)));
        let open = async {
            let proxy = garcon_agents_common::execution::provider_proxy::launch_proxy(
                None,
                policy.proxy.as_ref(),
                &signal.token,
            )
            .await?;
            signal.check()?;
            let spec = AcpSpawnSpec {
                proxy,
                command,
                args: policy
                    .args
                    .clone()
                    .unwrap_or_else(|| vec!["acp".to_owned()]),
                cwd: request.project_path.clone(),
                env: child_environment_for(policy, request)?,
            };
            client.connect(&spec).await?;
            signal.check()?;
            let mcp_servers = policy.mcp_servers.as_deref();
            if let Some(id) = native_id {
                client.bind_session(id);
                reconnect_acp_session(
                    &client,
                    &AcpLoadSessionParams {
                        cwd: &request.project_path,
                        mcp_servers,
                        session_id: id,
                    },
                )
                .await
            } else {
                client
                    .new_session(AcpNewSessionParams {
                        cwd: &request.project_path,
                        mcp_servers,
                        model: None,
                        config: None,
                        modes: None,
                    })
                    .await
            }
        };
        let opened = tokio::select! {
            biased;
            () = signal.token.cancelled() => {
                signal.check()?;
                return Err(plain_error("ACP session opening cancelled"));
            }
            result = open => result,
        };
        signal.check()?;
        let opened = opened?;
        let id = member(&opened, "sessionId", "opened.sessionId")?
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AgentIntegrationError::new(
                    AgentIntegrationErrorCode::PROVIDER_FAILURE,
                    "ACP session response did not include a string sessionId",
                    false,
                    None,
                )
            })?
            .to_owned();
        let owner = {
            let state = self.0.state.borrow();
            state
                .sessions
                .get(&id)
                .map(|session| session.borrow().chat_id.clone())
                .or_else(|| {
                    native_id
                        .is_none()
                        .then(|| {
                            state
                                .restores
                                .get(&id)
                                .map(|restore| restore.chat_id.clone())
                        })
                        .flatten()
                })
        };
        if let Some(owner) = owner {
            return Err(plain_error(if owner != request.chat_id {
                format!("ACP session {id} is already bound to another chat")
            } else {
                format!("ACP session {id} is already active")
            }));
        }
        let models = opened.get("models").cloned();
        client.bind_session(&id);
        if native_id.is_none()
            && let Some(model) = models
                .as_ref()
                .and_then(|models| models.get("currentModelId"))
                .and_then(Value::as_str)
                .filter(|model| !model.is_empty())
                .or_else(|| {
                    find_config_option(opened.get("configOptions")?, "model")
                        .and_then(config_option_value)
                        .filter(|model| !model.is_empty())
                })
        {
            self.0.state.borrow_mut().agent_default_models.insert(
                ModelScope::new(&request.project_path, opened.get("configOptions")),
                model.to_owned(),
            );
        }
        let session = Rc::new(RefCell::new(new_runtime_session(
            AcpRuntimeSessionIdentity {
                id,
                chat_id: request.chat_id.clone(),
                project_path: request.project_path.clone(),
                client,
                config_options: opened.get("configOptions").cloned(),
                models,
            },
            self.0.clock.as_ref(),
        )?));
        self.register_session(&session);
        opening.0.take();
        Ok(session)
    }

    pub(super) async fn session_for_turn(
        &self,
        request: &AcpResumeRequest,
        signal: &RuntimeSignal,
    ) -> ExecutorResult<SessionRef> {
        let id = &request.agent_session_id;
        let chat_id = &request.execution.chat_id;
        loop {
            let restoring = self
                .0
                .state
                .borrow()
                .restores
                .get(id)
                .map(|restore| (restore.chat_id.clone(), restore.settled.clone()));
            let Some((owner, settled)) = restoring else {
                break;
            };
            if owner != *chat_id {
                return Err(plain_error(format!(
                    "ACP session {id} is already bound to another chat"
                )));
            }
            signal.wait(settled).await?;
            signal.check()?;
        }
        if let Some(existing) = self.session(id) {
            {
                let session = existing.borrow();
                if session.chat_id != *chat_id {
                    return Err(plain_error(format!(
                        "ACP session {id} is already bound to another chat"
                    )));
                }
                if session.client.is_connected() || is_busy(&session) {
                    return Ok(Rc::clone(&existing));
                }
            }
            self.retire_session(&existing, AcpRetireReason::Cancelled, true);
        }
        let (resolve, settled) = settlement();
        self.0.state.borrow_mut().restores.insert(
            id.clone(),
            InFlightRestore {
                chat_id: chat_id.clone(),
                settled,
            },
        );
        let _restore = RestoreReservation {
            runtime: self.clone(),
            id: id.clone(),
            resolve: Some(resolve),
        };
        signal.check()?;
        if self.0.policy.resume_strategy == AcpResumeStrategy::AfterChildExit {
            let released = wait_unless_aborted(
                self.0.shutdown.wait_for_retiring_session(id),
                Some(&signal.token),
            )
            .await;
            signal.check()?;
            released?;
        }
        self.open_session(&request.execution, Some(id), signal)
            .await
    }

    fn register_session(&self, session: &SessionRef) {
        let client = {
            let session_fields = session.borrow();
            self.0
                .state
                .borrow_mut()
                .sessions
                .insert(session_fields.id.clone(), Rc::clone(session));
            Rc::clone(&session_fields.client)
        };
        let runtime = Rc::downgrade(&self.0);
        let weak_session = Rc::downgrade(session);
        let subscription = client.on_exit(move |_| {
            if let (Some(runtime), Some(session)) = (runtime.upgrade(), weak_session.upgrade()) {
                let inactive = session.borrow().active_turn.is_none();
                if inactive {
                    AcpAgentRuntime(runtime).retire_session(
                        &session,
                        AcpRetireReason::Cancelled,
                        true,
                    );
                }
            }
        });
        session.borrow_mut().exit_subscription = Some(subscription);
    }
}

struct OpeningClient(Option<Rc<AcpClient>>);

impl Drop for OpeningClient {
    fn drop(&mut self) {
        if let Some(client) = &self.0 {
            client.close();
        }
    }
}

struct RestoreReservation {
    runtime: AcpAgentRuntime,
    id: String,
    resolve: Option<oneshot::Sender<()>>,
}

impl Drop for RestoreReservation {
    fn drop(&mut self) {
        self.runtime
            .0
            .state
            .borrow_mut()
            .restores
            .shift_remove(&self.id);
        if let Some(resolve) = self.resolve.take() {
            let _ = resolve.send(());
        }
    }
}
