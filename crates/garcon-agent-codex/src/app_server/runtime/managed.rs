use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use futures::future::join_all;
use garcon_agents_common::{
    execution::provider_proxy::launch_proxy_for_admission,
    execution::runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget},
    lifecycle::process_exit_fence::{PreviousProcessNotExited, UnconfirmedProcessExit},
    shared::idle_session_purger::{
        DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, IdleSessionPurger,
        purge_idle_sessions,
    },
    shared::shared_probe::wait_unless_aborted,
};
use garcon_base::{log::AgentLogger, panic_containment::defer};
use garcon_contract::{
    chat_types::{ChatMessage, ErrorMessage},
    provider_proxy::ProviderProxyPolicy,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::{AgentExecutionAdmission, AgentRunningSession},
    host::{AgentProxyReader, InheritProxy},
    producer::AgentFinalResponse,
    resources::ExecutorResult,
    services::{AgentSteerRejectionReason, AgentSteerResult},
};
use garcon_js::{
    clock::{Clock, SystemClock, to_iso_string},
    json::Opaque,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio_util::task::TaskTracker;

use crate::{
    app_server::{
        approvals::is_approval_request,
        client::{CodexAppServerClient, CodexAppServerEvent, CodexAppServerExit},
        durability::{MaterializedThreadOptions, wait_for_materialized_thread},
        endpoint_runtime::assert_codex_session_endpoint,
        native_path_discovery_refresh::NativePathDiscoveryRefreshLimiter,
        operation_routes::{CodexOperation, publish_failed, publish_finished, publish_rows},
        protocol::{CodexTurnStatus, JsonRpcNotification},
        request_builders::{
            CodexConfirmedThreadSettings, CodexSandboxMode, CodexThreadConfiguration,
            CodexThreadSettings, CodexThreadSettingsTarget, TurnStartRequest, build_codex_env,
            build_thread_start_params, build_turn_start_params, codex_sandbox_settings,
            codex_source_runtime_identity, codex_thread_settings_target,
            parse_leading_slash_command, thread_settings_target_from_snapshot,
            write_tracked_attachments_to_temp_files,
        },
        runtime_session_state::{CodexTurnRoutes, FinishSessionOptions, RunningStatus},
        runtime_support::{
            CAPACITY_RETRY_DELAYS, MAX_CAPACITY_RETRIES, NoopLogger, denial_response_for_request,
            humanize_codex_app_server_error, is_active_session_status, is_capacity_error,
            is_terminal_session_status, merge_finish_options,
        },
        steering::{rejected_codex_steer, steer_codex_session},
    },
    runtime_types::{
        CodexExecutionRequest, CodexProviderConfig, CodexStartRequest, CodexStartedSession,
        restore_admission_abort,
    },
    service_tier::{assert_effective_tier, codex_service_tier, normalize_codex_service_tier},
    slash_command_discovery::CodexSkillDiscovery,
};
use garcon_interface::native_message_source::NativeSourced;

use super::{
    client_events::{BufferedClientEvent, CodexClientEvents},
    deny_unowned_approval,
    permission_events::{CodexApprovalEvents, CodexApprovalRoute},
    reject_unsupported_request,
    source_registry::{
        CodexSessionSource, CodexSourceActivation, CodexSourceRegistry, PendingFinish, Reactivation,
    },
    terminal::detached_turn_failure,
    turn_events::{CodexObservedTurnCompletion, dispatch_turn_notification},
    utility::CodexAppServerUtility,
    wire_client,
};

mod capacity_retry;
mod fork;
mod resume;

type CodexClientFactory = Rc<
    dyn Fn(
        Option<IndexMap<String, String>>,
        Option<&CodexProviderConfig>,
        ProviderProxyPolicy,
    ) -> ExecutorResult<CodexAppServerClient>,
>;

pub struct CodexAppServerRuntimeOptions {
    pub proxy: Rc<dyn AgentProxyReader>,
    pub create_client: CodexClientFactory,
    pub new_occurrence_id: Rc<dyn Fn() -> String>,
    pub logger: Rc<dyn AgentLogger>,
    pub clock: Rc<dyn Clock>,
    pub materialization_timeout: Duration,
    pub settings_timeout: Duration,
    pub capacity_retry_delays: Vec<Duration>,
    pub retained_source_idle_ms: i64,
    pub retained_source_purge_interval_ms: u64,
    pub refresh: NativePathDiscoveryRefreshLimiter,
}

impl CodexAppServerRuntimeOptions {
    pub fn new(
        create_client: CodexClientFactory,
        new_occurrence_id: Rc<dyn Fn() -> String>,
    ) -> Self {
        Self {
            proxy: Rc::new(InheritProxy),
            create_client,
            new_occurrence_id,
            logger: Rc::new(NoopLogger),
            clock: Rc::new(SystemClock),
            materialization_timeout: Duration::from_secs(10),
            settings_timeout: Duration::from_secs(10),
            capacity_retry_delays: CAPACITY_RETRY_DELAYS.to_vec(),
            retained_source_idle_ms: DEFAULT_IDLE_SESSION_MAX_AGE_MS,
            retained_source_purge_interval_ms: DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
            refresh: NativePathDiscoveryRefreshLimiter::default(),
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum RuntimePhase {
    #[default]
    Open,
    Closed,
}

#[derive(Default)]
struct RuntimeState {
    phase: RuntimePhase,
    sources: CodexSourceRegistry,
    clients: IndexMap<usize, ManagedClient>,
}

struct ManagedRuntime {
    proxy: Rc<dyn AgentProxyReader>,
    create_client: CodexClientFactory,
    logger: Rc<dyn AgentLogger>,
    clock: Rc<dyn Clock>,
    state: RefCell<RuntimeState>,
    approvals: Rc<CodexApprovalEvents>,
    utility: CodexAppServerUtility,
    skills: CodexSkillDiscovery,
    materialization_timeout: Duration,
    settings_timeout: Duration,
    capacity_retry_delays: Vec<Duration>,
    idle_purger: IdleSessionPurger,
    retained_source_idle_ms: i64,
    retained_source_purge_interval: Duration,
    attachment_directories: TaskTracker,
}

#[derive(Clone)]
struct ManagedClient {
    client: CodexAppServerClient,
    kind: ManagedClientKind,
}

#[derive(Clone)]
enum ManagedClientKind {
    Session { threads: Vec<String> },
    PaginatedHistory,
}

impl ManagedClient {
    fn exit_keys(&self) -> Vec<String> {
        match &self.kind {
            ManagedClientKind::Session { threads } if threads.is_empty() => {
                vec![format!("app-server {}", self.client.identity())]
            }
            ManagedClientKind::Session { threads } => threads.clone(),
            ManagedClientKind::PaginatedHistory => {
                vec![format!(
                    "paginated history reader {}",
                    self.client.identity()
                )]
            }
        }
    }

    fn owns_thread(&self, thread_id: &str) -> bool {
        matches!(&self.kind, ManagedClientKind::Session { threads }
            if threads.iter().any(|thread| thread == thread_id))
    }
}

#[derive(Clone)]
pub struct CodexAppServerRuntime(Rc<ManagedRuntime>);

enum SettingsAction {
    Unloaded,
    Apply(Rc<CodexSessionSource>),
    Retire(Rc<CodexSessionSource>),
}

struct CapturedSteerTarget {
    source: Weak<CodexSessionSource>,
    turn_id: String,
    used: Cell<bool>,
}

impl CodexAppServerRuntime {
    fn sources(&self) -> std::cell::Ref<'_, CodexSourceRegistry> {
        std::cell::Ref::map(self.0.state.borrow(), |state| &state.sources)
    }

    fn is_closed(&self) -> bool {
        self.0.state.borrow().phase == RuntimePhase::Closed
    }

    fn close_admission(&self) {
        self.0.state.borrow_mut().phase = RuntimePhase::Closed;
    }

    pub fn new(options: CodexAppServerRuntimeOptions) -> Self {
        let create_shared_client: Rc<dyn Fn() -> ExecutorResult<CodexAppServerClient>> = {
            let create = options.create_client.clone();
            Rc::new(move || create(None, None, Default::default()))
        };
        let utility = CodexAppServerUtility::new(
            create_shared_client.clone(),
            options.logger.clone(),
            options.refresh,
        );
        let skills = CodexSkillDiscovery::new(create_shared_client, options.logger.clone());
        Self(Rc::new(ManagedRuntime {
            proxy: options.proxy,
            create_client: options.create_client,
            approvals: Rc::new(CodexApprovalEvents::new(
                options.logger.clone(),
                options.clock.clone(),
                options.new_occurrence_id,
            )),
            logger: options.logger,
            clock: options.clock,
            state: RefCell::default(),
            utility,
            skills,
            materialization_timeout: options.materialization_timeout,
            settings_timeout: options.settings_timeout,
            capacity_retry_delays: options
                .capacity_retry_delays
                .into_iter()
                .take(MAX_CAPACITY_RETRIES)
                .collect(),
            idle_purger: IdleSessionPurger::default(),
            retained_source_idle_ms: options.retained_source_idle_ms,
            retained_source_purge_interval: Duration::from_millis(
                options.retained_source_purge_interval_ms,
            ),
            attachment_directories: TaskTracker::new(),
        }))
    }

    pub async fn start_session(
        &self,
        request: CodexStartRequest,
    ) -> ExecutorResult<CodexStartedSession> {
        request.execution.assert_open()?;
        let (client, events) = self.new_client(
            request.execution.env_overrides.as_ref(),
            request.execution.activation.codex_config.as_ref(),
            None,
            self.execution_proxy(&request.execution).await?,
        )?;
        let mut active = None;
        let result = self
            .start_session_inner(&request, &client, &events, &mut active)
            .await;
        if let Err(error) = &result {
            let admission_closed = request.execution.assert_open().is_err();
            let shutdown = if active.is_none() || admission_closed {
                Some(self.shutdown_client(&client))
            } else {
                None
            };
            let message = humanize_codex_app_server_error(error.as_ref());
            if let Some(source) = active {
                let options = if admission_closed {
                    FinishSessionOptions {
                        aborted: true,
                        ..Default::default()
                    }
                } else {
                    FinishSessionOptions {
                        failed_message: Some(message),
                        ..Default::default()
                    }
                };
                self.finish_session(&source, options, Some(&request.execution.operation));
                if admission_closed {
                    self.retire_source(&source);
                }
            } else {
                events.discard();
                if !admission_closed {
                    let op = &request.execution.operation;
                    publish_failed(self.0.logger.as_ref(), &op.chat_id, message, Some(op));
                }
            }
            if let Some(shutdown) = shutdown {
                shutdown.await;
            }
        }
        result
    }

    async fn start_session_inner(
        &self,
        request: &CodexStartRequest,
        client: &CodexAppServerClient,
        events: &CodexClientEvents,
        active: &mut Option<Rc<CodexSessionSource>>,
    ) -> ExecutorResult<CodexStartedSession> {
        let execution = &request.execution;
        let initialized = client.connect().await?;
        execution.assert_open()?;
        let params = build_thread_start_params(&execution.activation);
        let started = client.request("thread/start", Some(&params), None).await?;
        execution.assert_open()?;
        let source =
            self.activate_session(execution, client.clone(), &started, &initialized, None)?;
        *active = Some(source.clone());
        events.release()?;
        execution.assert_open()?;
        self.assert_thread_exited(&source.thread_id)?;
        let reported_path = source.native_path();
        if let Some(on_activated) = &request.on_session_activated {
            on_activated(CodexStartedSession {
                agent_session_id: source.thread_id.clone(),
                native_path: reported_path.clone(),
            })?;
        }
        execution.mark_started().await?;
        self.start_requested_turn(&source, execution).await?;

        let native_path = wait_for_materialized_thread(
            &source.thread_id,
            reported_path.as_deref(),
            MaterializedThreadOptions {
                timeout: self.0.materialization_timeout,
                ..Default::default()
            },
        )
        .await?;
        source.set_native_path(native_path.clone());
        self.0.utility.clear_thread_list_caches();
        Ok(CodexStartedSession {
            agent_session_id: source.thread_id.clone(),
            native_path: Some(native_path),
        })
    }

    async fn start_requested_turn(
        &self,
        source: &CodexSessionSource,
        request: &CodexExecutionRequest,
    ) -> ExecutorResult<()> {
        if self.is_closed() {
            return Err("Codex session ended before starting the turn".into());
        }
        let attachments = write_tracked_attachments_to_temp_files(
            &request.images,
            Some(&self.0.attachment_directories),
        )
        .await?;
        let previous = source.take_attachment_cleanup();
        if let Some(cleanup) = previous {
            cleanup.await;
        }
        if self.is_closed() || !self.is_current(source) {
            attachments.cleanup.await;
            return Err("Codex session ended before starting the turn".into());
        }
        source.set_attachment_cleanup(attachments.cleanup);
        let project_path = &request.activation.project_path;
        let skills = if !project_path.is_empty()
            && parse_leading_slash_command(&request.command).is_some()
        {
            self.0.skills.skill_refs(project_path).await.ok()
        } else {
            None
        };
        if request.assert_open().is_err() || !self.is_current(source) {
            let cleanup = source.take_attachment_cleanup();
            if let Some(cleanup) = cleanup {
                cleanup.await;
            }
            return Err("Codex session ended before starting the turn".into());
        }
        self.assert_thread_exited(&source.thread_id)?;
        let generation = source.turn_attempt();
        source.expect_turn(request.operation.clone());
        let input = TurnStartRequest {
            thread_id: source.thread_id.clone(),
            command: request.command.clone(),
            image_paths: Some(attachments.image_paths),
            file_paths: Some(attachments.file_paths),
            model: request.activation.model.clone(),
            project_path: project_path.clone(),
            permission_mode: request.activation.permission_mode,
            thinking_mode: request.thinking_mode,
            speed: request.activation.speed,
            client_message_id: request.client_message_id.clone(),
            skills,
        };
        let response = source
            .client
            .request("turn/start", Some(&build_turn_start_params(&input)), None)
            .await?;
        if self.can_apply_turn_attempt(source, generation) {
            let turn_id = response["turn"]["id"]
                .as_str()
                .ok_or("Invalid Codex turn/start response id")?;
            source.adopt_turn(turn_id, request.operation.clone());
        }
        Ok(())
    }

    fn activate_session(
        &self,
        request: &CodexExecutionRequest,
        client: CodexAppServerClient,
        response: &Value,
        initialized: &Value,
        previous_path: Option<&str>,
    ) -> ExecutorResult<Rc<CodexSessionSource>> {
        let thread = &response["thread"];
        let thread_id = thread["id"]
            .as_str()
            .ok_or("Invalid Codex thread response id")?;
        self.bind_thread(&client, thread_id)?;
        let requested = codex_thread_settings_target(&request.thread_configuration());
        assert_effective_sandbox(requested.permission_mode, response)?;
        let confirmed_settings = initial_thread_settings(&requested, response)?;
        let admitted_tier = codex_service_tier(request.activation.speed);
        assert_effective_tier(
            admitted_tier,
            response["serviceTier"].as_str(),
            &confirmed_settings.model,
        )?;
        let source = Rc::new(CodexSessionSource::new(
            thread_id.into(),
            client,
            request.operation.clone(),
            CodexSourceActivation {
                native_path: thread["path"].as_str().or(previous_path).map(str::to_owned),
                codex_home: initialized["codexHome"]
                    .as_str()
                    .filter(|home| !home.is_empty())
                    .map(str::to_owned),
                model_endpoint_id: request
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.endpoint_id.clone()),
                runtime_identity: codex_source_runtime_identity(
                    request.env_overrides.as_ref(),
                    request.activation.codex_config.as_ref(),
                ),
                started_at: self.timestamp()?,
                requested_mode: requested.permission_mode,
                confirmed_settings,
                provider_owns_effort: requested.effort.is_none(),
                settings_timeout: self.0.settings_timeout,
                admitted_tier,
            },
        ));
        let (latest, active) = {
            let sources = self.sources();
            (
                sources.latest_for_chat(&source.chat_id),
                sources.active(&source.thread_id),
            )
        };
        let mut shutdowns = IndexMap::new();
        for previous in [latest, active].into_iter().flatten() {
            shutdowns
                .entry(previous.client.identity())
                .or_insert_with(|| self.shutdown_client(&previous.client));
        }
        let previous = self.0.state.borrow_mut().sources.activate(source.clone());
        for (retired, displaced) in previous {
            drop(displaced);
            self.cleanup_retired(&retired);
        }
        for shutdown in shutdowns.into_values() {
            tokio::task::spawn_local(shutdown);
        }
        Ok(source)
    }

    async fn execution_proxy(
        &self,
        request: &CodexExecutionRequest,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        launch_proxy_for_admission(
            request.endpoint.as_ref().map(|endpoint| &endpoint.proxy),
            self.0.proxy.as_ref(),
            request.admission.as_deref(),
        )
        .await
    }

    fn new_client(
        &self,
        env: Option<&IndexMap<String, String>>,
        config: Option<&CodexProviderConfig>,
        thread_id: Option<&str>,
        proxy: ProviderProxyPolicy,
    ) -> ExecutorResult<(CodexAppServerClient, CodexClientEvents)> {
        let client = self.open_owned_client(
            env,
            config,
            proxy,
            ManagedClientKind::Session {
                threads: thread_id.into_iter().map(str::to_owned).collect(),
            },
        )?;
        let runtime = Rc::downgrade(&self.0);
        let on_exit_runtime = runtime.clone();
        let events = CodexClientEvents::buffer(
            &client,
            self.0.logger.clone(),
            move |client, event| {
                if let Some(runtime) = runtime.upgrade() {
                    Self(runtime).dispatch(client, event)?;
                }
                Ok(())
            },
            move |client, exit| {
                if let Some(runtime) = on_exit_runtime.upgrade() {
                    Self(runtime).client_exited(client, exit);
                }
                Ok(())
            },
        );
        Ok((client, events))
    }

    fn open_owned_client(
        &self,
        env: Option<&IndexMap<String, String>>,
        config: Option<&CodexProviderConfig>,
        proxy: ProviderProxyPolicy,
        kind: ManagedClientKind,
    ) -> ExecutorResult<CodexAppServerClient> {
        if self.is_closed() {
            return Err("Codex app-server runtime is shut down".into());
        }
        let client = (self.0.create_client)(build_codex_env(env, config), config, proxy)?;
        if self.is_closed() {
            return Err("Codex app-server runtime is shut down".into());
        }
        client.retire_on_confirmed_exit();
        let replaced = self.0.state.borrow_mut().clients.insert(
            client.identity(),
            ManagedClient {
                client: client.clone(),
                kind,
            },
        );
        drop(replaced);
        Ok(client)
    }

    pub(in crate::app_server) async fn with_paginated_history_reader<T>(
        &self,
        read: impl AsyncFnOnce(&CodexAppServerClient) -> T,
    ) -> ExecutorResult<T> {
        let client = self.open_owned_client(
            None,
            None,
            ProviderProxyPolicy::Inherit,
            ManagedClientKind::PaginatedHistory,
        )?;
        let cleanup = defer(|| {
            tokio::task::spawn_local(self.shutdown_client(&client));
        });
        let runtime = Rc::downgrade(&self.0);
        wire_client(&client, self.0.logger.clone(), move |client, event| {
            let Some(runtime) = runtime.upgrade() else {
                return Ok(());
            };
            match event {
                CodexAppServerEvent::Exit(CodexAppServerExit::Exited(_)) => {
                    Self(runtime).forget_client(client);
                }
                CodexAppServerEvent::ServerRequest(request) => {
                    return if is_approval_request(request) {
                        deny_unowned_approval(client, runtime.logger.as_ref(), request)
                    } else {
                        reject_unsupported_request(client, request)
                    };
                }
                _ => {}
            }
            Ok(())
        });
        let loaded = read(&client).await;
        let closed = self.close_owned_client(&client).await;
        cleanup.disarm();
        closed?;
        Ok(loaded)
    }

    fn bind_thread(&self, client: &CodexAppServerClient, thread_id: &str) -> ExecutorResult<()> {
        {
            let clients = &mut self.0.state.borrow_mut().clients;
            let owned = clients
                .get_mut(&client.identity())
                .ok_or("Codex app-server is no longer owned")?;
            let ManagedClientKind::Session { threads } = &mut owned.kind else {
                return Err("Codex app-server is not a session client".into());
            };
            if !threads.iter().any(|bound| bound == thread_id) {
                threads.push(thread_id.to_owned());
            }
        }
        self.assert_thread_exited(thread_id)?;
        if self.is_closed() {
            return Err("Codex app-server runtime is shut down".into());
        }
        Ok(())
    }

    fn dispatch(
        &self,
        client: &CodexAppServerClient,
        event: BufferedClientEvent,
    ) -> ExecutorResult<()> {
        match event {
            BufferedClientEvent::ServerRequest(request) => {
                self.0
                    .approvals
                    .request(client, &request, |thread_id, turn_id| {
                        let (source, operation) = self
                            .sources()
                            .source_for_client_turn(client, thread_id, turn_id)?;
                        Some(CodexApprovalRoute {
                            operation,
                            permission_mode: source.settings.permission_mode(),
                            active: self.is_current(&source)
                                && is_active_session_status(source.status())
                                && source.is_active_turn(turn_id),
                        })
                    })
            }
            BufferedClientEvent::Notification(note) => self.notify(client, &note),
        }
    }

    fn notify(
        &self,
        client: &CodexAppServerClient,
        note: &JsonRpcNotification,
    ) -> ExecutorResult<()> {
        let params = note.params.as_deref().unwrap_or(&Value::Null);
        if note.method == "serverRequest/resolved" {
            return self.0.approvals.resolved(client, params);
        }
        if note.method == "thread/settings/updated" {
            let source = params["threadId"]
                .as_str()
                .and_then(|thread_id| self.sources().source_for_client_thread(client, thread_id));
            if let Some(source) = source {
                let settings: CodexThreadSettings =
                    serde_json::from_value(params["threadSettings"].clone())?;
                source.settings.handle_updated(&settings);
            }
            return Ok(());
        }
        if note.method == "turn/started"
            && let (Some(thread_id), Some(turn_id)) =
                (params["threadId"].as_str(), params["turn"]["id"].as_str())
        {
            let source = self.sources().session_for_client_thread(client, thread_id);
            if let Some(source) = source {
                let new_turn = source.routes(|routes| routes.operation_for_turn(turn_id).is_none());
                if new_turn && source.settings.is_fenced() {
                    let client = client.clone();
                    let runtime = self.clone();
                    let params = json!({"threadId":thread_id,"turnId":turn_id});
                    tokio::task::spawn_local(async move {
                        if let Err(error) =
                            client.request("turn/interrupt", Some(&params), None).await
                        {
                            runtime
                                .log_error("Codex fenced-turn interruption failed", error.as_ref());
                        }
                    });
                    let operation = source.routes(CodexTurnRoutes::last_or_source_operation);
                    self.finish_session(
                        &source,
                        FinishSessionOptions {
                            failed_message: Some(
                                "Codex automatic turn blocked after an ambiguous settings update"
                                    .into(),
                            ),
                            ..Default::default()
                        },
                        Some(&operation),
                    );
                    return Ok(());
                }
            }
        }
        if note.method == "error" {
            let route = params["threadId"]
                .as_str()
                .zip(params["turnId"].as_str())
                .and_then(|(thread_id, turn_id)| {
                    self.sources()
                        .source_for_client_turn(client, thread_id, turn_id)
                });
            if let Some((source, operation)) = route {
                let turn_id = params["turnId"].as_str().unwrap_or_default();
                let raw = &params["error"];
                let message = raw["message"]
                    .as_str()
                    .filter(|message| !message.is_empty())
                    .or_else(|| {
                        raw["additionalDetails"]
                            .as_str()
                            .filter(|message| !message.is_empty())
                    })
                    .unwrap_or("Codex app-server error");
                publish_rows(
                    self.0.logger.as_ref(),
                    &source.chat_id,
                    vec![NativeSourced::new(ChatMessage::Error(ErrorMessage {
                        timestamp: self.timestamp()?,
                        content: message.into(),
                    }))],
                    Some(&operation),
                );
                if params["willRetry"].as_bool() != Some(true) {
                    if self.is_current(&source) && source.is_active_turn(turn_id) {
                        if is_capacity_error(Some(raw)) {
                            source.set_capacity_failure(turn_id.into(), message.into());
                            return Ok(());
                        }
                        self.finish_session(
                            &source,
                            FinishSessionOptions {
                                failed_message: Some(message.into()),
                                ..Default::default()
                            },
                            Some(&operation),
                        );
                    } else {
                        self.publish_terminal(
                            &source,
                            Some(&operation),
                            Some(message.into()),
                            None,
                        );
                    }
                }
            }
            return Ok(());
        }
        if let Some(completion) = dispatch_turn_notification(
            || self.sources(),
            self.0.logger.as_ref(),
            client,
            &self.timestamp()?,
            note,
        ) {
            self.complete_turn(completion);
        }
        Ok(())
    }

    fn complete_turn(&self, completion: CodexObservedTurnCompletion) {
        let source = &completion.source;
        let operation = Some(&completion.operation);
        let failure = detached_turn_failure(&completion.turn).map(str::to_owned);
        if !completion.is_active {
            self.publish_terminal(
                source,
                operation.map(Rc::as_ref),
                failure,
                completion.final_response,
            );
            return;
        }
        source.advance_turn_attempt();
        let capacity = source.take_capacity_failure().filter(|(turn_id, _)| {
            completion.turn.status == Some(CodexTurnStatus::Failed)
                && *turn_id == completion.turn.id
        });
        if let Some(message) = failure {
            if completion.turn.status == Some(CodexTurnStatus::Failed)
                && (capacity.is_some() || is_capacity_error(completion.turn.error.as_deref()))
            {
                let message = capacity
                    .as_ref()
                    .map_or(message.as_str(), |(_, message)| message);
                if self.schedule_capacity_retry(
                    source.clone(),
                    completion.operation.clone(),
                    message,
                ) {
                    return;
                }
            }
            let message = capacity.map_or(message, |(_, message)| message);
            self.finish_session(
                source,
                FinishSessionOptions {
                    failed_message: Some(message),
                    ..Default::default()
                },
                operation,
            );
            return;
        }
        source.set_capacity_retries(0);
        let aborted = completion.turn.status == Some(CodexTurnStatus::Interrupted)
            || source.status() == RunningStatus::Interrupting;
        source.set_status(RunningStatus::Completing);
        source.routes_mut(CodexTurnRoutes::finish_active_turn);
        self.0.utility.clear_thread_list_caches();
        self.finish_session_with_response(
            source,
            FinishSessionOptions {
                aborted,
                emit_finished_on_abort: aborted,
                failed_message: None,
            },
            operation,
            if aborted {
                None
            } else {
                completion.final_response
            },
        );
    }

    fn finish_session(
        &self,
        source: &CodexSessionSource,
        options: FinishSessionOptions,
        operation: Option<&Rc<CodexOperation>>,
    ) {
        self.finish_session_with_response(source, options, operation, None);
    }

    fn finish_session_with_response(
        &self,
        source: &CodexSessionSource,
        options: FinishSessionOptions,
        operation: Option<&Rc<CodexOperation>>,
        response: Option<AgentFinalResponse>,
    ) {
        if !self.is_current(source) {
            return;
        }
        if source.has_deliveries() {
            let previous = source.take_pending_finish();
            let operation = operation.cloned().or_else(|| {
                previous
                    .as_ref()
                    .and_then(|current| current.operation.clone())
            });
            let options = merge_finish_options(
                previous.as_ref().map(|current| current.options.clone()),
                options,
            );
            let response = if options.aborted || options.failed_message.is_some() {
                None
            } else {
                response.or_else(|| previous.and_then(|current| current.response))
            };
            source.set_pending_finish(PendingFinish {
                options,
                operation,
                response,
            });
            return;
        }
        self.0.state.borrow_mut().sources.finish(source);
        source.mark_finished(
            if options.failed_message.is_some() {
                RunningStatus::Failed
            } else if options.aborted {
                RunningStatus::Aborted
            } else {
                RunningStatus::Completed
            },
            self.0.clock.now_ms(),
        );
        self.0.utility.clear_thread_list_caches();
        source.interrupt.clear();
        source.routes_mut(CodexTurnRoutes::finish_active_turn);
        self.cancel_approvals(
            source,
            if options.aborted {
                "aborted"
            } else {
                "session-complete"
            },
            true,
        );
        self.clean_attachments(source);
        if options.failed_message.is_some() || !options.aborted || options.emit_finished_on_abort {
            self.publish_terminal(
                source,
                operation.map(Rc::as_ref),
                options.failed_message,
                response,
            );
        }
        source.terminal.notify_waiters();
    }

    fn flush_pending_finish(&self, source: &CodexSessionSource) {
        if source.has_deliveries() {
            return;
        }
        let pending = source.take_pending_finish();
        if let Some(pending) = pending {
            self.finish_session_with_response(
                source,
                pending.options,
                pending.operation.as_ref(),
                pending.response,
            );
        }
    }

    fn publish_terminal(
        &self,
        source: &CodexSessionSource,
        operation: Option<&CodexOperation>,
        failure: Option<String>,
        response: Option<AgentFinalResponse>,
    ) {
        if operation.is_some_and(|operation| !operation.mark_terminal()) {
            return;
        }
        if let Some(message) = failure {
            publish_failed(self.0.logger.as_ref(), &source.chat_id, message, operation);
        } else {
            publish_finished(self.0.logger.as_ref(), &source.chat_id, operation, response);
        }
    }

    fn client_exited(&self, client: &CodexAppServerClient, exit: CodexAppServerExit) {
        if let CodexAppServerExit::Exited(_) = exit {
            self.forget_client(client);
        }
        let source = self.sources().for_client(client);
        if let Some(source) = source {
            if is_active_session_status(source.status()) {
                let operation = source.routes(CodexTurnRoutes::source_operation);
                self.finish_session(
                    &source,
                    FinishSessionOptions {
                        failed_message: Some(client.exit_message(exit)),
                        ..Default::default()
                    },
                    Some(&operation),
                );
            }
            self.retire_source(&source);
        }
    }

    fn retire_source(&self, source: &CodexSessionSource) {
        let retired = self.0.state.borrow_mut().sources.retire(&source.client);
        if let Some((retired, displaced)) = retired {
            drop(displaced);
            self.cleanup_retired(&retired);
        } else {
            self.clean_attachments(source);
        }
    }

    fn cleanup_retired(&self, source: &CodexSessionSource) {
        self.cancel_approvals(source, "cancelled", false);
        self.clean_attachments(source);
    }

    fn clean_attachments(&self, source: &CodexSessionSource) {
        let cleanup = source.take_attachment_cleanup();
        if let Some(cleanup) = cleanup {
            tokio::task::spawn_local(cleanup);
        }
    }

    fn cancel_approvals(&self, source: &CodexSessionSource, reason: &str, deny: bool) {
        let result = self.0.approvals.cancel(&source.client, reason, |approval| {
            if deny {
                let pending = &approval.pending;
                let denial =
                    denial_response_for_request(&pending.method, Some(pending.params.as_value()));
                if let Err(error) = source.client.respond(&pending.request_id, &denial) {
                    self.log_error("Codex terminal approval denial failed", error.as_ref());
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            self.log_error("Codex approval cancellation failed", error.as_ref());
        }
    }

    pub async fn abort(&self, thread_id: &str) -> bool {
        let source = self.sources().active(thread_id);
        let Some(source) = source else { return false };
        let active = source.active_turn_id();
        let Some(turn_id) = active else {
            source.set_status(RunningStatus::Aborted);
            self.finish_session(
                &source,
                FinishSessionOptions {
                    aborted: true,
                    ..Default::default()
                },
                None,
            );
            return true;
        };
        if source.status() == RunningStatus::Interrupting {
            return match source.interrupt.current() {
                Some(current) => current.await,
                None => true,
            };
        }
        source.set_status(RunningStatus::Interrupting);
        let runtime = self.clone();
        let occupied = Rc::downgrade(&source);
        source
            .interrupt
            .begin(
                source.client.clone(),
                source.thread_id.clone(),
                turn_id,
                self.0.logger.clone(),
                move || {
                    if let Some(source) = occupied.upgrade()
                        && runtime.is_current(&source)
                        && source.status() == RunningStatus::Interrupting
                    {
                        source.set_status(RunningStatus::Running);
                    }
                },
            )
            .await
    }

    pub fn capture_steer_target(&self, thread_id: &str) -> Option<RuntimeSteerTarget> {
        let source = self.steerable_source(thread_id)?;
        let turn_id = source.active_turn_id()?;
        Some(Rc::new(CapturedSteerTarget {
            source: Rc::downgrade(&source),
            turn_id,
            used: Cell::new(false),
        }))
    }

    pub async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        use AgentSteerRejectionReason as Reason;
        let no_active_turn = || rejected_codex_steer(Reason::NoActiveTurn, "No active Codex turn");
        let Some(source) = self.steerable_source(&request.agent_session_id) else {
            return Ok(no_active_turn());
        };
        let Some(target) = request
            .target
            .as_deref()
            .and_then(|target| target.downcast_ref::<CapturedSteerTarget>())
        else {
            return Ok(no_active_turn());
        };
        if target.used.replace(true) {
            return Ok(no_active_turn());
        }
        if !target
            .source
            .upgrade()
            .is_some_and(|captured| Rc::ptr_eq(&captured, &source))
            || !source.is_active_turn(&target.turn_id)
        {
            return Ok(rejected_codex_steer(
                Reason::TurnChanged,
                "The active Codex turn changed",
            ));
        }
        let turn_id = target.turn_id.clone();
        source.begin_delivery();
        let runtime = self.clone();
        let task = tokio::task::spawn_local(async move {
            let result =
                steer_codex_session(&source.client, &source.thread_id, &turn_id, request).await;
            source.end_delivery();
            runtime.flush_pending_finish(&source);
            result
        });
        task.await?
    }

    fn steerable_source(&self, thread_id: &str) -> Option<Rc<CodexSessionSource>> {
        self.sources().active(thread_id).filter(|source| {
            !is_terminal_session_status(source.status()) && !source.has_terminal_pending_finish()
        })
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.sources()
            .active_sources()
            .filter_map(|session| {
                let status = match session.status() {
                    RunningStatus::Running => "running",
                    RunningStatus::Interrupting => "interrupting",
                    RunningStatus::Completing => "completing",
                    _ => return None,
                };
                Some(AgentRunningSession {
                    agent_session_id: session.thread_id.clone(),
                    status: Some(status.into()),
                    started_at: Some(session.started_at()),
                })
            })
            .collect()
    }

    fn settings_source(&self, thread_id: &str) -> Option<Rc<CodexSessionSource>> {
        let sources = self.sources();
        sources.active(thread_id).or_else(|| {
            sources
                .all_sources()
                .find(|source| source.thread_id == thread_id)
                .cloned()
        })
    }

    fn settings_action(
        &self,
        thread_id: &str,
        endpoint: Option<&str>,
        update: &CodexThreadConfiguration,
    ) -> ExecutorResult<SettingsAction> {
        let Some(source) = self.settings_source(thread_id) else {
            return Ok(SettingsAction::Unloaded);
        };
        assert_codex_session_endpoint(source.model_endpoint_id.as_deref(), endpoint)?;
        let clears_effort = !source.settings.provider_owns_effort()
            && codex_thread_settings_target(update).effort.is_none();
        let active = is_active_session_status(source.status())
            || source.interrupt.current().is_some()
            || source.has_deliveries();
        let access = source.settings.requested_access();
        let changes_access = access != codex_sandbox_settings(update.permission_mode);
        if changes_access && active && access.sandbox == CodexSandboxMode::DangerFullAccess {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::INVALID_SETTINGS,
                "Codex is still working with full access. Stop the turn before choosing a stricter permission mode.",
                false,
                None,
            ).into());
        }
        if !clears_effort && !source.settings.is_fenced() && (active || !changes_access) {
            return Ok(SettingsAction::Apply(source));
        }
        if active || source.settings.has_pending_configuration() {
            let (code, message) = if active && clears_effort {
                (
                    AgentIntegrationErrorCode::INVALID_SETTINGS,
                    "Codex cannot clear a concrete reasoning effort during an active turn",
                )
            } else {
                (
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Codex settings are still pending or fenced after an ambiguous update",
                )
            };
            return Err(AgentIntegrationError::new(code, message, false, None).into());
        }
        Ok(SettingsAction::Retire(source))
    }

    pub fn validate_session_settings(
        &self,
        thread_id: &str,
        endpoint: Option<&str>,
        update: &CodexThreadConfiguration,
    ) -> ExecutorResult<()> {
        self.settings_action(thread_id, endpoint, update).map(drop)
    }

    pub async fn update_session_settings(
        &self,
        thread_id: &str,
        endpoint: Option<&str>,
        update: &CodexThreadConfiguration,
    ) -> ExecutorResult<()> {
        match self.settings_action(thread_id, endpoint, update)? {
            SettingsAction::Unloaded => Ok(()),
            SettingsAction::Apply(source) => source.settings.update(update).await,
            SettingsAction::Retire(source) => {
                let shutdown = self.shutdown_client(&source.client);
                self.retire_source(&source);
                shutdown.await;
                Ok(())
            }
        }
    }

    pub(crate) async fn discover_session_path(&self, id: &str) -> ExecutorResult<Option<String>> {
        self.0.utility.session_path(id).await
    }

    pub async fn resolve_native_path(
        &self,
        thread_id: Option<&str>,
    ) -> ExecutorResult<Option<String>> {
        self.0.utility.resolve_native_path(thread_id).await
    }

    pub fn request_native_path_discovery_refresh(&self, thread_id: &str) {
        self.0
            .utility
            .request_native_path_discovery_refresh(thread_id);
    }

    pub async fn discover_commands(
        &self,
        project_path: &str,
    ) -> ExecutorResult<Vec<garcon_contract::slash_commands::SlashCommand>> {
        self.0.skills.commands(project_path).await
    }

    pub fn is_running(&self, thread_id: &str) -> bool {
        self.sources()
            .active(thread_id)
            .is_some_and(|source| is_active_session_status(source.status()))
    }

    pub fn source_endpoint_id(&self, thread_id: &str) -> Option<Option<String>> {
        self.settings_source(thread_id)
            .map(|source| source.model_endpoint_id.clone())
    }

    pub(crate) fn source_permission_mode(
        &self,
        thread_id: &str,
        endpoint: Option<&str>,
    ) -> ExecutorResult<Option<garcon_contract::chat_modes::PermissionMode>> {
        let Some(source) = self.settings_source(thread_id) else {
            return Ok(None);
        };
        assert_codex_session_endpoint(source.model_endpoint_id.as_deref(), endpoint)?;
        Ok(Some(source.settings.permission_mode()))
    }

    pub async fn release_session(&self, chat_id: &str, thread_id: Option<&str>) {
        let sources = self.sources().for_release(chat_id, thread_id);
        let shutdowns = sources
            .iter()
            .map(|source| self.shutdown_client(&source.client))
            .collect::<Vec<_>>();
        for source in &sources {
            self.retire_source(source);
        }
        join_all(shutdowns).await;
    }

    pub fn start_purge_timer(&self) {
        if self.is_closed() {
            return;
        }
        let runtime = Rc::downgrade(&self.0);
        self.0.idle_purger.start(
            self.0.retained_source_purge_interval.as_millis() as u64,
            move || {
                if let Some(runtime) = runtime.upgrade() {
                    Self(runtime).purge_idle_sources();
                }
            },
        );
    }

    fn purge_idle_sources(&self) {
        let sources: Vec<_> = self
            .sources()
            .all_sources()
            .filter_map(|source| source.idle_since().map(|idle| (idle, source.clone())))
            .collect();
        purge_idle_sessions(
            sources,
            |source| {
                self.is_current(source)
                    || is_active_session_status(source.status())
                    || source.interrupt.current().is_some()
                    || source.has_deliveries()
                    || source.settings.has_pending_configuration()
            },
            |source| source.idle_since().unwrap_or(i64::MAX),
            |_, source| {
                let shutdown = self.shutdown_client(&source.client);
                self.retire_source(&source);
                tokio::task::spawn_local(shutdown);
            },
            self.0.clock.now_ms(),
            self.0.retained_source_idle_ms,
        );
    }

    pub async fn shutdown(&self) -> Result<(), UnconfirmedProcessExit> {
        self.close_admission();
        self.0.idle_purger.stop();
        let sources: Vec<_> = self.sources().all_sources().cloned().collect();
        let clients: Vec<_> = self.0.state.borrow().clients.values().cloned().collect();
        let shutdowns = clients
            .iter()
            .map(|owned| self.shutdown_client(&owned.client))
            .collect::<Vec<_>>();
        for source in &sources {
            self.retire_source(source);
        }
        let (_, skills, utility) = tokio::join!(
            join_all(shutdowns),
            self.0.skills.shutdown(),
            self.0.utility.shutdown()
        );
        self.0.attachment_directories.close();
        self.0.attachment_directories.wait().await;
        let keys = self
            .0
            .state
            .borrow()
            .clients
            .values()
            .filter(|owned| owned.client.has_unconfirmed_exit())
            .flat_map(ManagedClient::exit_keys)
            .chain(
                skills
                    .err()
                    .into_iter()
                    .flat_map(|error| error.keys().to_vec()),
            )
            .chain(
                utility
                    .err()
                    .into_iter()
                    .flat_map(|error| error.keys().to_vec()),
            )
            .collect::<Vec<_>>();
        if keys.is_empty() {
            Ok(())
        } else {
            Err(UnconfirmedProcessExit::new(keys))
        }
    }

    async fn wait_for_closing_thread(
        &self,
        thread_id: &str,
        admission: Option<&dyn AgentExecutionAdmission>,
    ) -> ExecutorResult<()> {
        let waiters = self
            .0
            .state
            .borrow()
            .clients
            .values()
            .filter(|owned| owned.owns_thread(thread_id))
            .map(|owned| owned.client.closing_process())
            .collect::<Result<Vec<_>, _>>()?;
        wait_unless_aborted(
            async {
                join_all(waiters.into_iter().flatten()).await;
                Ok::<_, Box<dyn std::error::Error>>(())
            },
            admission.map(|admission| admission.signal()),
        )
        .await
        .map_err(|error| restore_admission_abort(admission, error))?;
        if self.is_closed() {
            return Err("Codex app-server runtime is shut down".into());
        }
        self.assert_thread_exited(thread_id)?;
        Ok(())
    }

    fn assert_thread_exited(&self, thread_id: &str) -> Result<(), PreviousProcessNotExited> {
        let fenced = self
            .0
            .state
            .borrow()
            .clients
            .values()
            .any(|owned| owned.owns_thread(thread_id) && owned.client.has_unconfirmed_exit());
        if fenced {
            Err(PreviousProcessNotExited)
        } else {
            Ok(())
        }
    }

    fn shutdown_client(&self, client: &CodexAppServerClient) -> impl Future<Output = ()> + use<> {
        let shutdown = self.close_owned_client(client);
        let runtime = self.clone();
        async move {
            if let Err(error) = shutdown.await {
                runtime.log_error("Codex app-server shutdown failed", error.as_ref());
            }
        }
    }

    fn close_owned_client(
        &self,
        client: &CodexAppServerClient,
    ) -> impl Future<Output = ExecutorResult<()>> + use<> {
        let shutdown = client.begin_shutdown();
        let client = client.clone();
        let runtime = self.clone();
        async move {
            shutdown.await?;
            runtime.forget_client(&client);
            Ok(())
        }
    }

    fn forget_client(&self, client: &CodexAppServerClient) {
        let released = self
            .0
            .state
            .borrow_mut()
            .clients
            .shift_remove(&client.identity());
        drop(released);
    }

    fn is_current(&self, source: &CodexSessionSource) -> bool {
        self.sources()
            .active(&source.thread_id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), source))
    }

    fn timestamp(&self) -> ExecutorResult<String> {
        Ok(to_iso_string(self.0.clock.now_ms())?)
    }

    fn log_error(&self, message: &str, error: &dyn std::error::Error) {
        self.0.logger.warn(
            message,
            Some(&IndexMap::from([(
                "error".into(),
                Opaque::from_value(json!(error.to_string())),
            )])),
        );
    }
}

