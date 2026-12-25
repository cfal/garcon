use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures::FutureExt;
use futures::future::LocalBoxFuture;
use garcon_base::{event_loop::spawn_started, log::AgentLogger};
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::execution::{AgentExecutionAdmission, AgentRunningSession};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::services::{AgentSteerRejectionReason as Rejection, AgentSteerResult};
use garcon_js::clock::{Clock, SystemClock};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, spawn_local};
use tokio_util::sync::CancellationToken;

use garcon_agents_common::execution::admission::assert_execution_open;
use garcon_agents_common::execution::runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget};
use garcon_agents_common::lifecycle::process_exit_fence::UnconfirmedProcessExit;
use garcon_agents_common::shared::idle_session_purger::{
    DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, IdleSessionPurger,
    purge_idle_sessions,
};
use garcon_agents_common::shared::shared_probe::wait_unless_aborted;

use super::client::{AcpClient, AcpClientOptions, AcpLoadSessionParams, AcpNewSessionParams};
use super::errors::plain_error;
use super::event_converter::{AcpEventConverter, AcpRetireReason};
use super::json_values::member;
use super::policy::{
    AcpAbortStrategy, AcpAgentPolicy, AcpResumeStrategy, child_environment_for, native_path_for,
    prompt_for,
};
use super::protocol::garcon_initialize_params;
use super::reconnect_policy::reconnect_acp_session;
use super::runtime_helpers::{await_microtask, humanize_error, unless_settled_after};
use super::runtime_session::{
    AcpAgentRuntimeSession, AcpRuntimeSessionIdentity, PendingPermissionRequest,
    RuntimeSessionState, SessionRef, TurnRef, TurnSettled, new_runtime_session,
};
use super::runtime_types::{
    AcpExecutionRequest, AcpProjectPathUpdateRequest, AcpResumeRequest, AcpSessionSettingsPatch,
    AcpStartRequest, AcpStartedSession, assert_acp_execution_open,
};
use super::shutdown::AcpShutdown;
use super::transport::{
    AcpOutputDuringWrite, AcpRequestOptions, AcpSpawnSpec, AcpTransport, AcpTransportOptions,
};
use super::turn_prompts::SteerTimeout;

mod sessions;
mod steering;
#[cfg(test)]
mod tests;
mod turn;

fn cancel_settle_timeout(ms: Option<f64>) -> Duration {
    ms.map_or(Duration::from_secs(10), super::timers::delay)
}

pub struct AcpAgentRuntimeOptions {
    pub converter: Rc<dyn AcpEventConverter>,
    pub create_transport: Option<Rc<dyn Fn() -> AcpTransport>>,
    pub logger: Option<Rc<dyn AgentLogger>>,
    pub cancel_settle_timeout_ms: Option<f64>,
    pub steer_decision_timeout_ms: Option<f64>,
    pub clock: Option<Rc<dyn Clock>>,
    pub new_permission_id: Option<Rc<dyn Fn() -> String>>,
}

struct PendingResume {
    chat_id: String,
    session_id: String,
    release: CancellationToken,
    permission_mode: Cell<PermissionMode>,
}

struct InFlightRestore {
    chat_id: String,
    settled: TurnSettled,
}

#[derive(Default)]
struct RuntimeState {
    sessions: IndexMap<String, SessionRef>,
    restores: IndexMap<String, InFlightRestore>,
    pending_resumes: Vec<Rc<PendingResume>>,
    agent_default_models: IndexMap<sessions::ModelScope, String>,
    pending_permissions: Vec<Rc<PendingPermissionRequest>>,
}

struct RuntimeInner {
    policy: AcpAgentPolicy,
    converter: Rc<dyn AcpEventConverter>,
    create_transport: Rc<dyn Fn() -> AcpTransport>,
    logger: Option<Rc<dyn AgentLogger>>,
    cancel_settle_timeout: Duration,
    steer_decision_timeout: SteerTimeout,
    clock: Rc<dyn Clock>,
    new_permission_id: Rc<dyn Fn() -> String>,
    state: RefCell<RuntimeState>,
    idle_purger: IdleSessionPurger,
    shutdown: AcpShutdown,
}

