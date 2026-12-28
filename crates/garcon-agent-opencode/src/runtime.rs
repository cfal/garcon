use std::{
    cell::RefCell,
    error::Error,
    rc::{Rc, Weak},
    time::Duration,
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_agents_common::execution::provider_proxy::launch_proxy;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome,
};
use garcon_agents_common::which::which_async;
use garcon_base::{errors::SharedDiagnosticError as SharedError, log::AgentLogger};
use garcon_base::{
    event_loop::spawn_started,
    panic_containment::{contain_sync, defer, test_fault},
};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::{
    producer::{AgentFinalResponse, AgentRunFailureDetail},
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tokio::{
    sync::{OnceCell, oneshot},
    task::spawn_local,
};
use tokio_util::task::TaskTracker;

use self::state::{Cooldown, RuntimeLifecycle, RuntimeState, ServerState};
use super::{
    auth::OpenCodeAuthRuntime,
    endpoint_coordinator::{
        Acquisition, OpenCodeEndpointCoordinator, OpenCodeEndpointCoordinatorOptions,
        OpenCodeEndpointRequest, OpenCodeRequestControl, OpenCodeRequestTimeout,
    },
    global_event_listener::{OpenCodeGlobalEventListener, OpenCodeGlobalEventListenerOptions},
    idle_lifecycle::{OpenCodeIdleLifecycle, OpenCodeIdleLifecycleOptions},
    instance_lifecycle::{
        OpenCodeInstance, OpenCodeInstanceCreationTracker, OpenCodeServerTermination,
        close_open_code_instance,
    },
    model_catalog::OpenCodeModelOption,
    model_discovery::{OpenCodeModelDiscovery, OpenCodeModelDiscoveryOptions},
    operation_routes::OpenCodeOperationRoutes,
    permissions::{OpenCodeDecisionController, OpenCodeDecisionControllerOptions},
    request_control::{OpenCodeTimeoutError, await_promise, with_abortable_timeout},
    runtime_options::{
        NormalizedOpenCodeRuntimeOptions, OpenCodeRuntimeOptions,
        normalize_open_code_runtime_options,
    },
    sdk_client::{OpenCodeClient, OpenCodeRequest},
    sdk_result::{OpenCodeRequestScope, OpenCodeSdkResult, with_open_code_request_scope},
    steering::{OpenCodeSteeringController, OpenCodeSteeringOptions},
    turn_events::{OpenCodeSession, SessionStatus},
};
use crate::errors::{ContainedPanic, error, error_of, shared_error};
use crate::logging::{log_contained, log_fields};

mod events;
mod hosts;
mod sessions;
mod single_query;
mod state;
#[cfg(test)]
mod tests;
mod turns;

struct SilentLogger;

impl AgentLogger for SilentLogger {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

type Startup = Shared<LocalBoxFuture<'static, Result<Rc<OpenCodeInstance>, SharedError>>>;
type Shutdown = Shared<LocalBoxFuture<'static, ()>>;
type AbortWork = Shared<LocalBoxFuture<'static, bool>>;
type TurnResult = Result<(), SharedError>;

pub struct OpenCodeRuntime {
    logger: Rc<dyn AgentLogger>,
    options: NormalizedOpenCodeRuntimeOptions,
    new_id: Rc<dyn Fn() -> String>,
    state: RefCell<RuntimeState>,
    decisions: Rc<OpenCodeDecisionController>,
    pub steering: Rc<OpenCodeSteeringController>,
    endpoint: Rc<OpenCodeEndpointCoordinator>,
    listener: Rc<OpenCodeGlobalEventListener>,
    routes: OpenCodeOperationRoutes,
    models: Rc<OpenCodeModelDiscovery>,
    idle: Rc<OpenCodeIdleLifecycle>,
    creations: Rc<OpenCodeInstanceCreationTracker>,
    processes: TaskTracker,
    available: OnceCell<bool>,
}

fn weak_read<T: Default + 'static>(
    weak: &Weak<OpenCodeRuntime>,
    read: impl Fn(&OpenCodeRuntime) -> T + 'static,
) -> Rc<dyn Fn() -> T> {
    let weak = weak.clone();
    Rc::new(move || weak.upgrade().as_deref().map_or_else(T::default, &read))
}

pub(super) fn closed() -> Box<dyn Error> {
    error("Error", "OpenCode runtime is shutting down")
}

#[derive(Debug, thiserror::Error)]
#[error(
    "The shared OpenCode service cannot enforce Garcon's Direct or Custom proxy. Select Inherit to use the service's proxy settings."
)]
pub(crate) struct UnsupportedServiceProxy;

