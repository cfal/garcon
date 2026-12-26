use super::{
    super::{
        operation_routes::Route,
        permissions::map_permission_mode,
        prompt::{build_prompt_body, parse_open_code_model},
        prompt_response::parse_open_code_prompt_response,
        runtime_types::{
            OpenCodeExecutionRequest, OpenCodeResumeRequest, OpenCodeStartRequest,
            assert_open_code_execution_open, mark_open_code_execution_started,
        },
        sdk_result::{create_open_code_request_scope, throw_open_code_result_error},
        sse_events::{OpenCodeAssistantTerminal, open_code_assistant_terminal},
        turn_events::{
            ActivateTurnInput, OpenCodeTurnContext, SessionData, activate_open_code_session_turn,
            create_open_code_turn_context, open_code_turn_requires_provider_quiescence,
        },
    },
    sessions::{interrupt_params, session_params},
    *,
};

impl OpenCodeRuntime {
    fn activate_turn(&self, id: &str, session: Option<&OpenCodeSession>, input: ActivateTurnInput) {
        if let Some(session) = session {
            activate_open_code_session_turn(session, input, self.now());
            return;
        }
        let started_at =
            garcon_js::to_iso_string(self.options.clock.now_ms()).expect("valid wall clock time");
        let session = OpenCodeSession::new(SessionData {
            status: SessionStatus::Running,
            aborting: None,
            chat_id: input.chat_id,
            model: input.model,
            thinking_variant: input.thinking_variant,
            permission_mode: input.permission_mode,
            directory: input.directory,
            started_at,
            last_activity_at: self.now(),
            provider_work_requires_quiescence: false,
            active_steering_deliveries: 0,
            deferred_terminal: None,
            pending_steering_cancellations: Default::default(),
            turn: input.turn,
        });
        let replaced = self
            .state
            .borrow_mut()
            .sessions
            .insert(id.to_owned(), session);
        drop(replaced);
    }

    fn register_turn(
        &self,
        id: &str,
        session: Option<&OpenCodeSession>,
        input: ActivateTurnInput,
        supersedes: bool,
    ) -> ExecutorResult<Route> {
        let route = self.routes.register(
            id,
            &input.chat_id,
            input.turn.clone(),
            supersedes,
            input.permission_mode,
            input.directory.clone(),
        )?;
        self.activate_turn(id, session, input);
        Ok(route)
    }

    fn fail_admitted_turn(
        &self,
        route: &Route,
        request: &OpenCodeExecutionRequest,
        failure: &dyn Error,
        log_label: &str,
        stage_steering_cleanup: bool,
    ) {
        if route.turn.borrow().provider_message_id.is_none() {
            self.routes.unregister(route);
        }
        let id = &route.session_id;
        let session = self
            .session(id)
            .filter(|session| session.borrow().turn == route.turn);
        if request
            .execution_admission
            .as_ref()
            .is_some_and(|admission| admission.signal().is_cancelled())
        {
            if let Some(session) = session {
                let mut session = session.borrow_mut();
                session.provider_work_requires_quiescence =
                    open_code_turn_requires_provider_quiescence(&route.turn);
                session.status = SessionStatus::Completed;
                session.last_activity_at = self.now();
                self.take_waiter(id);
            }
            return;
        }
        let message = failure.to_string();
        self.logger.error(
            log_label,
            Some(&log_fields([
                ("agentSessionId", json!(id)),
                ("error", json!(message)),
            ])),
        );
        let Some(session) =
            session.filter(|session| session.borrow().status == SessionStatus::Running)
        else {
            return;
        };
        if stage_steering_cleanup {
            self.steering.stage_pending_cleanup(&session);
        }
        {
            let mut session = session.borrow_mut();
            session.provider_work_requires_quiescence =
                open_code_turn_requires_provider_quiescence(&route.turn);
            session.status = SessionStatus::Completed;
            session.last_activity_at = self.now();
        }
        self.take_waiter(id);
        let operation = route.turn.borrow().operation.clone();
        self.publish_failed(id, &operation, &message);
    }

