mod events;
mod extension;
mod launch;
mod policy;
mod prompt;
mod retirement;
mod steering;
#[cfg(all(test, unix))]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    ffi::OsStr,
    process::Stdio,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{FutureExt, future::join_all};
use garcon_agents_common::{
    chats::artificial_native_path::ARTIFICIAL_NATIVE_PATH_PREFIX,
    execution::runtime_events::{
        AgentRuntimeEvent, ProviderRunOutcome, RuntimeSteerRequest, RuntimeSteerTarget,
        publish_contained, runtime_event_type, runtime_rows,
    },
    lifecycle::process_group::ProcessGroupChild,
    shared::{
        idle_session_purger::{
            DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
            IdleSessionPurger, purge_idle_sessions,
        },
        shared_probe::{InFlightProbes, SharedProbe, shared_probe},
    },
    spawn_failure::spawn_failure_async,
};
use garcon_base::{
    errors::{ErrorInput, abort_error_with_message, js_string},
    event_loop::{microtask_hop, spawn_started},
    log::{AgentLogger, create_logger},
    panic_containment::{contain_sync, test_fault},
};
use garcon_contract::{
    agents::AgentModelOption,
    chat_types::{ChatMessage, ErrorMessage},
};
use garcon_interface::errors::executor_disconnect::as_agent_integration_error;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentRunningSession,
    native_history::NativeSessionAvailability,
    native_message_source::NativeSourced,
    producer::AgentRunFailureDetail,
    resources::ExecutorResult,
    services::{AgentSteerFailureOutcome, AgentSteerRejectionReason as Reason, AgentSteerResult},
};
use garcon_js::{Clock, SystemClock, json::Opaque, path::native, to_iso_string, trim_start, utf16};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::{
    cli::{
        build_pi_cli_env, build_pi_rpc_spawn_command, map_thinking_mode, pipe_pi_stderr,
        require_explicit_pi_model,
    },
    config::PiConfig,
    lazy_runtime::PiRuntime,
    message_converter::{ConvertPiMessageOptions, convert_pi_message, pi_final_response},
    models::PiModelCatalogService,
    process_lifecycle::{PiProcess, terminate_pi_process},
    rpc_client::{
        PiRpcClient, PiRpcClientOptions, PiRpcCommandError, PiRpcResponse, PiRpcTransportError,
    },
    rpc_protocol::{
        PiInputCommand, PiInputDisposition, PreparedPiRpcPrompt, classify_pi_steer_rejection,
        pi_compaction_message, pi_input_disposition, prepare_pi_rpc_prompt, rejected_pi_steer,
        resolve_pi_thinking_level,
    },
    rpc_session_state::{
        CapturedPiSteerTarget, PiActiveTurn, PiPromptDispatch, PiRetireOptions, PiRpcSession,
        PiRpcSessionState as SessionState, PiTurnCompletion as Completion,
        PiTurnSettlement as Settlement, Session, Turn,
    },
    runtime_types::{
        PiExecutionRequest, PiResumeRequest, PiStartRequest, PiStartedSession,
        assert_pi_execution_open, mark_pi_execution_started,
    },
    session_paths::{canonical_existing_pi_session_path, find_pi_session_file_by_session_id},
};

const READY_TIMEOUT_MS: u64 = 60_000;
const STEER_RESPONSE_TIMEOUT_MS: u64 = 15_000;

#[derive(Clone)]
pub struct PiRpcRuntime(Rc<Runtime>);

struct Runtime {
    config: Rc<PiConfig>,
    logger: Rc<dyn AgentLogger>,
    models: Rc<PiModelCatalogService>,
    clock: Rc<dyn Clock>,
    sessions: RefCell<IndexMap<String, Session>>,
    live: RefCell<Vec<Session>>,
    launching: RefCell<HashSet<String>>,
    retirements: InFlightProbes<()>,
    steer_scope: Rc<()>,
    pending_launches: tokio_util::task::TaskTracker,
    shutting_down: Cell<bool>,
    idle_purger: IdleSessionPurger,
    idle_interval_ms: u64,
    max_idle_ms: i64,
}

impl PiRpcRuntime {
    pub fn new(
        config: Rc<PiConfig>,
        logger: Rc<dyn AgentLogger>,
        models: Rc<PiModelCatalogService>,
    ) -> Self {
        Self::with_timing(
            config,
            logger,
            models,
            Rc::new(SystemClock),
            DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
            DEFAULT_IDLE_SESSION_MAX_AGE_MS,
        )
    }

    pub fn with_timing(
        config: Rc<PiConfig>,
        logger: Rc<dyn AgentLogger>,
        models: Rc<PiModelCatalogService>,
        clock: Rc<dyn Clock>,
        idle_interval_ms: u64,
        max_idle_ms: i64,
    ) -> Self {
        Self(Rc::new(Runtime {
            config,
            logger,
            models,
            clock,
            sessions: RefCell::default(),
            live: RefCell::default(),
            launching: RefCell::default(),
            retirements: Rc::default(),
            steer_scope: Rc::new(()),
            pending_launches: tokio_util::task::TaskTracker::new(),
            shutting_down: Cell::new(false),
            idle_purger: IdleSessionPurger::default(),
            idle_interval_ms,
            max_idle_ms,
        }))
    }