#[derive(Clone)]
pub struct AcpAgentRuntime(Rc<RuntimeInner>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpSessionRelease {
    Released,
    NotHeld,
}

impl AcpAgentRuntime {
    pub fn new(policy: AcpAgentPolicy, options: AcpAgentRuntimeOptions) -> Self {
        Self::new_with_shutdown(policy, options, AcpShutdown::default())
    }

    pub fn new_with_shutdown(
        policy: AcpAgentPolicy,
        options: AcpAgentRuntimeOptions,
        shutdown: AcpShutdown,
    ) -> Self {
        Self(Rc::new(RuntimeInner {
            policy,
            converter: options.converter,
            create_transport: options
                .create_transport
                .unwrap_or_else(|| Rc::new(|| AcpTransport::new(AcpTransportOptions::default()))),
            logger: options.logger,
            cancel_settle_timeout: cancel_settle_timeout(options.cancel_settle_timeout_ms),
            steer_decision_timeout: options
                .steer_decision_timeout_ms
                .map(SteerTimeout::new)
                .unwrap_or_default(),
            clock: options.clock.unwrap_or_else(|| Rc::new(SystemClock)),
            new_permission_id: options
                .new_permission_id
                .unwrap_or_else(|| Rc::new(|| uuid::Uuid::new_v4().to_string())),
            state: RefCell::default(),
            idle_purger: IdleSessionPurger::default(),
            shutdown,
        }))
    }

    pub async fn start_session(
        &self,
        request: AcpStartRequest,
    ) -> ExecutorResult<AcpStartedSession> {
        let AcpStartRequest {
            execution,
            on_session_activated,
        } = request;
        assert_acp_execution_open(&execution)?;
        let prompt = prompt_for(&self.0.policy, &execution)?;
        let signal = self.admission_signal(&execution, None)?;
        let _opening = self.0.shutdown.admit()?;
        let session = self.open_session(&execution, None, &signal).await?;
        let id = session.borrow().id.clone();
        let result = Rc::new(AcpStartedSession {
            native_path: native_path_for(&self.0.policy, &id),
            agent_session_id: id.clone(),
        });
        let (start, started) = oneshot::channel::<ExecutorResult<()>>();
        let start = Rc::new(Cell::new(Some(start)));
        let wait = async {
            signal.check()?;
            if session.borrow().retired {
                return Err(plain_error(format!(
                    "ACP session {id} retired before activation"
                )));
            }
            let activated = Rc::new({
                let session = Rc::clone(&session);
                let runtime = self.clone();
                let signal = signal.reasons.clone();
                let result = Rc::clone(&result);
                let start = Rc::clone(&start);
                move || {
                    signal.check()?;
                    if let Some(activated) = &on_session_activated {
                        activated(&result)?;
                    }
                    signal.check()?;
                    runtime.retire_superseded_chat_sessions(&session);
                    if let Some(start) = start.take() {
                        let _ = start.send(Ok(()));
                    }
                    Ok(())
                }
            });
            let task = self.0.shutdown.admit()?;
            let turn = self.run_prompt(Rc::clone(&session), execution, prompt, Some(activated))?;
            spawn_local(async move {
                let _task = task;
                let outcome = turn.await;
                if let Some(start) = start.take() {
                    let _ = start.send(outcome.and_then(|()| {
                        Err(plain_error("ACP session ended before execution started"))
                    }));
                }
            });
            tokio::select! {
                biased;
                started = started => started?,
                () = signal.token.cancelled() => signal.check(),
            }
        };
        if let Err(error) = wait.await {
            self.retire_session(&session, AcpRetireReason::Cancelled, false);
            return Err(error);
        }
        Ok(AcpStartedSession {
            agent_session_id: result.agent_session_id.clone(),
            native_path: result.native_path.clone(),
        })
    }

    pub async fn run_turn(&self, request: AcpResumeRequest) -> ExecutorResult<()> {
        assert_acp_execution_open(&request.execution)?;
        let prompt = prompt_for(&self.0.policy, &request.execution)?;
        let pending = Rc::new(PendingResume {
            chat_id: request.execution.chat_id.clone(),
            session_id: request.agent_session_id.clone(),
            release: CancellationToken::new(),
            permission_mode: Cell::new(request.execution.permission_mode),
        });
        let signal = self.admission_signal(&request.execution, Some(&pending))?;
        let _resuming = self.0.shutdown.admit()?;
        self.0
            .state
            .borrow_mut()
            .pending_resumes
            .push(Rc::clone(&pending));
        let reservation = ResumeReservation {
            runtime: self.clone(),
            pending: Rc::clone(&pending),
        };
        let mut session = self.session_for_turn(&request, &signal).await?;
        signal.check()?;
        let cancelled = active_or_pending(&session).and_then(|turn| {
            let turn = turn.borrow();
            turn.aborted.then(|| turn.settled.clone())
        });
        if let Some(cancelled) = cancelled {
            signal.wait(cancelled).await?;
            signal.check()?;
        }
        if session.borrow().retired {
            session = self.session_for_turn(&request, &signal).await?;
            signal.check()?;
            if session.borrow().retired {
                return Err(plain_error(format!(
                    "ACP session {} retired before activation",
                    request.agent_session_id
                )));
            }
        }
        if is_busy(&session.borrow()) {
            return Err(plain_error(format!(
                "Session {} is already running",
                request.agent_session_id
            )));
        }
        let mut execution = request.execution;
        execution.permission_mode = pending.permission_mode.get();
        let turn = self.run_prompt(session, execution, prompt, None)?;
        drop(reservation);
        turn.await
    }

    pub async fn prepare_project_path_update(
        &self,
        request: AcpProjectPathUpdateRequest,
    ) -> ExecutorResult<()> {
        let Some(id) = request.agent_session_id.filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let busy = |message: String| {
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::SESSION_BUSY,
                message,
                false,
                None,
            )
        };
        if self.0.state.borrow().restores.contains_key(&id) {
            return Err(busy(format!("Session {id} is being restored")).into());
        }
        let Some(session) = self.session(&id) else {
            return Ok(());
        };
        {
            let session = session.borrow();
            if session.chat_id != request.chat_id {
                return Err(busy("Chat ID mismatch".to_owned()).into());
            }
            if is_busy(&session) {
                return Err(busy(format!("Session {id} is already running")).into());
            }
            if session
                .source_turn
                .as_ref()
                .is_some_and(|turn| !turn.borrow().pending_permissions.is_empty())
            {
                return Err(busy(format!("Session {id} is waiting for permission")).into());
            }
        }
        self.retire_session(&session, AcpRetireReason::SessionComplete, false);
        Ok(())
    }

    pub fn release_session(&self, chat_id: &str, agent_session_id: Option<&str>) {
        let Some(id) = agent_session_id.filter(|id| !id.is_empty()) else {
            return;
        };
        for pending in &self.0.state.borrow().pending_resumes {
            if pending.chat_id == chat_id && pending.session_id == id {
                pending.release.cancel();
            }
        }
        if let Some(session) = self
            .session(id)
            .filter(|session| session.borrow().chat_id == chat_id)
        {
            self.retire_session(&session, AcpRetireReason::Cancelled, false);
        }
    }

    pub async fn release_idle_session(
        &self,
        chat_id: &str,
        agent_session_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<AcpSessionRelease> {
        garcon_agents_common::execution::admission::check_signal(Some(signal))?;
        if agent_session_id.is_empty() {
            return Ok(AcpSessionRelease::NotHeld);
        }
        let busy = |message: String| {
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::SESSION_BUSY,
                message,
                false,
                None,
            )
        };
        let (restoring, session) = {
            let state = self.0.state.borrow();
            (
                state.restores.contains_key(agent_session_id)
                    || state.pending_resumes.iter().any(|pending| {
                        pending.chat_id == chat_id && pending.session_id == agent_session_id
                    }),
                state.sessions.get(agent_session_id).cloned(),
            )
        };
        if restoring {
            return Err(busy(format!("Session {agent_session_id} is being restored")).into());
        }
        let owned = |session: &SessionRef| {
            let session = session.borrow();
            session.chat_id == chat_id && !session.retired
        };
        let release = if let Some(session) = session.filter(owned) {
            let idle = {
                let session = session.borrow();
                !is_busy(&session)
                    && session
                        .source_turn
                        .as_ref()
                        .is_none_or(|turn| turn.borrow().pending_permissions.is_empty())
            };
            if !idle {
                return Err(busy(format!("Session {agent_session_id} is already running")).into());
            }
            self.retire_session(&session, AcpRetireReason::SessionComplete, false);
            AcpSessionRelease::Released
        } else {
            AcpSessionRelease::NotHeld
        };
        wait_unless_aborted(
            self.0.shutdown.wait_for_retiring_session(agent_session_id),
            Some(signal),
        )
        .await?;
        Ok(release)
    }

    pub fn abort(&self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        let Some(turn) = active_or_pending(&session) else {
            return false;
        };
        turn.borrow_mut().aborted = true;
        let (active, client) = {
            let mut session = session.borrow_mut();
            session.state = RuntimeSessionState::Aborted;
            (
                same_turn(&session.active_turn, &turn),
                Rc::clone(&session.client),
            )
        };
        if self.0.policy.abort_strategy == AcpAbortStrategy::ProcessRestart {
            if active {
                self.complete_turn(&session, &turn);
            }
            self.retire_session(&session, AcpRetireReason::Aborted, false);
            return true;
        }
        if active {
            self.cancel_session(id, &client);
            self.cancel_permissions_for_turn(&session, &turn, AcpRetireReason::Aborted);
        }
        let mut current = turn.borrow_mut();
        if current.cancel_timer.is_none() {
            let settled = current.settled.clone();
            let turn = Rc::downgrade(&turn);
            let session = Rc::downgrade(&session);
            let runtime = Rc::downgrade(&self.0);
            current.cancel_timer = Some(unless_settled_after(
                settled,
                self.0.cancel_settle_timeout,
                move || {
                    if let (Some(runtime), Some(session), Some(turn)) =
                        (runtime.upgrade(), session.upgrade(), turn.upgrade())
                    {
                        let completed = turn.borrow().completed;
                        if !completed {
                            AcpAgentRuntime(runtime).retire_session(
                                &session,
                                AcpRetireReason::Aborted,
                                false,
                            );
                        }
                    }
                },
            ));
        }
        true
    }

    fn cancel_session(&self, id: &str, client: &AcpClient) {
        if let Err(error) = client.cancel_session(id) {
            self.warn(
                "ACP cancel could not be delivered.",
                id,
                Some(("error", humanize_error(error.as_ref()))),
            );
        }
    }

    pub fn retains_session(&self, chat_id: &str, id: &str) -> bool {
        self.session(id).is_some_and(|session| {
            let session = session.borrow();
            session.chat_id == chat_id && !session.retired && session.client.is_connected()
        })
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.session(id)
            .is_some_and(|session| is_busy(&session.borrow()))
    }

    pub fn get_running_sessions(&self) -> Vec<AgentRunningSession> {
        self.0
            .state
            .borrow()
            .sessions
            .values()
            .filter_map(|session| {
                let session = session.borrow();
                is_busy(&session).then(|| AgentRunningSession {
                    agent_session_id: session.id.clone(),
                    status: Some(session.state.as_str().to_owned()),
                    started_at: Some(session.started_at.clone()),
                })
            })
            .collect()
    }

    pub fn update_session_settings(&self, id: &str, patch: AcpSessionSettingsPatch) {
        let Some(mode) = patch.permission_mode else {
            return;
        };
        for pending in &self.0.state.borrow().pending_resumes {
            if pending.session_id == id {
                pending.permission_mode.set(mode);
            }
        }
        if let Some(session) = self.session(id) {
            let session = session.borrow();
            for turn in [&session.source_turn, &session.pending_turn]
                .into_iter()
                .flatten()
            {
                turn.borrow_mut().permission_mode = mode;
            }
        }
    }

    pub fn shutdown_scope(&self) -> AcpShutdown {
        self.0.shutdown.clone()
    }

    pub fn shutdown(&self) -> impl Future<Output = Result<(), UnconfirmedProcessExit>> + use<> {
        self.0.idle_purger.stop();
        for session in self.sessions() {
            self.retire_session(&session, AcpRetireReason::SessionComplete, false);
        }
        self.0.state.borrow_mut().pending_permissions.clear();
        let shutdown = self.0.shutdown.clone();
        shutdown.seal();
        shutdown.terminate_children();
        async move { shutdown.drain().await }
    }

    pub fn start_purge_timer(&self) {
        self.0.shutdown.restart();
        let runtime = Rc::downgrade(&self.0);
        self.0
            .idle_purger
            .start(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, move || {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                let runtime = AcpAgentRuntime(runtime);
                let sessions = runtime.sessions().into_iter().map(|session| ((), session));
                purge_idle_sessions(
                    sessions,
                    |session| is_busy(&session.borrow()),
                    |session| session.borrow().last_activity_at,
                    |(), session| {
                        runtime.retire_session(&session, AcpRetireReason::SessionComplete, false)
                    },
                    runtime.0.clock.now_ms(),
                    DEFAULT_IDLE_SESSION_MAX_AGE_MS,
                );
            });
    }

    fn admission_signal(
        &self,
        request: &AcpExecutionRequest,
        pending: Option<&Rc<PendingResume>>,
    ) -> ExecutorResult<RuntimeSignal> {
        let lifetime = self.0.shutdown.signal();
        if lifetime.is_cancelled() {
            return Err(plain_error(format!(
                "The {} runtime is shutting down.",
                self.0.policy.agent_id
            )));
        }
        Ok(RuntimeSignal::new(SignalReasons {
            lifetime,
            admission: request.execution_admission.clone(),
            pending: pending.cloned(),
            agent_id: self.0.policy.agent_id.clone(),
        }))
    }

    fn session(&self, id: &str) -> Option<SessionRef> {
        self.0.state.borrow().sessions.get(id).cloned()
    }

    fn sessions(&self) -> Vec<SessionRef> {
        self.0.state.borrow().sessions.values().cloned().collect()
    }

    fn warn(&self, message: &str, session_id: &str, extra: Option<(&str, String)>) {
        if let Some(logger) = &self.0.logger {
            let mut fields = IndexMap::from([
                (
                    "agentId".to_owned(),
                    Value::String(self.0.policy.agent_id.clone()).into(),
                ),
                (
                    "sessionId".to_owned(),
                    Value::String(session_id.to_owned()).into(),
                ),
            ]);
            if let Some((key, value)) = extra {
                fields.insert(key.to_owned(), Value::String(value).into());
            }
            logger.warn(message, Some(&fields));
        }
    }
}

