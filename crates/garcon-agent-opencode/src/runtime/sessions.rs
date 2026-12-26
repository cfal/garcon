use garcon_base::panic_containment::{contain_future, contain_sync, defer, test_fault};
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    execution::AgentRunningSession,
};

use super::{
    super::{
        endpoint_coordinator::{OpenCodeFork, OpenCodeForkOptions},
        permissions::map_permission_mode,
        runtime_types::OpenCodeSessionSettingsPatch,
        sdk_result::{
            create_open_code_request_scope, is_open_code_not_found_result,
            throw_open_code_result_error,
        },
        turn_events::{OpenCodeTurnContext, relocate_open_code_session},
    },
    *,
};

const RETAINED_SESSION_DELETION_LIMIT: usize = 256;

pub(super) fn session_params(id: &str) -> Map<String, Value> {
    Map::from_iter([("sessionID".to_owned(), json!(id))])
}

pub(super) fn interrupt_params(id: &str, turn: &OpenCodeTurnContext) -> Map<String, Value> {
    let mut params = session_params(id);
    params.insert(
        "promptPartID".into(),
        json!(turn.borrow().provider_prompt_part_id),
    );
    params
}

impl OpenCodeRuntime {
    pub(super) async fn delete_session_best_effort(
        self: &Rc<Self>,
        id: String,
        scope: OpenCodeRequestScope,
        original: Option<(Rc<dyn OpenCodeClient>, Option<u64>)>,
    ) {
        let runtime = self.clone();
        let _ = self
            .endpoint
            .run_protected_native_cleanup(move || async move {
                let current = runtime.get_client_if_initialized();
                let client = match (original, current) {
                    (Some((original, generation)), Some(current))
                        if Rc::ptr_eq(&original, &current)
                            && generation
                                .is_none_or(|generation| generation == runtime.generation()) =>
                    {
                        Some(original)
                    }
                    (_, current) => current,
                };
                if let Some(client) = client {
                    if runtime
                        .delete_through(
                            "OpenCode cancelled session delete",
                            &id,
                            client.clone(),
                            &scope,
                        )
                        .await
                        .is_err()
                    {
                        runtime.retain_session_deletion(id, scope, Some(client));
                    }
                } else {
                    runtime.retain_session_deletion(id, scope, None);
                }
                Ok(())
            })
            .await;
    }

    async fn delete_through(
        &self,
        label: &'static str,
        id: &str,
        client: Rc<dyn OpenCodeClient>,
        scope: &OpenCodeRequestScope,
    ) -> ExecutorResult<()> {
        let result = self
            .scoped_request(
                label,
                client,
                OpenCodeRequest::SessionDelete,
                session_params(id),
                scope,
                OpenCodeRequestControl::default(),
            )
            .await?;
        if !is_open_code_not_found_result(&result) {
            throw_open_code_result_error(&result, "OpenCode cancelled session delete failed")?;
        }
        Ok(())
    }

    fn retain_session_deletion(
        self: &Rc<Self>,
        id: String,
        scope: OpenCodeRequestScope,
        attempted: Option<Rc<dyn OpenCodeClient>>,
    ) {
        let discarded = {
            let mut state = self.state.borrow_mut();
            let pending = &mut state.pending_session_deletions;
            pending.shift_remove(&id);
            if pending.len() >= RETAINED_SESSION_DELETION_LIMIT {
                Some((id, pending.len()))
            } else {
                pending.insert(id, scope);
                None
            }
        };
        if let Some((id, retained)) = discarded {
            self.logger.warn(
                "Discarding an OpenCode retained session deletion at capacity",
                Some(&log_fields([
                    ("sessionId", json!(id)),
                    ("retained", json!(retained)),
                ])),
            );
            return;
        }
        if attempted
            .zip(self.get_client_if_initialized())
            .is_some_and(|(old, current)| !Rc::ptr_eq(&old, &current))
        {
            self.drain_pending_session_deletions();
        }
    }

