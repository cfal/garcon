use std::{
    cell::{Cell, RefCell},
    error::Error,
    future::Future,
    rc::{Rc, Weak},
};

use garcon_base::panic_containment::PanicReport;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentRunningSession,
    host::AgentLogger,
    native_message_source::NativeSourced,
    producer::AgentRunFailureDetail,
    resources::ExecutorResult,
    services::AgentSteerResult,
};
use garcon_js::{
    Clock,
    json::{self as js_json, Opaque},
    to_iso_string, trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, BufReader},
    sync::{mpsc, oneshot},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{
    CliTurnProtocol, CliTurnSteering, TurnEnd,
    request::{CliResumeRequest, CliStartRequest, CliStartedSession, OnSessionActivated},
};
use crate::{
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimeSteerRequest,
        RuntimeSteerTarget, panic_error, publish_contained, runtime_event_type, runtime_rows,
    },
    lifecycle::{
        command_runner::{CommandChild, CommandReaders, Termination, start_termination},
        process_exit_fence::{ProcessExitFence, TerminationTimings, UnconfirmedProcessExit},
        process_group::ProcessGroupChild,
        stdout_frame::{StdoutFrameReadError, read_stdout_frame},
    },
    shared::idle_session_purger::{
        DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, IdleSessionPurger,
        purge_idle_sessions,
    },
};

const MAX_STDOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub struct CliSession<P: CliTurnProtocol> {
    chat_id: String,
    id: RefCell<String>,
    active: RefCell<Option<Rc<CliTurn<P>>>>,
    pub(super) sources: RefCell<Vec<Rc<CliTurn<P>>>>,
    last_activity_at: Cell<i64>,
}

impl<P: CliTurnProtocol> CliSession<P> {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn id(&self) -> String {
        self.id.borrow().clone()
    }

    pub fn set_id(&self, id: &str) {
        self.id.replace(id.to_owned());
    }

    pub fn exit_key(&self) -> String {
        let id = self.id.borrow();
        if id.is_empty() {
            format!("provisional start for chat {}", self.chat_id)
        } else {
            id.clone()
        }
    }

    pub fn log_id(&self) -> String {
        let id = self.id.borrow();
        if id.is_empty() {
            "pending".to_owned()
        } else {
            id.clone()
        }
    }

    pub fn active_turn(&self) -> Option<Rc<CliTurn<P>>> {
        self.active.borrow().clone()
    }

    pub fn is_active(&self, turn: &CliTurn<P>) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|active| std::ptr::eq(Rc::as_ptr(active), turn))
    }

    pub fn activate(&self, turn: Rc<CliTurn<P>>) {
        self.active.replace(Some(turn));
    }

    pub fn touch(&self, at_ms: i64) {
        self.last_activity_at.set(at_ms);
    }

    pub(super) fn take_sources(&self) -> Vec<Rc<CliTurn<P>>> {
        let mut sources = self.sources.take();
        if let Some(active) = &*self.active.borrow()
            && !sources.iter().any(|source| Rc::ptr_eq(source, active))
        {
            sources.push(active.clone());
        }
        sources
    }
}

pub struct PendingStart {
    observed: Cell<bool>,
    result: RefCell<Option<oneshot::Sender<ExecutorResult<CliStartedSession>>>>,
    on_activated: Option<OnSessionActivated>,
}

impl PendingStart {
    pub fn new(
        on_activated: Option<OnSessionActivated>,
    ) -> (Self, oneshot::Receiver<ExecutorResult<CliStartedSession>>) {
        let (result, established) = oneshot::channel();
        (
            Self {
                observed: Cell::new(false),
                result: RefCell::new(Some(result)),
                on_activated,
            },
            established,
        )
    }

    pub fn observe(&self) -> bool {
        !self.observed.replace(true)
    }

    pub fn is_pending(&self) -> bool {
        self.result.borrow().is_some()
    }

    pub fn settle(&self, outcome: ExecutorResult<CliStartedSession>) {
        if let Some(result) = self.result.take() {
            let _ = result.send(outcome);
        }
    }

    pub fn on_activated(&self) -> Option<&OnSessionActivated> {
        self.on_activated.as_ref()
    }
}