    pub(super) async fn quiesce_retired_provider_work(
        self: &Rc<Self>,
        instance: &Rc<OpenCodeInstance>,
        id: &str,
        session: &OpenCodeSession,
        scope: &OpenCodeRequestScope,
    ) -> ExecutorResult<()> {
        let turn = {
            let session = session.borrow();
            if !session.provider_work_requires_quiescence {
                return Ok(());
            }
            session.turn.clone()
        };
        let client = instance.client.clone();
        let result = self
            .scoped_request(
                "OpenCode retired session quiescence",
                client.clone(),
                OpenCodeRequest::SessionQuiesce,
                interrupt_params(id, &turn),
                scope,
                OpenCodeRequestControl::default(),
            )
            .await?;
        self.assert_instance_current(instance)?;
        throw_open_code_result_error(&result, "OpenCode retired session quiescence failed")?;
        self.await_event_barrier(client, scope.directory.clone(), None)
            .await?;
        self.assert_instance_current(instance)?;
        self.routes.retire_turn(&turn);
        let mut session = session.borrow_mut();
        if session.turn == turn {
            session.provider_work_requires_quiescence = false;
        }
        Ok(())
    }

    async fn prepare_turn_session(
        self: &Rc<Self>,
        instance: &Rc<OpenCodeInstance>,
        id: &str,
        session: Option<&OpenCodeSession>,
        previous: Option<&OpenCodeTurnContext>,
        scope: &OpenCodeRequestScope,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        let validate = || {
            self.assert_instance_current(instance)?;
            if self.session(id).as_ref() != session
                || session.is_some_and(|session| Some(&session.borrow().turn) != previous)
            {
                return Err(error(
                    "Error",
                    "OpenCode session changed during turn admission",
                ));
            }
            Ok(())
        };
        validate()?;
        let (Some(session), Some(turn)) = (session, previous) else {
            return Ok(());
        };
        if session.borrow().active_steering_deliveries > 0 {
            let drained = turn.borrow().steering_drained.clone();
            tokio::select! {
                () = drained.notified() => validate()?,
                () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            }
        }
        signal.throw_if_aborted()?;
        let generation = self.generation();
        if session.borrow().status == SessionStatus::Running
            || turn.borrow().cleanup_generation == Some(generation)
        {
            return Err(error(
                "Error",
                format!("Turn already in progress for session {id}"),
            ));
        }
        turn.borrow_mut().cleanup_generation = Some(generation);
        let _cleanup = defer(|| {
            let mut turn = turn.borrow_mut();
            if turn.cleanup_generation == Some(generation) {
                turn.cleanup_generation = None;
            }
        });
        self.quiesce_retired_provider_work(instance, id, session, scope)
            .await?;
        validate()?;
        let pending = session.borrow().pending_steering_cancellations.clone();
        for message_id in pending {
            self.steering
                .remove_unconsumed(instance.client.clone(), id, &message_id, scope)
                .await?;
            validate()?;
            session
                .borrow_mut()
                .pending_steering_cancellations
                .shift_remove(&message_id);
        }
        signal.throw_if_aborted()
    }

    async fn admit_delivery(
        &self,
        instance: &Rc<OpenCodeInstance>,
        route: &Route,
        request: &OpenCodeExecutionRequest,
        scope: &OpenCodeRequestScope,
        closed_stream: &'static str,
    ) -> ExecutorResult<()> {
        self.assert_instance_current(instance)?;
        self.listener.start(scope.directory.clone()).await?;
        self.assert_instance_current(instance)?;
        let active = || {
            self.session(&route.session_id).is_some_and(|session| {
                let session = session.borrow();
                session.status == SessionStatus::Running
                    && session.aborting != Some(true)
                    && session.turn == route.turn
            })
        };
        if !active() {
            return Err(error("Error", closed_stream));
        }
        if request.execution_admission.is_some() {
            mark_open_code_execution_started(request).await?;
            self.assert_instance_current(instance)?;
            if !active() {
                return Err(error("Error", closed_stream));
            }
        }
        route.request_abort_controller.throw_if_aborted()?;
        assert_open_code_execution_open(request)?;
        route.turn.borrow_mut().delivery_admitted = true;
        Ok(())
    }

    pub(super) async fn run_turn_request(
        &self,
        request: OpenCodeEndpointRequest,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        self.endpoint.request_started();
        let _lease = RequestLease(&self.endpoint);
        let signal = request.control.signal.unwrap_or_default();
        signal.throw_if_aborted()?;
        await_promise(
            request
                .client
                .request(request.operation, request.parameters, &signal),
        )
        .await
    }