    pub(super) fn drain_pending_session_deletions(self: &Rc<Self>) {
        let pending = std::mem::take(&mut self.state.borrow_mut().pending_session_deletions);
        for (id, scope) in pending {
            let runtime = self.clone();
            drop(
                self.endpoint
                    .run_protected_native_cleanup(move || async move {
                        let attempted = RefCell::new(None);
                        let result = runtime
                            .with_client_lease(
                                |client| {
                                    attempted.replace(Some(client.clone()));
                                    runtime.delete_through(
                                        "OpenCode retained session delete",
                                        &id,
                                        client,
                                        &scope,
                                    )
                                },
                                None,
                            )
                            .await;
                        if result.is_err() {
                            runtime.retain_session_deletion(id, scope, attempted.into_inner());
                        }
                        Ok(())
                    }),
            );
        }
    }

    pub fn run_protected_native_fork<T, F>(
        &self,
        operation: impl FnOnce() -> F,
    ) -> LocalBoxFuture<'static, ExecutorResult<T>>
    where
        T: 'static,
        F: Future<Output = ExecutorResult<T>> + 'static,
    {
        self.endpoint.run_protected_native_fork(operation)
    }

    pub(crate) async fn fork_session(
        self: &Rc<Self>,
        source_id: &str,
        options: OpenCodeForkOptions,
        permission_mode: Option<PermissionMode>,
    ) -> ExecutorResult<OpenCodeFork> {
        if self
            .session(garcon_js::trim(source_id))
            .is_some_and(|session| {
                let session = session.borrow();
                session.status == SessionStatus::Running && session.turn.borrow().compaction
            })
        {
            return Err(AgentIntegrationError::new(
                Code::TRANSCRIPT_UNAVAILABLE,
                "The OpenCode source session is compacting; fork after it settles",
                true,
                Some(Map::from_iter([(
                    "nativeForkReason".to_owned(),
                    json!("not-settled"),
                )])),
            )
            .into());
        }
        let scope = create_open_code_request_scope(options.project_path.as_deref());
        let signal = options.signal.clone();
        let fork = self
            .endpoint
            .fork_session(
                source_id,
                options,
                |instance, request| {
                    let scope = &scope;
                    let signal = &signal;
                    async move {
                        self.assert_instance_current(&instance)?;
                        if scope.directory.is_some() {
                            let source = self
                                .scoped_request(
                                    "OpenCode fork source lookup",
                                    instance.client.clone(),
                                    OpenCodeRequest::SessionGet,
                                    session_params(garcon_js::trim(source_id)),
                                    scope,
                                    OpenCodeRequestControl {
                                        signal: signal.clone(),
                                        ..Default::default()
                                    },
                                )
                                .await?;
                            if let Some(signal) = signal {
                                signal.throw_if_aborted()?;
                            }
                            self.assert_instance_current(&instance)?;
                            if crate::sdk_result::has_open_code_result_error(&source) {
                                return Ok(source);
                            }
                            crate::forking::check_directory(&source["data"], scope)?;
                        }
                        self.run_request(request).await
                    }
                },
                |client, id, scope| async move {
                    self.delete_session_best_effort(id, scope, Some((client, None)))
                        .await;
                    Ok(())
                },
            )
            .await?;
        let update: ExecutorResult<()> = async {
            self.assert_instance_current(fork.instance())?;
            if let Some(signal) = &signal {
                signal.throw_if_aborted()?;
            }
            let Some(mode) = permission_mode else {
                return Ok(());
            };
            let mut params = session_params(&fork.id);
            params.insert(
                "permission".to_owned(),
                json!(map_permission_mode(mode.as_str())),
            );
            let result = self
                .scoped_request(
                    "OpenCode fork permission update",
                    fork.instance().client.clone(),
                    OpenCodeRequest::SessionUpdate,
                    params,
                    &scope,
                    OpenCodeRequestControl {
                        signal: signal.clone(),
                        timeout: OpenCodeRequestTimeout::Unbounded,
                    },
                )
                .await?;
            if let Some(signal) = &signal {
                signal.throw_if_aborted()?;
            }
            self.assert_instance_current(fork.instance())?;
            throw_open_code_result_error(&result, "Failed to apply OpenCode fork permission mode")?;
            Ok(())
        }
        .await;
        if let Err(failure) = update {
            self.delete_session_best_effort(fork.id, scope, None).await;
            if let Some(signal) = &signal {
                signal.throw_if_aborted()?;
            }
            return Err(AgentIntegrationError::new(
                Code::TRANSCRIPT_UNAVAILABLE,
                failure.to_string(),
                true,
                None,
            )
            .into());
        }
        Ok(fork)
    }