pub struct CliTurn<P: CliTurnProtocol> {
    operation: AgentRuntimeOperation,
    started_at: i64,
    completed: CancellationToken,
    lifecycle: RefCell<TurnLifecycle>,
    start: Option<PendingStart>,
    state: P::Turn,
}

#[derive(Default)]
struct TurnLifecycle {
    process: Option<Rc<CommandChild>>,
    source_retired: bool,
    aborted: bool,
    termination: Option<Termination>,
    launch: LaunchWindow,
}

#[derive(Default)]
enum LaunchWindow {
    #[default]
    Closed,
    Open {
        reader_failure: Option<String>,
    },
}

impl<P: CliTurnProtocol> CliTurn<P> {
    pub fn operation(&self) -> &AgentRuntimeOperation {
        &self.operation
    }

    pub fn state(&self) -> &P::Turn {
        &self.state
    }

    pub fn started_at(&self) -> i64 {
        self.started_at
    }

    pub fn is_completed(&self) -> bool {
        self.completed.is_cancelled()
    }

    pub async fn completed(&self) {
        self.completed.cancelled().await;
    }

    pub fn is_aborted(&self) -> bool {
        self.lifecycle.borrow().aborted
    }

    pub fn mark_aborted(&self) {
        self.lifecycle.borrow_mut().aborted = true;
    }

    pub fn is_source_retired(&self) -> bool {
        self.lifecycle.borrow().source_retired
    }

    pub fn mark_source_retired(&self) {
        self.lifecycle.borrow_mut().source_retired = true;
    }

    pub fn has_process(&self) -> bool {
        self.lifecycle.borrow().process.is_some()
    }

    pub fn is_terminating(&self) -> bool {
        self.lifecycle.borrow().termination.is_some()
    }

    pub(super) fn process(&self) -> Option<Rc<CommandChild>> {
        self.lifecycle.borrow().process.clone()
    }

    pub(super) fn attach_process(&self, process: Rc<CommandChild>) {
        let displaced = self.lifecycle.borrow_mut().process.replace(process);
        drop(displaced);
    }

    pub(super) fn termination(&self) -> Option<Termination> {
        self.lifecycle.borrow().termination.clone()
    }

    pub(super) fn store_termination(&self, termination: Termination) {
        let displaced = self.lifecycle.borrow_mut().termination.replace(termination);
        drop(displaced);
    }

    fn retire_process(&self) -> Option<Rc<CommandChild>> {
        let mut lifecycle = self.lifecycle.borrow_mut();
        lifecycle.source_retired = true;
        lifecycle.process.take()
    }

    fn open_launch_window(&self) {
        self.lifecycle.borrow_mut().launch = LaunchWindow::Open {
            reader_failure: None,
        };
    }

    fn close_launch_window(&self) -> Option<String> {
        match std::mem::take(&mut self.lifecycle.borrow_mut().launch) {
            LaunchWindow::Open { reader_failure } => reader_failure,
            LaunchWindow::Closed => None,
        }
    }

    fn hold_reader_failure(&self, message: String) -> Option<String> {
        match &mut self.lifecycle.borrow_mut().launch {
            LaunchWindow::Open { reader_failure } => {
                reader_failure.get_or_insert(message);
                None
            }
            LaunchWindow::Closed => Some(message),
        }
    }

    pub fn pending_start(&self) -> Option<&PendingStart> {
        self.start.as_ref()
    }
}

struct Shared<P: CliTurnProtocol> {
    protocol: P,
    logger: Rc<dyn AgentLogger>,
    clock: Rc<dyn Clock>,
    exits: ProcessExitFence,
    session_tasks: TaskTracker,
    stopping: CancellationToken,
    provisional: RefCell<Vec<Rc<CliSession<P>>>>,
    sessions: RefCell<IndexMap<String, Rc<CliSession<P>>>>,
    idle_purger: IdleSessionPurger,
}

pub struct CliTurnRuntime<P: CliTurnProtocol>(Rc<Shared<P>>);

impl<P: CliTurnProtocol> Clone for CliTurnRuntime<P> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

pub struct WeakCliTurnRuntime<P: CliTurnProtocol>(Weak<Shared<P>>);