    pub async fn get_models(&self) -> ExecutorResult<Vec<AgentModelOption>> {
        self.0.models.get_models(None).await
    }
}

#[async_trait(?Send)]
impl PiRuntime for PiRpcRuntime {
    fn set_mode(&self, id: &str, mode: garcon_contract::chat_modes::PermissionMode) {
        if let Some(session) = self.session(id) {
            session.borrow_mut().mode = mode;
        }
    }
    async fn start_session(&self, request: PiStartRequest) -> ExecutorResult<PiStartedSession> {
        assert_pi_execution_open(&request.execution)?;
        self.accepting_operations()?;
        let prompt = prepare_pi_rpc_prompt(
            &request.execution.command,
            request.execution.permission_mode,
            &request.execution.images,
        )?;
        let session = self.spawn_session(&request.execution, None).await?;
        let started = async {
            assert_pi_execution_open(&request.execution)?;
            self.accepting_operations()?;
            let started = {
                let session = session.borrow();
                PiStartedSession {
                    agent_session_id: session.id.clone(),
                    native_path: session.native_path.clone(),
                }
            };
            self.0
                .sessions
                .borrow_mut()
                .insert(started.agent_session_id.clone(), session.clone());
            if let Some(activated) = &request.on_session_activated {
                activated(&started)?;
            }
            self.dispatch_prompt(&session, &request.execution, prompt)
                .await?;
            Ok::<_, Box<dyn std::error::Error>>(started)
        }
        .await;
        if let Err(error) = &started {
            self.retire_after_failure(&session, "initial turn failed", error.as_ref())
                .await;
        }
        started
    }

    async fn run_turn(&self, request: PiResumeRequest) -> ExecutorResult<()> {
        assert_pi_execution_open(&request.execution)?;
        self.accepting_operations()?;
        let prompt = prepare_pi_rpc_prompt(
            &request.execution.command,
            request.execution.permission_mode,
            &request.execution.images,
        )?;
        let id = request.agent_session_id.as_str();
        if !self.0.launching.borrow_mut().insert(id.to_owned()) {
            return Err(format!("Session {id} is already starting a turn").into());
        }
        let mut launch = LaunchGuard {
            launching: &self.0.launching,
            id: Some(id),
        };
        let (session, spawned) = self.resolve_turn_session(&request).await?;
        let outcome = async {
            assert_pi_execution_open(&request.execution)?;
            self.accepting_operations()?;
            if spawned {
                self.0
                    .sessions
                    .borrow_mut()
                    .insert(id.to_owned(), session.clone());
            }
            {
                let mut session = session.borrow_mut();
                session.chat_id.clone_from(&request.execution.chat_id);
                session.last_activity_at = self.now();
            }
            let dispatch = self
                .dispatch_prompt(&session, &request.execution, prompt)
                .await?;
            launch.release();
            dispatch.accepted.await??;
            dispatch.settle.await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        }
        .await;
        if let Err(error) = &outcome
            && (spawned || pending_turn(&session).is_some())
        {
            self.retire_after_failure(&session, "turn launch failed", error.as_ref())
                .await;
        }
        outcome
    }

    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool> {
        let Some(session) = self.session(agent_session_id) else {
            return Ok(false);
        };
        let turn = {
            let mut state = session.borrow_mut();
            if state.state == SessionState::Retiring || state.process.is_none() {
                return Ok(false);
            }
            let Some(turn) = state.turn.clone() else {
                return Ok(false);
            };
            turn.borrow_mut().stop_requested = true;
            state.last_activity_at = self.now();
            turn
        };
        self.complete_turn(&session, &turn, Completion::Stopped, None);
        self.retire_in_background(&session, "stop requested", PiRetireOptions::default());
        Ok(true)
    }

    fn is_running(&self, agent_session_id: &str) -> bool {
        self.session(agent_session_id)
            .is_some_and(|session| session.borrow().turn.is_some())
    }

    fn session_availability(
        &self,
        chat_id: &str,
        agent_session_id: &str,
    ) -> Option<NativeSessionAvailability> {
        use NativeSessionAvailability::{Present, Unknown};

        if self.0.launching.borrow().contains(agent_session_id) {
            return Some(Unknown);
        }
        let session = self.session(agent_session_id)?;
        let session = session.borrow();
        if session.chat_id != chat_id {
            return None;
        }
        if session.state != SessionState::Idle || session.turn.is_some() || session.native_run_open
        {
            return Some(Unknown);
        }
        (!session.conversation_observed && session.can_reuse_process()).then_some(Present)
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.0
            .sessions
            .borrow()
            .values()
            .filter_map(|session| {
                let session = session.borrow();
                session.turn.as_ref()?;
                Some(AgentRunningSession {
                    agent_session_id: session.id.clone(),
                    status: Some("running".to_owned()),
                    started_at: to_iso_string(session.start_time).ok(),
                })
            })
            .collect()
    }