fn require_service_proxy(policy: &ProviderProxyPolicy) -> ExecutorResult<()> {
    if matches!(policy, ProviderProxyPolicy::Inherit) {
        Ok(())
    } else {
        Err(UnsupportedServiceProxy.into())
    }
}

impl OpenCodeRuntime {
    pub fn new(options: OpenCodeRuntimeOptions) -> Rc<Self> {
        let processes = TaskTracker::new();
        let logger: Rc<dyn AgentLogger> = options
            .logger
            .clone()
            .unwrap_or_else(|| Rc::new(SilentLogger));
        let new_id = options
            .new_id
            .clone()
            .unwrap_or_else(|| Rc::new(|| uuid::Uuid::new_v4().to_string()));
        let normalized = normalize_open_code_runtime_options(&options, &processes);
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let endpoint = OpenCodeEndpointCoordinator::new(OpenCodeEndpointCoordinatorOptions {
                assert_available: Rc::new({
                    let weak = weak.clone();
                    move || {
                        let runtime = weak.upgrade();
                        async move { runtime.ok_or_else(closed)?.assert_available().await }
                            .boxed_local()
                    }
                }),
                ensure_unlocked: Rc::new({
                    let weak = weak.clone();
                    move |acquisition| {
                        let runtime = weak.upgrade();
                        async move {
                            runtime
                                .ok_or_else(closed)?
                                .ensure_unlocked(acquisition)
                                .await
                        }
                        .boxed_local()
                    }
                }),
                logger: logger.clone(),
                on_activity: weak_read(weak, |runtime| runtime.idle.record_activity()),
            });
            let get_client = Rc::new({
                let weak = weak.clone();
                move || {
                    let runtime = weak.upgrade();
                    async move { runtime.ok_or_else(closed)?.get_client().await }.boxed_local()
                }
            });
            let request = Rc::new({
                let weak = weak.clone();
                move |request| {
                    let runtime = weak.upgrade();
                    async move { runtime.ok_or_else(closed)?.run_request(request).await }
                        .boxed_local()
                }
            });
            let session = Rc::new({
                let weak = weak.clone();
                move |id: &str| weak.upgrade()?.session(id)
            });
            let decisions = OpenCodeDecisionController::new(OpenCodeDecisionControllerOptions {
                logger: logger.clone(),
                publish: Rc::new({
                    let weak = weak.clone();
                    move |session_id, operation, event| {
                        if let Some(runtime) = weak.upgrade() {
                            runtime.publish(session_id, operation, event);
                        }
                    }
                }),
                get_client: get_client.clone(),
                run_scoped_request: request.clone(),
                get_session: session.clone(),
                stop_unconfirmed_approval: Rc::new({
                    let weak = weak.clone();
                    move |id| {
                        if let Some(runtime) = weak.upgrade() {
                            drop(runtime.abort_with_reason(id, Some("Garcon could not confirm whether OpenCode received an automatic approval in Manual Bypass.")));
                        }
                    }
                }),
                fail_turn: Rc::new({
                    let weak = weak.clone();
                    move |id, session, failure| {
                        if let Some(runtime) = weak.upgrade() {
                            runtime.fail_turn_for_provider_error(id, &session, &failure, None);
                        }
                    }
                }),
                clock: normalized.clock.clone(),
                new_id: new_id.clone(),
            });
            let steering = OpenCodeSteeringController::new(OpenCodeSteeringOptions {
                request_timeout: normalized.request_timeout,
                get_client,
                get_session: session,
                run_scoped_request: request,
                release_deferred_terminal: Rc::new({
                    let weak = weak.clone();
                    move |id, session| {
                        if let Some(runtime) = weak.upgrade() {
                            runtime.release_deferred_terminal(id, session);
                        }
                    }
                }),
                bind_operation_part: Rc::new({
                    let weak = weak.clone();
                    move |turn, part| {
                        weak.upgrade()
                            .is_some_and(|runtime| runtime.routes.bind_part(turn, part))
                    }
                }),
                unbind_operation_part: Rc::new({
                    let weak = weak.clone();
                    move |turn, part| {
                        if let Some(runtime) = weak.upgrade() {
                            runtime.routes.unbind_part(turn, part);
                        }
                    }
                }),
                new_id: new_id.clone(),
            });
            let models = OpenCodeModelDiscovery::new(OpenCodeModelDiscoveryOptions {
                cache_ttl: Some(normalized.model_cache_ttl),
                discovery_timeout: Some(normalized.model_discovery_timeout),
                logger: logger.clone(),
                endpoint: endpoint.clone(),
                host: weak.clone(),
                clock: normalized.clock.clone(),
            });
            let idle = OpenCodeIdleLifecycle::new(OpenCodeIdleLifecycleOptions {
                logger: logger.clone(),
                host: weak.clone(),
                endpoint: endpoint.clone(),
                clock: normalized.clock.clone(),
                retirement_delay: options.idle_retirement_delay,
                retirement_check_interval: options.idle_retirement_check_interval,
            });
            let listener = OpenCodeGlobalEventListener::new(OpenCodeGlobalEventListenerOptions {
                request_timeout: normalized.request_timeout,
                heartbeat_timeout: normalized.sse_heartbeat_timeout,
                retry_delay: normalized.sse_retry_delay,
                logger: logger.clone(),
                host: weak.clone(),
            });
            Self {
                new_id,
                options: normalized,
                routes: OpenCodeOperationRoutes::new(logger.clone()),
                logger,
                state: RefCell::default(),
                decisions,
                steering,
                endpoint,
                listener,
                models,
                idle,
                creations: Rc::new(OpenCodeInstanceCreationTracker::new(weak_read(
                    weak,
                    Self::is_shutting_down,
                ))),
                processes,
                available: OnceCell::new(),
            }
        })
    }

    pub fn start_purge_timer(&self) {
        self.idle.start();
    }

    pub(crate) fn has_server_work(&self) -> bool {
        self.has_startup() || !self.processes.is_empty()
    }

    pub fn shutdown(self: &Rc<Self>) -> LocalBoxFuture<'static, ()> {
        if let RuntimeLifecycle::ShuttingDown(shutdown) = &self.state.borrow().lifecycle {
            return shutdown.clone().boxed_local();
        }
        let (send, receive) = oneshot::channel();
        let shutdown = async move {
            let _ = receive.await;
        }
        .boxed_local()
        .shared();
        self.state.borrow_mut().lifecycle = RuntimeLifecycle::ShuttingDown(shutdown.clone());
        self.processes.close();
        self.idle.stop();
        self.reject_all_waiters(shared_error("Error", "OpenCode runtime shutting down"));
        let sessions = std::mem::take(&mut self.state.borrow_mut().sessions);
        drop(sessions);
        self.decisions.clear();
        let starting = match &self.state.borrow().server {
            ServerState::Starting { startup, signal } => Some((startup.clone(), signal.clone())),
            ServerState::Stopped | ServerState::Running(_) => None,
        };
        let startup = starting.map(|(startup, signal)| {
            signal.abort(shared_error("Error", "OpenCode runtime shutting down"));
            startup
        });
        let runtime = self.clone();
        spawn_local(async move {
            runtime
                .endpoint
                .wait_for_protected_native_work(runtime.options.shutdown_native_fork_grace, || {
                    runtime.state.borrow().pending_session_deletions.len()
                })
                .await;
            runtime.close_instance();
            if let Some(startup) = startup {
                let _ = startup.await;
            }
            runtime
                .creations
                .wait_for_cleanup(runtime.options.shutdown_startup_grace)
                .await;
            runtime.close_instance();
            runtime.processes.wait().await;
            let _ = send.send(());
        });
        shutdown.boxed_local()
    }

    pub async fn is_available(&self) -> bool {
        *self
            .available
            .get_or_init(|| async {
                !self.options.requires_executable || self.find_executable().await
            })
            .await
    }

    async fn find_executable(&self) -> bool {
        match &self.options.find_executable {
            Some(find) => find(),
            None => which_async("opencode").await.is_some(),
        }
    }

    fn now(&self) -> f64 {
        self.options.clock.now_ms() as f64
    }
    fn unavailable_remaining(&self) -> Duration {
        let Some(until) = self
            .state
            .borrow()
            .cooldown
            .as_ref()
            .map(|cooldown| cooldown.until)
        else {
            return Duration::ZERO;
        };
        let remaining_ms = until.saturating_sub(self.options.clock.now_ms());
        Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(0))
    }
    pub fn is_temporarily_unavailable(&self) -> bool {
        !self.unavailable_remaining().is_zero()
    }

    fn unavailable_reason(&self) -> String {
        if !self.is_temporarily_unavailable() {
            return String::new();
        }
        self.state
            .borrow()
            .cooldown
            .as_ref()
            .map(|cooldown| cooldown.reason.clone())
            .unwrap_or_default()
    }

    async fn assert_available(&self) -> ExecutorResult<()> {
        if self.is_shutting_down() {
            return Err(closed());
        }
        let available = self.is_available().await;
        if self.is_shutting_down() {
            return Err(closed());
        }
        if !available {
            return Err(error("Error", "opencode is not installed"));
        }
        if self.is_temporarily_unavailable() {
            let reason = self.unavailable_reason();
            let detail = if reason.is_empty() {
                String::new()
            } else {
                format!(": {reason}")
            };
            let seconds = self.unavailable_remaining().as_millis().div_ceil(1000);
            let retry = if seconds > 0 {
                format!(" Retry in {seconds}s.")
            } else {
                String::new()
            };
            return Err(error(
                "Error",
                format!("OpenCode is temporarily unavailable{detail}.{retry}"),
            ));
        }
        Ok(())
    }

    fn mark_available(&self, generation: Option<u64>) {
        let mut state = self.state.borrow_mut();
        if generation.is_some_and(|generation| generation != state.generation) {
            return;
        }
        state.cooldown = None;
    }

    fn mark_temporarily_unavailable(&self, reason: String, generation: Option<u64>) -> bool {
        if generation.is_some_and(|generation| generation != self.generation()) {
            return false;
        }
        let active = self.is_temporarily_unavailable();
        let retry_ms =
            i64::try_from(self.options.unavailable_retry.as_millis()).unwrap_or(i64::MAX);
        let until = self.options.clock.now_ms().saturating_add(retry_ms);
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = !active
                || state
                    .cooldown
                    .as_ref()
                    .is_none_or(|current| current.reason != reason);
            state.cooldown = Some(Cooldown { until, reason });
            changed
        };
        self.idle.close_instance_if_idle();
        changed
    }

    fn generation(&self) -> u64 {
        self.state.borrow().generation
    }

    fn instance(&self) -> Option<Rc<OpenCodeInstance>> {
        self.state.borrow().instance().cloned()
    }

    fn is_shutting_down(&self) -> bool {
        self.state.borrow().is_shutting_down()
    }

    fn has_startup(&self) -> bool {
        matches!(self.state.borrow().server, ServerState::Starting { .. })
    }

    fn close_instance(&self) {
        self.models.invalidate();
        let instance = {
            let mut state = self.state.borrow_mut();
            state.generation = state.generation.wrapping_add(1);
            match std::mem::take(&mut state.server) {
                ServerState::Running(instance) => Some(instance),
                server => {
                    state.server = server;
                    None
                }
            }
        };
        self.listener.close();
        self.routes.clear();
        for (_, session) in self.session_snapshot() {
            let mut data = session.borrow_mut();
            if data.status != SessionStatus::Running {
                data.provider_work_requires_quiescence = false;
            }
        }
        if let Some(instance) = instance {
            if instance
                .server
                .as_ref()
                .and_then(|server| server.exit_observed.as_ref())
                .is_some_and(|observed| !observed())
            {
                let mut state = self.state.borrow_mut();
                state
                    .deliberately_closed
                    .retain(|instance| instance.strong_count() > 0);
                state.deliberately_closed.push(Rc::downgrade(&instance));
            }
            close_open_code_instance(&instance);
        }
    }

    fn owns_instance(&self, instance: &Rc<OpenCodeInstance>) -> bool {
        self.state
            .borrow()
            .instance()
            .is_some_and(|current| Rc::ptr_eq(current, instance))
    }

    pub(super) fn assert_instance_current(
        &self,
        instance: &Rc<OpenCodeInstance>,
    ) -> ExecutorResult<()> {
        if !self.owns_instance(instance)
            || instance
                .server
                .as_ref()
                .and_then(|server| server.exit_observed.as_ref())
                .is_some_and(|observed| observed())
        {
            return Err(error(
                "Error",
                "OpenCode server process was retired while the request was in flight",
            ));
        }
        Ok(())
    }

    fn watch_server_termination(self: &Rc<Self>, instance: Rc<OpenCodeInstance>) {
        let Some(termination) = instance
            .server
            .as_ref()
            .and_then(|server| server.termination.clone())
        else {
            return;
        };
        let runtime = Rc::downgrade(self);
        spawn_local(async move {
            let outcome = termination.await;
            if let Some(runtime) = runtime.upgrade() {
                let transition = runtime.endpoint.run_transition({
                    let runtime = runtime.clone();
                    move || async move {
                        runtime.handle_server_termination(&instance, outcome);
                        Ok(())
                    }
                });
                if let Err(failure) = transition.await {
                    let message = "OpenCode server termination handling failed";
                    let fields = log_fields([("error", json!(failure.to_string()))]);
                    log_contained(runtime.logger.as_ref(), message, || {
                        runtime.logger.error(message, Some(&fields));
                    });
                }
            }
        });
    }

    fn handle_server_termination(
        &self,
        instance: &Rc<OpenCodeInstance>,
        outcome: OpenCodeServerTermination,
    ) {
        let expected_exit = {
            let state = self.state.borrow();
            state.is_shutting_down()
                || state
                    .deliberately_closed
                    .iter()
                    .any(|closed| closed.ptr_eq(&Rc::downgrade(instance)))
        };
        if expected_exit {
            return;
        }
        if !self.owns_instance(instance) {
            if self.instance().is_none() {
                self.mark_available(None);
            }
            return;
        }
        let detail = match &outcome {
            OpenCodeServerTermination::Exit { code, signal } => format!(
                "code {}",
                code.map(|code| code.to_string())
                    .or_else(|| signal.clone())
                    .unwrap_or_else(|| "unknown".to_owned())
            ),
            OpenCodeServerTermination::Error(failure) => failure.to_string(),
        };
        let (failure, message) = match &outcome {
            OpenCodeServerTermination::Exit { .. } => (
                shared_error(
                    "Error",
                    format!("OpenCode server process terminated unexpectedly ({detail})"),
                ),
                "OpenCode server process terminated; retiring the instance",
            ),
            OpenCodeServerTermination::Error(failure) => (
                failure.clone(),
                "OpenCode service disconnected; retiring the instance",
            ),
        };
        self.fail_running_turns(failure, RetiredSource::Process);
        self.close_instance();
        self.mark_available(None);
        if let OpenCodeServerTermination::Error(failure) = &outcome
            && let Some(ContainedPanic(report)) = error_of::<ContainedPanic>(failure)
        {
            report.log_agent(
                self.logger.as_ref(),
                "OpenCode server process observer panicked",
                &[],
            );
        }
        let fields = log_fields([("detail", json!(detail))]);
        log_contained(self.logger.as_ref(), message, || {
            self.logger.warn(message, Some(&fields));
        });
    }

    fn retire_after_reader_failure(
        self: &Rc<Self>,
        failure: SharedError,
        generation: Option<u64>,
    ) -> LocalBoxFuture<'static, ()> {
        let runtime = self.clone();
        let transition = self.endpoint.run_transition(move || async move {
            let retired = {
                let state = runtime.state.borrow();
                state.is_shutting_down()
                    || generation.is_some_and(|generation| generation != state.generation)
                    || state.instance().is_none()
            };
            if retired {
                return Ok(());
            }
            runtime.fail_running_turns(failure, RetiredSource::Process);
            runtime.close_instance();
            runtime.mark_available(None);
            Ok(())
        });
        let logger = self.logger.clone();
        async move {
            if let Err(failure) = transition.await {
                let message = "OpenCode event stream retirement failed";
                let fields = log_fields([("error", json!(failure.to_string()))]);
                log_contained(logger.as_ref(), message, || {
                    logger.error(message, Some(&fields));
                });
            }
        }
        .boxed_local()
    }

    fn fail_running_turns_for_stream_error(&self, failure: SharedError) {
        let termination = self
            .instance()
            .and_then(|instance| instance.server.as_ref()?.termination.clone());
        if termination.and_then(FutureExt::now_or_never).is_none() {
            self.fail_running_turns(failure, RetiredSource::EventStream);
        }
    }

    fn fail_running_turns(&self, failure: SharedError, source: RetiredSource) {
        for (id, session) in self.session_snapshot() {
            if session.borrow().status != SessionStatus::Running {
                continue;
            }
            self.steering.stage_pending_cleanup(&session);
            let turn = {
                let mut data = session.borrow_mut();
                data.provider_work_requires_quiescence =
                    matches!(source, RetiredSource::EventStream);
                data.status = SessionStatus::Completed;
                data.aborting = data.aborting.map(|_| false);
                data.last_activity_at = self.now();
                data.turn.clone()
            };
            self.routes.cancel_request(&turn, failure.clone());
            self.decisions.cancel_for_session(&id, "cancelled");
            self.settle_waiter(&id, Err(failure.clone()));
            self.publish_failed(&id, &turn.borrow().operation.clone(), &failure.to_string());
        }
        self.reject_all_waiters(failure);
    }

    async fn ensure(
        self: &Rc<Self>,
        acquisition: Acquisition,
    ) -> ExecutorResult<Rc<OpenCodeInstance>> {
        let runtime = self.clone();
        self.endpoint
            .run_transition(move || async move { runtime.ensure_unlocked(acquisition).await })
            .await
    }

    async fn check_cached_proxy(&self, acquisition: Acquisition) -> ExecutorResult<()> {
        if self.is_shutting_down() {
            return Err(closed());
        }
        let (signal, timeout) = match acquisition {
            Acquisition::Control => return Ok(()),
            Acquisition::Discovery => (None, self.options.model_discovery_timeout),
            Acquisition::Query(signal) | Acquisition::Turn(signal) => {
                (Some(signal), self.options.startup_timeout)
            }
        };
        if let Some(signal) = &signal {
            signal.throw_if_aborted()?;
        }
        let Some(instance) = self.instance() else {
            return Ok(());
        };
        let generation = self.generation();
        let reader = self.options.proxy.clone();
        let resolved = with_abortable_timeout(
            move |signal| async move { launch_proxy(None, reader.as_ref(), signal.token()).await },
            Some(timeout),
            "OpenCode proxy lookup",
            signal.as_ref(),
        )
        .await;
        if self.is_shutting_down() {
            return Err(closed());
        }
        if let Some(signal) = &signal {
            signal.throw_if_aborted()?;
        }
        if generation != self.generation() || !self.owns_instance(&instance) {
            return Ok(());
        }
        if self.retire_terminated_instance(&instance) {
            return Ok(());
        }
        require_service_proxy(&resolved?)
    }

    fn retire_terminated_instance(&self, instance: &Rc<OpenCodeInstance>) -> bool {
        let Some(outcome) = instance
            .server
            .as_ref()
            .and_then(|server| server.termination.clone())
            .and_then(FutureExt::now_or_never)
        else {
            return false;
        };
        self.handle_server_termination(instance, outcome);
        true
    }

    async fn ensure_unlocked(
        self: &Rc<Self>,
        acquisition: Acquisition,
    ) -> ExecutorResult<Rc<OpenCodeInstance>> {
        if let Some(instance) = self.instance() {
            self.retire_terminated_instance(&instance);
        }
        self.check_cached_proxy(acquisition).await?;
        let pending = match &self.state.borrow().server {
            ServerState::Running(instance) => {
                self.assert_instance_current(instance)?;
                return Ok(instance.clone());
            }
            ServerState::Starting { startup, .. } => Some(startup.clone()),
            ServerState::Stopped => None,
        };
        if let Some(pending) = pending {
            return pending.await.map_err(Into::into);
        }
        self.assert_available().await?;
        let signal = AbortSignal::new();
        let (send, receive) = oneshot::channel();
        let startup = async move {
            receive
                .await
                .unwrap_or_else(|_| Err(shared_error("Error", "OpenCode startup aborted")))
        }
        .boxed_local()
        .shared();
        self.state.borrow_mut().server = ServerState::Starting {
            startup: startup.clone(),
            signal: signal.clone(),
        };
        let release = defer({
            let runtime = self.clone();
            move || {
                let mut state = runtime.state.borrow_mut();
                if matches!(state.server, ServerState::Starting { .. }) {
                    state.server = ServerState::Stopped;
                }
            }
        });
        let runtime = self.clone();
        spawn_local(async move {
            test_fault::maybe_panic("opencode.startup");
            let result = runtime.start_instance(&signal).await;
            if let Err(failure) = &result
                && error_of::<UnsupportedServiceProxy>(failure.as_ref()).is_none()
            {
                let reason = failure.to_string();
                if runtime.mark_temporarily_unavailable(reason.clone(), None) {
                    runtime.logger.warn(
                        "OpenCode marked unavailable after startup failure",
                        Some(&log_fields([("reason", json!(reason))])),
                    );
                }
            }
            release.run_now();
            let _ = send.send(result.map_err(garcon_interface::diagnostics::share_error));
        });
        startup.await.map_err(Into::into)
    }

    async fn start_instance(
        self: &Rc<Self>,
        signal: &AbortSignal,
    ) -> ExecutorResult<Rc<OpenCodeInstance>> {
        let available = !self.options.requires_executable || self.find_executable().await;
        if self.is_shutting_down() || signal.aborted() {
            return Err(signal.reason().map_or_else(closed, Into::into));
        }
        if !available {
            return Err(error("Error", "opencode executable not found in $PATH"));
        }
        let factory = self.options.create_instance.clone();
        let reader = self.options.proxy.clone();
        let runtime = Rc::downgrade(self);
        let tracker = self.creations.clone();
        let instance = with_abortable_timeout(
            move |signal| {
                let provider_signal = signal.clone();
                tracker.track(
                    move || async move {
                        let policy =
                            launch_proxy(None, reader.as_ref(), provider_signal.token()).await?;
                        require_service_proxy(&policy)?;
                        provider_signal.throw_if_aborted()?;
                        if runtime
                            .upgrade()
                            .is_none_or(|runtime| runtime.is_shutting_down())
                        {
                            return Err(closed());
                        }
                        factory(crate::runtime_options::OpenCodeLaunch {
                            signal: provider_signal,
                            proxy: policy,
                        })
                        .await
                    },
                    signal,
                )
            },
            Some(self.options.startup_timeout),
            "OpenCode startup",
            Some(signal),
        )
        .await?;
        if self.is_shutting_down() || signal.aborted() {
            close_open_code_instance(&instance);
            return Err(signal.reason().map_or_else(closed, Into::into));
        }
        if !instance.client.supports_permission_reply() {
            close_open_code_instance(&instance);
            return Err(error(
                "Error",
                "OpenCode v2 client missing permission.reply; aborting startup",
            ));
        }
        {
            let mut state = self.state.borrow_mut();
            state.server = ServerState::Running(instance.clone());
            state.generation = state.generation.wrapping_add(1);
        }
        self.idle.record_activity();
        self.watch_server_termination(instance.clone());
        self.mark_available(None);
        self.drain_pending_session_deletions();
        Ok(instance)
    }

    pub async fn get_client(self: &Rc<Self>) -> ExecutorResult<Rc<dyn OpenCodeClient>> {
        self.assert_available().await?;
        Ok(self.ensure(Acquisition::Control).await?.client.clone())
    }

    pub fn get_client_if_initialized(&self) -> Option<Rc<dyn OpenCodeClient>> {
        self.state
            .borrow()
            .instance()
            .map(|instance| instance.client.clone())
    }

    pub async fn with_client_lease<T, F>(
        self: &Rc<Self>,
        operation: impl FnOnce(Rc<dyn OpenCodeClient>) -> F,
        signal: Option<AbortSignal>,
    ) -> ExecutorResult<T>
    where
        F: Future<Output = ExecutorResult<T>>,
    {
        self.endpoint.with_client_lease(operation, signal).await
    }

    pub async fn get_models(&self) -> Vec<OpenCodeModelOption> {
        self.models.get_models().await
    }

    async fn run_request(
        &self,
        mut request: OpenCodeEndpointRequest,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let generation = self.generation();
        let stopping = matches!(
            request.operation,
            OpenCodeRequest::SessionAbort | OpenCodeRequest::SessionQuiesce
        );
        let timeout = match request.control.timeout {
            OpenCodeRequestTimeout::Default if stopping => None,
            OpenCodeRequestTimeout::Default => Some(self.options.request_timeout),
            OpenCodeRequestTimeout::After(timeout) => Some(timeout),
            OpenCodeRequestTimeout::Unbounded => None,
        };
        let approval = (request.operation == OpenCodeRequest::PermissionReply)
            .then(|| request.control.signal.take())
            .flatten();
        let dispatched = approval
            .as_ref()
            .map(|_| Rc::new(std::cell::Cell::new(false)));
        let sent = dispatched.clone();
        let dispatch_scope = match request.operation {
            OpenCodeRequest::SessionPrompt => Some(self.listener.ready_signal()?),
            _ => None,
        };
        self.endpoint.request_started();
        let _lease = RequestLease(&self.endpoint);
        let result = await_promise(with_abortable_timeout(
            move |signal| async move {
                if let (Some(approval), Some(sent)) = (approval, sent) {
                    return request
                        .client
                        .automatic_reply(request.parameters, &signal, &|| {
                            signal.throw_if_aborted()?;
                            approval.throw_if_aborted()?;
                            sent.set(true);
                            Ok(())
                        })
                        .await;
                }
                let work = request
                    .client
                    .request(request.operation, request.parameters, &signal);
                let Some(scope) = dispatch_scope else {
                    return work.await;
                };
                tokio::select! {
                    biased;
                    () = scope.token().cancelled() => {
                        signal.abort(scope.abort_reason());
                        Err(signal.abort_reason().into())
                    }
                    result = work => result,
                }
            },
            timeout,
            request.label,
            request.control.signal.as_ref(),
        ))
        .await;
        if let Some(sent) = dispatched {
            if !sent.get() {
                return Err(super::questions::ApprovalNotSent.into());
            }
            return result;
        }
        if !stopping
            && request.operation != OpenCodeRequest::PermissionList
            && let Err(failure) = &result
            && error_of::<OpenCodeTimeoutError>(failure.as_ref()).is_some()
        {
            let reason = failure.to_string();
            if self.mark_temporarily_unavailable(reason.clone(), Some(generation)) {
                self.logger.warn(
                    "OpenCode request timed out",
                    Some(&log_fields([("reason", json!(reason))])),
                );
            }
        }
        result
    }

    async fn scoped_request(
        &self,
        label: &'static str,
        client: Rc<dyn OpenCodeClient>,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        scope: &OpenCodeRequestScope,
        control: OpenCodeRequestControl,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        self.run_request(OpenCodeEndpointRequest {
            client,
            label,
            operation,
            parameters: with_open_code_request_scope(parameters, scope),
            control,
        })
        .await
    }

    fn is_current_session(&self, id: &str, session: &OpenCodeSession) -> bool {
        self.session(id).as_ref() == Some(session)
    }

    fn session(&self, id: &str) -> Option<OpenCodeSession> {
        self.state.borrow().sessions.get(id).cloned()
    }

    fn session_snapshot(&self) -> Vec<(String, OpenCodeSession)> {
        self.state
            .borrow()
            .sessions
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect()
    }

    fn remove_session(&self, id: &str) -> Option<OpenCodeSession> {
        self.state.borrow_mut().sessions.shift_remove(id)
    }

    fn create_waiter(&self, id: &str) -> ExecutorResult<oneshot::Receiver<TurnResult>> {
        let mut state = self.state.borrow_mut();
        if state.turn_waiters.contains_key(id) {
            return Err(error(
                "Error",
                format!("Turn already in progress for session {id}"),
            ));
        }
        let (send, receive) = oneshot::channel();
        state.turn_waiters.insert(id.to_owned(), send);
        Ok(receive)
    }

    fn take_waiter(&self, id: &str) -> Option<oneshot::Sender<TurnResult>> {
        self.state.borrow_mut().turn_waiters.shift_remove(id)
    }

    fn settle_waiter(&self, id: &str, result: TurnResult) {
        if let Some(send) = self.take_waiter(id) {
            let _ = send.send(result);
        }
    }

    fn reject_all_waiters(&self, failure: SharedError) {
        let waiters = std::mem::take(&mut self.state.borrow_mut().turn_waiters);
        for (_, send) in waiters {
            let _ = send.send(Err(failure.clone()));
        }
    }

    fn publish(&self, id: &str, operation: &AgentRuntimeOperation, event: AgentRuntimeEvent) {
        let event_type = match &event {
            AgentRuntimeEvent::Rows { .. } => "rows",
            AgentRuntimeEvent::Session { .. } => "session",
            AgentRuntimeEvent::Notice { .. } => "notice",
            AgentRuntimeEvent::Permission { .. } => "permission",
            AgentRuntimeEvent::RunEnded { .. } => "run-ended",
            AgentRuntimeEvent::Steerable => "steerable",
            AgentRuntimeEvent::PublicationGap => "publication-gap",
        };
        if let Err(report) = contain_sync("opencode.publish", || (operation.publish)(event)) {
            report.warn_agent(
                self.logger.as_ref(),
                "OpenCode publisher rejected an event",
                &[
                    ("agentSessionId", json!(id)),
                    ("eventType", json!(event_type)),
                ],
            );
        }
    }

    fn publish_finished(
        &self,
        id: &str,
        operation: &AgentRuntimeOperation,
        final_response: Option<AgentFinalResponse>,
    ) {
        self.publish(
            id,
            operation,
            AgentRuntimeEvent::RunEnded {
                run_id: operation.run_id.clone(),
                outcome: ProviderRunOutcome::Finished { final_response },
                working_directory: None,
            },
        );
    }

    fn publish_failed(&self, id: &str, operation: &AgentRuntimeOperation, message: &str) {
        self.publish(
            id,
            operation,
            AgentRuntimeEvent::RunEnded {
                run_id: operation.run_id.clone(),
                working_directory: None,
                outcome: ProviderRunOutcome::Failed {
                    error: Some(AgentRunFailureDetail {
                        code: "PROVIDER_FAILURE".to_owned(),
                        message: Some(message.to_owned()),
                    }),
                },
            },
        );
    }
}

enum RetiredSource {
    Process,
    EventStream,
}

struct RequestLease<'a>(&'a OpenCodeEndpointCoordinator);

impl Drop for RequestLease<'_> {
    fn drop(&mut self) {
        self.0.request_finished();
    }
}

impl OpenCodeAuthRuntime for OpenCodeRuntime {
    fn is_available(&self) -> Option<bool> {
        self.available.get().copied()
    }
    fn is_temporarily_unavailable(&self) -> Option<bool> {
        Some(self.is_temporarily_unavailable())
    }
    fn get_unavailable_reason(&self) -> Option<String> {
        Some(self.unavailable_reason())
    }
    fn get_unavailable_retry_after_ms(&self) -> Option<f64> {
        Some(self.unavailable_remaining().as_millis() as f64)
    }
}