    pub async fn discard_session(self: &Rc<Self>, id: &str, project_path: Option<&str>) {
        self.delete_session_best_effort(
            id.to_owned(),
            create_open_code_request_scope(project_path),
            None,
        )
        .await;
    }

    pub async fn move_session(
        self: &Rc<Self>,
        id: &str,
        directory: &str,
        signal: AbortSignal,
    ) -> ExecutorResult<()> {
        self.endpoint
            .move_session(id, directory, signal, |request| self.run_request(request))
            .await?;
        if let Some(session) = self.session(garcon_js::trim(id)) {
            relocate_open_code_session(&session, garcon_js::trim(directory), self.now());
        }
        Ok(())
    }

    pub async fn release_session(
        self: &Rc<Self>,
        chat_id: &str,
        id: Option<&str>,
    ) -> ExecutorResult<()> {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let Some(session) = self
            .session(id)
            .filter(|session| session.borrow().chat_id == chat_id)
        else {
            return Ok(());
        };
        let id = id.to_owned();
        let chat_id = chat_id.to_owned();
        let runtime = self.clone();
        self.endpoint
            .run_protected_native_cleanup(move || async move {
                let pending = runtime.pending_session_abort(&session);
                if let Some(pending) = pending {
                    pending.await;
                }
                if !runtime.is_current_session(&id, &session) {
                    return Ok(());
                }
                let instance = runtime.instance();
                if let Some(instance) = instance {
                    let scope = {
                        let mut data = session.borrow_mut();
                        if data.status == SessionStatus::Running {
                            data.provider_work_requires_quiescence = true;
                        }
                        OpenCodeRequestScope {
                            directory: data.directory.clone(),
                        }
                    };
                    runtime
                        .quiesce_retired_provider_work(&instance, &id, &session, &scope)
                        .await?;
                }
                if !runtime.is_current_session(&id, &session) {
                    return Ok(());
                }
                runtime.routes.retire_session(&chat_id, &id);
                runtime.decisions.cancel_for_session(&id, "cancelled");
                runtime.settle_waiter(&id, Err(shared_error("Error", "OpenCode session released")));
                runtime.remove_session(&id);
                Ok(())
            })
            .await
    }

