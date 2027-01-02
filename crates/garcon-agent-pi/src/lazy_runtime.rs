use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_common::{
    execution::runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget},
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe},
};
use garcon_base::{
    errors::{NamedError, abort_error_with_message},
    event_loop::microtask_hop,
};
use garcon_interface::{
    execution::AgentRunningSession, native_history::NativeSessionAvailability,
    resources::ExecutorResult, services::AgentSteerResult,
};

use crate::runtime_types::{PiResumeRequest, PiStartRequest, PiStartedSession};

#[async_trait(?Send)]
pub trait PiRuntime {
    fn set_mode(&self, id: &str, mode: garcon_contract::chat_modes::PermissionMode);
    async fn start_session(&self, request: PiStartRequest) -> ExecutorResult<PiStartedSession>;
    async fn run_turn(&self, request: PiResumeRequest) -> ExecutorResult<()>;
    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool>;
    fn is_running(&self, agent_session_id: &str) -> bool;
    fn session_availability(
        &self,
        chat_id: &str,
        agent_session_id: &str,
    ) -> Option<NativeSessionAvailability>;
    fn running_sessions(&self) -> Vec<AgentRunningSession>;
    fn capture_steer_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget>;
    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult>;
    async fn release_session(&self, chat_id: &str, agent_session_id: &str) -> ExecutorResult<()>;
    fn start_purge_timer(&self);
    async fn shutdown(&self) -> ExecutorResult<()>;
}

type PiRuntimeLoader = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<Rc<dyn PiRuntime>>>;
const RUNTIME: &str = "runtime";
const SHUTDOWN: &str = "shutdown";

struct PendingOperation {
    chat_id: String,
    agent_session_id: Option<String>,
    cancelled: Cell<bool>,
}

#[derive(Default)]
enum Shutdown {
    #[default]
    Open,
    Starting,
    Shared(SharedProbe<()>),
}

#[derive(Default)]
struct Lifecycle {
    runtime: Option<Rc<dyn PiRuntime>>,
    pending: Vec<Rc<PendingOperation>>,
    purge_requested: bool,
    shutdown: Shutdown,
}

impl Lifecycle {
    fn begin_shutdown(&mut self) -> Option<SharedProbe<()>> {
        if let Shutdown::Shared(probe) = &self.shutdown {
            return Some(probe.clone());
        }
        self.shutdown = Shutdown::Starting;
        self.cancel_pending(None, None);
        None
    }

    fn cancel_pending(&self, agent_session_id: Option<&str>, chat_id: Option<&str>) -> bool {
        let mut cancelled = false;
        for pending in &self.pending {
            if agent_session_id.is_some_and(|id| pending.agent_session_id.as_deref() != Some(id))
                || chat_id.is_some_and(|id| pending.chat_id != id)
            {
                continue;
            }
            pending.cancelled.set(true);
            cancelled = true;
        }
        cancelled
    }
}

#[derive(Default)]
struct State {
    lifecycle: RefCell<Lifecycle>,
    loading: InFlightProbes<Rc<dyn PiRuntime>>,
    shutdown_loading: InFlightProbes<()>,
}

impl State {
    fn runtime(&self) -> Option<Rc<dyn PiRuntime>> {
        self.lifecycle.borrow().runtime.clone()
    }
}

pub struct LazyPiRuntime {
    load_runtime: Rc<PiRuntimeLoader>,
    state: Rc<State>,
}

impl LazyPiRuntime {
    pub fn new(load_runtime: Rc<PiRuntimeLoader>) -> Self {
        Self {
            load_runtime,
            state: Rc::default(),
        }
    }

    pub async fn start_session(&self, request: PiStartRequest) -> ExecutorResult<PiStartedSession> {
        self.run_after_load(
            request.execution.chat_id.clone(),
            None,
            |runtime| async move { runtime.start_session(request).await },
        )
        .await
    }

    pub async fn run_turn(&self, request: PiResumeRequest) -> ExecutorResult<()> {
        self.run_after_load(
            request.execution.chat_id.clone(),
            Some(request.agent_session_id.clone()),
            |runtime| async move { runtime.run_turn(request).await },
        )
        .await
    }

    pub async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool> {
        let pending = self
            .state
            .lifecycle
            .borrow()
            .cancel_pending(Some(agent_session_id), None);
        let runtime = self.state.runtime();
        if let Some(runtime) = runtime {
            return Ok(runtime.abort(agent_session_id).await? || pending);
        }
        Ok(pending)
    }

    pub fn is_running(&self, agent_session_id: &str) -> bool {
        self.state
            .runtime()
            .is_some_and(|runtime| runtime.is_running(agent_session_id))
    }

    pub(crate) fn session_availability(
        &self,
        chat_id: &str,
        agent_session_id: &str,
    ) -> Option<NativeSessionAvailability> {
        self.state
            .runtime()?
            .session_availability(chat_id, agent_session_id)
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.state
            .runtime()
            .map_or_else(Vec::new, |runtime| runtime.running_sessions())
    }