    fn launch_prompt(
        self: &Rc<Self>,
        start: OpenCodeStartRequest,
        client: Rc<dyn OpenCodeClient>,
        route: Route,
        scope: OpenCodeRequestScope,
        variant: Option<&str>,
    ) {
        let attachments = start
            .images
            .into_iter()
            .map(|attachment| json!(attachment))
            .collect::<Vec<_>>();
        let mut parameters = session_params(&route.session_id);
        parameters.extend(build_prompt_body(
            &start.command,
            start.execution.model.as_deref(),
            &route.turn.borrow().provider_prompt_part_id,
            &attachments,
            variant,
        ));
        parameters.insert(
            "permission".into(),
            json!(map_permission_mode(
                start.execution.permission_mode.as_str()
            )),
        );
        let request = turn_request(
            client,
            "OpenCode prompt",
            OpenCodeRequest::SessionPrompt,
            parameters,
            &route,
            &scope,
        );
        let runtime = self.clone();
        spawn_started(async move {
            runtime.complete_prompt_request(request, route, scope).await;
        });
    }

    pub async fn start_session(
        self: &Rc<Self>,
        request: OpenCodeStartRequest,
    ) -> ExecutorResult<String> {
        let execution = &request.execution;
        let admission = TurnAdmission::new(self, execution);

        assert_open_code_execution_open(execution)?;
        let scope = create_open_code_request_scope(Some(&execution.project_path));
        let instance = self
            .ensure(Acquisition::Turn(admission.signal.clone()))
            .await?;
        let generation = self.generation();
        self.listener.start(scope.directory.clone()).await?;
        self.assert_instance_current(&instance)?;
        assert_open_code_execution_open(execution)?;
        let client = instance.client.clone();
        let mut settings = Map::from_iter([(
            "permission".to_owned(),
            json!(map_permission_mode(execution.permission_mode.as_str())),
        )]);
        if let Some(model) = parse_open_code_model(execution.model.as_deref()) {
            settings.insert(
                "model".into(),
                json!({"id":model.model_id,"providerID":model.provider_id}),
            );
        }
        let result = self
            .scoped_request(
                "OpenCode session create",
                client.clone(),
                OpenCodeRequest::SessionCreate,
                settings,
                &scope,
                OpenCodeRequestControl::default(),
            )
            .await?;
        let id = created_session_id(&result)?;
        let turn =
            create_open_code_turn_context(execution.operation.clone(), false, self.new_id.as_ref());
        let prepared = async {
            self.assert_instance_current(&instance)?;
            let variant = self
                .models
                .resolve_thinking_variant_for_turn(
                    execution.model.as_deref(),
                    execution.thinking_mode,
                )
                .await;
            self.assert_instance_current(&instance)?;
            Ok(variant)
        }
        .await;
        let variant = match prepared {
            Ok(variant) => variant,
            Err(failure) => {
                self.delete_session_best_effort(id, scope, Some((client, Some(generation))))
                    .await;
                return Err(failure);
            }
        };
        let route = match self.register_turn(
            &id,
            None,
            turn_input(execution, &scope, variant.clone(), turn),
            true,
        ) {
            Ok(route) => route,
            Err(failure) => {
                self.delete_session_best_effort(id, scope, Some((client, Some(generation))))
                    .await;
                return Err(failure);
            }
        };
        self.logger.info(
            "OpenCode session created and registered",
            Some(&log_fields([("agentSessionId", json!(id))])),
        );
        if let Err(failure) = self
            .admit_delivery(
                &instance,
                &route,
                execution,
                &scope,
                "OpenCode event stream ended before prompt delivery",
            )
            .await
        {
            self.routes.unregister(&route);
            self.remove_session(&id);
            self.delete_session_best_effort(id, scope, Some((client, Some(generation))))
                .await;
            return Err(failure);
        }
        if let Some(activate) = &request.on_session_activated {
            activate(&id);
        }
        self.launch_prompt(request, client, route, scope, variant.as_deref());
        Ok(id)
    }