    fn capture_steer_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        if self.0.shutting_down.get() {
            return None;
        }
        let session = self.session(agent_session_id)?;
        let state = session.borrow();
        let turn = state.turn.as_ref()?;
        let active = turn.borrow();
        if state.state != SessionState::Active
            || active.stop_requested
            || active.settlement != Settlement::Running
            || state.pending_finish
            || state
                .process
                .as_ref()
                .is_none_or(|process| process.killed_flag().get())
            || state.client.is_none()
        {
            return None;
        }
        Some(Rc::new(CapturedPiSteerTarget {
            scope: Rc::downgrade(&self.0.steer_scope),
            session: session.clone(),
            generation: state.generation,
            turn: turn.clone(),
            consumed: Cell::new(false),
        }))
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        let runtime = self.clone();
        spawn_started(async move { runtime.steer_owned(request).await }).await?
    }

    async fn release_session(&self, chat_id: &str, agent_session_id: &str) -> ExecutorResult<()> {
        let sessions = self
            .0
            .live
            .borrow()
            .iter()
            .filter(|session| {
                let session = session.borrow();
                session.chat_id == chat_id && session.id == agent_session_id
            })
            .cloned()
            .collect::<Vec<_>>();
        let outcomes = join_all(sessions.iter().map(|session| {
            self.retire(
                session,
                "session released",
                PiRetireOptions {
                    turn_outcome: Some(Completion::Stopped),
                    ..Default::default()
                },
            )
        }))
        .await;
        outcomes.into_iter().collect::<ExecutorResult<Vec<_>>>()?;
        Ok(())
    }

    fn start_purge_timer(&self) {
        let runtime = Rc::downgrade(&self.0);
        self.0.idle_purger.start(self.0.idle_interval_ms, move || {
            let Some(runtime) = runtime.upgrade().map(Self) else {
                return;
            };
            let sessions = runtime.0.sessions.borrow().clone();
            purge_idle_sessions(
                sessions,
                |session| {
                    let session = session.borrow();
                    session.turn.is_some()
                        || matches!(
                            session.state,
                            SessionState::Starting | SessionState::Retiring
                        )
                },
                |session| session.borrow().last_activity_at,
                |_, session| {
                    runtime.retire_in_background(&session, "idle purge", PiRetireOptions::default())
                },
                runtime.now(),
                runtime.0.max_idle_ms,
            );
        });
    }

    async fn shutdown(&self) -> ExecutorResult<()> {
        self.0.shutting_down.set(true);
        self.0.pending_launches.close();
        self.0.idle_purger.stop();
        let sessions = self.0.live.borrow().clone();
        let results = join_all(sessions.iter().map(|session| {
            let turn = session.borrow().turn.clone();
            if let Some(turn) = turn {
                self.complete_turn(session, &turn, Completion::Shutdown, None);
            }
            self.retire(session, "server shutdown", PiRetireOptions::default())
        }))
        .await;
        self.0.pending_launches.wait().await;
        self.0.sessions.borrow_mut().clear();
        if results.iter().any(Result::is_err) {
            return Err("One or more Pi processes did not shut down cleanly".into());
        }
        Ok(())
    }
}

impl PiRpcRuntime {
    fn accepting_operations(&self) -> ExecutorResult<()> {
        if self.0.shutting_down.get() {
            return Err(abort_error_with_message("Pi runtime is shutting down").into());
        }
        Ok(())
    }

    fn session(&self, id: &str) -> Option<Session> {
        self.0.sessions.borrow().get(id).cloned()
    }
    fn now(&self) -> i64 {
        self.0.clock.now_ms()
    }
}

struct LaunchGuard<'a> {
    launching: &'a RefCell<HashSet<String>>,
    id: Option<&'a str>,
}

impl LaunchGuard<'_> {
    fn release(&mut self) {
        if let Some(id) = self.id.take() {
            self.launching.borrow_mut().remove(id);
        }
    }
}

impl Drop for LaunchGuard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

fn command<const N: usize>(kind: &str, values: [(&str, Value); N]) -> Map<String, Value> {
    std::iter::once(("type".to_owned(), json!(kind)))
        .chain(values.map(|(key, value)| (key.to_owned(), value)))
        .collect()
}

fn fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.into()))
        .collect()
}

fn provider_failure(message: impl Into<String>) -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::PROVIDER_FAILURE,
        message,
        false,
        None,
    )
}

fn pending_turn(session: &Session) -> Option<Turn> {
    session
        .borrow()
        .turn
        .clone()
        .filter(|turn| turn.borrow().completion == Completion::Pending)
}

fn string_queue(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}