impl<P: CliTurnProtocol> WeakCliTurnRuntime<P> {
    pub fn refers_to(&self, runtime: &CliTurnRuntime<P>) -> bool {
        std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(&runtime.0))
    }
}

impl<P: CliTurnSteering> CliTurnRuntime<P> {
    pub fn capture_steer_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        P::capture_steer_target(self, agent_session_id)
    }

    pub async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        P::steer(self, request).await
    }
}

impl<P: CliTurnProtocol> CliTurnRuntime<P> {
    pub fn new(
        protocol: P,
        logger: Rc<dyn AgentLogger>,
        clock: Rc<dyn Clock>,
        timings: TerminationTimings,
    ) -> Self {
        Self(Rc::new(Shared {
            protocol,
            logger,
            clock,
            exits: ProcessExitFence::new(timings),
            session_tasks: TaskTracker::new(),
            stopping: CancellationToken::new(),
            provisional: RefCell::default(),
            sessions: RefCell::default(),
            idle_purger: IdleSessionPurger::default(),
        }))
    }

    pub fn protocol(&self) -> &P {
        &self.0.protocol
    }

    pub fn downgrade(&self) -> WeakCliTurnRuntime<P> {
        WeakCliTurnRuntime(Rc::downgrade(&self.0))
    }

    pub async fn start_session(
        &self,
        request: CliStartRequest,
    ) -> ExecutorResult<CliStartedSession> {
        P::start_session(self, request).await
    }

    pub async fn run_turn(&self, request: CliResumeRequest) -> ExecutorResult<()> {
        P::run_turn(self, request).await
    }

    pub fn logger(&self) -> &Rc<dyn AgentLogger> {
        &self.0.logger
    }

    pub fn now_ms(&self) -> i64 {
        self.0.clock.now_ms()
    }

    pub fn exits(&self) -> &ProcessExitFence {
        &self.0.exits
    }

    pub fn stopping(&self) -> &CancellationToken {
        &self.0.stopping
    }

    pub fn assert_admitting(&self) -> ExecutorResult<()> {
        if self.0.session_tasks.is_closed() {
            return Err(format!("{} runtime has shut down", P::DIAGNOSTICS.provider).into());
        }
        Ok(())
    }

    pub fn track<F: Future>(&self, future: F) -> impl Future<Output = F::Output> + use<F, P> {
        self.0.session_tasks.track_future(future)
    }

    pub fn new_session(&self, id: &str, chat_id: &str) -> Rc<CliSession<P>> {
        Rc::new(CliSession {
            chat_id: chat_id.to_owned(),
            id: RefCell::new(id.to_owned()),
            active: RefCell::default(),
            sources: RefCell::default(),
            last_activity_at: Cell::new(self.now_ms()),
        })
    }

    pub fn new_turn(
        &self,
        operation: AgentRuntimeOperation,
        state: P::Turn,
        start: Option<PendingStart>,
    ) -> Rc<CliTurn<P>> {
        Rc::new(CliTurn {
            operation,
            started_at: self.now_ms(),
            completed: CancellationToken::new(),
            lifecycle: RefCell::default(),
            start,
            state,
        })
    }

    pub fn session(&self, id: &str) -> Option<Rc<CliSession<P>>> {
        self.0.sessions.borrow().get(id).cloned()
    }

    pub fn insert_session(&self, id: String, session: Rc<CliSession<P>>) {
        self.0.sessions.borrow_mut().insert(id, session);
    }

    pub fn remove_session(&self, id: &str, session: &Rc<CliSession<P>>) {
        let mut sessions = self.0.sessions.borrow_mut();
        if sessions
            .get(id)
            .is_some_and(|current| Rc::ptr_eq(current, session))
        {
            sessions.shift_remove(id);
        }
    }

    pub fn add_provisional(&self, session: &Rc<CliSession<P>>) {
        self.0.provisional.borrow_mut().push(session.clone());
    }

    pub fn remove_provisional(&self, session: &Rc<CliSession<P>>) {
        self.0
            .provisional
            .borrow_mut()
            .retain(|other| !Rc::ptr_eq(other, session));
    }

    pub fn bound_to_other_chat(&self, id: &str, chat_id: &str) -> bool {
        self.0
            .sessions
            .borrow()
            .get(id)
            .is_some_and(|session| session.chat_id != chat_id)
    }