    pub async fn run_turn(self: &Rc<Self>, request: OpenCodeResumeRequest) -> ExecutorResult<()> {
        let id = &request.agent_session_id;
        let execution = &request.start.execution;
        let admission = TurnAdmission::new(self, execution);

        assert_open_code_execution_open(execution)?;
        let session = self.session(id);
        let previous = session
            .as_ref()
            .map(|session| session.borrow().turn.clone());
        if let Some(session) = &session {
            self.quiesce_session_before_turn(id, session).await;
        }
        let scope = turn_scope(execution, session.as_ref());
        let instance = self
            .ensure(Acquisition::Turn(admission.signal.clone()))
            .await?;
        self.listener.start(scope.directory.clone()).await?;
        self.assert_instance_current(&instance)?;
        assert_open_code_execution_open(execution)?;
        let turn =
            create_open_code_turn_context(execution.operation.clone(), false, self.new_id.as_ref());
        let variant = self
            .models
            .resolve_thinking_variant_for_turn(execution.model.as_deref(), execution.thinking_mode)
            .await;
        self.prepare_turn_session(
            &instance,
            id,
            session.as_ref(),
            previous.as_ref(),
            &scope,
            &admission.signal,
        )
        .await?;
        let waiter = self.create_waiter(id)?;
        let route = self
            .register_turn(
                id,
                session.as_ref(),
                turn_input(execution, &scope, variant.clone(), turn),
                false,
            )
            .inspect_err(|_| {
                self.take_waiter(id);
            })?;
        let abandoned = defer(|| {
            if let Some(session) = self.session(id).filter(|session| {
                let data = session.borrow();
                data.turn == route.turn && data.status == SessionStatus::Running
            }) {
                self.routes.unregister(&route);
                self.take_waiter(id);
                session.borrow_mut().status = SessionStatus::Completed;
            }
        });
        let delivery = self
            .admit_delivery(
                &instance,
                &route,
                execution,
                &scope,
                "OpenCode event stream ended before prompt delivery",
            )
            .await;
        abandoned.disarm();
        drop(abandoned);
        if let Err(failure) = delivery {
            self.fail_admitted_turn(
                &route,
                execution,
                failure.as_ref(),
                "OpenCode query failed",
                true,
            );
            return Err(failure);
        }
        self.launch_prompt(
            request.start,
            instance.client.clone(),
            route,
            scope,
            variant.as_deref(),
        );
        waiter.await?.map_err(Into::into)
    }

    pub async fn compact(
        self: &Rc<Self>,
        id: &str,
        execution: OpenCodeExecutionRequest,
    ) -> ExecutorResult<()> {
        let admission = TurnAdmission::new(self, &execution);
        assert_open_code_execution_open(&execution)?;
        let session = self.session(id);
        let previous = session
            .as_ref()
            .map(|session| session.borrow().turn.clone());
        if session
            .as_ref()
            .is_some_and(|session| session.borrow().status == SessionStatus::Running)
        {
            return Err(error(
                "Error",
                "Cannot compact while an OpenCode turn is active",
            ));
        }
        let scope = turn_scope(&execution, session.as_ref());
        let instance = self
            .ensure(Acquisition::Turn(admission.signal.clone()))
            .await?;
        self.listener.start(scope.directory.clone()).await?;
        self.assert_instance_current(&instance)?;
        assert_open_code_execution_open(&execution)?;
        let variant = self
            .models
            .resolve_thinking_variant_for_turn(execution.model.as_deref(), execution.thinking_mode)
            .await;
        self.assert_instance_current(&instance)?;
        assert_open_code_execution_open(&execution)?;
        let turn =
            create_open_code_turn_context(execution.operation.clone(), true, self.new_id.as_ref());
        let _retire = RetireTurn(&self.routes, &turn);
        self.prepare_turn_session(
            &instance,
            id,
            session.as_ref(),
            previous.as_ref(),
            &scope,
            &admission.signal,
        )
        .await?;
        let waiter = self.create_waiter(id)?;
        let route = self
            .register_turn(
                id,
                session.as_ref(),
                turn_input(&execution, &scope, variant.clone(), turn.clone()),
                false,
            )
            .inspect_err(|_| {
                self.take_waiter(id);
            })?;
        let result = async {
            self.admit_delivery(
                &instance,
                &route,
                &execution,
                &scope,
                "OpenCode event stream ended before compaction delivery",
            )
            .await?;
            let mut params = session_params(id);
            params.insert(
                "permission".into(),
                json!(map_permission_mode(execution.permission_mode.as_str())),
            );
            params.insert("id".into(), json!(turn.borrow().provider_prompt_part_id));
            if let Some(model) = parse_open_code_model(execution.model.as_deref()) {
                params.insert("providerID".to_owned(), json!(model.provider_id));
                params.insert("modelID".to_owned(), json!(model.model_id));
                if let Some(variant) = variant {
                    params.insert("variant".into(), json!(variant));
                }
            }
            let client = instance.client.clone();
            let result = self
                .run_turn_request(turn_request(
                    client.clone(),
                    "OpenCode compaction",
                    OpenCodeRequest::SessionSummarize,
                    params,
                    &route,
                    &scope,
                ))
                .await?;
            self.await_event_barrier(
                client,
                scope.directory,
                Some(route.request_abort_controller.clone()),
            )
            .await?;
            throw_open_code_result_error(&result, "OpenCode compaction failed")?;
            route.request_abort_controller.throw_if_aborted()?;
            let response = parse_open_code_prompt_response(&result, id)?;
            let terminal = open_code_assistant_terminal(&response.message_event)
                .ok_or_else(|| error("Error", "OpenCode compaction did not settle"))?;
            if !matches!(terminal, OpenCodeAssistantTerminal::Aborted { .. })
                && !turn
                    .borrow()
                    .assistant_terminals
                    .contains_key(terminal.message_id())
            {
                return Err(error(
                    "Error",
                    "OpenCode compaction did not create a compaction message",
                ));
            }
            let session = self
                .session(id)
                .filter(|session| session.borrow().turn == turn)
                .ok_or_else(|| error("Error", "OpenCode compaction was retired"))?;
            turn.borrow_mut().provider_prompt_request_completed = true;
            self.settle_turn_terminal(id, &session, terminal);
            Ok(())
        }
        .await;
        if let Err(failure) = result {
            self.fail_admitted_turn(
                &route,
                &execution,
                failure.as_ref(),
                "OpenCode compaction failed",
                false,
            );
            return Err(failure);
        }
        waiter.await?.map_err(Into::into)
    }
}

