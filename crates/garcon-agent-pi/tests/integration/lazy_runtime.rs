use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use futures::{FutureExt, poll};
use garcon_agent_pi::{
    lazy_runtime::{LazyPiRuntime, PiRuntime},
    runtime_types::{PiExecutionRequest, PiResumeRequest, PiStartRequest, PiStartedSession},
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeOperation, RuntimeSteerRequest, RuntimeSteerTarget,
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    diagnostics::error_metadata, execution::AgentRunningSession,
    native_history::NativeSessionAvailability, resources::ExecutorResult,
    services::AgentSteerResult,
};
use tokio::{sync::oneshot, task::LocalSet};

#[derive(Default)]
struct Runtime {
    calls: RefCell<Vec<String>>,
    active: RefCell<Option<oneshot::Receiver<()>>>,
    reenter: RefCell<std::rc::Weak<LazyPiRuntime>>,
    stopping: RefCell<Option<oneshot::Receiver<()>>>,
}

impl Runtime {
    fn record(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }
}

#[async_trait(?Send)]
impl PiRuntime for Runtime {
    fn set_mode(&self, _: &str, _: PermissionMode) {}
    async fn start_session(&self, request: PiStartRequest) -> ExecutorResult<PiStartedSession> {
        self.record(format!("start:{}", request.execution.operation.run_id));
        Ok(PiStartedSession {
            agent_session_id: "pi-session".into(),
            native_path: None,
        })
    }

    async fn run_turn(&self, request: PiResumeRequest) -> ExecutorResult<()> {
        self.record(format!(
            "run:{}:{}",
            request.agent_session_id, request.execution.operation.run_id
        ));
        let held = self.active.take();
        if let Some(held) = held {
            held.await?;
        }
        Ok(())
    }

    async fn abort(&self, session: &str) -> ExecutorResult<bool> {
        self.record(format!("abort:{session}"));
        Ok(false)
    }

    fn is_running(&self, session: &str) -> bool {
        session == "pi-session"
    }

    fn session_availability(&self, _: &str, _: &str) -> Option<NativeSessionAvailability> {
        None
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        vec![AgentRunningSession {
            agent_session_id: "pi-session".into(),
            status: None,
            started_at: None,
        }]
    }

    fn capture_steer_target(&self, _: &str) -> Option<RuntimeSteerTarget> {
        Some(Rc::new("pi-target"))
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        let target = request
            .target
            .as_ref()
            .and_then(|target| target.downcast_ref::<&str>());
        assert_eq!(target, Some(&"pi-target"));
        self.record(format!(
            "steer:{}:{}",
            request.agent_session_id, request.input
        ));
        Ok(AgentSteerResult::Accepted)
    }

    async fn release_session(&self, chat: &str, session: &str) -> ExecutorResult<()> {
        self.record(format!("release:{chat}:{session}"));
        Ok(())
    }

    fn start_purge_timer(&self) {
        self.record("purge".into());
    }

    async fn shutdown(&self) -> ExecutorResult<()> {
        self.record("shutdown".into());
        if let Some(runtime) = self.reenter.take().upgrade() {
            assert_aborted(runtime.start_session(start("reentrant")).await);
            let nested = runtime.shutdown();
            tokio::pin!(nested);
            assert!(poll!(&mut nested).is_pending());
        }
        let held = self.stopping.take();
        if let Some(held) = held {
            held.await?;
        }
        Ok(())
    }
}

fn execution(chat_id: &str, run_id: &str) -> PiExecutionRequest {
    PiExecutionRequest {
        chat_id: chat_id.into(),
        project_path: "/synthetic".into(),
        model: "synthetic/model".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        operation: AgentRuntimeOperation {
            run_id: run_id.into(),
            publish: Rc::new(|_| {}),
        },
        execution_admission: None,
        command: "hello".into(),
        images: Vec::new(),
        env_overrides: None,
    }
}

fn start(run: &str) -> PiStartRequest {
    PiStartRequest {
        execution: execution("chat-1", run),
        on_session_activated: None,
    }
}

fn resume(chat: &str, session: &str, run: &str) -> PiResumeRequest {
    PiResumeRequest {
        execution: execution(chat, run),
        agent_session_id: session.into(),
        native_path: None,
    }
}

fn ready(loaded: &Rc<Runtime>) -> (LazyPiRuntime, Rc<Cell<usize>>) {
    let loads = Rc::new(Cell::new(0));
    let runtime = LazyPiRuntime::new(Rc::new({
        let loaded = loaded.clone();
        let loads = loads.clone();
        move || {
            loads.set(loads.get() + 1);
            let loaded: Rc<dyn PiRuntime> = loaded.clone();
            async move { Ok(loaded) }.boxed_local()
        }
    }));
    (runtime, loads)
}