    pub fn check_resumable(&self, id: &str, chat_id: &str) -> ExecutorResult<()> {
        if let Some(session) = self.0.sessions.borrow().get(id) {
            if session.chat_id != chat_id {
                return Err("Chat ID mismatch".into());
            }
            if session
                .active
                .borrow()
                .as_ref()
                .is_some_and(|turn| !turn.completed.is_cancelled())
            {
                return Err(format!("Session {id} is already running").into());
            }
        }
        Ok(())
    }

    pub fn retire_superseded(&self, session: &Rc<CliSession<P>>) {
        let superseded: Vec<_> = self
            .0
            .sessions
            .borrow()
            .values()
            .filter(|other| !Rc::ptr_eq(session, other) && other.chat_id == session.chat_id)
            .cloned()
            .collect();
        for old in superseded {
            self.retire_session(&old);
        }
    }

    pub fn spawn_turn(
        &self,
        session: &Rc<CliSession<P>>,
        turn: &Rc<CliTurn<P>>,
        child: ProcessGroupChild,
    ) -> ExecutorResult<Rc<CommandChild>> {
        let (child, readers) = CommandReaders::supervise(child, P::MISSING_STDOUT)?;
        turn.attach_process(child.clone());
        session.sources.borrow_mut().push(turn.clone());
        readers.start(
            P::DIAGNOSTICS,
            self.0.logger.clone(),
            {
                let (runtime, session, turn, child) =
                    (self.clone(), session.clone(), turn.clone(), child.clone());
                move |stdout| async move {
                    runtime
                        .read_stdout(session, turn, child, stdout, MAX_STDOUT_FRAME_BYTES)
                        .await;
                }
            },
            {
                let session = session.clone();
                move || session.log_id()
            },
            {
                let (runtime, session, turn, child) =
                    (self.clone(), session.clone(), turn.clone(), child.clone());
                move |report| runtime.fail_abandoned_reader(&session, &turn, child, report)
            },
        );
        Ok(child)
    }

    pub async fn deliver_prompt(
        &self,
        session: &Rc<CliSession<P>>,
        turn: &Rc<CliTurn<P>>,
        child: &CommandChild,
        signal: Option<&CancellationToken>,
        sending: impl Future<Output = Option<Box<dyn Error>>>,
    ) -> ExecutorResult<()> {
        let failed = {
            tokio::pin!(sending);
            match signal {
                None => sending.await,
                Some(signal) => tokio::select! {
                    biased;
                    () = signal.cancelled() => {
                        drop(self.terminate(session, turn));
                        sending.await
                    }
                    result = &mut sending => result,
                },
            }
        };
        match failed {
            None => Ok(()),
            Some(error) => Err(child
                .prompt_failure(P::DIAGNOSTICS.provider, error, || turn.is_aborted(), signal)
                .await),
        }
    }

    pub async fn launch<T>(
        &self,
        session: &CliSession<P>,
        turn: &CliTurn<P>,
        launching: impl Future<Output = ExecutorResult<T>>,
    ) -> ExecutorResult<T> {
        turn.open_launch_window();
        let window = OpenLaunch {
            runtime: self,
            session,
            turn,
        };
        let launched = launching.await;
        if launched.is_err() {
            turn.close_launch_window();
        }
        drop(window);
        launched
    }