    pub fn abort(self: &Rc<Self>, id: &str) -> LocalBoxFuture<'static, bool> {
        self.abort_with_reason(id, None)
    }

    pub(super) fn abort_with_reason(
        self: &Rc<Self>,
        id: &str,
        reason: Option<&'static str>,
    ) -> LocalBoxFuture<'static, bool> {
        let Some(session) = self
            .session(id)
            .filter(|session| session.borrow().status == SessionStatus::Running)
        else {
            return async { false }.boxed_local();
        };
        if let Some(pending) = self.pending_session_abort(&session) {
            return pending.boxed_local();
        }
        let turn = session.borrow().turn.clone();
        self.steering.stage_pending_cleanup(&session);
        {
            let mut session = session.borrow_mut();
            session.provider_work_requires_quiescence = true;
            session.aborting = Some(true);
        }
        let (send, receive) = oneshot::channel();
        let pending = async move { receive.await.unwrap_or(false) }
            .boxed_local()
            .shared();
        self.state
            .borrow_mut()
            .pending_session_aborts
            .insert(session.clone(), pending.clone());
        let release = defer({
            let runtime = self.clone();
            let session = session.clone();
            move || {
                runtime
                    .state
                    .borrow_mut()
                    .pending_session_aborts
                    .shift_remove(&session);
            }
        });
        let recover = defer({
            let runtime = self.clone();
            let session = session.clone();
            let turn = turn.clone();
            let id = id.to_owned();
            move || {
                let _ = contain_sync("opencode.session_abort.recover", || {
                    runtime.recover_unsettled_abort(&id, &session, &turn);
                });
            }
        });
        let runtime = self.clone();
        let id = id.to_owned();
        spawn_local(async move {
            let recover = recover;
            let aborted = contain_future("opencode.session_abort", async {
                test_fault::maybe_panic("opencode.session_abort");
                runtime
                    .abort_running_session(&id, &session, &turn, reason)
                    .await
            })
            .await;
            let result = match aborted {
                Ok(result) => {
                    recover.disarm();
                    result
                }
                Err(report) => {
                    report.warn_agent(
                        runtime.logger.as_ref(),
                        "OpenCode session abort failed",
                        &[("agentSessionId", json!(id))],
                    );
                    recover.run_now();
                    false
                }
            };
            release.run_now();
            let _ = send.send(result);
        });
        pending.boxed_local()
    }

    fn recover_unsettled_abort(
        &self,
        id: &str,
        session: &OpenCodeSession,
        turn: &super::super::turn_events::OpenCodeTurnContext,
    ) {
        {
            let mut data = session.borrow_mut();
            if data.turn != *turn || data.aborting != Some(true) {
                return;
            }
            data.aborting = Some(false);
        }
        self.release_deferred_terminal(id, session);
    }

    async fn abort_running_session(
        self: &Rc<Self>,
        id: &str,
        session: &OpenCodeSession,
        turn: &super::super::turn_events::OpenCodeTurnContext,
        reason: Option<&str>,
    ) -> bool {
        let runtime = self;
        {
            let mut data = session.borrow_mut();
            if data.turn != *turn {
                return false;
            }
            let current_session = runtime.is_current_session(id, session);
            if !current_session || data.status != SessionStatus::Running {
                data.aborting = Some(false);
                if !current_session || runtime.instance().is_none() {
                    data.provider_work_requires_quiescence = false;
                }
                return false;
            }
        }
        let result: ExecutorResult<()> = async {
            if !turn.borrow().delivery_admitted {
                return Ok(());
            }
            let client = runtime.get_client_if_initialized().ok_or_else(closed)?;
            if client.cancel_preparation(id, &turn.borrow().provider_prompt_part_id) {
                return Ok(());
            }
            let scope = OpenCodeRequestScope {
                directory: session.borrow().directory.clone(),
            };
            let result = runtime
                .scoped_request(
                    "OpenCode session abort",
                    client.clone(),
                    OpenCodeRequest::SessionAbort,
                    interrupt_params(id, turn),
                    &scope,
                    OpenCodeRequestControl::default(),
                )
                .await?;
            throw_open_code_result_error(&result, "OpenCode session abort failed")?;
            runtime
                .await_event_barrier(client, scope.directory, None)
                .await
        }
        .await;
        test_fault::maybe_panic("opencode.session_abort.settle");
        if !runtime.is_current_session(id, session) || session.borrow().turn != *turn {
            return false;
        }
        session.borrow_mut().aborting = Some(false);
        if let Some(reason) = reason
            && session.borrow().status == SessionStatus::Running
        {
            session.borrow_mut().deferred_terminal = None;
            let message = if result.is_ok() {
                format!("{reason} The turn was stopped.")
            } else {
                format!("{reason} Stop failed. Native work may still be running.")
            };
            runtime.fail_turn_for_provider_error(id, session, &message, None);
            return result.is_ok();
        }
        if let Err(failure) = result {
            let message = "OpenCode session abort failed";
            let fields = log_fields([
                ("agentSessionId", json!(id)),
                ("error", json!(failure.to_string())),
            ]);
            log_contained(runtime.logger.as_ref(), message, || {
                runtime.logger.warn(message, Some(&fields));
            });
            runtime.release_deferred_terminal(id, session);
            return false;
        }
        {
            let mut data = session.borrow_mut();
            if data.status != SessionStatus::Running {
                return false;
            }
            data.provider_work_requires_quiescence = data.active_steering_deliveries > 0;
            data.status = SessionStatus::Aborted;
            data.deferred_terminal = None;
            data.last_activity_at = runtime.now();
        }
        runtime.steering.stage_pending_cleanup(session);
        if turn.borrow().provider_prompt_request_completed
            || turn.borrow().provider_message_id.is_none()
        {
            runtime.routes.retire_turn(turn);
        }
        runtime.decisions.cancel_for_session(id, "aborted");
        let operation = turn.borrow().operation.clone();
        runtime.publish_finished(id, &operation, None);
        runtime.settle_waiter(id, Err(shared_error("Error", "OpenCode session aborted")));
        true
    }

    fn pending_session_abort(&self, session: &OpenCodeSession) -> Option<AbortWork> {
        self.state
            .borrow()
            .pending_session_aborts
            .get(session)
            .cloned()
    }

    pub(super) async fn quiesce_session_before_turn(
        self: &Rc<Self>,
        id: &str,
        session: &OpenCodeSession,
    ) {
        let pending = self.pending_session_abort(session);
        let running = session.borrow().status == SessionStatus::Running;
        if let Some(pending) = pending {
            pending.await;
        } else if running {
            self.abort(id).await;
        }
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.session(id)
            .is_some_and(|session| session.borrow().status == SessionStatus::Running)
    }

    pub(crate) fn validate_permission_mode(
        &self,
        id: &str,
        mode: PermissionMode,
    ) -> ExecutorResult<()> {
        if let Some(session) = self.session(id)
            && session.borrow().status == SessionStatus::Running
            && let Some(route) = self.routes.route_for_turn(&session.borrow().turn)
            && match route.permission_mode {
                PermissionMode::BypassPermissions => mode != PermissionMode::BypassPermissions,
                PermissionMode::AcceptEdits => {
                    matches!(mode, PermissionMode::Default | PermissionMode::Plan)
                }
                PermissionMode::Default | PermissionMode::Plan | PermissionMode::ManualBypass => {
                    false
                }
            }
        {
            return Err(AgentIntegrationError::new(
                Code::INVALID_SETTINGS,
                "OpenCode is still working with wider access. Stop the turn before you choose a stricter permission mode.",
                false, None,
            ).into());
        }
        Ok(())
    }

    pub fn update_session_settings(&self, id: &str, patch: OpenCodeSessionSettingsPatch) {
        if let Some(session) = self.session(id)
            && let Some(mode) = patch.permission_mode
        {
            session.borrow_mut().permission_mode = mode;
            if let Some(route) = self.routes.route_for_turn(&session.borrow().turn)
                && matches!(
                    route.approval_mode.replace(mode),
                    PermissionMode::ManualBypass | PermissionMode::BypassPermissions
                )
                && !matches!(
                    mode,
                    PermissionMode::ManualBypass | PermissionMode::BypassPermissions
                )
            {
                route
                    .automatic_approval
                    .take()
                    .abort(shared_error("AbortError", "OpenCode manual bypass ended"));
            }
        }
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.session_snapshot()
            .iter()
            .filter_map(|(id, session)| {
                let session = session.borrow();
                (session.status == SessionStatus::Running).then(|| AgentRunningSession {
                    agent_session_id: id.clone(),
                    status: Some("running".to_owned()),
                    started_at: Some(session.started_at.clone()),
                })
            })
            .collect()
    }
}