fn is_busy(session: &AcpAgentRuntimeSession) -> bool {
    session.active_turn.is_some() || session.pending_turn.is_some()
}

fn same_turn(current: &Option<TurnRef>, turn: &TurnRef) -> bool {
    current
        .as_ref()
        .is_some_and(|current| Rc::ptr_eq(current, turn))
}

fn active_or_pending(session: &SessionRef) -> Option<TurnRef> {
    let session = session.borrow();
    session
        .active_turn
        .as_ref()
        .or(session.pending_turn.as_ref())
        .cloned()
}

fn settlement() -> (oneshot::Sender<()>, TurnSettled) {
    let (resolve, settled) = oneshot::channel();
    let settled: LocalBoxFuture<'static, ()> = Box::pin(async move {
        let _ = settled.await;
    });
    (resolve, settled.shared())
}

struct ResumeReservation {
    runtime: AcpAgentRuntime,
    pending: Rc<PendingResume>,
}

impl Drop for ResumeReservation {
    fn drop(&mut self) {
        self.runtime
            .0
            .state
            .borrow_mut()
            .pending_resumes
            .retain(|pending| !Rc::ptr_eq(pending, &self.pending));
    }
}

#[derive(Clone)]
struct SignalReasons {
    lifetime: CancellationToken,
    admission: Option<Rc<dyn AgentExecutionAdmission>>,
    pending: Option<Rc<PendingResume>>,
    agent_id: String,
}