    pub fn capture_steer_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        self.state.runtime()?.capture_steer_target(agent_session_id)
    }

    pub async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        self.run_after_load(
            request.chat_id.clone(),
            Some(request.agent_session_id.clone()),
            |runtime| async move { runtime.steer(request).await },
        )
        .await
    }

    pub async fn release_session(
        &self,
        chat_id: &str,
        agent_session_id: Option<&str>,
    ) -> ExecutorResult<()> {
        let Some(agent_session_id) = agent_session_id.filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        self.state
            .lifecycle
            .borrow()
            .cancel_pending(Some(agent_session_id), Some(chat_id));
        let runtime = self.state.runtime();
        if let Some(runtime) = runtime {
            runtime.release_session(chat_id, agent_session_id).await?;
        }
        Ok(())
    }

    pub fn start_purge_timer(&self) {
        self.state.lifecycle.borrow_mut().purge_requested = true;
        if let Some(runtime) = self.state.runtime() {
            runtime.start_purge_timer();
        }
    }

    pub async fn shutdown(&self) -> ExecutorResult<()> {
        let shutdown = self.state.lifecycle.borrow_mut().begin_shutdown();
        if let Some(shutdown) = shutdown {
            return shutdown.await;
        }
        let state = self.state.clone();
        let shutdown = shared_probe(&self.state.shutdown_loading, SHUTDOWN, || {
            async move {
                let runtime = state.runtime();
                let runtime = match runtime {
                    Some(runtime) => Some(runtime),
                    None => {
                        let loading = state.loading.borrow().get(RUNTIME).cloned();
                        match loading {
                            Some(loading) => loading.await.ok(),
                            None => None,
                        }
                    }
                };
                if let Some(runtime) = runtime {
                    runtime.shutdown().await?;
                }
                Ok(())
            }
            .boxed_local()
        });
        self.state.lifecycle.borrow_mut().shutdown = Shutdown::Shared(shutdown.clone());
        shutdown.await
    }

    async fn run_after_load<T, F, Fut>(
        &self,
        chat_id: String,
        agent_session_id: Option<String>,
        operation: F,
    ) -> ExecutorResult<T>
    where
        F: FnOnce(Rc<dyn PiRuntime>) -> Fut,
        Fut: Future<Output = ExecutorResult<T>>,
    {
        let pending = Rc::new(PendingOperation {
            chat_id,
            agent_session_id,
            cancelled: Cell::new(false),
        });
        {
            let mut lifecycle = self.state.lifecycle.borrow_mut();
            if !matches!(lifecycle.shutdown, Shutdown::Open) {
                return Err(cancelled_error().into());
            }
            lifecycle.pending.push(pending.clone());
        }
        let guard = PendingGuard {
            state: &self.state,
            pending: &pending,
        };
        let runtime = self.get_runtime().await?;
        if pending.cancelled.get() {
            return Err(cancelled_error().into());
        }
        drop(guard);
        operation(runtime).await
    }

    async fn get_runtime(&self) -> ExecutorResult<Rc<dyn PiRuntime>> {
        let runtime = self.state.runtime();
        if let Some(runtime) = runtime {
            microtask_hop().await;
            return Ok(runtime);
        }
        let state = self.state.clone();
        let load = self.load_runtime.clone();
        shared_probe(&self.state.loading, RUNTIME, || {
            let loading = load();
            async move {
                let loaded = loading.await;
                microtask_hop().await;
                let runtime = loaded?;
                let purge = {
                    let mut lifecycle = state.lifecycle.borrow_mut();
                    lifecycle.runtime = Some(runtime.clone());
                    lifecycle.purge_requested
                };
                if purge {
                    runtime.start_purge_timer();
                }
                Ok(runtime)
            }
            .boxed_local()
        })
        .await
    }
}

struct PendingGuard<'a> {
    state: &'a State,
    pending: &'a Rc<PendingOperation>,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.state
            .lifecycle
            .borrow_mut()
            .pending
            .retain(|item| !Rc::ptr_eq(item, self.pending));
    }
}

fn cancelled_error() -> NamedError {
    abort_error_with_message("Pi runtime operation cancelled before initialization")
}

#[async_trait(?Send)]
impl garcon_interface::execution::AgentSessionConfigurationUpdates for LazyPiRuntime {
    async fn apply(
        &self,
        id: &str,
        update: garcon_interface::execution::AgentSessionConfigurationUpdate,
        _: garcon_interface::execution::AgentSessionConfiguration,
        _: Option<garcon_interface::resources::ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        if update.permission_mode_explicit
            && let Some(runtime) = self.state.runtime()
        {
            runtime.set_mode(id, update.configuration.permission_mode);
        }
        Ok(())
    }
}