fn assert_effective_sandbox(
    mode: garcon_contract::chat_modes::PermissionMode,
    response: &Value,
) -> Result<(), AgentIntegrationError> {
    if codex_sandbox_settings(mode).sandbox != CodexSandboxMode::DangerFullAccess
        && let Some(sandbox) = response.get("sandbox")
        && !matches!(
            sandbox["type"].as_str(),
            Some("workspaceWrite" | "readOnly")
        )
    {
        return Err(AgentIntegrationError::new(
            AgentIntegrationErrorCode::INVALID_SETTINGS,
            "Codex did not apply the requested sandbox. Check the Codex configuration on this executor.",
            false,
            None,
        ));
    }
    Ok(())
}

fn initial_thread_settings(
    requested: &CodexThreadSettingsTarget,
    response: &Value,
) -> ExecutorResult<CodexConfirmedThreadSettings> {
    let thread = &response["thread"];
    let model = response["model"]
        .as_str()
        .filter(|value| !value.is_empty())
        .or_else(|| thread["model"].as_str().filter(|value| !value.is_empty()))
        .unwrap_or(&requested.model)
        .to_owned();
    let effort = match response
        .get("reasoningEffort")
        .or_else(|| thread.get("reasoningEffort"))
    {
        Some(effort) => effort.as_str().map(str::to_owned),
        None => requested.effort.clone(),
    };
    let service_tier = response["serviceTier"].as_str();
    if let (Some(approval_policy), Some(approvals_reviewer), Some(sandbox)) = (
        response.get("approvalPolicy"),
        response["approvalsReviewer"].as_str(),
        response.get("sandbox"),
    ) {
        return Ok(thread_settings_target_from_snapshot(
            &CodexThreadSettings {
                model,
                service_tier: service_tier.map(str::to_owned),
                effort,
                approval_policy: approval_policy.clone(),
                approvals_reviewer: approvals_reviewer.into(),
                sandbox_policy: serde_json::from_value(sandbox.clone())?,
            },
            requested.permission_mode,
        ));
    }
    Ok(CodexConfirmedThreadSettings {
        model,
        service_tier: normalize_codex_service_tier(service_tier).into(),
        effort,
        approval_policy: json!(requested.approval_policy),
        approvals_reviewer: requested.approvals_reviewer.clone(),
        sandbox_policy: requested.sandbox_policy.clone(),
        permission_mode: requested.permission_mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_server::client::CodexAppServerClientOptions;

    #[test]
    fn retains_the_configured_purge_period_in_milliseconds() {
        for millis in [0, 5, 1_501, u64::MAX] {
            let mut options = CodexAppServerRuntimeOptions::new(
                Rc::new(|_, _, _| unreachable!()),
                Rc::new(String::new),
            );
            options.retained_source_purge_interval_ms = millis;
            let runtime = CodexAppServerRuntime::new(options);
            assert_eq!(
                runtime.0.retained_source_purge_interval,
                Duration::from_millis(millis)
            );
        }
    }

    #[test]
    fn factory_reentry_can_close_admission_before_reader_registration() {
        let owner = Rc::new(std::cell::OnceCell::<Weak<ManagedRuntime>>::new());
        let factory_owner = owner.clone();
        let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
            Rc::new(move |_, _, _| {
                let runtime =
                    CodexAppServerRuntime(factory_owner.get().unwrap().upgrade().unwrap());
                runtime.close_admission();
                Ok(CodexAppServerClient::new(CodexAppServerClientOptions::new(
                    Rc::new(|_| Box::pin(async { Err("unused resolver".into()) })),
                )))
            }),
            Rc::new(String::new),
        ));
        assert!(owner.set(Rc::downgrade(&runtime.0)).is_ok());
        let result = runtime.open_owned_client(
            None,
            None,
            ProviderProxyPolicy::Inherit,
            ManagedClientKind::PaginatedHistory,
        );
        assert_eq!(
            result.err().unwrap().to_string(),
            "Codex app-server runtime is shut down"
        );
        assert!(runtime.0.state.borrow().clients.is_empty());
    }
}