    pub fn launch_failure(
        &self,
        error: Box<dyn Error>,
        signal: Option<&CancellationToken>,
    ) -> Box<dyn Error> {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return error;
        }
        let provider = P::DIAGNOSTICS.provider;
        match error.downcast::<AgentIntegrationError>() {
            Ok(integration) => Box::new(AgentIntegrationError {
                message: format!("{provider} spawn failed: {}", integration.message),
                ..*integration
            }),
            Err(cause) => Box::new(LaunchFailed { provider, cause }),
        }
    }

    pub fn publish(&self, session: &CliSession<P>, turn: &CliTurn<P>, event: AgentRuntimeEvent) {
        let event_type = runtime_event_type(&event);
        if let Err(report) = publish_contained(&turn.operation.publish, event) {
            report.warn_agent(
                &*self.0.logger,
                &format!("{} publisher rejected an event.", P::DIAGNOSTICS.provider),
                &[
                    ("sessionId", Value::String(session.log_id())),
                    ("eventType", json!(event_type)),
                ],
            );
        }
    }

    pub fn publish_rows(
        &self,
        session: &CliSession<P>,
        turn: &CliTurn<P>,
        messages: impl IntoIterator<Item = ChatMessage>,
    ) {
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::Rows {
                rows: runtime_rows(messages.into_iter().map(NativeSourced::new)),
            },
        );
    }

    pub fn publish_end(
        &self,
        session: &CliSession<P>,
        turn: &CliTurn<P>,
        outcome: ProviderRunOutcome,
    ) {
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::RunEnded {
                run_id: turn.operation.run_id.clone(),
                outcome,
                working_directory: None,
            },
        );
    }

    pub fn end_turn(
        &self,
        session: &CliSession<P>,
        turn: &CliTurn<P>,
        outcome: ProviderRunOutcome,
    ) -> bool {
        if turn.completed.is_cancelled() || turn.is_terminating() {
            return false;
        }
        self.complete_turn(session, turn);
        self.publish_end(session, turn, outcome);
        true
    }

    pub fn fail_turn(&self, session: &CliSession<P>, turn: &CliTurn<P>, message: String) {
        if turn.completed.is_cancelled() || turn.is_terminating() {
            return;
        }
        self.complete_turn(session, turn);
        self.publish_end(session, turn, provider_failure(message.clone()));
        P::turn_ended(self, turn, TurnEnd::Failed(&message));
    }

    pub fn complete_turn(&self, session: &CliSession<P>, turn: &CliTurn<P>) {
        if turn.completed.is_cancelled() {
            return;
        }
        session.last_activity_at.set(self.now_ms());
        if session.is_active(turn) {
            session.active.take();
        }
        P::turn_ended(self, turn, TurnEnd::Completed);
        turn.completed.cancel();
    }

    pub fn terminate(&self, session: &Rc<CliSession<P>>, turn: &Rc<CliTurn<P>>) -> Termination {
        start_termination(
            turn.termination(),
            P::DIAGNOSTICS,
            self.0.logger.clone(),
            || {
                turn.mark_aborted();
                let Some(process) = turn.process() else {
                    self.retire_source(session, turn);
                    self.complete_turn(session, turn);
                    return None;
                };
                let settled = self.0.exits.terminate(&session.exit_key(), process, {
                    let (runtime, session, turn) = (self.clone(), session.clone(), turn.clone());
                    move || {
                        runtime.retire_source(&session, &turn);
                        runtime.complete_turn(&session, &turn);
                    }
                });
                Some((session.id(), settled))
            },
            |termination| turn.store_termination(termination),
        )
    }

    pub fn retire_source(&self, session: &CliSession<P>, turn: &CliTurn<P>) {
        drop(turn.retire_process());
        session
            .sources
            .borrow_mut()
            .retain(|source| !std::ptr::eq(Rc::as_ptr(source), turn));
        P::turn_ended(self, turn, TurnEnd::SourceRetired);
    }

    pub async fn abort(&self, id: &str) -> ExecutorResult<bool> {
        let Some(session) = self.session(id) else {
            return Ok(false);
        };
        let turn = session.active.borrow().clone();
        let Some(turn) = turn.filter(|turn| turn.has_process()) else {
            return Ok(false);
        };
        turn.mark_aborted();
        P::turn_ended(self, &turn, TurnEnd::Aborted);
        self.terminate(&session, &turn).await.map_err(Into::into)
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.0
            .sessions
            .borrow()
            .iter()
            .filter_map(|(id, session)| {
                let active = session.active.borrow();
                let turn = active
                    .as_ref()
                    .filter(|turn| !turn.completed.is_cancelled())?;
                (!id.is_empty()).then(|| AgentRunningSession {
                    agent_session_id: id.clone(),
                    status: Some("running".to_owned()),
                    started_at: to_iso_string(turn.started_at).ok(),
                })
            })
            .collect()
    }

    pub fn release_session(&self, chat_id: &str, id: Option<&str>) {
        let session = id.and_then(|id| self.session(id));
        if let Some(session) = session.filter(|session| session.chat_id == chat_id) {
            self.retire_session(&session);
        }
    }

    pub fn start_purge_timer(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0
            .idle_purger
            .start(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, move || {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                let runtime = Self(shared);
                let sessions = runtime.0.sessions.borrow().clone();
                purge_idle_sessions(
                    sessions,
                    |session| session.active.borrow().is_some(),
                    |session| session.last_activity_at.get(),
                    |_, session| runtime.retire_session(&session),
                    runtime.now_ms(),
                    DEFAULT_IDLE_SESSION_MAX_AGE_MS,
                );
            });
    }

    pub fn shutdown(&self) -> impl Future<Output = Result<(), UnconfirmedProcessExit>> + use<P> {
        self.0.session_tasks.close();
        self.0.stopping.cancel();
        self.0.idle_purger.stop();
        let sessions = self.0.sessions.take();
        let provisional = self.0.provisional.take();
        for session in sessions.into_values().chain(provisional) {
            self.retire_session(&session);
        }
        let runtime = self.clone();
        async move {
            runtime.0.session_tasks.wait().await;
            let result = runtime.0.exits.drain().await;
            runtime.0.protocol.drained().await;
            result
        }
    }

    fn retire_session(&self, session: &Rc<CliSession<P>>) {
        for turn in session.take_sources() {
            turn.mark_aborted();
            turn.mark_source_retired();
            if let Some(start) = &turn.start {
                start.settle(Err(format!(
                    "{} session source retired",
                    P::DIAGNOSTICS.provider
                )
                .into()));
            }
            P::turn_ended(self, &turn, TurnEnd::Retired);
            let termination = self.terminate(session, &turn);
            if !turn.completed.is_cancelled() {
                let (runtime, session) = (self.clone(), session.clone());
                self.0.session_tasks.spawn_local(async move {
                    let _ = termination.await;
                    runtime.complete_turn(&session, &turn);
                });
            }
        }
        self.remove_session(&session.id(), session);
    }

    pub(super) async fn read_stdout(
        &self,
        session: Rc<CliSession<P>>,
        turn: Rc<CliTurn<P>>,
        child: Rc<CommandChild>,
        stdout: impl AsyncRead + Unpin,
        max_bytes: usize,
    ) {
        let provider = P::DIAGNOSTICS.provider;
        let (send, mut receive) = mpsc::channel(256);
        let read = async {
            let mut stdout = BufReader::new(stdout);
            let mut bytes = Vec::new();
            let mut first = true;
            let outcome = loop {
                match read_stdout_frame(&mut stdout, &mut bytes, max_bytes).await {
                    Ok(true) => {}
                    Ok(false) => break Ok(()),
                    Err(StdoutFrameReadError::TooLarge(error)) => {
                        break Err(AgentIntegrationError::new(
                            AgentIntegrationErrorCode::PROVIDER_FAILURE,
                            format!("{provider} CLI {error}"),
                            false,
                            None,
                        ));
                    }
                    Err(StdoutFrameReadError::Io(error)) => {
                        if !turn.is_aborted() {
                            self.0.logger.error(
                                &format!("{provider} stdout read failed."),
                                Some(&fields([
                                    ("sessionId", json!(session.log_id())),
                                    ("error", json!(error.to_string())),
                                ])),
                            );
                        }
                        break Ok(());
                    }
                }
                let frame = {
                    let text = String::from_utf8_lossy(&bytes);
                    let text = if std::mem::take(&mut first) {
                        text.strip_prefix('\u{feff}').unwrap_or(&text)
                    } else {
                        &text
                    };
                    if trim(text).is_empty() {
                        continue;
                    }
                    js_json::parse(text)
                };
                match frame {
                    Ok(frame) => {
                        if send.send(frame).await.is_err() {
                            break Ok(());
                        }
                    }
                    Err(_) => self.0.logger.warn(
                        &format!("{provider} emitted invalid JSON."),
                        Some(&fields([("sessionId", json!(session.log_id()))])),
                    ),
                }
            };
            drop(send);
            outcome
        };
        let route = async {
            while let Some(frame) = receive.recv().await {
                if let Err(error) = P::route(self, &session, &turn, &frame).await {
                    self.0.logger.warn(
                        &format!("{provider} event routing failed."),
                        Some(&fields([
                            ("sessionId", json!(session.log_id())),
                            (
                                "eventType",
                                json!(frame["type"].as_str().unwrap_or("unknown")),
                            ),
                            ("error", json!(error.to_string())),
                        ])),
                    );
                }
            }
        };
        let read_and_wait = async {
            read.await?;
            Ok::<_, AgentIntegrationError>(child.wait().await)
        };
        let (exit, ()) = tokio::join!(read_and_wait, route);
        let exit = match exit {
            Ok(exit) => exit,
            Err(error) => {
                self.fail_reader(&session, &turn, child, error.into());
                return;
            }
        };
        if exit.is_err() && !turn.is_terminating() {
            drop(self.0.exits.terminate(&session.exit_key(), child, || {}));
        }
        let code = exit.unwrap_or(1);
        self.0.logger.info(
            &format!("{provider} process exited."),
            Some(&fields([
                ("sessionId", json!(session.log_id())),
                ("exitCode", json!(code)),
            ])),
        );
        if !turn.completed.is_cancelled() && !turn.is_terminating() {
            if let Some(start) = turn.start.as_ref().filter(|start| start.is_pending()) {
                start.settle(Err(format!(
                    "{provider} process exited before session init (code {code})"
                )
                .into()));
                self.complete_turn(&session, &turn);
            } else if turn.is_aborted() {
                self.complete_turn(&session, &turn);
            } else {
                self.fail_after_launch(&session, &turn, P::exited_before_end(code));
            }
        }
        P::turn_ended(self, &turn, TurnEnd::ProcessExited(code));
        self.retire_source(&session, &turn);
    }

    fn fail_after_launch(&self, session: &CliSession<P>, turn: &CliTurn<P>, message: String) {
        if let Some(message) = turn.hold_reader_failure(message) {
            self.fail_turn(session, turn, message);
        }
    }

    fn fail_abandoned_reader(
        &self,
        session: &Rc<CliSession<P>>,
        turn: &Rc<CliTurn<P>>,
        child: Rc<CommandChild>,
        report: Option<&PanicReport>,
    ) {
        self.fail_reader(
            session,
            turn,
            child,
            report.map_or_else(
                || format!("{} stdout reader stopped", P::DIAGNOSTICS.provider).into(),
                panic_error,
            ),
        );
    }

    fn fail_reader(
        &self,
        session: &Rc<CliSession<P>>,
        turn: &Rc<CliTurn<P>>,
        child: Rc<CommandChild>,
        error: Box<dyn Error>,
    ) {
        if !turn.is_terminating() {
            drop(self.0.exits.terminate(&session.exit_key(), child, || {}));
        }
        let message = error.to_string();
        if !turn.completed.is_cancelled() && !turn.is_terminating() {
            match turn.start.as_ref().filter(|start| start.is_pending()) {
                Some(start) => {
                    start.settle(Err(error));
                    self.complete_turn(session, turn);
                }
                None if turn.is_aborted() => self.complete_turn(session, turn),
                None => self.fail_after_launch(session, turn, message.clone()),
            }
        }
        P::turn_ended(self, turn, TurnEnd::ReaderFailed(&message));
        self.retire_source(session, turn);
    }
}

struct OpenLaunch<'a, P: CliTurnProtocol> {
    runtime: &'a CliTurnRuntime<P>,
    session: &'a CliSession<P>,
    turn: &'a CliTurn<P>,
}

impl<P: CliTurnProtocol> Drop for OpenLaunch<'_, P> {
    fn drop(&mut self) {
        if let Some(message) = self.turn.close_launch_window() {
            self.runtime.fail_turn(self.session, self.turn, message);
        }
    }
}

#[derive(Debug)]
pub(crate) struct LaunchFailed {
    provider: &'static str,
    cause: Box<dyn Error>,
}

impl std::fmt::Display for LaunchFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} spawn failed: {}", self.provider, self.cause)
    }
}

impl Error for LaunchFailed {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

fn provider_failure(message: String) -> ProviderRunOutcome {
    ProviderRunOutcome::Failed {
        error: Some(AgentRunFailureDetail {
            code: "PROVIDER_FAILURE".to_owned(),
            message: Some(message),
        }),
    }
}

pub fn fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect()
}