fn deferred(loaded: &Rc<Runtime>) -> (LazyPiRuntime, oneshot::Sender<()>) {
    let (release, hold) = oneshot::channel();
    let hold = RefCell::new(Some(hold));
    let loaded: Rc<dyn PiRuntime> = loaded.clone();
    let runtime = LazyPiRuntime::new(Rc::new(move || {
        let hold = hold.take().unwrap();
        let loaded = loaded.clone();
        async move {
            hold.await?;
            Ok(loaded)
        }
        .boxed_local()
    }));
    (runtime, release)
}

fn assert_aborted<T>(result: ExecutorResult<T>) {
    let Err(error) = result else {
        panic!("expected cancellation");
    };
    assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
}

#[tokio::test]
async fn publishes_an_immediately_loaded_runtime_after_the_callers_poll() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            runtime.start_purge_timer();
            let initial = runtime.start_session(start("initial"));
            tokio::pin!(initial);

            assert!(poll!(&mut initial).is_pending());
            assert_eq!(loads.get(), 1);
            assert!(runtime.running_sessions().is_empty());
            assert!(loaded.calls.borrow().is_empty());

            initial.await.unwrap();
            assert_eq!(runtime.running_sessions()[0].agent_session_id, "pi-session");
            assert_eq!(*loaded.calls.borrow(), ["purge", "start:initial"]);
        })
        .await;
}

#[tokio::test]
async fn releases_loaded_sessions_without_loading_an_unused_runtime() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            runtime
                .release_session("chat-1", Some("pi-session"))
                .await
                .unwrap();
            assert_eq!(loads.get(), 0);
            runtime.start_session(start("initial")).await.unwrap();
            runtime
                .release_session("chat-1", Some("pi-session"))
                .await
                .unwrap();
            assert_eq!(
                *loaded.calls.borrow(),
                ["start:initial", "release:chat-1:pi-session"]
            );
        })
        .await;
}

#[tokio::test]
async fn cancels_only_the_released_chat_binding_during_a_pending_load() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, load) = deferred(&loaded);
            let deleted = runtime.run_turn(resume("chat-1", "pi-session", "deleted"));
            let sibling = runtime.run_turn(resume("chat-2", "pi-session", "sibling"));
            let replacement = runtime.run_turn(resume("chat-1", "new-session", "replacement"));
            tokio::pin!(deleted, sibling, replacement);
            assert!(poll!(&mut deleted).is_pending());
            assert!(poll!(&mut sibling).is_pending());
            assert!(poll!(&mut replacement).is_pending());
            runtime
                .release_session("chat-1", Some("pi-session"))
                .await
                .unwrap();
            load.send(()).unwrap();
            assert_aborted(deleted.await);
            sibling.await.unwrap();
            replacement.await.unwrap();
            assert_eq!(
                *loaded.calls.borrow(),
                ["run:pi-session:sibling", "run:new-session:replacement"]
            );
        })
        .await;
}

#[tokio::test]
async fn loads_pi_only_when_an_asynchronous_runtime_operation_needs_it() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            runtime.start_purge_timer();
            assert!(!runtime.is_running("pi-session"));
            assert!(runtime.running_sessions().is_empty());
            assert!(!runtime.abort("pi-session").await.unwrap());
            assert!(runtime.capture_steer_target("pi-session").is_none());
            assert_eq!(loads.get(), 0);
            runtime.start_session(start("initial")).await.unwrap();
            assert_eq!(loads.get(), 1);
            assert_eq!(*loaded.calls.borrow(), ["purge", "start:initial"]);
            assert!(runtime.is_running("pi-session"));
            assert_eq!(runtime.running_sessions()[0].agent_session_id, "pi-session");
            let target = runtime.capture_steer_target("pi-session").unwrap();
            assert_eq!(target.downcast_ref::<&str>(), Some(&"pi-target"));
        })
        .await;
}

#[tokio::test]
async fn routes_steering_through_the_loaded_runtime_without_loading_during_capture() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            assert!(runtime.capture_steer_target("pi-session").is_none());
            assert_eq!(loads.get(), 0);
            let result = runtime
                .steer(RuntimeSteerRequest {
                    question_reply: None,
                    chat_id: "chat-1".into(),
                    project_path: "/synthetic".into(),
                    agent_session_id: "pi-session".into(),
                    native_session: None,
                    target: Some(Rc::new("pi-target")),
                    input: "guidance".into(),
                    client_message_id: "input".into(),
                    prepare_delivery: Rc::new(|| Box::pin(async { Ok(()) })),
                })
                .await
                .unwrap();
            assert!(matches!(result, AgentSteerResult::Accepted));
            assert_eq!(loads.get(), 1);
            assert_eq!(*loaded.calls.borrow(), ["steer:pi-session:guidance"]);
        })
        .await;
}