impl SignalReasons {
    fn check(&self) -> ExecutorResult<()> {
        if self.lifetime.is_cancelled() {
            return Err(plain_error(format!(
                "The {} runtime stopped while the session was starting.",
                self.agent_id
            )));
        }
        if let Some(admission) = &self.admission {
            assert_execution_open(admission.as_ref())?;
        }
        if let Some(pending) = &self.pending
            && pending.release.is_cancelled()
        {
            return Err(plain_error(format!(
                "The {} session {} was released while it was being restored.",
                self.agent_id, pending.session_id
            )));
        }
        Ok(())
    }
}

struct RuntimeSignal {
    reasons: SignalReasons,
    token: CancellationToken,
    forward: JoinHandle<()>,
}

impl RuntimeSignal {
    fn new(reasons: SignalReasons) -> Self {
        let token = reasons.lifetime.child_token();
        let forward = spawn_started({
            let token = token.clone();
            let admission = reasons
                .admission
                .as_ref()
                .map(|admission| admission.signal().clone());
            let release = reasons
                .pending
                .as_ref()
                .map(|pending| pending.release.clone());
            async move {
                tokio::select! {
                    () = wait_cancel(admission) => token.cancel(),
                    () = wait_cancel(release) => token.cancel(),
                }
            }
        });
        Self {
            reasons,
            token,
            forward,
        }
    }

    fn check(&self) -> ExecutorResult<()> {
        self.reasons.check()
    }

    async fn wait(&self, work: impl Future<Output = ()>) -> ExecutorResult<()> {
        self.check()?;
        let result = wait_unless_aborted(
            async {
                work.await;
                Ok::<(), Box<dyn std::error::Error>>(())
            },
            Some(&self.token),
        )
        .await;
        self.check()?;
        result
    }
}

impl Drop for RuntimeSignal {
    fn drop(&mut self) {
        self.forward.abort();
    }
}

async fn wait_cancel(token: Option<CancellationToken>) {
    match token {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
}