pub(super) fn created_session_id(result: &OpenCodeSdkResult) -> ExecutorResult<String> {
    throw_open_code_result_error(result, "Failed to create OpenCode session")?;
    result["data"]["id"]
        .as_str()
        .map(garcon_js::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            error(
                "Error",
                "Failed to create OpenCode session: missing session id",
            )
        })
}

fn turn_scope(
    execution: &OpenCodeExecutionRequest,
    session: Option<&OpenCodeSession>,
) -> OpenCodeRequestScope {
    let mut scope = create_open_code_request_scope(Some(&execution.project_path));
    if scope.directory.is_none() {
        scope.directory = session.and_then(|session| session.borrow().directory.clone());
    }
    scope
}

fn turn_input(
    request: &OpenCodeExecutionRequest,
    scope: &OpenCodeRequestScope,
    variant: Option<String>,
    turn: OpenCodeTurnContext,
) -> ActivateTurnInput {
    ActivateTurnInput {
        chat_id: request.chat_id.clone(),
        model: request.model.clone(),
        thinking_variant: variant,
        permission_mode: request.permission_mode,
        directory: scope.directory.clone(),
        turn,
    }
}

fn turn_request(
    client: Rc<dyn OpenCodeClient>,
    label: &'static str,
    operation: OpenCodeRequest,
    parameters: Map<String, Value>,
    route: &Route,
    scope: &OpenCodeRequestScope,
) -> OpenCodeEndpointRequest {
    OpenCodeEndpointRequest {
        client,
        label,
        operation,
        parameters: with_open_code_request_scope(parameters, scope),
        control: OpenCodeRequestControl {
            signal: Some(route.request_abort_controller.clone()),
            timeout: OpenCodeRequestTimeout::Unbounded,
        },
    }
}

struct TurnAdmission<'a> {
    runtime: &'a OpenCodeRuntime,
    signal: AbortSignal,
}

impl<'a> TurnAdmission<'a> {
    fn new(runtime: &'a OpenCodeRuntime, execution: &OpenCodeExecutionRequest) -> Self {
        let signal = execution
            .execution_admission
            .as_ref()
            .map(|admission| AbortSignal::from_token(admission.signal().child_token()))
            .unwrap_or_default();
        runtime.endpoint.turn_admission_started();
        Self { runtime, signal }
    }
}

impl Drop for TurnAdmission<'_> {
    fn drop(&mut self) {
        self.signal.token().cancel();
        self.runtime.endpoint.turn_admission_finished();
        if self.runtime.is_temporarily_unavailable() {
            self.runtime.idle.close_instance_if_idle();
        }
    }
}

struct RetireTurn<'a>(&'a OpenCodeOperationRoutes, &'a OpenCodeTurnContext);

impl Drop for RetireTurn<'_> {
    fn drop(&mut self) {
        self.0.retire_turn(self.1);
    }
}