#[tokio::test]
async fn shares_an_in_flight_load_and_preserves_each_concrete_operation() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            let (start, resume) = tokio::join!(
                runtime.start_session(start("initial")),
                runtime.run_turn(resume("chat-1", "pi-session", "resume")),
            );
            start.unwrap();
            resume.unwrap();
            assert_eq!(loads.get(), 1);
            let mut calls = loaded.calls.take();
            calls.sort();
            assert_eq!(calls, ["run:pi-session:resume", "start:initial"]);
        })
        .await;
}

#[tokio::test]
async fn cancels_only_the_matching_queued_turn_when_aborted_during_loading() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, load) = deferred(&loaded);
            let start = runtime.start_session(start("initial"));
            let matching = runtime.run_turn(resume("chat-1", "pi-session", "cancelled"));
            let other = runtime.run_turn(resume("chat-1", "other", "resume"));
            tokio::pin!(start, matching, other);
            assert!(poll!(&mut start).is_pending());
            assert!(poll!(&mut matching).is_pending());
            assert!(poll!(&mut other).is_pending());
            assert!(runtime.abort("pi-session").await.unwrap());
            assert!(!runtime.abort("missing").await.unwrap());
            load.send(()).unwrap();
            start.await.unwrap();
            assert_aborted(matching.await);
            other.await.unwrap();
            assert_eq!(
                *loaded.calls.borrow(),
                ["start:initial", "run:other:resume"]
            );
        })
        .await;
}

#[tokio::test]
async fn shuts_down_a_deferred_runtime_without_starting_queued_operations() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (stop, stopping) = oneshot::channel();
            loaded.stopping.replace(Some(stopping));
            let (runtime, load) = deferred(&loaded);
            let initial = runtime.start_session(start("initial"));
            let resumed = runtime.run_turn(resume("chat-1", "pi-session", "resume"));
            tokio::pin!(initial, resumed);
            assert!(poll!(&mut initial).is_pending());
            assert!(poll!(&mut resumed).is_pending());
            let shutdown = runtime.shutdown();
            let also_shutdown = runtime.shutdown();
            tokio::pin!(shutdown, also_shutdown);
            assert!(poll!(&mut shutdown).is_pending());
            assert!(poll!(&mut also_shutdown).is_pending());
            load.send(()).unwrap();
            assert_aborted(initial.await);
            assert_aborted(resumed.await);
            assert!(poll!(&mut shutdown).is_pending());
            stop.send(()).unwrap();
            shutdown.await.unwrap();
            also_shutdown.await.unwrap();
            assert_eq!(*loaded.calls.borrow(), ["shutdown"]);
            assert_aborted(runtime.start_session(start("late")).await);
        })
        .await;
}

#[tokio::test]
async fn aborts_an_active_runtime_turn_while_cancelling_a_matching_queued_turn() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (finish, held) = oneshot::channel();
            loaded.active.replace(Some(held));
            let (runtime, _) = ready(&loaded);
            runtime.start_session(start("initial")).await.unwrap();

            let running = runtime.run_turn(resume("chat-1", "pi-session", "active"));
            tokio::pin!(running);
            assert!(poll!(&mut running).is_pending());
            tokio::task::yield_now().await;
            assert!(poll!(&mut running).is_pending());
            assert_eq!(
                *loaded.calls.borrow(),
                ["start:initial", "run:pi-session:active"]
            );

            let queued = runtime.run_turn(resume("chat-1", "pi-session", "queued"));
            tokio::pin!(queued);
            assert!(poll!(&mut queued).is_pending());
            assert!(runtime.abort("pi-session").await.unwrap());
            finish.send(()).unwrap();
            running.await.unwrap();
            assert_aborted(queued.await);
            assert_eq!(
                *loaded.calls.borrow(),
                ["start:initial", "run:pi-session:active", "abort:pi-session",]
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_closes_admission_before_reentrant_runtime_calls() {
    LocalSet::new()
        .run_until(async {
            let loaded = Rc::new(Runtime::default());
            let (runtime, loads) = ready(&loaded);
            let runtime = Rc::new(runtime);
            runtime.start_session(start("initial")).await.unwrap();
            loaded.reenter.replace(Rc::downgrade(&runtime));
            runtime.shutdown().await.unwrap();
            runtime.shutdown().await.unwrap();
            assert_aborted(runtime.start_session(start("late")).await);
            assert_eq!(loads.get(), 1);
            assert_eq!(*loaded.calls.borrow(), ["start:initial", "shutdown"]);
        })
        .await;
}
